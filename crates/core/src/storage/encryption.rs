//! Optional application-layer encryption of sensitive columns.
//!
//! When a storage encryption key is configured, `accounts.settings` and the
//! proposal `facts`, `snapshot` and `payload` are sealed into
//! `guardian-storage-encryption` envelopes before they are written and opened
//! on read. Each envelope is bound to its row and column through AAD, so a
//! ciphertext copied to another row or column fails to open. Identity, routing
//! and expiry columns stay plaintext because queries filter on them.
//!
//! The store-level marker in `storage_metadata` records that the database is
//! encrypted. [`prepare`] runs the shared startup guard: it refuses to enable
//! encryption over existing plaintext rows, and refuses to start without a key
//! on an encrypted database.

use std::sync::Arc;

use async_trait::async_trait;
use coordinator_network_api::secret::SecretString;
use diesel::prelude::*;
use diesel_async::scoped_futures::ScopedFutureExt;
use diesel_async::{AsyncConnection, AsyncPgConnection, RunQueryDsl};
use guardian_storage_encryption::{
    Aes256GcmCipher, EncryptionMarker, KeySettings, KeySource, MarkerStore, StorageCipher,
    StorageKeyProvider, apply_startup_guard,
};
use serde_json::Value;

use super::PgPool;
use super::schema::{accounts, proposals, storage_metadata};

pub const ENV_KEY: &str = "GUARDIAN_STORAGE_ENCRYPTION_KEY";
pub const ENV_KEY_ID: &str = "GUARDIAN_STORAGE_ENCRYPTION_KEY_ID";
pub const ENV_KEY_FILE: &str = "GUARDIAN_STORAGE_ENCRYPTION_KEY_FILE";
pub const ENV_SECRET_ID: &str = "GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID";
pub const DEFAULT_KID: &str = "k1";
const MARKER_KEY: &str = "encryption";
pub(crate) const ENCRYPTION_GUARD_LOCK_NAME: &str = "coordinator.storage:encryption-guard";

/// A loaded set of storage encryption keys.
pub type KeyProvider = Arc<dyn StorageKeyProvider>;

/// Reads the key source from the environment, using Guardian's variable names,
/// and loads the keys. Exactly one source may be set:
///
/// - `GUARDIAN_STORAGE_ENCRYPTION_KEY`: a base64 32-byte key, its id from
///   `GUARDIAN_STORAGE_ENCRYPTION_KEY_ID` (default `k1`);
/// - `GUARDIAN_STORAGE_ENCRYPTION_KEY_FILE`: an owner-only JSON document
///   `{"active": kid, "keys": {kid: base64}}`, which supports rotation;
/// - `GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID`: the same document in AWS
///   Secrets Manager, read once at startup with the task's credentials.
///
/// None set means encryption is off. Two set, or a key id without a key, is an
/// error, as is a secret that cannot be read: the server never falls back to
/// running unencrypted.
pub async fn key_provider_from_env(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Option<KeyProvider>, String> {
    let settings = KeySettings {
        key: lookup(ENV_KEY).map(SecretString::new),
        key_id: lookup(ENV_KEY_ID),
        key_file: lookup(ENV_KEY_FILE),
        secret_id: lookup(ENV_SECRET_ID),
    };
    let Some(source) = KeySource::select(settings, DEFAULT_KID).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let provider = source.load().await.map_err(|e| e.to_string())?;
    Ok(Some(Arc::new(provider)))
}

/// Seals and opens sensitive column values; a no-op when encryption is off.
#[derive(Clone, Default)]
pub struct ColumnCipher {
    cipher: Option<Arc<Aes256GcmCipher>>,
}

impl ColumnCipher {
    pub fn plaintext() -> Self {
        Self::default()
    }

    pub fn new(provider: KeyProvider) -> Self {
        Self {
            cipher: Some(Arc::new(Aes256GcmCipher::new(provider))),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.cipher.is_some()
    }

    pub fn seal_json(&self, aad: &Aad<'_>, value: &Value) -> Result<Value, String> {
        match &self.cipher {
            None => Ok(value.clone()),
            Some(cipher) => cipher
                .encrypt(&aad.to_bytes(), value)
                .map_err(|error| error.to_string()),
        }
    }

    pub fn open_json(&self, aad: &Aad<'_>, stored: Value) -> Result<Value, String> {
        match &self.cipher {
            None => Ok(stored),
            Some(cipher) => cipher
                .decrypt(&aad.to_bytes(), &stored)
                .map_err(|error| error.to_string()),
        }
    }

    /// Text columns hold the envelope as JSON text.
    pub fn seal_text(&self, aad: &Aad<'_>, value: &str) -> Result<String, String> {
        match &self.cipher {
            None => Ok(value.to_owned()),
            Some(_) => Ok(self
                .seal_json(aad, &Value::String(value.to_owned()))?
                .to_string()),
        }
    }

    pub fn open_text(&self, aad: &Aad<'_>, stored: String) -> Result<String, String> {
        match &self.cipher {
            None => Ok(stored),
            Some(_) => {
                let envelope: Value = serde_json::from_str(&stored)
                    .map_err(|_| "stored payload is not an encryption envelope".to_owned())?;
                match self.open_json(aad, envelope)? {
                    Value::String(text) => Ok(text),
                    _ => Err("decryption failed".to_owned()),
                }
            }
        }
    }
}

/// The row and column an envelope is bound to. `proposal_id` is unique per
/// account among live rows; a later row reusing it replaces a deleted one.
pub enum Aad<'a> {
    AccountSettings {
        account_id: &'a str,
    },
    Proposal {
        account_id: &'a str,
        proposal_id: &'a str,
        column: ProposalColumn,
    },
}

#[derive(Clone, Copy)]
pub enum ProposalColumn {
    Facts,
    Snapshot,
    Payload,
}

impl Aad<'_> {
    fn to_bytes(&self) -> Vec<u8> {
        // Length-prefixed fields so no two identities share an encoding.
        let fields: Vec<&str> = match self {
            Aad::AccountSettings { account_id } => vec!["account.settings", account_id],
            Aad::Proposal {
                account_id,
                proposal_id,
                column,
            } => vec![
                match column {
                    ProposalColumn::Facts => "proposal.facts",
                    ProposalColumn::Snapshot => "proposal.snapshot",
                    ProposalColumn::Payload => "proposal.payload",
                },
                account_id,
                proposal_id,
            ],
        };
        let mut out = b"guardian-coordinator/v1".to_vec();
        for field in fields {
            out.extend_from_slice(&(field.len() as u32).to_be_bytes());
            out.extend_from_slice(field.as_bytes());
        }
        out
    }
}

struct PgMarkerStore<'a> {
    conn: tokio::sync::Mutex<&'a mut AsyncPgConnection>,
}

#[async_trait]
impl MarkerStore for PgMarkerStore<'_> {
    async fn read_encryption_marker(&self) -> Result<Option<EncryptionMarker>, String> {
        let mut conn = self.conn.lock().await;
        let value: Option<Value> = storage_metadata::table
            .filter(storage_metadata::key.eq(MARKER_KEY))
            .select(storage_metadata::value)
            .first(&mut **conn)
            .await
            .optional()
            .map_err(|error| format!("cannot read the storage encryption marker: {error}"))?;
        value
            .map(|value| {
                serde_json::from_value(value)
                    .map_err(|_| "the storage encryption marker is malformed".to_owned())
            })
            .transpose()
    }

    async fn write_encryption_marker(&self, marker: &EncryptionMarker) -> Result<(), String> {
        let mut conn = self.conn.lock().await;
        let value = serde_json::to_value(marker).map_err(|error| error.to_string())?;
        // A concurrent first start may have written it already; that marker wins
        // and the next start checks it.
        diesel::insert_into(storage_metadata::table)
            .values((
                storage_metadata::key.eq(MARKER_KEY),
                storage_metadata::value.eq(value),
            ))
            .on_conflict_do_nothing()
            .execute(&mut **conn)
            .await
            .map(|_| ())
            .map_err(|error| format!("cannot write the storage encryption marker: {error}"))
    }

    async fn has_payload_records(&self) -> Result<bool, String> {
        let mut conn = self.conn.lock().await;
        let accounts: bool = diesel::select(diesel::dsl::exists(
            accounts::table.select(accounts::account_id),
        ))
        .get_result(&mut **conn)
        .await
        .map_err(|error| error.to_string())?;
        let proposals: bool = diesel::select(diesel::dsl::exists(
            proposals::table.select(proposals::instance_id),
        ))
        .get_result(&mut **conn)
        .await
        .map_err(|error| error.to_string())?;
        Ok(accounts || proposals)
    }
}

struct GuardError(String);

impl From<diesel::result::Error> for GuardError {
    fn from(error: diesel::result::Error) -> Self {
        Self(format!("cannot prepare storage encryption: {error}"))
    }
}

/// Runs the startup guard and returns the column cipher to use. Call after
/// migrations and before serving.
pub async fn prepare(pool: &PgPool, provider: Option<KeyProvider>) -> Result<ColumnCipher, String> {
    let mut conn = pool
        .get()
        .await
        .map_err(|error| format!("cannot reach the database: {error}"))?;
    let key = crate::sweep::lock_key(ENCRYPTION_GUARD_LOCK_NAME);
    // Serialize the marker check, emptiness probe and marker write across
    // replicas starting together against a fresh database.
    conn.transaction::<_, GuardError, _>(|conn| {
        let provider = provider.as_deref();
        async move {
            diesel::sql_query("SELECT pg_advisory_xact_lock($1)")
                .bind::<diesel::sql_types::BigInt, _>(key)
                .execute(conn)
                .await?;
            let store = PgMarkerStore {
                conn: tokio::sync::Mutex::new(conn),
            };
            apply_startup_guard(&store, provider)
                .await
                .map_err(GuardError)?;
            Ok(())
        }
        .scope_boxed()
    })
    .await
    .map_err(|error| error.0)?;
    Ok(match provider {
        Some(provider) => ColumnCipher::new(provider),
        None => ColumnCipher::plaintext(),
    })
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use guardian_storage_encryption::InMemoryKeyProvider;
    use serde_json::json;

    use super::*;

    fn cipher() -> ColumnCipher {
        let provider = InMemoryKeyProvider::from_dev_key(&BASE64.encode([3u8; 32]), "k1").unwrap();
        ColumnCipher::new(Arc::new(provider))
    }

    fn payload_of(proposal_id: &str) -> Aad<'_> {
        Aad::Proposal {
            account_id: "acct",
            proposal_id,
            column: ProposalColumn::Payload,
        }
    }

    #[test]
    fn plaintext_mode_passes_values_through() {
        let plain = ColumnCipher::plaintext();
        let aad = payload_of("p1");
        assert_eq!(plain.seal_text(&aad, "AAAA").unwrap(), "AAAA");
        assert_eq!(
            plain.seal_json(&aad, &json!({"a": 1})).unwrap(),
            json!({"a": 1})
        );
    }

    #[test]
    fn text_and_json_round_trip_and_hide_the_plaintext() {
        let cipher = cipher();
        let aad = payload_of("p1");
        let sealed = cipher.seal_text(&aad, "AAAA-secret-xdr").unwrap();
        assert!(!sealed.contains("secret"));
        assert_eq!(cipher.open_text(&aad, sealed).unwrap(), "AAAA-secret-xdr");

        let settings = Aad::AccountSettings { account_id: "acct" };
        let sealed = cipher
            .seal_json(&settings, &json!({"signers": ["x"]}))
            .unwrap();
        assert!(sealed.get("ct").is_some() && sealed.get("signers").is_none());
        assert_eq!(
            cipher.open_json(&settings, sealed).unwrap(),
            json!({"signers": ["x"]})
        );
    }

    #[test]
    fn an_envelope_moved_to_another_row_or_column_does_not_open() {
        let cipher = cipher();
        let sealed = cipher.seal_text(&payload_of("p1"), "xdr").unwrap();
        assert!(cipher.open_text(&payload_of("p2"), sealed.clone()).is_err());
        let facts = Aad::Proposal {
            account_id: "acct",
            proposal_id: "p1",
            column: ProposalColumn::Facts,
        };
        let envelope: Value = serde_json::from_str(&sealed).unwrap();
        assert!(cipher.open_json(&facts, envelope).is_err());
    }

    #[test]
    fn aad_fields_cannot_be_shifted_between_each_other() {
        let a = Aad::Proposal {
            account_id: "a:b",
            proposal_id: "c",
            column: ProposalColumn::Payload,
        };
        let b = Aad::Proposal {
            account_id: "a",
            proposal_id: "b:c",
            column: ProposalColumn::Payload,
        };
        assert_ne!(a.to_bytes(), b.to_bytes());
    }

    #[test]
    fn plaintext_in_an_encrypted_store_is_refused() {
        let cipher = cipher();
        assert!(cipher.open_text(&payload_of("p1"), "AAAA".into()).is_err());
        assert!(
            cipher
                .open_json(&Aad::AccountSettings { account_id: "acct" }, json!({}))
                .is_err()
        );
    }

    #[tokio::test]
    async fn key_source_comes_from_the_environment() {
        let key = BASE64.encode([9u8; 32]);
        let env = |pairs: Vec<(&'static str, String)>| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.clone())
            }
        };
        assert!(key_provider_from_env(env(vec![])).await.unwrap().is_none());
        assert!(
            key_provider_from_env(env(vec![(ENV_KEY, " ".into())]))
                .await
                .unwrap()
                .is_none()
        );
        let provider = key_provider_from_env(env(vec![(ENV_KEY, key.clone())]))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(provider.active_key_id(), DEFAULT_KID);
        let provider = key_provider_from_env(env(vec![
            (ENV_KEY, key.clone()),
            (ENV_KEY_ID, "primary".into()),
        ]))
        .await
        .unwrap()
        .unwrap();
        assert_eq!(provider.active_key_id(), "primary");
        let both = key_provider_from_env(env(vec![
            (ENV_KEY, key),
            (ENV_KEY_FILE, "/keys.json".into()),
        ]))
        .await;
        assert!(both.is_err());
        let with_secret = key_provider_from_env(env(vec![
            (ENV_KEY, BASE64.encode([2u8; 32])),
            (ENV_SECRET_ID, "storage-key".into()),
        ]))
        .await;
        assert!(with_secret.is_err());
        let stray_id = key_provider_from_env(env(vec![
            (ENV_KEY_ID, "k2".into()),
            (ENV_KEY_FILE, "/keys.json".into()),
        ]))
        .await;
        assert!(stray_id.is_err());
        let short = key_provider_from_env(env(vec![(ENV_KEY, BASE64.encode([1u8; 16]))])).await;
        assert!(short.is_err());
    }
}
