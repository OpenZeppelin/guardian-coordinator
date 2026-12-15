use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use coordinator_core::auth::guard::SessionGuard;
use coordinator_core::auth::store::{
    AuthStore, ClientCooldown, IssueLimits, IssueRefused, LoginCommit, NoCooldown,
};
use coordinator_core::proposals::store::{
    CreateOutcome, ProposalLimits, ProposalStore, ReplaceOutcome, lifetime_ended,
};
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
                observation_page: None,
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
        observation_key: None,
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
            None,
            None,
        )
        .await
        .unwrap()
        .0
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
            None,
            None,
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
        .create(
            &f.guard("a"),
            &f.account,
            "ed25519",
            admission(&id, "a"),
            None,
            None,
        )
        .await
        .unwrap()
        .0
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
    // A cap of 4 gives each proposer a share of 2: three proposers could
    // hold 6, so the cap binds as well as each share.
    let f = Fixture::new(&["a", "b", "c"]).await;
    let store = f.store(Some(4));
    let attempts: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .flat_map(|proposer| std::iter::repeat_n(proposer, 4))
        .map(|proposer| {
            let store = store.clone();
            let guard = f.guard(proposer);
            let account = f.account.clone();
            tokio::spawn(async move {
                store
                    .create(
                        &guard,
                        &account,
                        "ed25519",
                        admission(&unique("p"), proposer),
                        None,
                        None,
                    )
                    .await
            })
        })
        .collect();
    let mut created_ids = Vec::new();
    let mut proposers = Vec::new();
    let mut refused = 0;
    for attempt in attempts {
        match attempt.await.unwrap() {
            Ok((CreateOutcome::Created(p), _)) => {
                proposers.push(p.proposer.clone());
                created_ids.push(p.proposal_id);
            }
            Err(CommonError::PendingProposalsLimit) => refused += 1,
            other => panic!("unexpected create outcome: {:?}", other.err()),
        }
    }
    assert_eq!((created_ids.len(), refused), (4, 8));
    for proposer in ["a", "b", "c"] {
        let held = proposers.iter().filter(|p| *p == proposer).count();
        assert!(held <= 2, "{proposer} holds {held}, more than its share");
    }

    let again = store
        .create(
            &f.guard(&proposers[0]),
            &f.account,
            "ed25519",
            admission(&created_ids[0], &proposers[0]),
            None,
            None,
        )
        .await
        .unwrap()
        .0;
    assert!(
        matches!(again, CreateOutcome::Existing(_)),
        "returning an existing proposal does not need a free slot"
    );
}

/// A create by `proposer` judged at ledger `latest`, of a row of network
/// identity `identity` expiring at ledger `expiry`, and what it did.
async fn create_as(
    store: &ProposalStore,
    f: &Fixture,
    id: &str,
    proposer: &str,
    expiry: u32,
    latest: i64,
    identity: &str,
) -> Result<&'static str, CommonError> {
    let admission = Admission {
        expiry: Expiry::Ledger(expiry),
        observed_ledger: Some(latest),
        network_identity: identity.into(),
        ..admission(id, proposer)
    };
    store
        .create(
            &f.guard(proposer),
            &f.account,
            "ed25519",
            admission,
            None,
            None,
        )
        .await
        .map(|(outcome, _)| match outcome {
            CreateOutcome::Created(_) => "created",
            CreateOutcome::Replaced(_) => "replaced",
            CreateOutcome::Existing(_) => "existing",
        })
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_proposer_stops_at_its_share_while_another_can_still_create() {
    let f = Fixture::new(&["a", "b", "c"]).await;
    // A share of 2 of a cap of 4.
    let store = f.store(Some(4));
    let (a1, a2) = (unique("p"), unique("p"));
    for id in [&a1, &a2] {
        let created = create_as(&store, &f, id, "a", 1_000, 10, "test").await;
        assert_eq!(created, Ok("created"));
    }
    let over = create_as(&store, &f, &unique("p"), "a", 1_000, 10, "test").await;
    assert_eq!(over.err(), Some(CommonError::PendingProposalsLimit));
    let again = create_as(&store, &f, &a1, "a", 1_000, 10, "test").await;
    assert_eq!(
        again,
        Ok("existing"),
        "an existing proposal is returned at the share"
    );

    let b1 = create_as(&store, &f, &unique("p"), "b", 1_000, 10, "test").await;
    assert_eq!(b1, Ok("created"));
    let b2 = create_as(&store, &f, &unique("p"), "b", 1_000, 10, "test").await;
    assert_eq!(b2, Ok("created"));
    // Two proposers at their shares fill the account.
    let c1 = create_as(&store, &f, &unique("p"), "c", 1_000, 10, "test").await;
    assert_eq!(c1.err(), Some(CommonError::PendingProposalsLimit));
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn expired_proposals_do_not_count_against_the_share() {
    let f = Fixture::new(&["a"]).await;
    let setup = f.store(None);
    let store = f.store(Some(4));
    // Two of a's rows expire at ledger 20, one of them of another network
    // identity, which a create never deletes.
    create_as(&setup, &f, &unique("p"), "a", 20, 1, "test")
        .await
        .unwrap();
    create_as(&setup, &f, &unique("p"), "a", 20, 1, "old")
        .await
        .unwrap();
    // At ledger 19 both still count, and the share is used up.
    let full = create_as(&store, &f, &unique("p"), "a", 1_000, 19, "test").await;
    assert_eq!(full.err(), Some(CommonError::PendingProposalsLimit));
    // At ledger 20 neither counts: the share is free again.
    for _ in 0..2 {
        let created = create_as(&store, &f, &unique("p"), "a", 1_000, 20, "test").await;
        assert_eq!(created, Ok("created"));
    }
    let over = create_as(&store, &f, &unique("p"), "a", 1_000, 20, "test").await;
    assert_eq!(over.err(), Some(CommonError::PendingProposalsLimit));
}

/// Stellar's `NETWORK_RESET_MARGIN_LEDGERS`, its `RESET_MARGIN_LEDGERS`.
const RESET_MARGIN: Option<i64> = Some(720);

/// A create by `proposer` of a proposal created at ledger `created` and
/// expiring at ledger 5_000, judged at ledger `latest` with the reset margin
/// `margin`, and what it did.
async fn create_seen_at(
    store: &ProposalStore,
    f: &Fixture,
    proposer: &str,
    created: Option<i64>,
    latest: Option<i64>,
    margin: Option<i64>,
) -> Result<&'static str, CommonError> {
    let admission = Admission {
        expiry: Expiry::Ledger(5_000),
        created_at_ledger: created,
        observed_ledger: latest,
        ..admission(&unique("p"), proposer)
    };
    store
        .create(
            &f.guard(proposer),
            &f.account,
            "ed25519",
            admission,
            None,
            margin,
        )
        .await
        .map(|(outcome, _)| match outcome {
            CreateOutcome::Created(_) => "created",
            CreateOutcome::Replaced(_) => "replaced",
            CreateOutcome::Existing(_) => "existing",
        })
}

/// The account's proposal rows.
async fn proposal_rows(f: &Fixture) -> i64 {
    use coordinator_core::storage::schema::proposals;
    let mut conn = f.pool.get().await.unwrap();
    proposals::table
        .filter(proposals::account_id.eq(&f.account.account_id))
        .count()
        .get_result(&mut conn)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn proposals_created_past_the_reset_margin_do_not_count_against_the_cap() {
    let f = Fixture::new(&["a", "b", "c"]).await;
    let setup = f.store(None);
    let store = f.store(Some(4));
    // Four rows created at ledger 1_721 by a and b; the network then restarts
    // and its latest ledger is 1_000, so they are one ledger past the margin
    // and hidden.
    for proposer in ["a", "a", "b", "b"] {
        let stored = create_seen_at(&setup, &f, proposer, Some(1_721), Some(1_721), None).await;
        assert_eq!(stored, Ok("created"));
    }
    // Without a margin, or without an observed ledger, all four count.
    let no_margin = create_seen_at(&store, &f, "c", Some(1_000), Some(1_000), None).await;
    assert_eq!(no_margin.err(), Some(CommonError::PendingProposalsLimit));
    let unobserved = create_seen_at(&store, &f, "c", None, None, RESET_MARGIN).await;
    assert_eq!(unobserved.err(), Some(CommonError::PendingProposalsLimit));
    // Judged at ledger 1_000 with the margin, none counts.
    for _ in 0..2 {
        let created = create_seen_at(&store, &f, "c", Some(1_000), Some(1_000), RESET_MARGIN).await;
        assert_eq!(created, Ok("created"));
    }
    let a = create_seen_at(&store, &f, "a", Some(1_000), Some(1_000), RESET_MARGIN).await;
    assert_eq!(a, Ok("created"));
    let b = create_seen_at(&store, &f, "b", Some(1_000), Some(1_000), RESET_MARGIN).await;
    assert_eq!(b, Ok("created"));
    // The four new proposals fill the cap.
    let full = create_seen_at(&store, &f, "b", Some(1_000), Some(1_000), RESET_MARGIN).await;
    assert_eq!(full.err(), Some(CommonError::PendingProposalsLimit));
    assert_eq!(proposal_rows(&f).await, 8, "the hidden rows are kept");
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn proposals_created_past_the_reset_margin_do_not_count_against_the_share() {
    let f = Fixture::new(&["a"]).await;
    let setup = f.store(None);
    // A share of 2 of a cap of 4.
    let store = f.store(Some(4));
    for _ in 0..2 {
        let stored = create_seen_at(&setup, &f, "a", Some(1_721), Some(1_721), None).await;
        assert_eq!(stored, Ok("created"));
    }
    let no_margin = create_seen_at(&store, &f, "a", Some(1_000), Some(1_000), None).await;
    assert_eq!(no_margin.err(), Some(CommonError::PendingProposalsLimit));
    for _ in 0..2 {
        let created = create_seen_at(&store, &f, "a", Some(1_000), Some(1_000), RESET_MARGIN).await;
        assert_eq!(created, Ok("created"));
    }
    let over = create_seen_at(&store, &f, "a", Some(1_000), Some(1_000), RESET_MARGIN).await;
    assert_eq!(over.err(), Some(CommonError::PendingProposalsLimit));
    assert_eq!(proposal_rows(&f).await, 4, "the hidden rows are kept");
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn proposals_created_within_the_reset_margin_still_count_against_the_cap() {
    let f = Fixture::new(&["a", "b", "c"]).await;
    let setup = f.store(None);
    let store = f.store(Some(4));
    // Created at ledger 1_720: judged at ledger 1_000 they are exactly at
    // the margin, so still visible.
    for proposer in ["a", "a", "b", "b"] {
        let stored = create_seen_at(&setup, &f, proposer, Some(1_720), Some(1_720), None).await;
        assert_eq!(stored, Ok("created"));
    }
    let full = create_seen_at(&store, &f, "c", Some(1_000), Some(1_000), RESET_MARGIN).await;
    assert_eq!(full.err(), Some(CommonError::PendingProposalsLimit));
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn proposals_without_a_creation_ledger_still_count_against_the_cap() {
    let f = Fixture::new(&["a", "b", "c"]).await;
    let setup = f.store(None);
    let store = f.store(Some(4));
    for proposer in ["a", "a", "b", "b"] {
        let stored = create_seen_at(&setup, &f, proposer, None, Some(1_000), None).await;
        assert_eq!(stored, Ok("created"));
    }
    let full = create_seen_at(&store, &f, "c", Some(1_000), Some(1_000), RESET_MARGIN).await;
    assert_eq!(full.err(), Some(CommonError::PendingProposalsLimit));
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_cap_of_one_leaves_one_proposal_to_its_first_proposer() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(Some(1));
    let id = unique("p");
    let first = create_as(&store, &f, &id, "a", 1_000, 1, "test").await;
    assert_eq!(first, Ok("created"));
    for proposer in ["a", "b"] {
        let refused = create_as(&store, &f, &unique("p"), proposer, 1_000, 1, "test").await;
        assert_eq!(refused.err(), Some(CommonError::PendingProposalsLimit));
    }
    for proposer in ["a", "b"] {
        let again = create_as(&store, &f, &id, proposer, 1_000, 1, "test").await;
        assert_eq!(again, Ok("existing"), "{proposer}");
    }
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
        async move {
            store
                .create(&guard, &account, "ed25519", admission, None, None)
                .await
                .map(|(outcome, _)| outcome)
        }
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
    let CreateOutcome::Created(old) = create(&timed, "a", Expiry::UnixMs(future), None)
        .await
        .unwrap()
    else {
        panic!("fresh id already existed");
    };
    let (CreateOutcome::Created(other), _) = f
        .store(None)
        .create(
            &f.guard("a"),
            &f.account,
            "ed25519",
            Admission {
                expiry: Expiry::UnixMs(future),
                observed_ledger: None,
                ..admission(&unique("p"), "a")
            },
            None,
            None,
        )
        .await
        .unwrap()
    else {
        panic!("fresh id already existed");
    };
    // `old` expires while `other` holds the only slot.
    f.sql(&format!(
        "UPDATE proposals SET expires_at_ms = {past} WHERE instance_id = {}",
        old.instance_id
    ))
    .await;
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
        panic!("a proposal past its expiry time is replaced, a refused create kept it");
    };
    assert_ne!(new.instance_id, old.instance_id);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_create_whose_lifetime_ended_stores_nothing() {
    let f = Fixture::new(&["a"]).await;
    let store = f.store(Some(4));
    let stored = |id: String| {
        let store = store.clone();
        let account_id = f.account.account_id.clone();
        async move {
            ProposalStore::load(&store, &account_id, &id)
                .await
                .unwrap()
                .is_some()
        }
    };
    let now = Utc::now().timestamp_millis();

    let past = unique("p");
    let refused = create_with(
        &store,
        &f,
        &past,
        Expiry::UnixMs(now - 1),
        None,
        "test",
        json!({}),
    )
    .await;
    assert_eq!(refused.err(), Some(lifetime_ended()));
    assert!(!stored(past).await, "an expired admission is not inserted");
    let at_latest = unique("p");
    let refused = create_with(
        &store,
        &f,
        &at_latest,
        Expiry::Ledger(10),
        Some(10),
        "test",
        json!({}),
    )
    .await;
    assert_eq!(
        refused.err(),
        Some(lifetime_ended()),
        "expired at the observed ledger"
    );
    assert!(!stored(at_latest).await);

    // Short lifetimes that have not ended are stored.
    let soon = unique("p");
    let (outcome, _) = create_with(
        &store,
        &f,
        &soon,
        Expiry::UnixMs(now + 60_000),
        None,
        "test",
        json!({}),
    )
    .await
    .unwrap();
    assert!(matches!(outcome, CreateOutcome::Created(_)));
    let next_ledger = unique("p");
    let (outcome, _) = create_with(
        &store,
        &f,
        &next_ledger,
        Expiry::Ledger(10),
        Some(9),
        "test",
        json!({}),
    )
    .await
    .unwrap();
    assert!(matches!(outcome, CreateOutcome::Created(_)));
    // An existing proposal is returned whatever the new admission's expiry:
    // nothing is inserted.
    let (outcome, _) = create_with(
        &store,
        &f,
        &soon,
        Expiry::UnixMs(now - 1),
        None,
        "test",
        json!({}),
    )
    .await
    .unwrap();
    assert!(matches!(outcome, CreateOutcome::Existing(_)));
}

/// The account's proposal rows with `id`, and the signature rows on them.
async fn rows_of(f: &Fixture, id: &str) -> (i64, i64) {
    #[derive(QueryableByName)]
    struct Count {
        #[diesel(sql_type = diesel::sql_types::BigInt)]
        n: i64,
    }
    let mut conn = f.pool.get().await.unwrap();
    let instances = format!(
        "SELECT instance_id FROM proposals WHERE account_id = '{}' AND proposal_id = '{id}'",
        f.account.account_id
    );
    let mut rows = Vec::new();
    for table in ["proposals", "proposal_signatures"] {
        let found: Count = diesel::sql_query(format!(
            "SELECT count(*) AS n FROM {table} WHERE instance_id IN ({instances})"
        ))
        .get_result(&mut conn)
        .await
        .unwrap();
        rows.push(found.n);
    }
    (rows[0], rows[1])
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_lifetime_that_ends_while_the_create_waits_for_the_account_lock_stores_nothing() {
    let f = Fixture::new(&["a"]).await;
    let store = f.store(Some(4));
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
    // Half a second of lifetime left when the create starts; the lock is
    // released a second after it has ended.
    let id = unique("p");
    let waited = create_with(
        &store,
        &f,
        &id,
        Expiry::UnixMs(Utc::now().timestamp_millis() + 500),
        None,
        "test",
        json!({}),
    )
    .await;
    holder.await.unwrap();
    assert_eq!(
        waited.err(),
        Some(lifetime_ended()),
        "the lifetime ended while the create waited for the account lock"
    );
    assert_eq!(rows_of(&f, &id).await, (0, 0), "no proposal or signature");
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_create_judged_at_a_later_ledger_than_admitted_stores_nothing() {
    // Admitted at ledger 100 with expiration 101, at its share (cap 2) with
    // an older proposal that expires at 101 too.
    let f = Fixture::new(&["a"]).await;
    let store = f.store(Some(2));
    let older = unique("p");
    create_with(
        &store,
        &f,
        &older,
        Expiry::Ledger(101),
        Some(90),
        "test",
        json!({}),
    )
    .await
    .unwrap();
    let id = unique("p");
    let refused = create_with(
        &store,
        &f,
        &id,
        Expiry::Ledger(101),
        Some(100),
        "test",
        json!({}),
    )
    .await;
    assert_eq!(refused.err(), Some(CommonError::PendingProposalsLimit));
    // Attempted again with the ledger a cleanup observed: the older row has
    // expired by it, and so has this one.
    let refused = create_with(
        &store,
        &f,
        &id,
        Expiry::Ledger(101),
        Some(101),
        "test",
        json!({}),
    )
    .await;
    assert_eq!(refused.err(), Some(lifetime_ended()));
    assert_eq!(rows_of(&f, &id).await, (0, 0), "no proposal or signature");
    assert!(
        ProposalStore::load(&store, &f.account.account_id, &older)
            .await
            .unwrap()
            .is_some(),
        "the refusal rolled back the delete of the older row"
    );
}

/// A create with `expiry` judged at `latest`, of a row of network identity
/// `identity` and signer snapshot `snapshot`.
async fn create_with(
    store: &ProposalStore,
    f: &Fixture,
    id: &str,
    expiry: Expiry,
    latest: Option<i64>,
    identity: &str,
    snapshot: Value,
) -> Result<(CreateOutcome, u64), CommonError> {
    let admission = Admission {
        expiry,
        observed_ledger: latest,
        network_identity: identity.into(),
        snapshot,
        ..admission(id, "a")
    };
    store
        .create(&f.guard("a"), &f.account, "ed25519", admission, None, None)
        .await
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_create_deletes_the_accounts_expired_rows_before_counting() {
    let f = Fixture::new(&["a", "b"]).await;
    let setup = f.store(None);
    // Every row here is a's but those b holds for a while: a cap of 4 gives
    // a a share of 2.
    let store = f.store(Some(4));
    let at = |id: &str, expiry: u32, latest: i64| {
        let id = id.to_owned();
        let (store, f) = (&store, &f);
        async move {
            create_with(
                store,
                f,
                &id,
                Expiry::Ledger(expiry),
                Some(latest),
                "test",
                json!({}),
            )
            .await
        }
    };
    let exists = |id: String| {
        let store = store.clone();
        let account_id = f.account.account_id.clone();
        async move {
            ProposalStore::load(&store, &account_id, &id)
                .await
                .unwrap()
                .is_some()
        }
    };
    let (p1, p2, p3, p4, p5, old) = (
        unique("p"),
        unique("p"),
        unique("p"),
        unique("p"),
        unique("p"),
        unique("p"),
    );
    at(&p1, 10, 1).await.unwrap();
    at(&p2, 20, 1).await.unwrap();
    // A row of another network identity (a reset or reconfigured network)
    // is never deleted for expiry here, as the sweep leaves it too.
    create_with(
        &setup,
        &f,
        &old,
        Expiry::Ledger(5),
        Some(1),
        "old",
        json!({}),
    )
    .await
    .unwrap();

    let (outcome, deleted) = at(&p3, 100, 15).await.unwrap();
    assert!(matches!(outcome, CreateOutcome::Created(_)));
    assert_eq!(deleted, 1, "only p1 expired by ledger 15");
    assert!(!exists(p1.clone()).await);
    assert!(exists(p2.clone()).await);
    assert!(exists(old.clone()).await, "another identity's row stays");

    let (outcome, deleted) = at(&p3, 100, 25).await.unwrap();
    assert!(matches!(outcome, CreateOutcome::Existing(_)));
    assert_eq!(deleted, 1, "returning an existing proposal also deletes p2");
    assert!(!exists(p2.clone()).await);

    at(&p4, 200, 25).await.unwrap();
    // p5 expires at 30; a refused create at ledger 40 rolls its deletion back.
    create_with(
        &setup,
        &f,
        &p5,
        Expiry::Ledger(30),
        Some(25),
        "test",
        json!({}),
    )
    .await
    .unwrap();
    let full = at(&unique("p"), 300, 40).await;
    assert_eq!(full.err(), Some(CommonError::PendingProposalsLimit));
    assert!(exists(p5.clone()).await, "a refused create deletes nothing");
    // That refusal was a's share. One by the account cap rolls the delete
    // back too: with a cap of 6 (a share of 3), a's two rows and four of b's
    // fill the account while a is under its share.
    let mut theirs = Vec::new();
    for _ in 0..4 {
        theirs.push(created(&setup, &f, "b").await.1);
    }
    let wider = f.store(Some(6));
    let full = create_with(
        &wider,
        &f,
        &unique("p"),
        Expiry::Ledger(300),
        Some(40),
        "test",
        json!({}),
    )
    .await;
    assert_eq!(full.err(), Some(CommonError::PendingProposalsLimit));
    assert!(
        exists(p5.clone()).await,
        "a create refused by the cap deletes nothing"
    );
    store.delete_instances(&theirs).await.unwrap();

    // At ledger 150 both p3 and p5 have expired.
    let (outcome, deleted) = at(&p5, 300, 150).await.unwrap();
    let CreateOutcome::Replaced(_) = outcome else {
        panic!("a create of an expired proposal's id still reports a replacement");
    };
    assert_eq!(deleted, 2);
    assert!(!exists(p3.clone()).await);
    assert!(exists(old).await);

    let timed = Fixture::new(&["a"]).await;
    let store = timed.store(Some(1));
    let future = Utc::now().timestamp_millis() + 3_600_000;
    for _ in 0..3 {
        create_with(
            &timed.store(None),
            &timed,
            &unique("p"),
            Expiry::UnixMs(future),
            None,
            "test",
            json!({}),
        )
        .await
        .unwrap();
    }
    // All three expire at once (a create would delete each expired one).
    timed
        .sql(&format!(
            "UPDATE proposals SET expires_at_ms = 0 WHERE account_id = '{}'",
            timed.account.account_id
        ))
        .await;
    let (outcome, deleted) = create_with(
        &store,
        &timed,
        &unique("p"),
        Expiry::UnixMs(future),
        None,
        "test",
        json!({}),
    )
    .await
    .unwrap();
    assert!(matches!(outcome, CreateOutcome::Created(_)));
    assert_eq!(deleted, 3, "every row past its expiry time is deleted");
}

/// The limit EVM sets on distinct observation keys.
const MAX_KEYS: usize = 8;

/// A create expiring in an hour with observation key `[key; 24]` (none for
/// `None`), under a limit of `MAX_KEYS` distinct keys.
async fn create_keyed(
    store: &ProposalStore,
    f: &Fixture,
    id: &str,
    proposer: &str,
    key: Option<u8>,
) -> Result<&'static str, CommonError> {
    let admission = Admission {
        expiry: Expiry::UnixMs(Utc::now().timestamp_millis() + 3_600_000),
        observed_ledger: None,
        created_at_ledger: None,
        observation_key: key.map(|k| vec![k; 24]),
        ..admission(id, proposer)
    };
    store
        .create(
            &f.guard(proposer),
            &f.account,
            "ed25519",
            admission,
            Some(MAX_KEYS),
            None,
        )
        .await
        .map(|(outcome, _)| match outcome {
            CreateOutcome::Created(_) => "created",
            CreateOutcome::Replaced(_) => "replaced",
            CreateOutcome::Existing(_) => "existing",
        })
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_create_adding_a_key_past_the_limit_is_refused_but_a_held_key_is_not() {
    // With no account cap and with one: the key limit applies either way.
    for cap in [None, Some(100)] {
        let f = Fixture::new(&["a", "b", "c"]).await;
        let store = f.store(cap);
        let mut first = None;
        for key in 0..MAX_KEYS as u8 {
            let id = unique("p");
            let proposer = if key % 2 == 0 { "a" } else { "b" };
            let created = create_keyed(&store, &f, &id, proposer, Some(key)).await;
            assert_eq!(created, Ok("created"), "key {key}, cap {cap:?}");
            first.get_or_insert(id);
        }
        // c holds no key, so only the account's limit refuses it.
        let ninth = create_keyed(&store, &f, &unique("p"), "c", Some(MAX_KEYS as u8)).await;
        assert_eq!(
            ninth.err(),
            Some(CommonError::PendingProposalsLimit),
            "cap {cap:?}"
        );
        // Another operation in a lane its proposer already holds.
        let held = create_keyed(&store, &f, &unique("p"), "b", Some(3)).await;
        assert_eq!(held, Ok("created"), "cap {cap:?}");
        // An existing proposal is returned before the keys are counted.
        let again = create_keyed(&store, &f, first.as_ref().unwrap(), "a", Some(0xee)).await;
        assert_eq!(again, Ok("existing"), "cap {cap:?}");
        // A proposal without a key is not limited by keys.
        let keyless = create_keyed(&store, &f, &unique("p"), "a", None).await;
        assert_eq!(keyless, Ok("created"), "cap {cap:?}");
    }
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn expired_rows_and_rows_without_a_key_do_not_hold_a_key() {
    let f = Fixture::new(&["a", "b", "c"]).await;
    let store = f.store(None);
    // Rows from before the column existed, or from a replica on the
    // previous release, have no key: none of them counts.
    for _ in 0..MAX_KEYS + 2 {
        let legacy = create_keyed(&store, &f, &unique("p"), "a", None).await;
        assert_eq!(legacy, Ok("created"));
    }
    // Two proposers, each within its share, fill the account's keys.
    for key in 0..MAX_KEYS as u8 {
        let proposer = if key % 2 == 0 { "a" } else { "b" };
        let created = create_keyed(&store, &f, &unique("p"), proposer, Some(key)).await;
        assert_eq!(created, Ok("created"), "key {key}");
    }
    let full = create_keyed(&store, &f, &unique("p"), "c", Some(0x40)).await;
    assert_eq!(full.err(), Some(CommonError::PendingProposalsLimit));
    // Key 0's only proposal expires: the create deletes it and the key is
    // free for another.
    f.sql(&format!(
        "UPDATE proposals SET expires_at_ms = 0 WHERE account_id = '{}' \
         AND observation_key = decode(repeat('00', 24), 'hex')",
        f.account.account_id
    ))
    .await;
    let freed = create_keyed(&store, &f, &unique("p"), "c", Some(0x40)).await;
    assert_eq!(freed, Ok("created"));
    let over = create_keyed(&store, &f, &unique("p"), "c", Some(0x41)).await;
    assert_eq!(over.err(), Some(CommonError::PendingProposalsLimit));
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_proposer_opens_at_most_half_the_keys_while_another_still_can() {
    let share = (MAX_KEYS / 2) as u8;
    let f = Fixture::new(&["a", "b", "c"]).await;
    let store = f.store(None);
    for key in 0..share {
        let created = create_keyed(&store, &f, &unique("p"), "a", Some(key)).await;
        assert_eq!(created, Ok("created"), "key {key}");
    }
    let fifth = create_keyed(&store, &f, &unique("p"), "a", Some(share)).await;
    assert_eq!(
        fifth.err(),
        Some(CommonError::PendingProposalsLimit),
        "a proposer spanning half the keys cannot open another"
    );
    // a can still add to its own keys, and another proposer can open one.
    let own = create_keyed(&store, &f, &unique("p"), "a", Some(1)).await;
    assert_eq!(own, Ok("created"));
    let other = create_keyed(&store, &f, &unique("p"), "b", Some(share)).await;
    assert_eq!(other, Ok("created"), "another proposer opens a fifth key");
    // The account holds that key now, but it would be a's fifth.
    let joined = create_keyed(&store, &f, &unique("p"), "a", Some(share)).await;
    assert_eq!(
        joined.err(),
        Some(CommonError::PendingProposalsLimit),
        "a proposer at its share cannot join another's key"
    );
    for key in share + 1..MAX_KEYS as u8 {
        let created = create_keyed(&store, &f, &unique("p"), "b", Some(key)).await;
        assert_eq!(created, Ok("created"), "key {key}");
    }
    let ninth = create_keyed(&store, &f, &unique("p"), "c", Some(0x40)).await;
    assert_eq!(ninth.err(), Some(CommonError::PendingProposalsLimit));

    // Expired rows free the proposer's share.
    let f = Fixture::new(&["a"]).await;
    let store = f.store(None);
    for key in 0..share {
        let created = create_keyed(&store, &f, &unique("p"), "a", Some(key)).await;
        assert_eq!(created, Ok("created"), "key {key}");
    }
    let refused = create_keyed(&store, &f, &unique("p"), "a", Some(share)).await;
    assert_eq!(refused.err(), Some(CommonError::PendingProposalsLimit));
    f.sql(&format!(
        "UPDATE proposals SET expires_at_ms = 0 WHERE account_id = '{}' \
         AND observation_key = decode(repeat('00', 24), 'hex')",
        f.account.account_id
    ))
    .await;
    let freed = create_keyed(&store, &f, &unique("p"), "a", Some(share)).await;
    assert_eq!(freed, Ok("created"));
    let over = create_keyed(&store, &f, &unique("p"), "a", Some(share + 1)).await;
    assert_eq!(over.err(), Some(CommonError::PendingProposalsLimit));
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn no_proposer_holds_more_than_half_the_keys_when_another_leaves() {
    let share = (MAX_KEYS / 2) as u8;
    let f = Fixture::new(&["a", "b", "c"]).await;
    let store = f.store(None);
    // a opens keys 0 to 3 and b keys 4 to 7: the account holds every key.
    for key in 0..MAX_KEYS as u8 {
        let proposer = if key < share { "a" } else { "b" };
        let created = create_keyed(&store, &f, &unique("p"), proposer, Some(key)).await;
        assert_eq!(created, Ok("created"), "key {key}");
    }
    // a, at its share, cannot add a proposal in any of b's keys.
    for key in share..MAX_KEYS as u8 {
        let joined = create_keyed(&store, &f, &unique("p"), "a", Some(key)).await;
        assert_eq!(
            joined.err(),
            Some(CommonError::PendingProposalsLimit),
            "key {key}"
        );
    }
    // It can still add to one of its own keys, and c, under its share, can
    // join a key b opened.
    let own = create_keyed(&store, &f, &unique("p"), "a", Some(1)).await;
    assert_eq!(own, Ok("created"));
    let joined = create_keyed(&store, &f, &unique("p"), "c", Some(share)).await;
    assert_eq!(joined, Ok("created"), "c joins a key b opened");

    // b's proposals are gone (cancelled or expired): a still spans only its
    // own 4 keys and cannot take b's.
    f.sql(&format!(
        "UPDATE proposals SET expires_at_ms = 0 WHERE account_id = '{}' AND proposer = 'b'",
        f.account.account_id
    ))
    .await;
    for key in share..MAX_KEYS as u8 {
        let taken = create_keyed(&store, &f, &unique("p"), "a", Some(key)).await;
        assert_eq!(
            taken.err(),
            Some(CommonError::PendingProposalsLimit),
            "key {key} after b left"
        );
    }
    // c fills them up to its own share, and the account holds 8 keys again,
    // 4 of each proposer.
    for key in share + 1..MAX_KEYS as u8 {
        let created = create_keyed(&store, &f, &unique("p"), "c", Some(key)).await;
        assert_eq!(created, Ok("created"), "key {key}");
    }
    let ninth = create_keyed(&store, &f, &unique("p"), "b", Some(0x40)).await;
    assert_eq!(ninth.err(), Some(CommonError::PendingProposalsLimit));
    let shared = create_keyed(&store, &f, &unique("p"), "b", Some(0)).await;
    assert_eq!(shared, Ok("created"), "b, holding no key, joins one of a's");
}

fn shown_to(who: &'static str) -> impl Fn(&str, &Value) -> bool + Send + Sync {
    move |_, snapshot| snapshot["m"] == who
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_list_pages_only_the_rows_the_caller_can_see() {
    let f = Fixture::new(&["a"]).await;
    let store = f.store(None);
    let mut ids = Vec::new();
    for owner in ["me", "other", "other", "me", "other", "me", "other"] {
        let id = unique("p");
        create_with(
            &store,
            &f,
            &id,
            Expiry::Ledger(1_000),
            Some(1),
            "test",
            json!({ "m": owner }),
        )
        .await
        .unwrap();
        ids.push(id);
    }
    let listed = |page: &[coordinator_core::proposals::store::RawProposal]| {
        page.iter()
            .map(|p| p.proposal_id.clone())
            .collect::<Vec<_>>()
    };
    let account = &f.account.account_id;

    let (page, next) = store
        .list_visible(account, None, 2, shown_to("me"))
        .await
        .unwrap();
    assert_eq!(listed(&page), vec![ids[0].clone(), ids[3].clone()]);
    assert!(
        page.iter()
            .all(|p| p.payload == "{}" && p.facts == json!({}) && p.signatures.len() == 1)
    );
    let next = next.expect("a visible proposal follows the full page");
    assert_eq!(
        next.id, ids[3],
        "the cursor follows the last proposal returned"
    );
    let (page, next) = store
        .list_visible(account, Some(&next), 2, shown_to("me"))
        .await
        .unwrap();
    assert_eq!(listed(&page), vec![ids[5].clone()]);
    assert_eq!(next, None, "rows the caller cannot see add no page");

    let (page, next) = store
        .list_visible(account, None, 3, shown_to("me"))
        .await
        .unwrap();
    assert_eq!(page.len(), 3);
    assert_eq!(next, None);

    let (page, next) = store
        .list_visible(account, None, 1, shown_to("nobody"))
        .await
        .unwrap();
    assert!(page.is_empty());
    assert_eq!(next, None, "a non-member cannot count the account's rows");

    let (page, next) = store.list_for_observation(account, None, 5).await.unwrap();
    assert_eq!(listed(&page), ids[..5].to_vec());
    assert!(
        page.iter()
            .all(|p| p.payload.is_empty() && p.facts == json!({}) && p.signatures.is_empty())
    );
    assert_eq!(page[1].snapshot, json!({ "m": "other" }));
    let (rest, next) = store
        .list_for_observation(account, next.as_ref(), 5)
        .await
        .unwrap();
    assert_eq!(listed(&rest), ids[5..].to_vec());
    assert_eq!(next, None);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_list_stops_at_the_scan_bound_and_continues_after_it() {
    use coordinator_core::proposals::store::LIST_SCAN_BOUND;
    let f = Fixture::new(&["a"]).await;
    let store = f.store(None);
    f.sql(&format!(
        "INSERT INTO proposals (account_id, proposal_id, family, network, network_identity, \
         proposer, proposer_kind, facts, snapshot, payload, representation_version, \
         expires_at_ledger, created_at, created_at_ledger) \
         SELECT '{}', 'bulk-' || lpad(n::text, 6, '0'), '{FAMILY}', '{NETWORK}', 'test', 'b', \
         'ed25519', '{{}}'::jsonb, '{{\"m\": \"other\"}}'::jsonb, '{{}}', 1, 1000, \
         now() - interval '1 hour', 1 FROM generate_series(1, {}) AS n",
        f.account.account_id,
        LIST_SCAN_BOUND + 5
    ))
    .await;
    let mine = unique("p");
    create_with(
        &store,
        &f,
        &mine,
        Expiry::Ledger(1_000),
        Some(1),
        "test",
        json!({ "m": "me" }),
    )
    .await
    .unwrap();
    let account = &f.account.account_id;

    let (page, next) = store
        .list_visible(account, None, 10, shown_to("me"))
        .await
        .unwrap();
    assert!(
        page.is_empty(),
        "the bound was reached before any visible row"
    );
    let next = next.expect("the scan continues where it stopped");
    assert_eq!(next.id, format!("bulk-{LIST_SCAN_BOUND:06}"));
    let (page, next) = store
        .list_visible(account, Some(&next), 10, shown_to("me"))
        .await
        .unwrap();
    assert_eq!(
        page.iter()
            .map(|p| p.proposal_id.clone())
            .collect::<Vec<_>>(),
        vec![mine]
    );
    assert_eq!(next, None);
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

async fn registered_by(f: &Fixture) -> String {
    let mut conn = f.pool.get().await.unwrap();
    accounts::table
        .filter(accounts::account_id.eq(&f.account.account_id))
        .select(accounts::registered_by)
        .first(&mut conn)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn superseded_settings_are_replaced_with_the_new_registrant_and_the_proposals_kept() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    let (id, instance) = created(&store, &f, "a").await;
    let before = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(registered_by(&f).await, "a");

    let replaced = store
        .replace_settings(&f.guard("b"), &f.account, 0, json!({"validator": "v2"}))
        .await
        .unwrap();
    assert_eq!(
        replaced,
        ReplaceOutcome::Replaced(before.created_at),
        "the account keeps created_at"
    );
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(row.settings, json!({"validator": "v2"}));
    assert_eq!(
        registered_by(&f).await,
        "b",
        "the new registrant is recorded"
    );
    let kept = ProposalStore::load(&store, &f.account.account_id, &id)
        .await
        .unwrap()
        .expect("the account's proposal is kept");
    assert_eq!(kept.instance_id, instance);
    assert_eq!(kept.signatures.len(), 1);

    // The replaced settings are now the ones a registration must equal.
    let again = store
        .register(&f.guard("b"), &f.account, json!({"validator": "v2"}))
        .await
        .unwrap();
    assert_eq!(again, before.created_at);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn settings_are_replaced_only_at_the_revision_read_with_them() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    let refused = store
        .replace_settings(&f.guard("b"), &f.account, 1, json!({"validator": "v2"}))
        .await;
    assert_eq!(refused.unwrap_err(), CommonError::AccountSettingsConflict);
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(row.settings, json!({}), "settings were not overwritten");
    assert_eq!(row.settings_revision, 0);
    assert_eq!(registered_by(&f).await, "a");

    // Two replacements judged against the same stored settings: the second
    // finds them changed.
    let first = store
        .replace_settings(&f.guard("a"), &f.account, 0, json!({"validator": "v2"}))
        .await
        .unwrap();
    assert!(matches!(first, ReplaceOutcome::Replaced(_)), "{first:?}");
    let second = store
        .replace_settings(&f.guard("b"), &f.account, 0, json!({"validator": "v3"}))
        .await;
    assert_eq!(second.unwrap_err(), CommonError::AccountSettingsConflict);
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(row.settings, json!({"validator": "v2"}));
    assert_eq!(row.settings_revision, 1);
    assert_eq!(registered_by(&f).await, "a");
}

async fn revision(store: &ProposalStore, f: &Fixture) -> i64 {
    store
        .account(&f.account.account_id)
        .await
        .unwrap()
        .unwrap()
        .settings_revision
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn settings_replaced_and_restored_are_not_replaced_at_the_old_revision() {
    use coordinator_core::operator::store::{OperatorStore, PauseChange};
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    let a = json!({"validator": "A"});
    let c = json!({"validator": "C"});
    let account = AccountTarget {
        account_id: format!("{FAMILY}:{NETWORK}:{}", unique("C")),
        network: NETWORK.into(),
        address: unique("C"),
    };
    let f = Fixture { account, ..f };
    store
        .register(&f.guard("a"), &f.account, a.clone())
        .await
        .unwrap();
    assert_eq!(revision(&store, &f).await, 0, "registration starts at 0");
    // What a registration reads before its chain checks.
    let seen = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(
        (seen.settings.clone(), seen.settings_revision),
        (a.clone(), 0)
    );

    store
        .register(&f.guard("b"), &f.account, a.clone())
        .await
        .unwrap();
    assert_eq!(revision(&store, &f).await, 0, "equal settings keep it");
    let operator = OperatorStore::new(f.pool.clone());
    operator
        .set_pause(&f.account.account_id, PauseChange::Pause, Some("r"), "k")
        .await
        .unwrap();
    assert_eq!(revision(&store, &f).await, 0, "a pause keeps it");
    operator
        .set_pause(&f.account.account_id, PauseChange::Unpause, None, "k")
        .await
        .unwrap();
    assert_eq!(revision(&store, &f).await, 0, "an unpause keeps it");

    // A to C and back to A, by two replacements.
    let to_c = store
        .replace_settings(&f.guard("b"), &f.account, 0, c.clone())
        .await
        .unwrap();
    assert!(matches!(to_c, ReplaceOutcome::Replaced(_)), "{to_c:?}");
    assert_eq!(revision(&store, &f).await, 1);
    let to_a = store
        .replace_settings(&f.guard("a"), &f.account, 1, a.clone())
        .await
        .unwrap();
    assert!(matches!(to_a, ReplaceOutcome::Replaced(_)), "{to_a:?}");
    assert_eq!(revision(&store, &f).await, 2);
    let kept = store
        .replace_settings(&f.guard("b"), &f.account, 1, a.clone())
        .await
        .unwrap();
    assert!(matches!(kept, ReplaceOutcome::AlreadyStored(_)), "{kept:?}");
    assert_eq!(revision(&store, &f).await, 2, "AlreadyStored keeps it");

    // A replacement judged against what was read at the start: the stored
    // settings equal those again, but the revision moved on.
    let stale = store
        .replace_settings(
            &f.guard("b"),
            &f.account,
            seen.settings_revision,
            json!({"validator": "B"}),
        )
        .await;
    assert_eq!(stale.unwrap_err(), CommonError::AccountSettingsConflict);
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(row.settings, a);
    assert_eq!(row.settings_revision, 2);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_paused_account_keeps_its_settings() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    f.sql(&format!(
        "UPDATE accounts SET paused_at = now(), paused_reason = 'test' WHERE account_id = '{}'",
        f.account.account_id
    ))
    .await;
    let refused = store
        .replace_settings(&f.guard("b"), &f.account, 0, json!({"validator": "v2"}))
        .await;
    assert!(
        matches!(refused, Err(CommonError::AccountPaused { .. })),
        "{refused:?}"
    );
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(row.settings, json!({}), "settings were not overwritten");
    assert!(row.paused_at.is_some(), "the account stays paused");
    assert_eq!(registered_by(&f).await, "a");
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_replacement_that_finds_its_settings_stored_records_the_registrant() {
    let f = Fixture::new(&["a", "b", "c"]).await;
    let store = f.store(None);
    let before = store.account(&f.account.account_id).await.unwrap().unwrap();
    // Two replacements of the same settings with the same, judged ones: the
    // second finds what it asked for already stored.
    let first = store
        .replace_settings(&f.guard("b"), &f.account, 0, json!({"validator": "v2"}))
        .await
        .unwrap();
    assert_eq!(first, ReplaceOutcome::Replaced(before.created_at));
    let second = store
        .replace_settings(&f.guard("c"), &f.account, 0, json!({"validator": "v2"}))
        .await
        .unwrap();
    assert_eq!(second, ReplaceOutcome::AlreadyStored(before.created_at));
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(row.settings, json!({"validator": "v2"}));
    assert_eq!(registered_by(&f).await, "c", "the registrant is recorded");

    // Also on a paused account, as a registration with equal settings.
    f.sql(&format!(
        "UPDATE accounts SET paused_at = now(), paused_reason = 'test' WHERE account_id = '{}'",
        f.account.account_id
    ))
    .await;
    let paused = store
        .replace_settings(&f.guard("a"), &f.account, 0, json!({"validator": "v2"}))
        .await
        .unwrap();
    assert_eq!(paused, ReplaceOutcome::AlreadyStored(before.created_at));
    assert_eq!(registered_by(&f).await, "a");
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(row.settings, json!({"validator": "v2"}));
    assert!(row.paused_at.is_some(), "the account stays paused");
}

/// Holds the account row `FOR UPDATE` until the returned sender is used, so
/// that writes started meanwhile all wait for the same lock and run against
/// each other once it is released. Answers when the lock is held.
async fn hold_account_row(
    f: &Fixture,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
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
                let _ = release_rx.await;
                Ok(())
            }
            .scope_boxed()
        })
        .await
        .unwrap();
    });
    locked_rx.await.unwrap();
    (release_tx, holder)
}

/// Waits until `count` sessions of this database are waiting for a lock
/// (the store tests run one at a time).
async fn until_waiting_on_accounts(f: &Fixture, count: i64) {
    for _ in 0..500 {
        let mut conn = f.pool.get().await.unwrap();
        #[derive(QueryableByName)]
        struct Waiting {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            n: i64,
        }
        let waiting: Waiting = diesel::sql_query(
            "SELECT count(*) AS n FROM pg_stat_activity \
             WHERE wait_event_type = 'Lock' AND datname = current_database()",
        )
        .get_result(&mut conn)
        .await
        .unwrap();
        if waiting.n >= count {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the writes never waited for the account row");
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn concurrent_replacements_with_the_same_settings_both_succeed() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    let created_at = store
        .account(&f.account.account_id)
        .await
        .unwrap()
        .unwrap()
        .created_at;
    let (release, holder) = hold_account_row(&f).await;
    let replace = |signer: &'static str| {
        let (store, guard, account) = (store.clone(), f.guard(signer), f.account.clone());
        tokio::spawn(async move {
            store
                .replace_settings(&guard, &account, 0, json!({"validator": "v2"}))
                .await
        })
    };
    let (first, second) = (replace("a"), replace("b"));
    until_waiting_on_accounts(&f, 2).await;
    release.send(()).unwrap();
    holder.await.unwrap();
    let mut outcomes = vec![
        first.await.unwrap().unwrap(),
        second.await.unwrap().unwrap(),
    ];
    outcomes.sort_by_key(|o| matches!(o, ReplaceOutcome::AlreadyStored(_)));
    assert_eq!(
        outcomes,
        vec![
            ReplaceOutcome::Replaced(created_at),
            ReplaceOutcome::AlreadyStored(created_at)
        ]
    );
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(row.settings, json!({"validator": "v2"}));
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn concurrent_replacements_with_different_settings_leave_one_winner() {
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    let (release, holder) = hold_account_row(&f).await;
    let replace = |signer: &'static str, validator: &'static str| {
        let (store, guard, account) = (store.clone(), f.guard(signer), f.account.clone());
        tokio::spawn(async move {
            store
                .replace_settings(&guard, &account, 0, json!({"validator": validator}))
                .await
        })
    };
    let (v2, v3) = (replace("a", "v2"), replace("b", "v3"));
    until_waiting_on_accounts(&f, 2).await;
    release.send(()).unwrap();
    holder.await.unwrap();
    let (v2, v3) = (v2.await.unwrap(), v3.await.unwrap());
    let (winner, registrant) = match (&v2, &v3) {
        (Ok(ReplaceOutcome::Replaced(_)), Err(CommonError::AccountSettingsConflict)) => ("v2", "a"),
        (Err(CommonError::AccountSettingsConflict), Ok(ReplaceOutcome::Replaced(_))) => ("v3", "b"),
        other => panic!("not exactly one winner: {other:?}"),
    };
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert_eq!(row.settings, json!({"validator": winner}));
    assert_eq!(registered_by(&f).await, registrant);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_revoked_or_expired_session_cannot_replace_settings() {
    for column in [
        "revoked_at = now()",
        "issued_at = now() - interval '2 seconds', expires_at = now() - interval '1 second'",
    ] {
        let f = Fixture::new(&["a", "b"]).await;
        let store = f.store(None);
        f.sql(&format!(
            "UPDATE sessions SET {column} WHERE token_hash = decode('{}', 'hex')",
            hex::encode(session_digest(&f.token))
        ))
        .await;
        let refused = store
            .replace_settings(&f.guard("b"), &f.account, 0, json!({"validator": "v2"}))
            .await;
        assert_eq!(
            refused.unwrap_err(),
            CommonError::AuthenticationFailed,
            "{column}"
        );
        // As other writes answer for such a session.
        let create = store
            .create(
                &f.guard("b"),
                &f.account,
                "ed25519",
                admission(&unique("p"), "b"),
                None,
                None,
            )
            .await;
        assert_eq!(
            create.err(),
            Some(CommonError::AuthenticationFailed),
            "{column}"
        );
        let row = store.account(&f.account.account_id).await.unwrap().unwrap();
        assert_eq!(row.settings, json!({}), "{column}: settings unchanged");
        assert_eq!(
            registered_by(&f).await,
            "a",
            "{column}: registrant unchanged"
        );
    }
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_replacement_racing_a_pause_ends_in_one_consistent_state() {
    use coordinator_core::operator::store::{OperatorStore, PauseChange};
    let f = Fixture::new(&["a", "b"]).await;
    let store = f.store(None);
    let operator = OperatorStore::new(f.pool.clone());
    let (release, holder) = hold_account_row(&f).await;
    let replacing = {
        let (store, guard, account) = (store.clone(), f.guard("b"), f.account.clone());
        tokio::spawn(async move {
            store
                .replace_settings(&guard, &account, 0, json!({"validator": "v2"}))
                .await
        })
    };
    let pausing = {
        let (operator, account_id) = (operator.clone(), f.account.account_id.clone());
        tokio::spawn(async move {
            operator
                .set_pause(&account_id, PauseChange::Pause, Some("race"), "k")
                .await
        })
    };
    until_waiting_on_accounts(&f, 2).await;
    release.send(()).unwrap();
    holder.await.unwrap();
    let replaced = replacing.await.unwrap();
    assert!(pausing.await.unwrap().unwrap().changed);
    let row = store.account(&f.account.account_id).await.unwrap().unwrap();
    assert!(row.paused_at.is_some(), "the account is paused either way");
    match replaced {
        Ok(ReplaceOutcome::Replaced(_)) => {
            assert_eq!(row.settings, json!({"validator": "v2"}));
            assert_eq!(registered_by(&f).await, "b");
        }
        Err(CommonError::AccountPaused { .. }) => {
            assert_eq!(row.settings, json!({}));
            assert_eq!(registered_by(&f).await, "a");
        }
        other => panic!("neither the replacement nor the pause won: {other:?}"),
    }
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
                admission(&unique("p"), "a"),
                None,
                None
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
                        None,
                        None,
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
                        None,
                        &IssueLimits {
                            per_client: 64,
                            total: 100_000,
                        },
                        &NoCooldown,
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
        None,
        &IssueLimits {
            per_client: 64,
            total: 1_000_000,
        },
        &NoCooldown,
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
                    None,
                    &IssueLimits { ..limits },
                    &NoCooldown,
                )
                .await
            })
        })
        .collect();
    let mut issued = 0;
    for attempt in attempts {
        match attempt.await.unwrap() {
            Ok(()) => issued += 1,
            // Not `ClientCap`: the total cap is not the client's doing, so
            // the handler starts no cooldown for it.
            Err(IssueRefused::Other(CommonError::RateLimitExceeded { .. })) => {}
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
async fn the_per_client_challenge_cap_is_told_apart_with_its_retry_time() {
    let auth = AuthStore::new(pool().await);
    let client = unique("client");
    let limits = IssueLimits {
        per_client: 2,
        total: 1_000_000,
    };
    for (round, ttl) in [(1_050, 100), (1_051, 300)] {
        auth.issue_challenge(
            FAMILY,
            &challenge_for(&unique("own"), round, ttl),
            &client,
            json!({}),
            None,
            &limits,
            &NoCooldown,
        )
        .await
        .unwrap();
    }
    let refused = auth
        .issue_challenge(
            FAMILY,
            &challenge_for(&unique("own"), 1_052, 300),
            &client,
            json!({}),
            None,
            &limits,
            &NoCooldown,
        )
        .await;
    assert!(
        matches!(refused, Err(IssueRefused::ClientCap { retry_after_secs }) if (99..=100).contains(&retry_after_secs)),
        "the earliest open challenge decides the retry time: {refused:?}"
    );
    auth.issue_challenge(
        FAMILY,
        &challenge_for(&unique("own"), 1_053, 300),
        &unique("client"),
        json!({}),
        None,
        &limits,
        &NoCooldown,
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_sign_in_digest_is_found_until_its_challenge_is_consumed() {
    let auth_pool = pool().await;
    let auth = AuthStore::new(auth_pool.clone());
    let limits = IssueLimits {
        per_client: 64,
        total: 1_000_000,
    };
    let challenge = challenge_for(&unique("digest"), 1_100, 300);
    let digest = test_nonce(1_101);
    auth.issue_challenge(
        "evm",
        &challenge,
        &unique("client"),
        json!({}),
        Some(digest),
        &limits,
        &NoCooldown,
    )
    .await
    .unwrap();
    let without = challenge_for(&unique("digest"), 1_102, 300);
    auth.issue_challenge(
        "evm",
        &without,
        &unique("client"),
        json!({}),
        None,
        &limits,
        &NoCooldown,
    )
    .await
    .unwrap();
    assert!(
        auth.sign_in_digest_unconsumed("evm", &digest)
            .await
            .unwrap()
    );
    assert!(
        !auth
            .sign_in_digest_unconsumed(FAMILY, &digest)
            .await
            .unwrap(),
        "another family's challenge does not match"
    );
    assert!(
        !auth
            .sign_in_digest_unconsumed("evm", &test_nonce(1_103))
            .await
            .unwrap(),
        "an unrelated digest does not match"
    );
    let mut conn = auth_pool.get().await.unwrap();
    diesel::sql_query(format!(
        "UPDATE challenges SET issued_at = now() - interval '600 seconds', \
         expires_at = now() - interval '300 seconds' WHERE nonce = decode('{}', 'hex')",
        hex::encode(challenge.nonce)
    ))
    .execute(&mut conn)
    .await
    .unwrap();
    assert!(
        auth.sign_in_digest_unconsumed("evm", &digest)
            .await
            .unwrap(),
        "an expired challenge still matches: no replica's clock decides"
    );
    diesel::sql_query(format!(
        "UPDATE challenges SET issued_at = now(), expires_at = now() + interval '300 seconds' \
         WHERE nonce = decode('{}', 'hex')",
        hex::encode(challenge.nonce)
    ))
    .execute(&mut conn)
    .await
    .unwrap();
    drop(conn);

    auth.commit_login(LoginCommit {
        family: "evm",
        challenge: &challenge,
        signer_kind: "ecdsa",
        presented_token_hash: None,
        new_token_hash: session_digest(&unique("token")),
        session_ttl: chrono::Duration::hours(1),
        max_signers: 16,
    })
    .await
    .unwrap();
    assert!(
        !auth
            .sign_in_digest_unconsumed("evm", &digest)
            .await
            .unwrap(),
        "a consumed challenge does not match"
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

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_create_returning_an_existing_proposal_for_an_expired_session_deletes_nothing() {
    let f = Fixture::new(&["a"]).await;
    let store = f.store(None);
    let (expiring, existing) = (unique("p"), unique("p"));
    for (id, expiry) in [(&expiring, 10), (&existing, 1_000)] {
        create_with(
            &store,
            &f,
            id,
            Expiry::Ledger(expiry),
            Some(1),
            "test",
            json!({}),
        )
        .await
        .unwrap();
    }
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
    // Judged at ledger 15, `expiring` has expired: the create deletes it,
    // then finds `existing` and would return it.
    let waited = create_with(
        &store,
        &f,
        &existing,
        Expiry::Ledger(1_000),
        Some(15),
        "test",
        json!({}),
    )
    .await;
    holder.await.unwrap();
    assert_eq!(
        waited.err(),
        Some(CommonError::AuthenticationFailed),
        "the session expired while the create waited for the account lock"
    );
    assert!(
        ProposalStore::load(&store, &f.account.account_id, &expiring)
            .await
            .unwrap()
            .is_some(),
        "the refused create committed no delete"
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn challenge_issuers_waiting_on_the_lock_leave_the_pool_to_other_work() {
    let url = CredentialUrl::new(
        std::env::var("COORDINATOR_TEST_DATABASE_URL")
            .expect("COORDINATOR_TEST_DATABASE_URL must be set; run scripts/test-postgres.sh"),
    );
    run_migrations(&url).await.unwrap();
    // A pool of 2 gets one turn, so the issuers never hold the whole pool.
    for max_size in [4, 2] {
        let pool = build_pool(&url, max_size).unwrap();
        let auth = AuthStore::new(pool.clone());

        // Another process holds the issue lock, so every issuer has to wait.
        let mut holder = coordinator_core::storage::connect(&url).await.unwrap();
        diesel::sql_query(format!(
            "SELECT pg_advisory_lock({})",
            coordinator_core::auth::store::CHALLENGE_ISSUE_LOCK_KEY
        ))
        .execute(&mut holder)
        .await
        .unwrap();
        let issuers: Vec<_> = (0..8u32)
            .map(|i| {
                let auth = auth.clone();
                let challenge = challenge_for(&unique("queued"), 2_000 + i, 300);
                tokio::spawn(async move {
                    auth.issue_challenge(
                        FAMILY,
                        &challenge,
                        &unique("client"),
                        json!({}),
                        None,
                        &IssueLimits {
                            per_client: 64,
                            total: 1_000_000,
                        },
                        &NoCooldown,
                    )
                    .await
                })
            })
            .collect();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let status = pool.status();
        assert!(
            status.size - status.available
                <= coordinator_core::storage::locked_operations(max_size).challenges,
            "only the issuers whose turn it is hold a connection: {status:?}"
        );
        assert!(
            status.size - status.available <= max_size / 2,
            "issuers hold at most half the pool: {status:?}"
        );
        let other_work = tokio::time::timeout(std::time::Duration::from_secs(2), pool.get()).await;
        assert!(
            matches!(other_work, Ok(Ok(_))),
            "other work still gets a connection from a pool of {max_size}"
        );
        drop(other_work);

        diesel::sql_query(format!(
            "SELECT pg_advisory_unlock({})",
            coordinator_core::auth::store::CHALLENGE_ISSUE_LOCK_KEY
        ))
        .execute(&mut holder)
        .await
        .unwrap();
        for issuer in issuers {
            issuer.await.unwrap().unwrap();
        }
    }
}

fn test_url() -> CredentialUrl {
    CredentialUrl::new(
        std::env::var("COORDINATOR_TEST_DATABASE_URL")
            .expect("COORDINATOR_TEST_DATABASE_URL must be set; run scripts/test-postgres.sh"),
    )
}

/// Both challenge issue locks, held by another connection until released.
async fn hold_issue_locks(url: &CredentialUrl) -> diesel_async::AsyncPgConnection {
    let mut holder = coordinator_core::storage::connect(url).await.unwrap();
    for key in issue_lock_keys() {
        diesel::sql_query(format!("SELECT pg_advisory_lock({key})"))
            .execute(&mut holder)
            .await
            .unwrap();
    }
    holder
}

async fn release_issue_locks(holder: &mut diesel_async::AsyncPgConnection) {
    for key in issue_lock_keys() {
        diesel::sql_query(format!("SELECT pg_advisory_unlock({key})"))
            .execute(holder)
            .await
            .unwrap();
    }
}

fn issue_lock_keys() -> [i64; 2] {
    [
        coordinator_core::auth::store::CHALLENGE_ISSUE_LOCK_KEY,
        coordinator_core::sweep::lock_key(coordinator_core::operator::store::CHALLENGE_LOCK_NAME),
    ]
}

const OPEN_LIMITS: IssueLimits = IssueLimits {
    per_client: 64,
    total: 1_000_000,
};

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn both_issuance_gates_full_leave_a_connection_in_a_pool_of_four() {
    let url = test_url();
    run_migrations(&url).await.unwrap();
    let pool = build_pool(&url, 4).unwrap();
    let gates = coordinator_core::storage::IssuingGates::new(&pool);
    let auth = AuthStore::with_gates(pool.clone(), &gates);
    let operator =
        coordinator_core::operator::store::OperatorStore::with_gates(pool.clone(), &gates);

    let mut holder = hold_issue_locks(&url).await;
    let mut issuers = Vec::new();
    for i in 0..6u32 {
        let auth = auth.clone();
        let challenge = challenge_for(&unique("both"), 3_000 + i, 300);
        issuers.push(tokio::spawn(async move {
            auth.issue_challenge(
                FAMILY,
                &challenge,
                &unique("client"),
                json!({}),
                None,
                &OPEN_LIMITS,
                &NoCooldown,
            )
            .await
            .map_err(CommonError::from)
        }));
        let operator = operator.clone();
        let nonce = test_nonce(3_100 + i);
        issuers.push(tokio::spawn(async move {
            let now = Utc::now();
            operator
                .issue_challenge(
                    &operator_key(),
                    &unique("client"),
                    nonce,
                    now,
                    now + chrono::Duration::seconds(300),
                )
                .await
        }));
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        gates.challenges.available_permits(),
        0,
        "every challenge turn is taken"
    );
    assert_eq!(
        gates.operator.available_permits(),
        0,
        "every operator turn is taken"
    );
    let other_work = tokio::time::timeout(std::time::Duration::from_secs(2), pool.get()).await;
    assert!(
        matches!(other_work, Ok(Ok(_))),
        "other work still gets a connection while both gates wait on their locks: {:?}",
        pool.status()
    );
    drop(other_work);

    release_issue_locks(&mut holder).await;
    for issuer in issuers {
        issuer.await.unwrap().unwrap();
    }
}

#[derive(diesel::QueryableByName)]
struct Rows {
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    n: i64,
}

async fn rows_with_nonce(pool: &PgPool, table: &str, nonce: &[u8; 32]) -> i64 {
    let mut conn = pool.get().await.unwrap();
    diesel::sql_query(format!(
        "SELECT count(*) AS n FROM {table} WHERE nonce = $1"
    ))
    .bind::<diesel::sql_types::Bytea, _>(nonce.to_vec())
    .get_result::<Rows>(&mut conn)
    .await
    .unwrap()
    .n
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn an_issuance_whose_deadline_passes_while_it_waits_for_the_lock_inserts_nothing() {
    let url = test_url();
    let pool = pool().await;
    let auth = AuthStore::new(pool.clone());
    let operator = coordinator_core::operator::store::OperatorStore::new(pool.clone());

    let mut holder = hold_issue_locks(&url).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
    let challenge = challenge_for(&unique("deadline"), 4_000, 300);
    let family_nonce = challenge.nonce;
    let family = tokio::spawn(coordinator_network_api::pool::within_request(
        deadline,
        async move {
            auth.issue_challenge(
                FAMILY,
                &challenge,
                &unique("client"),
                json!({}),
                None,
                &OPEN_LIMITS,
                &NoCooldown,
            )
            .await
            .map_err(CommonError::from)
        },
    ));
    let operator_nonce = test_nonce(4_001);
    let operator = tokio::spawn(coordinator_network_api::pool::within_request(
        deadline,
        async move {
            let now = Utc::now();
            operator
                .issue_challenge(
                    &operator_key(),
                    &unique("client"),
                    operator_nonce,
                    now,
                    now + chrono::Duration::seconds(300),
                )
                .await
        },
    ));
    // Both hold a connection and wait on their lock past the deadline.
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    release_issue_locks(&mut holder).await;

    for (store, outcome) in [
        ("family", family.await.unwrap()),
        ("operator", operator.await.unwrap()),
    ] {
        match outcome {
            Err(CommonError::StorageError { detail }) => assert!(
                detail.contains(coordinator_core::storage::DEADLINE_PASSED_AT_LOCK),
                "{store}: {detail}"
            ),
            other => panic!("{store}: a challenge was issued after the deadline: {other:?}"),
        }
    }
    assert_eq!(rows_with_nonce(&pool, "challenges", &family_nonce).await, 0);
    assert_eq!(
        rows_with_nonce(&pool, "operator_challenges", &operator_nonce).await,
        0
    );
}

/// A cooldown that counts the refusals at the per-client cap that started it.
#[derive(Default)]
struct CountingCooldown {
    started: std::sync::atomic::AtomicUsize,
}

impl ClientCooldown for CountingCooldown {
    fn check(&self) -> Result<(), CommonError> {
        match std::sync::atomic::AtomicUsize::load(&self.started, Ordering::SeqCst) {
            0 => Ok(()),
            _ => Err(CommonError::RateLimitExceeded {
                retry_after_secs: 1,
            }),
        }
    }

    fn start(&self, _retry_after_secs: u32) {
        self.started.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn requests_queued_before_a_cap_refusal_are_refused_without_the_database() {
    let url = test_url();
    run_migrations(&url).await.unwrap();
    let pool = build_pool(&url, 4).unwrap();
    let gates = coordinator_core::storage::IssuingGates::new(&pool);
    let auth = AuthStore::with_gates(pool.clone(), &gates);
    let turns = coordinator_core::storage::locked_operations(4).challenges;
    let client = unique("client");
    let limits = IssueLimits {
        per_client: 1,
        total: 1_000_000,
    };
    auth.issue_challenge(
        FAMILY,
        &challenge_for(&unique("own"), 5_000, 300),
        &client,
        json!({}),
        None,
        &limits,
        &NoCooldown,
    )
    .await
    .unwrap();

    // The client is at its cap. Every request passes the cooldown before it
    // queues; those with a turn wait on the lock, the rest at the gate.
    let cooldown = std::sync::Arc::new(CountingCooldown::default());
    let mut holder = hold_issue_locks(&url).await;
    let requests: Vec<_> = (0..6u32)
        .map(|i| {
            let (auth, client, cooldown) = (auth.clone(), client.clone(), cooldown.clone());
            let challenge = challenge_for(&unique("own"), 5_001 + i, 300);
            tokio::spawn(async move {
                auth.issue_challenge(
                    FAMILY,
                    &challenge,
                    &client,
                    json!({}),
                    None,
                    &IssueLimits {
                        per_client: 1,
                        total: 1_000_000,
                    },
                    cooldown.as_ref(),
                )
                .await
            })
        })
        .collect();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        gates.challenges.available_permits(),
        0,
        "every turn is taken"
    );
    release_issue_locks(&mut holder).await;

    let (mut at_cap, mut cooling) = (0, 0);
    for request in requests {
        match request.await.unwrap() {
            Err(IssueRefused::ClientCap { .. }) => at_cap += 1,
            Err(IssueRefused::Other(CommonError::RateLimitExceeded { .. })) => cooling += 1,
            other => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(
        (at_cap, cooling),
        (turns, 6 - turns),
        "only the requests already holding a turn asked the database"
    );
    assert_eq!(
        std::sync::atomic::AtomicUsize::load(&cooldown.started, Ordering::SeqCst),
        turns
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_challenge_that_expires_while_an_issuer_waits_frees_its_slot() {
    let url = test_url();
    let pool = pool().await;
    let auth = AuthStore::new(pool.clone());
    let operator = coordinator_core::operator::store::OperatorStore::new(pool.clone());
    let client = unique("client");
    let limits = IssueLimits {
        per_client: 1,
        total: 1_000_000,
    };
    // The client is at its cap with a challenge that expires within 2
    // seconds; at the operator store, with as many such challenges.
    auth.issue_challenge(
        FAMILY,
        &challenge_for(&unique("own"), 6_000, 2),
        &client,
        json!({}),
        None,
        &limits,
        &NoCooldown,
    )
    .await
    .unwrap();
    let now = Utc::now();
    for _ in 0..coordinator_core::operator::store::CHALLENGES_PER_CLIENT {
        operator
            .issue_challenge(
                &operator_key(),
                &client,
                test_nonce(6_001),
                now,
                now + chrono::Duration::seconds(2),
            )
            .await
            .unwrap();
    }

    let mut holder = hold_issue_locks(&url).await;
    let family = tokio::spawn({
        let (auth, client) = (auth.clone(), client.clone());
        let challenge = challenge_for(&unique("own"), 6_002, 300);
        async move {
            auth.issue_challenge(
                FAMILY,
                &challenge,
                &client,
                json!({}),
                None,
                &IssueLimits {
                    per_client: 1,
                    total: 1_000_000,
                },
                &NoCooldown,
            )
            .await
            .map_err(CommonError::from)
        }
    });
    let operator = tokio::spawn({
        let client = client.clone();
        async move {
            let now = Utc::now();
            operator
                .issue_challenge(
                    &operator_key(),
                    &client,
                    test_nonce(6_003),
                    now,
                    now + chrono::Duration::seconds(300),
                )
                .await
        }
    });
    // Both wait on their lock until the earlier challenges have expired.
    tokio::time::sleep(std::time::Duration::from_millis(3_000)).await;
    release_issue_locks(&mut holder).await;
    family
        .await
        .unwrap()
        .expect("family: the expired challenge freed the slot");
    operator
        .await
        .unwrap()
        .expect("operator: the expired challenges freed the slots");
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_create_refuses_an_id_stored_under_another_network_identity() {
    use coordinator_core::storage::schema::{proposal_signatures, proposals};
    let f = Fixture::new(&["a"]).await;
    let store = f.store(None);
    let id = unique("p");
    let stored = |pool: PgPool, account: String, id: String| async move {
        let mut conn = pool.get().await.unwrap();
        proposals::table
            .inner_join(proposal_signatures::table)
            .filter(proposals::account_id.eq(account))
            .filter(proposals::proposal_id.eq(id))
            .select((
                proposals::instance_id,
                proposals::network_identity,
                proposals::payload,
                proposals::created_at,
                proposal_signatures::signer_id,
            ))
            .load::<(i64, String, String, chrono::DateTime<Utc>, String)>(&mut conn)
            .await
            .unwrap()
    };

    let first = store
        .create(
            &f.guard("a"),
            &f.account,
            "ed25519",
            admission(&id, "a"),
            None,
            None,
        )
        .await
        .unwrap()
        .0;
    assert!(matches!(first, CreateOutcome::Created(_)));
    let before = stored(f.pool.clone(), f.account.account_id.clone(), id.clone()).await;
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].1, "test");

    let mut elsewhere = admission(&id, "a");
    elsewhere.network_identity = "another".into();
    let refused = store
        .create(&f.guard("a"), &f.account, "ed25519", elsewhere, None, None)
        .await;
    assert_eq!(
        refused.err(),
        Some(CommonError::ProposalNetworkConflict),
        "a row of another network identity is neither returned nor replaced"
    );
    assert_eq!(
        stored(f.pool.clone(), f.account.account_id.clone(), id.clone()).await,
        before,
        "the row of the other identity is kept unchanged"
    );
}

/// A well-formed operator public key, distinct per call.
fn operator_key() -> String {
    format!(
        "{:032x}{:032x}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}
