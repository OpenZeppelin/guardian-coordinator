use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub created_at_micros: i64,
    pub account_id: String,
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
        a: position.account_id.clone(),
        f: filters.to_owned(),
    };
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(&wire).expect("cursor serializes"))
}

pub fn decode(cursor: &str, filters: &str) -> Option<Position> {
    let bytes = URL_SAFE_NO_PAD.decode(cursor).ok()?;
    let wire: Wire = serde_json::from_slice(&bytes).ok()?;
    (wire.f == filters).then_some(Position {
        created_at_micros: wire.c,
        account_id: wire.a,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_round_trips_only_with_its_own_filters() {
        let position = Position {
            created_at_micros: 1_791_936_000_123_456,
            account_id: "stellar:stellar-testnet:CAAQ".into(),
        };
        let filters = filter_hash(&[Some("stellar"), None, Some("true")]);
        let cursor = encode(&position, &filters);
        assert_eq!(decode(&cursor, &filters), Some(position));
        assert_eq!(
            decode(&cursor, &filter_hash(&[Some("evm"), None, Some("true")])),
            None
        );
        assert_eq!(decode("not a cursor", &filters), None);
        assert_ne!(
            filter_hash(&[Some("ab"), Some("c")]),
            filter_hash(&[Some("a"), Some("bc")])
        );
        assert_ne!(
            filter_hash(&[None, Some("x")]),
            filter_hash(&[Some("x"), None])
        );
    }
}
