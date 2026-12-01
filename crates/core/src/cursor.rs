//! Opaque page cursors over `(created_at, id)`, bound to the filters (or the
//! account) they were issued for.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The last row of a page: its creation time and its id (an account id in
/// the operator list, a proposal id in a proposal list).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub created_at_micros: i64,
    pub id: String,
}

#[derive(Serialize, Deserialize)]
struct Wire {
    c: i64,
    a: String,
    f: String,
}

pub fn filter_hash(parts: &[Option<&str>]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        match part {
            Some(value) => {
                hasher.update([1]);
                hasher.update((value.len() as u64).to_be_bytes());
                hasher.update(value.as_bytes());
            }
            None => hasher.update([0]),
        }
    }
    hex::encode(&hasher.finalize()[..8])
}

pub fn encode(position: &Position, filters: &str) -> String {
    let wire = Wire {
        c: position.created_at_micros,
        a: position.id.clone(),
        f: filters.to_owned(),
    };
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(&wire).expect("cursor serializes"))
}

/// The longest id a plain cursor may carry (an account id, see
/// `operator::handlers::MAX_ACCOUNT_ID_CHARS`).
const MAX_CURSOR_ID_CHARS: usize = 128;

pub fn decode(cursor: &str, filters: &str) -> Option<Position> {
    let bytes = URL_SAFE_NO_PAD.decode(cursor).ok()?;
    let wire: Wire = serde_json::from_slice(&bytes).ok()?;
    // As for sealed cursors: a time Postgres cannot hold is refused here
    // (400 invalid_input) instead of failing the query (500).
    // An id Postgres cannot hold (a NUL) or no account id could be is
    // refused the same way.
    let id_ok = !wire.a.contains('\0') && wire.a.chars().count() <= MAX_CURSOR_ID_CHARS;
    (id_ok && wire.f == filters && (EARLIEST_MICROS..=LATEST_MICROS).contains(&wire.c)).then_some(
        Position {
            created_at_micros: wire.c,
            id: wire.a,
        },
    )
}

/// Seals proposal-list cursors: AES-256-GCM over the position, with the
/// account binding as associated data. A cursor is then opaque (it does not
/// reveal ids or times of rows the caller may not see), and a forged or
/// edited one, or one from another account, does not open. The key lives in
/// `storage_metadata`, so every task of a deployment shares it.
#[derive(Clone)]
pub struct CursorKey {
    cipher: std::sync::Arc<dyn guardian_storage_encryption::StorageCipher>,
}

impl std::fmt::Debug for CursorKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CursorKey(<redacted>)")
    }
}

const CURSOR_KEY: &str = "proposal_cursor_key";
/// Positions outside 2000 to 3000 are refused before they reach Postgres.
const EARLIEST_MICROS: i64 = 946_684_800_000_000;
const LATEST_MICROS: i64 = 32_503_680_000_000_000;

impl CursorKey {
    fn from_bytes(key: [u8; 32]) -> Self {
        use base64::engine::general_purpose::STANDARD;
        let provider = guardian_storage_encryption::InMemoryKeyProvider::from_dev_key(
            &STANDARD.encode(key),
            "cursor",
        )
        .expect("a 32-byte key");
        Self {
            cipher: std::sync::Arc::new(guardian_storage_encryption::Aes256GcmCipher::new(
                std::sync::Arc::new(provider),
            )),
        }
    }

    /// A key for this process only (tests, and stores without a database
    /// key): cursors do not survive a restart or cross tasks.
    pub fn ephemeral() -> Self {
        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).expect("system randomness");
        Self::from_bytes(key)
    }

    /// The deployment's key, created at the first start.
    pub async fn shared(pool: &crate::storage::PgPool) -> Result<Self, String> {
        use base64::engine::general_purpose::STANDARD;
        use diesel::prelude::*;
        use diesel_async::RunQueryDsl;

        use crate::storage::schema::storage_metadata;
        let mut conn = pool
            .get()
            .await
            .map_err(|e| format!("cannot read the cursor key: {e}"))?;
        let mut fresh = [0u8; 32];
        getrandom::getrandom(&mut fresh).map_err(|e| e.to_string())?;
        diesel::insert_into(storage_metadata::table)
            .values((
                storage_metadata::key.eq(CURSOR_KEY),
                storage_metadata::value.eq(serde_json::Value::String(STANDARD.encode(fresh))),
            ))
            .on_conflict_do_nothing()
            .execute(&mut conn)
            .await
            .map_err(|e| format!("cannot store the cursor key: {e}"))?;
        let stored: serde_json::Value = storage_metadata::table
            .filter(storage_metadata::key.eq(CURSOR_KEY))
            .select(storage_metadata::value)
            .first(&mut conn)
            .await
            .map_err(|e| format!("cannot read the cursor key: {e}"))?;
        let key: [u8; 32] = stored
            .as_str()
            .and_then(|raw| STANDARD.decode(raw).ok())
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or("the stored cursor key is malformed")?;
        Ok(Self::from_bytes(key))
    }

    pub fn seal(&self, position: &Position, binding: &str) -> String {
        let plain = serde_json::json!({ "c": position.created_at_micros, "a": position.id });
        let envelope = self
            .cipher
            .encrypt(binding.as_bytes(), &plain)
            .expect("sealing a cursor");
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&envelope).expect("cursor serializes"))
    }

    pub fn open(&self, cursor: &str, binding: &str) -> Option<Position> {
        let bytes = URL_SAFE_NO_PAD.decode(cursor).ok()?;
        let envelope: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let plain = self.cipher.decrypt(binding.as_bytes(), &envelope).ok()?;
        let created_at_micros = plain.get("c")?.as_i64()?;
        let id = plain.get("a")?.as_str()?.to_owned();
        (EARLIEST_MICROS..=LATEST_MICROS)
            .contains(&created_at_micros)
            .then_some(Position {
                created_at_micros,
                id,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_round_trips_only_with_its_own_filters() {
        let position = Position {
            created_at_micros: 1_791_936_000_123_456,
            id: "stellar:stellar-testnet:CAAQ".into(),
        };
        let filters = filter_hash(&[Some("stellar"), None, Some("true")]);
        let cursor = encode(&position, &filters);
        assert_eq!(decode(&cursor, &filters), Some(position));
        assert_eq!(
            decode(&cursor, &filter_hash(&[Some("evm"), None, Some("true")])),
            None
        );
        assert_eq!(decode("not a cursor", &filters), None);
        for id in ["a\0b".to_string(), "x".repeat(129)] {
            let crafted = encode(
                &Position {
                    created_at_micros: 1_791_936_000_123_456,
                    id,
                },
                &filters,
            );
            assert_eq!(decode(&crafted, &filters), None);
        }
        assert_ne!(
            filter_hash(&[Some("ab"), Some("c")]),
            filter_hash(&[Some("a"), Some("bc")])
        );
        assert_ne!(
            filter_hash(&[None, Some("x")]),
            filter_hash(&[Some("x"), None])
        );
    }

    #[test]
    fn sealed_cursors_are_opaque_bound_and_tamper_proof() {
        let key = CursorKey::ephemeral();
        let position = Position {
            created_at_micros: 1_763_000_000_000_000,
            id: "proposal-1".into(),
        };
        let sealed = key.seal(&position, "account-a");
        assert!(
            !String::from_utf8_lossy(&URL_SAFE_NO_PAD.decode(&sealed).unwrap())
                .contains("proposal-1")
        );
        assert_eq!(key.open(&sealed, "account-a"), Some(position.clone()));
        assert_eq!(key.open(&sealed, "account-b"), None, "another account");
        assert_eq!(
            CursorKey::ephemeral().open(&sealed, "account-a"),
            None,
            "another key"
        );
        let mut edited = sealed.into_bytes();
        let last = edited.len() - 5;
        edited[last] = if edited[last] == b'A' { b'B' } else { b'A' };
        assert_eq!(
            key.open(&String::from_utf8(edited).unwrap(), "account-a"),
            None
        );
        let far = Position {
            created_at_micros: i64::MIN / 2,
            id: "x".into(),
        };
        assert_eq!(
            key.open(&key.seal(&far, "a"), "a"),
            None,
            "time out of range"
        );
    }

    #[test]
    fn plain_cursors_with_a_time_postgres_cannot_hold_do_not_decode() {
        let at = |micros: i64| {
            encode(
                &Position {
                    created_at_micros: micros,
                    id: "a".into(),
                },
                "f",
            )
        };
        assert!(decode(&at(1_700_000_000_000_000), "f").is_some());
        assert!(decode(&at(i64::MAX), "f").is_none());
        assert!(decode(&at(-1), "f").is_none());
        assert!(decode(&at(1_700_000_000_000_000), "other filters").is_none());
    }
}
