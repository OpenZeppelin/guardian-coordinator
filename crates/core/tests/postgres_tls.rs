use coordinator_core::secret::CredentialUrl;
use coordinator_core::storage::{build_pool, connect, run_migrations};

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} must be set; run scripts/test-postgres-tls.sh"))
}

fn url(host: &str, query: &str) -> CredentialUrl {
    CredentialUrl::new(format!(
        "postgres://postgres:tls-test-pw@{host}:{}/postgres?{query}",
        env("COORDINATOR_TLS_PG_PORT")
    ))
}

async fn both_paths(url: &CredentialUrl) -> (Result<(), String>, Result<(), String>) {
    let migrations = run_migrations(url).await;
    let pool = match build_pool(url, 1) {
        Ok(pool) => pool.get().await.map(|_| ()).map_err(|e| e.to_string()),
        Err(e) => Err(e),
    };
    (migrations, pool)
}

fn assert_both_ok(case: &str, (migrations, pool): (Result<(), String>, Result<(), String>)) {
    assert!(migrations.is_ok(), "{case}: migrations {migrations:?}");
    assert!(pool.is_ok(), "{case}: pool {pool:?}");
}

fn assert_both_refused(case: &str, (migrations, pool): (Result<(), String>, Result<(), String>)) {
    assert!(migrations.is_err(), "{case}: migrations connected");
    assert!(pool.is_err(), "{case}: pool connected");
    for error in [migrations.unwrap_err(), pool.unwrap_err()] {
        assert!(
            !error.contains("tls-test-pw"),
            "{case}: password in error: {error}"
        );
    }
}

#[tokio::test]
#[ignore = "needs a TLS Postgres: scripts/test-postgres-tls.sh"]
async fn tls_every_mode_behaves_the_same_on_both_paths() {
    let ca = env("COORDINATOR_TLS_CA");
    let other = env("COORDINATOR_TLS_OTHER_CA");
    assert_both_ok(
        "disable",
        both_paths(&url("localhost", "sslmode=disable")).await,
    );
    assert_both_ok(
        "require",
        both_paths(&url("localhost", "sslmode=require")).await,
    );
    assert_both_ok(
        "verify-full",
        both_paths(&url(
            "localhost",
            &format!("sslmode=verify-full&sslrootcert={ca}"),
        ))
        .await,
    );
    assert_both_ok(
        "verify-ca on an IP the certificate does not name",
        both_paths(&url(
            "127.0.0.1",
            &format!("sslmode=verify-ca&sslrootcert={ca}"),
        ))
        .await,
    );
    assert_both_ok(
        "require with a root certificate is verify-ca",
        both_paths(&url(
            "127.0.0.1",
            &format!("sslmode=require&sslrootcert={ca}"),
        ))
        .await,
    );
    assert_both_refused(
        "verify-full on an IP the certificate does not name",
        both_paths(&url(
            "127.0.0.1",
            &format!("sslmode=verify-full&sslrootcert={ca}"),
        ))
        .await,
    );
    assert_both_refused(
        "verify-full with another CA",
        both_paths(&url(
            "localhost",
            &format!("sslmode=verify-full&sslrootcert={other}"),
        ))
        .await,
    );
    assert_both_refused(
        "verify-ca with another CA",
        both_paths(&url(
            "localhost",
            &format!("sslmode=verify-ca&sslrootcert={other}"),
        ))
        .await,
    );
    assert_both_refused(
        "prefer",
        both_paths(&url("localhost", "sslmode=prefer")).await,
    );
}

#[tokio::test]
#[ignore = "needs a TLS Postgres: scripts/test-postgres-tls.sh"]
async fn tls_dedicated_connections_use_the_same_verification() {
    let ca = env("COORDINATOR_TLS_CA");
    let other = env("COORDINATOR_TLS_OTHER_CA");
    assert!(
        connect(&url(
            "localhost",
            &format!("sslmode=verify-full&sslrootcert={ca}")
        ))
        .await
        .is_ok()
    );
    let refused = connect(&url(
        "localhost",
        &format!("sslmode=verify-full&sslrootcert={other}"),
    ))
    .await
    .err()
    .expect("another CA is refused");
    assert!(!refused.contains("tls-test-pw"), "{refused}");
}

#[tokio::test]
#[ignore = "needs a TLS Postgres: scripts/test-postgres-tls.sh"]
async fn tls_a_ca_path_with_a_space_and_a_plus_works_on_both_paths() {
    let ca = env("COORDINATOR_TLS_CA");
    let odd = std::path::Path::new(&ca)
        .parent()
        .unwrap()
        .join("ca copy+1.pem");
    std::fs::copy(&ca, &odd).unwrap();
    let written = odd.to_str().unwrap().replace(' ', "%20");
    assert_both_ok(
        "verify-full with a space and a plus in the CA path",
        both_paths(&url(
            "localhost",
            &format!("sslmode=verify-full&sslrootcert={written}"),
        ))
        .await,
    );
}
