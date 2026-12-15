use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::Utc;
use coordinator_core::auth::guard::SessionGuard;
use coordinator_core::proposals::store::{
    CreateOutcome, ProposalLimits, ProposalStore, ReplaceOutcome,
};
use coordinator_core::secret::{CredentialUrl, session_digest};
use coordinator_core::storage::encryption::{self, ColumnCipher, KeyProvider};
use coordinator_core::storage::schema::{accounts, proposals, session_signers, sessions};
use coordinator_core::storage::{PgPool, build_pool, run_migrations};
use coordinator_network_api::{AcceptedSignature, AccountTarget, Admission, CommonError, Expiry};
use diesel::prelude::*;
use diesel_async::RunQueryDsl;
use guardian_storage_encryption::InMemoryKeyProvider;
use serde_json::{Value, json};

const FAMILY: &str = "stellar";
const NETWORK: &str = "encryption-test";
const SECRET_XDR: &str = "AAAA-secret-transaction-xdr";

fn base_url() -> String {
    std::env::var("COORDINATOR_TEST_DATABASE_URL")
        .expect("COORDINATOR_TEST_DATABASE_URL must be set; run scripts/test-postgres.sh")
}

fn provider(byte: u8, kid: &str) -> KeyProvider {
    let key = BASE64.encode([byte; 32]);
    std::sync::Arc::new(InMemoryKeyProvider::from_dev_key(&key, kid).unwrap())
}

/// A fresh, migrated database, dropped at the end of the test.
struct FreshDb {
    name: String,
    pool: PgPool,
}

impl FreshDb {
    async fn new(tag: &str) -> Self {
        let name = format!("enc_{tag}_{}", std::process::id());
        let admin = build_pool(&CredentialUrl::new(base_url()), 1).unwrap();
        let mut conn = admin.get().await.unwrap();
        diesel::sql_query(format!("DROP DATABASE IF EXISTS {name}"))
            .execute(&mut conn)
            .await
            .unwrap();
        diesel::sql_query(format!("CREATE DATABASE {name}"))
            .execute(&mut conn)
            .await
            .unwrap();
        let base = base_url();
        let (server, _) = base
            .rsplit_once('/')
            .expect("the test URL names a database");
        let url = CredentialUrl::new(format!("{server}/{name}"));
        run_migrations(&url).await.unwrap();
        Self {
            name,
            pool: build_pool(&url, 4).unwrap(),
        }
    }

    async fn drop(self) {
        drop(self.pool);
        let admin = build_pool(&CredentialUrl::new(base_url()), 1).unwrap();
        let mut conn = admin.get().await.unwrap();
        diesel::sql_query(format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        ))
        .execute(&mut conn)
        .await
        .unwrap();
    }
}

async fn session(pool: &PgPool, token: &str, signer: &str) -> SessionGuard {
    let mut conn = pool.get().await.unwrap();
    let now = Utc::now();
    let session_id: i64 = diesel::insert_into(sessions::table)
        .values((
            sessions::token_hash.eq(session_digest(token).to_vec()),
            sessions::family.eq(FAMILY),
            sessions::network.eq(NETWORK),
            sessions::issued_at.eq(now),
            sessions::expires_at.eq(now + chrono::Duration::hours(1)),
        ))
        .returning(sessions::session_id)
        .get_result(&mut conn)
        .await
        .unwrap();
    diesel::insert_into(session_signers::table)
        .values((
            session_signers::session_id.eq(session_id),
            session_signers::signer_id.eq(signer),
            session_signers::signer_kind.eq("ed25519"),
            session_signers::joined_at.eq(now),
        ))
        .execute(&mut conn)
        .await
        .unwrap();
    SessionGuard {
        family: FAMILY,
        network: NETWORK.into(),
        token_hash: session_digest(token),
        signer_id: signer.into(),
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

fn admission(proposal_id: &str) -> Admission<Value, Value> {
    Admission {
        proposal_id: proposal_id.into(),
        network_identity: "test".into(),
        facts: json!({"secret_fact": 7}),
        snapshot: json!({"secret_signers": ["s1"]}),
        payload: SECRET_XDR.into(),
        expiry: Expiry::Ledger(1_000),
        created_at_ledger: Some(1),
        first_signature: signature("a"),
        observed_ledger: Some(1),
        observation_key: None,
    }
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn sensitive_columns_are_sealed_at_rest_and_open_through_the_store() {
    let db = FreshDb::new("store").await;
    let columns = encryption::prepare(&db.pool, Some(provider(1, "k1")))
        .await
        .unwrap();
    assert!(columns.is_enabled());
    let store = ProposalStore::new(db.pool.clone(), ProposalLimits::default())
        .with_encryption(columns.clone());
    let guard = session(&db.pool, "token-a", "a").await;
    let account = AccountTarget {
        account_id: format!("{FAMILY}:{NETWORK}:CACCOUNT"),
        network: NETWORK.into(),
        address: "CACCOUNT".into(),
    };
    let settings = json!({"secret_setting": "x"});

    store
        .register(&guard, &account, settings.clone())
        .await
        .unwrap();
    store
        .register(&guard, &account, settings.clone())
        .await
        .expect("re-registering the same settings compares decrypted values");
    assert_eq!(
        store
            .register(&guard, &account, json!({"secret_setting": "y"}))
            .await
            .unwrap_err(),
        CommonError::AccountSettingsConflict
    );
    assert_eq!(
        store
            .account(&account.account_id)
            .await
            .unwrap()
            .unwrap()
            .settings,
        settings
    );

    let created = match store
        .create(&guard, &account, "ed25519", admission("p1"), None, None)
        .await
        .unwrap()
        .0
    {
        CreateOutcome::Created(p) => p,
        _ => panic!("expected a new proposal"),
    };
    assert_eq!(created.payload, SECRET_XDR);
    assert_eq!(created.facts, json!({"secret_fact": 7}));

    let loaded = ProposalStore::load(&store, &account.account_id, "p1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded.payload, SECRET_XDR);
    assert_eq!(loaded.snapshot, json!({"secret_signers": ["s1"]}));
    let (listed, _) = store
        .list_visible(&account.account_id, None, 100, |proposal_id, snapshot| {
            proposal_id == "p1" && snapshot == &json!({"secret_signers": ["s1"]})
        })
        .await
        .unwrap();
    assert_eq!(listed[0].payload, SECRET_XDR);
    assert_eq!(listed[0].facts, json!({"secret_fact": 7}));
    let (observed, _) = store
        .list_for_observation(&account.account_id, None, 100)
        .await
        .unwrap();
    assert_eq!(observed[0].snapshot, json!({"secret_signers": ["s1"]}));
    assert_eq!(observed[0].facts, json!({"secret_fact": 7}));
    match store
        .create(&guard, &account, "ed25519", admission("p1"), None, None)
        .await
        .unwrap()
        .0
    {
        CreateOutcome::Existing(p) => assert_eq!(p.payload, SECRET_XDR),
        _ => panic!("expected the existing proposal"),
    }

    let mut conn = db.pool.get().await.unwrap();
    let (payload, facts, snapshot): (String, Value, Value) = proposals::table
        .select((proposals::payload, proposals::facts, proposals::snapshot))
        .first(&mut conn)
        .await
        .unwrap();
    let raw_settings: Value = accounts::table
        .select(accounts::settings)
        .first(&mut conn)
        .await
        .unwrap();
    let at_rest = format!("{payload}{facts}{snapshot}{raw_settings}");
    for secret in [
        "secret-transaction",
        "secret_fact",
        "secret_signers",
        "secret_setting",
    ] {
        assert!(!at_rest.contains(secret), "{secret} stored in plaintext");
    }
    assert!(facts.get("ct").is_some() && raw_settings.get("ct").is_some());

    let wrong_key_reader = ProposalStore::new(db.pool.clone(), ProposalLimits::default())
        .with_encryption(ColumnCipher::new(provider(2, "k1")));
    assert!(matches!(
        ProposalStore::load(&wrong_key_reader, &account.account_id, "p1").await,
        Err(CommonError::StorageError { .. })
    ));

    drop(conn);
    db.drop().await;
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn replaced_settings_are_sealed_and_compared_opened() {
    let db = FreshDb::new("replace").await;
    let columns = encryption::prepare(&db.pool, Some(provider(1, "k1")))
        .await
        .unwrap();
    let store =
        ProposalStore::new(db.pool.clone(), ProposalLimits::default()).with_encryption(columns);
    let guard = session(&db.pool, "token-a", "a").await;
    let account = AccountTarget {
        account_id: format!("{FAMILY}:{NETWORK}:CACCOUNT"),
        network: NETWORK.into(),
        address: "CACCOUNT".into(),
    };
    let old = json!({"secret_setting": "old"});
    let new = json!({"secret_setting": "new"});
    let created_at = store.register(&guard, &account, old.clone()).await.unwrap();

    assert_eq!(
        store
            .replace_settings(&guard, &account, 1, new.clone())
            .await
            .unwrap_err(),
        CommonError::AccountSettingsConflict,
        "a revision the account does not have"
    );
    assert_eq!(
        store
            .replace_settings(&guard, &account, 0, new.clone())
            .await
            .unwrap(),
        ReplaceOutcome::Replaced(created_at)
    );
    let row = store.account(&account.account_id).await.unwrap().unwrap();
    assert_eq!(
        row.settings, new,
        "the sealed settings open to the new ones"
    );
    assert_eq!(row.settings_revision, 1);
    // The stored settings are compared opened: equal ones are kept.
    assert_eq!(
        store
            .replace_settings(&guard, &account, 0, new.clone())
            .await
            .unwrap(),
        ReplaceOutcome::AlreadyStored(created_at)
    );

    let mut conn = db.pool.get().await.unwrap();
    let raw_settings: Value = accounts::table
        .select(accounts::settings)
        .first(&mut conn)
        .await
        .unwrap();
    assert!(raw_settings.get("ct").is_some(), "{raw_settings}");
    assert!(
        !raw_settings.to_string().contains("secret_setting"),
        "the replaced settings are stored sealed"
    );

    drop(conn);
    db.drop().await;
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn the_startup_guard_keeps_plaintext_and_encrypted_stores_apart() {
    let db = FreshDb::new("guard").await;
    assert!(
        !encryption::prepare(&db.pool, None)
            .await
            .unwrap()
            .is_enabled(),
        "no key on an empty store stays plaintext"
    );
    encryption::prepare(&db.pool, Some(provider(1, "k1")))
        .await
        .expect("the first encrypted start writes the marker");
    let no_key = encryption::prepare(&db.pool, None).await.err().unwrap();
    assert!(no_key.contains("no storage encryption key"), "{no_key}");
    let other_key = encryption::prepare(&db.pool, Some(provider(1, "k2")))
        .await
        .err()
        .unwrap();
    assert!(other_key.contains("'k1'"), "{other_key}");
    encryption::prepare(&db.pool, Some(provider(1, "k1")))
        .await
        .expect("a restart with the same key passes");
    db.drop().await;

    let db = FreshDb::new("plain").await;
    let guard = session(&db.pool, "token-b", "b").await;
    ProposalStore::new(db.pool.clone(), ProposalLimits::default())
        .register(
            &guard,
            &AccountTarget {
                account_id: format!("{FAMILY}:{NETWORK}:CPLAIN"),
                network: NETWORK.into(),
                address: "CPLAIN".into(),
            },
            json!({}),
        )
        .await
        .unwrap();
    let refused = encryption::prepare(&db.pool, Some(provider(1, "k1")))
        .await
        .err()
        .unwrap();
    assert!(
        refused.contains("already holds plaintext records"),
        "{refused}"
    );
    db.drop().await;
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn concurrent_first_starts_serialize_the_encryption_guard() {
    let db = FreshDb::new("concurrent_guard").await;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(4));
    let mut tasks = Vec::new();
    for i in 0..4usize {
        let pool = db.pool.clone();
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            let columns = encryption::prepare(&pool, Some(provider(1, "k1"))).await?;
            // The first task to pass prepare immediately writes an encrypted
            // account; later replicas waiting on the guard must still see the
            // marker rather than misclassifying the new row as plaintext.
            let guard = session(&pool, &format!("token-conc-{i}"), &format!("s{i}")).await;
            ProposalStore::new(pool, ProposalLimits::default())
                .with_encryption(columns)
                .register(
                    &guard,
                    &AccountTarget {
                        account_id: format!("{FAMILY}:{NETWORK}:CCONC{i}"),
                        network: NETWORK.into(),
                        address: format!("CCONC{i}"),
                    },
                    json!({"replica": i}),
                )
                .await
                .map_err(|e| format!("{e:?}"))?;
            Ok::<(), String>(())
        }));
    }
    for task in tasks {
        task.await.unwrap().expect("replica start must succeed");
    }
    db.drop().await;
}
