use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use coordinator_core::auth::guard::SessionGuard;
use coordinator_core::auth::store::{AuthStore, IssueLimits, LoginCommit};
use coordinator_core::proposals::store::{CreateOutcome, ProposalLimits, ProposalStore};
use coordinator_core::secret::{CredentialUrl, session_digest};
use coordinator_core::storage::schema::{accounts, session_signers, sessions};
use coordinator_core::storage::{PgPool, build_pool, run_migrations};
use coordinator_network_api::{
    AcceptedSignature, AccountTarget, Admission, Challenge, CommonError, Expiry,
};
use diesel::prelude::*;
use diesel_async::scoped_futures::ScopedFutureExt;
use diesel_async::{AsyncConnection, RunQueryDsl};
use serde_json::{Value, json};

const FAMILY: &str = "stellar";
const NETWORK: &str = "store-test";
static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn unique(prefix: &str) -> String {
    format!(
        "{prefix}-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}

async fn pool() -> PgPool {
    let url = CredentialUrl::new(
        std::env::var("COORDINATOR_TEST_DATABASE_URL")
            .expect("COORDINATOR_TEST_DATABASE_URL must be set; run scripts/test-postgres.sh"),
    );
    run_migrations(&url).await.unwrap();
    build_pool(&url, 32).unwrap()
}

struct Fixture {
    pool: PgPool,
    account: AccountTarget,
    token: String,
}

impl Fixture {
    async fn new(signers: &[&str]) -> Self {
        let pool = pool().await;
        let address = unique("C");
        let account = AccountTarget {
            account_id: format!("{FAMILY}:{NETWORK}:{address}"),
            network: NETWORK.into(),
            address,
        };
        let mut conn = pool.get().await.unwrap();
        let now = Utc::now();
        diesel::insert_into(accounts::table)
            .values((
                accounts::account_id.eq(&account.account_id),
                accounts::family.eq(FAMILY),
                accounts::network.eq(NETWORK),
                accounts::address.eq(&account.address),
                accounts::settings.eq(json!({})),
                accounts::registered_by.eq(signers[0]),
                accounts::created_at.eq(now),
                accounts::updated_at.eq(now),
            ))
            .execute(&mut conn)
            .await
            .unwrap();
        let token = unique("token");
        let session_id: i64 = diesel::insert_into(sessions::table)
            .values((
                sessions::token_hash.eq(session_digest(&token).to_vec()),
                sessions::family.eq(FAMILY),
                sessions::network.eq(NETWORK),
                sessions::issued_at.eq(now),
                sessions::expires_at.eq(now + chrono::Duration::hours(1)),
            ))
            .returning(sessions::session_id)
            .get_result(&mut conn)
            .await
            .unwrap();
        for signer in signers {
            diesel::insert_into(session_signers::table)
                .values((
                    session_signers::session_id.eq(session_id),
                    session_signers::signer_id.eq(*signer),
                    session_signers::signer_kind.eq("ed25519"),
                    session_signers::joined_at.eq(now),
                ))
                .execute(&mut conn)
                .await
                .unwrap();
        }
        Self {
            pool,
            account,
            token,
        }
    }

    fn guard(&self, signer: &str) -> SessionGuard {
        self.guard_with(&self.token, signer)
    }

    fn guard_with(&self, token: &str, signer: &str) -> SessionGuard {
        SessionGuard {
            family: FAMILY,
            network: NETWORK.into(),
            token_hash: session_digest(token),
            signer_id: signer.into(),
        }
    }

    fn store(&self, limit: Option<i64>) -> ProposalStore {
        ProposalStore::new(
            self.pool.clone(),
            ProposalLimits {
                max_active_per_account: limit,
            },
        )
    }

    async fn sql(&self, statement: &str) {
        let mut conn = self.pool.get().await.unwrap();
        diesel::sql_query(statement)
            .execute(&mut conn)
            .await
            .unwrap();
    }
}

fn signature(signer: &str) -> AcceptedSignature {
    AcceptedSignature {
        signer_id: signer.into(),
        kind: "ed25519".into(),
        value: vec![1, 2, 3],
        details: json!({}),
    }
}

fn admission(proposal_id: &str, proposer: &str) -> Admission<Value, Value> {
    Admission {
        proposal_id: proposal_id.into(),
        network_identity: "test".into(),
        facts: json!({}),
        snapshot: json!({}),
        payload: "{}".into(),
        expiry: Expiry::Ledger(1_000),
        created_at_ledger: Some(1),
        first_signature: signature(proposer),
        observed_ledger: Some(1),
    }
}

async fn created(store: &ProposalStore, fixture: &Fixture, proposer: &str) -> (String, i64) {
    let id = unique("p");
    match store
        .create(
            &fixture.guard(proposer),
            &fixture.account,
            "ed25519",
            admission(&id, proposer),
        )
        .await
        .unwrap()
    {
        CreateOutcome::Created(p) => (id, p.instance_id),
        _ => panic!("fresh id already existed"),
    }
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn mutations_recheck_the_session_inside_their_transaction() {
    let f = Fixture::new(&["a", "b", "c"]).await;
    let store = f.store(None);
    let (_, instance) = created(&store, &f, "a").await;

    f.sql(&format!(
        "UPDATE session_signers SET signer_id = 'b-removed' WHERE signer_id = 'b' AND session_id = \
         (SELECT session_id FROM sessions WHERE token_hash = decode('{}', 'hex'))",
        hex::encode(session_digest(&f.token))
    ))
    .await;
    let removed = store
        .append_signature(
            &f.guard("b"),
            &f.account.account_id,
            instance,
            &signature("b"),
        )
        .await;
    assert_eq!(
        removed.unwrap_err(),
        CommonError::AuthenticationFailed,
        "a removed signer cannot approve"
    );

    let rotated = unique("rotated");
    f.sql(&format!(
        "UPDATE sessions SET token_hash = decode('{}', 'hex') WHERE token_hash = decode('{}', 'hex')",
        hex::encode(session_digest(&rotated)),
        hex::encode(session_digest(&f.token))
    ))
    .await;
    let stale = store
        .append_signature(
            &f.guard("c"),
            &f.account.account_id,
            instance,
            &signature("c"),
        )
        .await;
    assert_eq!(
        stale.unwrap_err(),
        CommonError::AuthenticationFailed,
        "a replaced token cannot approve"
    );
    let current = store
        .append_signature(
            &f.guard_with(&rotated, "c"),
            &f.account.account_id,
            instance,
            &signature("c"),
        )
        .await;
    assert!(
        current.is_ok(),
        "the current token still works: {current:?}"
    );

    f.sql(&format!(
        "UPDATE sessions SET revoked_at = now() WHERE token_hash = decode('{}', 'hex')",
        hex::encode(session_digest(&rotated))
    ))
    .await;
    let revoked = store
        .create(
            &f.guard_with(&rotated, "a"),
            &f.account,
            "ed25519",
            admission(&unique("p"), "a"),
        )
        .await;
    assert_eq!(
        revoked.err(),
        Some(CommonError::AuthenticationFailed),
        "a revoked session cannot create"
    );
    let cancel = store
        .cancel(
            &f.guard_with(&rotated, "a"),
            &f.account.account_id,
            instance,
        )
        .await;
    assert_eq!(
        cancel.unwrap_err(),
        CommonError::AuthenticationFailed,
        "a revoked session cannot cancel"
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn an_approval_cannot_attach_to_a_recreated_instance() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    let (id, old_instance) = created(&store, &f, "a").await;
    store.delete_instances(&[old_instance]).await.unwrap();
    let new_instance = match store
        .create(&f.guard("a"), &f.account, "ed25519", admission(&id, "a"))
        .await
        .unwrap()
    {
        CreateOutcome::Created(p) => p.instance_id,
        _ => panic!("deleted proposal still existed"),
    };
    assert_ne!(old_instance, new_instance);

    let late = store
        .append_signature(
            &f.guard("b"),
            &f.account.account_id,
            old_instance,
            &signature("b"),
        )
        .await;
    assert_eq!(late.unwrap_err(), CommonError::ProposalNotFound);
    let recreated = ProposalStore::load(&store, &f.account.account_id, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        recreated.signatures.len(),
        1,
        "the late approval did not attach to the new instance"
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn concurrent_creates_never_exceed_the_limit() {
    let f = Fixture::new(&["a"]).await;
    let store = f.store(Some(3));
    let attempts: Vec<_> = (0..12)
        .map(|_| {
            let store = store.clone();
            let guard = f.guard("a");
            let account = f.account.clone();
            tokio::spawn(async move {
                store
                    .create(&guard, &account, "ed25519", admission(&unique("p"), "a"))
                    .await
            })
        })
        .collect();
    let mut created_ids = Vec::new();
    let mut refused = 0;
    for attempt in attempts {
        match attempt.await.unwrap() {
            Ok(CreateOutcome::Created(p)) => created_ids.push(p.proposal_id),
            Err(CommonError::PendingProposalsLimit) => refused += 1,
            other => panic!("unexpected create outcome: {:?}", other.err()),
        }
    }
    assert_eq!((created_ids.len(), refused), (3, 9));

    let again = store
        .create(
            &f.guard("a"),
            &f.account,
            "ed25519",
            admission(&created_ids[0], "a"),
        )
        .await
        .unwrap();
    assert!(
        matches!(again, CreateOutcome::Existing(_)),
        "returning an existing proposal does not need a free slot"
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_create_replaces_an_expired_proposal_of_the_same_id() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(Some(1));
    let create = |id: &str, proposer: &str, expiry: Expiry, latest: Option<i64>| {
        let store = store.clone();
        let guard = f.guard(proposer);
        let account = f.account.clone();
        let admission = Admission {
            expiry,
            observed_ledger: latest,
            ..admission(id, proposer)
        };
        async move { store.create(&guard, &account, "ed25519", admission).await }
    };

    let id = unique("p");
    let CreateOutcome::Created(first) = create(&id, "a", Expiry::Ledger(1_000), Some(1))
        .await
        .unwrap()
    else {
        panic!("fresh id already existed");
    };
    store
        .append_signature(
            &f.guard("b"),
            &f.account.account_id,
            first.instance_id,
            &signature("b"),
        )
        .await
        .unwrap();
    let still = create(&id, "a", Expiry::Ledger(2_000), Some(999))
        .await
        .unwrap();
    let CreateOutcome::Existing(still) = still else {
        panic!("a proposal one ledger before its expiration is still active");
    };
    assert_eq!(still.instance_id, first.instance_id);
    assert_eq!(still.signatures.len(), 2);
    let unknown = create(&id, "a", Expiry::Ledger(2_000), None).await.unwrap();
    assert!(
        matches!(unknown, CreateOutcome::Existing(_)),
        "without an observed ledger nothing is judged expired"
    );

    let CreateOutcome::Replaced(second) = create(&id, "a", Expiry::Ledger(2_000), Some(1_000))
        .await
        .unwrap()
    else {
        panic!("a proposal at its expiration ledger is replaced");
    };
    assert_ne!(second.instance_id, first.instance_id);
    assert_eq!(second.signatures.len(), 1, "the old approvals are gone");
    let late = store
        .append_signature(
            &f.guard("b"),
            &f.account.account_id,
            first.instance_id,
            &signature("b"),
        )
        .await;
    assert_eq!(
        late.unwrap_err(),
        CommonError::ProposalNotFound,
        "an approval cannot attach to the replaced instance"
    );
    store.delete_instances(&[second.instance_id]).await.unwrap();

    let past = Utc::now().timestamp_millis() - 1;
    let future = past + 3_600_000;
    let timed = unique("p");
    let CreateOutcome::Created(old) = create(&timed, "a", Expiry::UnixMs(past), None)
        .await
        .unwrap()
    else {
        panic!("fresh id already existed");
    };
    let CreateOutcome::Created(other) = create(&unique("p"), "a", Expiry::UnixMs(future), None)
        .await
        .unwrap()
    else {
        panic!("an expired proposal does not count against the limit of 1");
    };
    let full = create(&unique("p"), "a", Expiry::UnixMs(future), None).await;
    assert!(matches!(full, Err(CommonError::PendingProposalsLimit)));
    let refused = create(&timed, "a", Expiry::UnixMs(future), None).await;
    assert!(
        matches!(refused, Err(CommonError::PendingProposalsLimit)),
        "replacing an expired proposal still needs a free slot"
    );
    store.delete_instances(&[other.instance_id]).await.unwrap();
    let CreateOutcome::Replaced(new) = create(&timed, "a", Expiry::UnixMs(future), None)
        .await
        .unwrap()
    else {
        panic!("a proposal past its expiry time is replaced");
    };
    assert_ne!(new.instance_id, old.instance_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn concurrent_first_registrations_of_one_account_all_succeed() {
    let f = Fixture::new(&["a"]).await;
    let store = f.store(None);
    for _ in 0..25 {
        let address = unique("C");
        let account = AccountTarget {
            account_id: format!("{FAMILY}:{NETWORK}:{address}"),
            network: NETWORK.into(),
            address,
        };
        let attempts: Vec<_> = (0..8)
            .map(|_| {
                let store = store.clone();
                let guard = f.guard("a");
                let account = account.clone();
                tokio::spawn(async move { store.register(&guard, &account, json!({})).await })
            })
            .collect();
        let mut created = Vec::new();
        for attempt in attempts {
            created.push(attempt.await.unwrap().expect("every registration succeeds"));
        }
        assert!(created.iter().all(|at| *at == created[0]));
    }
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn registration_validates_settings_and_keeps_pause() {
    let f = Fixture::new(&["a"]).await;
    let store = f.store(None);
    let account = AccountTarget {
        account_id: format!("{FAMILY}:{NETWORK}:{}", unique("C")),
        network: NETWORK.into(),
        address: unique("C"),
    };
    let first = store
        .register(&f.guard("a"), &account, json!({"validator": "v1"}))
        .await
        .unwrap();
    let again = store
        .register(&f.guard("a"), &account, json!({"validator": "v1"}))
        .await
        .unwrap();
    assert_eq!(first, again, "re-registration keeps created_at");

    let conflict = store
        .register(&f.guard("a"), &account, json!({"validator": "v2"}))
        .await;
    assert_eq!(conflict.unwrap_err(), CommonError::AccountSettingsConflict);
    let row = store.account(&account.account_id).await.unwrap().unwrap();
    assert_eq!(
        row.settings,
        json!({"validator": "v1"}),
        "settings were not overwritten"
    );

    f.sql(&format!(
        "UPDATE accounts SET paused_at = now(), paused_reason = 'test' WHERE account_id = '{}'",
        account.account_id
    ))
    .await;
    let paused = store
        .register(&f.guard("a"), &account, json!({"validator": "v1"}))
        .await
        .unwrap();
    assert_eq!(paused, first, "re-registration keeps created_at");
    let row = store.account(&account.account_id).await.unwrap().unwrap();
    assert!(row.paused_at.is_some(), "re-registration keeps the pause");
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn pause_and_ownership_are_checked_inside_the_transaction() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    let (_, instance) = created(&store, &f, "a").await;

    let not_owner = store
        .cancel(&f.guard("b"), &f.account.account_id, instance)
        .await;
    assert_eq!(not_owner.unwrap_err(), CommonError::AuthorizationFailed);

    f.sql(&format!(
        "UPDATE accounts SET paused_at = now() WHERE account_id = '{}'",
        f.account.account_id
    ))
    .await;
    let paused = |r: Result<(), CommonError>| matches!(r, Err(CommonError::AccountPaused { .. }));
    assert!(paused(
        store
            .create(
                &f.guard("a"),
                &f.account,
                "ed25519",
                admission(&unique("p"), "a")
            )
            .await
            .map(|_| ())
    ));
    assert!(paused(
        store
            .append_signature(
                &f.guard("b"),
                &f.account.account_id,
                instance,
                &signature("b")
            )
            .await
            .map(|_| ())
    ));
    assert!(paused(
        store
            .cancel(&f.guard("a"), &f.account.account_id, instance)
            .await
    ));
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn mixed_concurrent_joins_and_mutations_never_deadlock() {
    let signers: Vec<String> = (0..6).map(|i| format!("s{i}")).collect();
    let refs: Vec<&str> = signers.iter().map(String::as_str).collect();
    let f = Fixture::new(&refs).await;
    let store = f.store(None);
    let auth = AuthStore::new(f.pool.clone());
    let mut instances = Vec::new();
    for _ in 0..4 {
        instances.push(created(&store, &f, "s0").await.1);
    }

    let mut tasks = Vec::new();
    for round in 0..60u32 {
        let store = store.clone();
        let auth = auth.clone();
        let token = f.token.clone();
        let account = f.account.clone();
        let signer = signers[1 + (round as usize) % 5].clone();
        let instance = instances[(round as usize) % instances.len()];
        let guard = f.guard(&signer);
        tasks.push(tokio::spawn(async move {
            match round % 4 {
                0 => store
                    .append_signature(&guard, &account.account_id, instance, &signature(&signer))
                    .await
                    .map(|_| ()),
                1 => store
                    .create(
                        &guard,
                        &account,
                        "ed25519",
                        admission(&unique("p"), &signer),
                    )
                    .await
                    .map(|_| ()),
                2 => store.cancel(&guard, &account.account_id, instance).await,
                _ => {
                    let joiner = unique("joiner");
                    let now = Utc::now();
                    let challenge = Challenge {
                        deployment_id: "test".into(),
                        network: NETWORK.into(),
                        signer_id: joiner.clone(),
                        nonce: test_nonce(round),
                        issued_at: now.timestamp(),
                        expires_at: now.timestamp() + 300,
                    };
                    auth.issue_challenge(
                        FAMILY,
                        &challenge,
                        &unique("client"),
                        json!({}),
                        &IssueLimits {
                            per_client: 64,
                            total: 100_000,
                        },
                    )
                    .await?;
                    auth.commit_login(LoginCommit {
                        family: FAMILY,
                        challenge: &challenge,
                        signer_kind: "ed25519",
                        presented_token_hash: Some(session_digest(&token)),
                        new_token_hash: session_digest(&token),
                        session_ttl: chrono::Duration::hours(1),
                        max_signers: 1_000,
                    })
                    .await
                    .map(|_| ())
                    .map_err(|_| CommonError::SessionChanged)
                }
            }
        }));
    }
    for task in tasks {
        match task.await.unwrap() {
            Ok(())
            | Err(CommonError::ProposalAlreadySigned)
            | Err(CommonError::ProposalNotFound)
            | Err(CommonError::AuthorizationFailed)
            | Err(CommonError::SessionChanged) => {}
            Err(other) => panic!("a concurrent operation failed unexpectedly: {other:?}"),
        }
    }
}

fn test_nonce(round: u32) -> [u8; 32] {
    let mut nonce = [0u8; 32];
    nonce[..4].copy_from_slice(&round.to_be_bytes());
    nonce[4..12].copy_from_slice(&u64::from(std::process::id()).to_be_bytes());
    nonce[12..20].copy_from_slice(&UNIQUE.fetch_add(1, Ordering::Relaxed).to_be_bytes());
    nonce
}

fn challenge_for(signer: &str, round: u32, ttl_secs: i64) -> Challenge {
    let now = Utc::now();
    Challenge {
        deployment_id: "test".into(),
        network: NETWORK.into(),
        signer_id: signer.into(),
        nonce: test_nonce(round),
        issued_at: now.timestamp(),
        expires_at: now.timestamp() + ttl_secs,
    }
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_challenge_that_expires_during_verification_is_refused() {
    let f = Fixture::new(&["a"]).await;
    let auth = AuthStore::new(f.pool.clone());
    let challenge = challenge_for(&unique("late"), 900, 1);
    auth.issue_challenge(
        FAMILY,
        &challenge,
        &unique("client"),
        json!({}),
        &IssueLimits {
            per_client: 64,
            total: 1_000_000,
        },
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
    let late = auth
        .commit_login(LoginCommit {
            family: FAMILY,
            challenge: &challenge,
            signer_kind: "ed25519",
            presented_token_hash: None,
            new_token_hash: session_digest(&unique("token")),
            session_ttl: chrono::Duration::hours(1),
            max_signers: 16,
        })
        .await;
    assert!(
        matches!(
            late,
            Err(coordinator_core::auth::store::LoginRefused::ChallengeUnavailable)
        ),
        "a challenge that expired while the proof was being checked must not log in: {late:?}"
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn the_global_challenge_cap_holds_across_clients() {
    let f = Fixture::new(&["a"]).await;
    let auth = AuthStore::new(f.pool.clone());
    let mut conn = f.pool.get().await.unwrap();
    let open: i64 = coordinator_core::storage::schema::challenges::table
        .filter(coordinator_core::storage::schema::challenges::consumed_at.is_null())
        .filter(coordinator_core::storage::schema::challenges::expires_at.gt(Utc::now()))
        .count()
        .get_result(&mut conn)
        .await
        .unwrap();
    let limits = IssueLimits {
        per_client: 64,
        total: open + 1,
    };
    let attempts: Vec<_> = (0..6u32)
        .map(|i| {
            let auth = auth.clone();
            let challenge = challenge_for(&unique("cap"), 1_000 + i, 300);
            tokio::spawn(async move {
                auth.issue_challenge(
                    FAMILY,
                    &challenge,
                    &unique("client"),
                    json!({}),
                    &IssueLimits { ..limits },
                )
                .await
            })
        })
        .collect();
    let mut issued = 0;
    for attempt in attempts {
        match attempt.await.unwrap() {
            Ok(()) => issued += 1,
            Err(CommonError::RateLimitExceeded { .. }) => {}
            Err(other) => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(
        issued, 1,
        "six clients at once must not exceed a global capacity of one"
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_session_that_expires_while_waiting_for_a_lock_cannot_write() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    let (_, instance) = created(&store, &f, "a").await;
    f.sql(&format!(
        "UPDATE sessions SET expires_at = now() + interval '1 second' WHERE token_hash = decode('{}', 'hex')",
        hex::encode(session_digest(&f.token))
    ))
    .await;

    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
    let pool = f.pool.clone();
    let account_id = f.account.account_id.clone();
    let holder = tokio::spawn(async move {
        let mut conn = pool.get().await.unwrap();
        conn.transaction::<_, diesel::result::Error, _>(|conn| {
            async move {
                diesel::sql_query(format!(
                    "SELECT 1 FROM accounts WHERE account_id = '{account_id}' FOR UPDATE"
                ))
                .execute(conn)
                .await?;
                let _ = locked_tx.send(());
                tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
                Ok(())
            }
            .scope_boxed()
        })
        .await
        .unwrap();
    });
    locked_rx.await.unwrap();
    let waited = store
        .append_signature(
            &f.guard("b"),
            &f.account.account_id,
            instance,
            &signature("b"),
        )
        .await;
    holder.await.unwrap();
    assert_eq!(
        waited.unwrap_err(),
        CommonError::AuthenticationFailed,
        "the session expired while the approval waited for the account lock"
    );
}
