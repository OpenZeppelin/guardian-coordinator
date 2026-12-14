// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::rpc_proxy::{Mode, RpcProxy};
use common::stellar::{approve, create, random_digest, registered};
use common::{env, key, latest_ledger, login, session, token_of};
use diesel::sql_types::BigInt;
use diesel_async::{AsyncConnection, AsyncPgConnection, RunQueryDsl};
use reqwest::StatusCode;

type Unapproved = (String, [u8; 32]);

const CYCLES: usize = 10;
const WRITERS: usize = 20;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Where every coordinator this test starts writes its output, appended
/// across restarts; CI prints it when the job fails (ci.yml, Show server and
/// chain logs).
fn server_log() -> std::fs::File {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("restart-server.log"))
        .unwrap()
}

/// A chain read that failed: retryable (the API marks it so), and not what
/// this test measures, so a writer tries again instead of stopping.
fn rpc_unavailable(reply: &common::Reply) -> bool {
    reply.status == StatusCode::BAD_GATEWAY && reply.body["code"] == "rpc_unavailable"
}

/// Reads a proposal once the restarts are over. The read asks the chain, and
/// a failed chain read says nothing about what the store kept, so it is tried
/// again for up to 30 seconds.
async fn stored_proposal(base: &str, id: &str, cookie: &str) -> common::Reply {
    let path = format!(
        "/stellar/proposals/{id}?account_id={}",
        common::stellar::account_id()
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let reply = common::get(base, &path, cookie).await;
        if !rpc_unavailable(&reply) || Instant::now() >= deadline {
            return reply;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn spawn(port: u16, config: &std::path::Path) -> Child {
    let log = server_log();
    Command::new(env!("CARGO_BIN_EXE_guardian-coordinator"))
        .env(
            "GUARDIAN_DATABASE_URL",
            env("COORDINATOR_TEST_DATABASE_URL"),
        )
        .env("GUARDIAN_DEPLOYMENT_ID", common::DEPLOYMENT)
        .env("GUARDIAN_INSECURE_COOKIES", "true")
        .env("GUARDIAN_STELLAR_CONFIG", config)
        .env("GUARDIAN_HTTP_ADDR", format!("127.0.0.1:{port}"))
        .env("GUARDIAN_RATE_LIMIT_ENABLED", "false")
        // The test creates proposals on one account without pause; the
        // default cap of 100 active proposals would stop it.
        .env("GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT", "10000")
        .env("GUARDIAN_SHUTDOWN_GRACE_SECS", "10")
        .env("GUARDIAN_SHUTDOWN_READY_DELAY_SECS", "1")
        .env("RUST_LOG", "info")
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log))
        .spawn()
        .unwrap()
}

async fn wait_ready(base: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(response) = reqwest::get(format!("{base}/ready")).await
            && response.status() == StatusCode::OK
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the coordinator never became ready"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[derive(diesel::QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    n: i64,
}

async fn count(sql: &str) -> i64 {
    let mut conn = AsyncPgConnection::establish(&env("COORDINATOR_TEST_DATABASE_URL"))
        .await
        .unwrap();
    diesel::sql_query(sql)
        .get_result::<Count>(&mut conn)
        .await
        .unwrap()
        .n
}

async fn check_invariants() {
    assert_eq!(
        count("SELECT count(*) AS n FROM proposals p WHERE NOT EXISTS (SELECT 1 FROM proposal_signatures s WHERE s.instance_id = p.instance_id)").await,
        0,
        "a proposal exists without its first signature"
    );
    assert_eq!(
        count("SELECT count(*) AS n FROM (SELECT instance_id, signer_id FROM proposal_signatures GROUP BY 1, 2 HAVING count(*) > 1) d").await,
        0,
        "a signer is recorded twice"
    );
    assert_eq!(
        count("SELECT count(*) AS n FROM sessions s WHERE s.revoked_at IS NULL AND s.expires_at > now() AND NOT EXISTS (SELECT 1 FROM session_signers x WHERE x.session_id = s.session_id)").await,
        0,
        "a live session has no signer"
    );
    assert_eq!(
        count("SELECT count(*) AS n FROM proposal_signatures s WHERE NOT EXISTS (SELECT 1 FROM proposals p WHERE p.instance_id = s.instance_id)").await,
        0,
        "a signature exists without its proposal"
    );
    assert_eq!(
        count("SELECT count(*) AS n FROM session_signers x WHERE NOT EXISTS (SELECT 1 FROM sessions s WHERE s.session_id = x.session_id)").await,
        0,
        "a session signer exists without its session"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_killed_coordinator_loses_nothing_it_acknowledged() {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
        | 1;
    eprintln!("restart test seed {seed}");
    let mut rng = Rng(seed);
    let proxy = RpcProxy::start(&env("STELLAR_LOCAL_RPC_URL")).await;
    let config = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("restart-{}.json", std::process::id()));
    std::fs::write(
        &config,
        serde_json::json!({"networks": [{
            "name": common::NETWORK,
            "network_passphrase": env("STELLAR_LOCAL_PASSPHRASE"),
            "rpc_urls": [proxy.url.clone()],
            "account_wasm_hashes": ["1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a"],
                "ed25519_verifier_wasm_hashes": ["60e8798db610bdaf3370d39ebda56ee1dc2c15ce1c3a9e28b528bfa24a06b477"],
            "webauthn_verifier_wasm_hashes": [common::WEBAUTHN_VERIFIER_WASM]
        }]})
        .to_string(),
    )
    .unwrap();
    let port = free_port();
    let base = format!("http://127.0.0.1:{port}");
    let mut child = spawn(port, &config);
    wait_ready(&base).await;
    let a = key(0x44);
    let cookie = registered(&base, &a).await;
    let b = key(0x45);
    let cookie_b = session(&base, &b).await;
    let acknowledged: Arc<Mutex<Vec<String>>> = Arc::default();
    let unapproved: Arc<Mutex<Vec<Unapproved>>> = Arc::default();
    let approved: Arc<Mutex<Vec<String>>> = Arc::default();
    let sessions: Arc<Mutex<Vec<String>>> = Arc::default();

    for cycle in 0..CYCLES {
        let expiration = latest_ledger().await + 500;
        let mut writers = Vec::new();
        let stopped = Arc::new(AtomicBool::new(false));
        for writer in 0..WRITERS {
            let (base, cookie, acknowledged) = (base.clone(), cookie.clone(), acknowledged.clone());
            let (cookie_b, unapproved, approved) =
                (cookie_b.clone(), unapproved.clone(), approved.clone());
            let (sessions, stopped) = (sessions.clone(), stopped.clone());
            writers.push(tokio::spawn(async move {
                let a = key(0x44);
                match writer % 10 {
                    0 => loop {
                        let reply =
                            tokio::time::timeout(Duration::from_secs(5), login(&base, &a, None))
                                .await;
                        match reply {
                            Ok(reply) if reply.status == StatusCode::OK => sessions
                                .lock()
                                .unwrap()
                                .push(token_of(&reply.set_cookie.unwrap())),
                            Ok(reply) if rpc_unavailable(&reply) => {
                                tokio::time::sleep(Duration::from_millis(50)).await
                            }
                            _ => return,
                        }
                    },
                    1..=3 => {
                        let b = key(0x45);
                        while !AtomicBool::load(&stopped, Ordering::SeqCst) {
                            let next = unapproved.lock().unwrap().pop();
                            let Some((id, digest)) = next else {
                                tokio::time::sleep(Duration::from_millis(5)).await;
                                continue;
                            };
                            let reply = tokio::time::timeout(
                                Duration::from_secs(5),
                                approve(&base, &b, &cookie_b, &id, &digest),
                            )
                            .await;
                            match reply {
                                Ok(reply) if reply.status == StatusCode::OK => {
                                    approved.lock().unwrap().push(id)
                                }
                                Ok(reply) if rpc_unavailable(&reply) => {
                                    unapproved.lock().unwrap().push((id, digest));
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                }
                                _ => return,
                            }
                        }
                    }
                    _ => loop {
                        let created = tokio::time::timeout(
                            Duration::from_secs(5),
                            create(&base, &a, &cookie, expiration, random_digest()),
                        )
                        .await;
                        match created {
                            Ok(created) if created.reply.status == StatusCode::OK => {
                                let id = created.reply.body["proposal_id"]
                                    .as_str()
                                    .unwrap()
                                    .to_owned();
                                let fresh = created.reply.body["signatures"]
                                    .as_array()
                                    .is_some_and(|signatures| signatures.len() == 1);
                                if fresh {
                                    unapproved
                                        .lock()
                                        .unwrap()
                                        .push((id.clone(), created.digest));
                                }
                                acknowledged.lock().unwrap().push(id);
                            }
                            Ok(created) if rpc_unavailable(&created.reply) => {
                                tokio::time::sleep(Duration::from_millis(50)).await
                            }
                            _ => return,
                        }
                    },
                }
            }));
        }
        let before = acknowledged.lock().unwrap().len();
        let deadline = Instant::now() + Duration::from_secs(10);
        while acknowledged.lock().unwrap().len() == before {
            assert!(
                Instant::now() < deadline,
                "cycle {cycle} acknowledged no write"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let offset = Duration::from_millis(rng.next() % 800);
        tokio::time::sleep(offset).await;
        child.kill().unwrap();
        child.wait().unwrap();
        stopped.store(true, Ordering::SeqCst);
        for writer in writers {
            let _ = writer.await;
        }
        let after = acknowledged.lock().unwrap().len();
        eprintln!(
            "cycle {cycle}: killed {offset:?} after its first acknowledgement; {} acknowledged in this cycle",
            after - before
        );
        assert!(
            after > before,
            "cycle {cycle} acknowledged no write before the kill"
        );
        check_invariants().await;
        child = spawn(port, &config);
        wait_ready(&base).await;
    }

    let ids = acknowledged.lock().unwrap().clone();
    assert!(
        !ids.is_empty(),
        "no write was acknowledged; the test proved nothing"
    );
    for id in &ids {
        let reply = stored_proposal(&base, id, &cookie).await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "acknowledged proposal {id} is gone: {}",
            reply.body
        );
        assert!(!reply.body["signatures"].as_array().unwrap().is_empty());
    }
    let approvals = approved.lock().unwrap().clone();
    assert!(
        !approvals.is_empty(),
        "no approval was acknowledged; the test proved nothing about approvals"
    );
    for id in &approvals {
        let reply = stored_proposal(&base, id, &cookie).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        assert!(
            common::stellar::signers_of(&reply.body).contains(&b.signer_id),
            "the acknowledged approval of {id} is gone"
        );
    }
    let logins = sessions.lock().unwrap().clone();
    assert!(
        !logins.is_empty(),
        "no login was acknowledged; the test proved nothing about sessions"
    );
    for token in &logins {
        let reply = stored_proposal(&base, &ids[0], token).await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "a session acknowledged before a kill no longer works: {}",
            reply.body
        );
    }
    eprintln!(
        "verified {} proposals, {} approvals and {} sessions",
        ids.len(),
        approvals.len(),
        logins.len()
    );

    proxy.set(Mode::Held);
    let (base2, cookie2) = (base.clone(), cookie.clone());
    let expiration = latest_ledger().await + 500;
    let in_flight = tokio::spawn(async move {
        create(&base2, &key(0x44), &cookie2, expiration, random_digest()).await
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while proxy.held() == 0 {
        assert!(
            Instant::now() < deadline,
            "the create never reached the RPC"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let terminated = Instant::now();
    Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ready = reqwest::get(format!("{base}/ready")).await.unwrap();
    assert_eq!(
        ready.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "not ready while shutting down"
    );
    assert!(!in_flight.is_finished(), "the create is held at the RPC");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    proxy.release();
    proxy.set(Mode::Forward);
    let finished = in_flight.await.unwrap();
    assert_eq!(
        finished.reply.status,
        StatusCode::OK,
        "the in-flight request completed: {}",
        finished.reply.body
    );
    let status = child.wait().unwrap();
    assert!(status.success(), "SIGTERM exits cleanly: {status:?}");
    assert!(
        terminated.elapsed() < Duration::from_secs(10),
        "within the grace period"
    );
    let _ = std::fs::remove_file(&config);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-e2e.sh"]
async fn a_stop_signal_during_startup_ends_the_process_cleanly() {
    let mut holder = AsyncPgConnection::establish(&env("COORDINATOR_TEST_DATABASE_URL"))
        .await
        .unwrap();
    diesel::sql_query("SELECT pg_advisory_lock(5135035202233716308)")
        .execute(&mut holder)
        .await
        .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_guardian-coordinator"))
        .env(
            "GUARDIAN_DATABASE_URL",
            env("COORDINATOR_TEST_DATABASE_URL"),
        )
        .env("GUARDIAN_DEPLOYMENT_ID", common::DEPLOYMENT)
        .env("GUARDIAN_HTTP_ADDR", format!("127.0.0.1:{}", free_port()))
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "startup waits for the migration lock"
    );
    let signalled = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(signalled.success());
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            panic!("the coordinator ignored the stop signal during startup");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(
        status.code(),
        Some(0),
        "the signal was handled, not left to its default action"
    );
}
