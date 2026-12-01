use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

pub const DASHBOARD_READ: &str = "dashboard:read";
pub const ACCOUNTS_PAUSE: &str = "accounts:pause";
const KNOWN: [&str; 2] = [DASHBOARD_READ, ACCOUNTS_PAUSE];
const READ_ATTEMPTS: u32 = 3;
const READ_RETRY: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operator {
    pub public_key: String,
    pub label: Option<String>,
    pub permissions: BTreeSet<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Allowlist {
    operators: BTreeMap<String, Operator>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    operators: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    public_key: String,
    label: Option<String>,
    permissions: Vec<String>,
}

impl Allowlist {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: File = serde_json::from_str(text)
            .map_err(|e| format!("the operator allowlist is not valid: {e}"))?;
        let mut operators = BTreeMap::new();
        for entry in file.operators {
            let key = entry.public_key;
            let decoded = hex::decode(&key).ok().filter(|b| b.len() == 32);
            if decoded.is_none() || key.chars().any(|c| c.is_ascii_uppercase()) {
                return Err(format!(
                    "operator key {key} is not 64 lowercase hex characters"
                ));
            }
            // A weak (small-order) key can never pass verify_strict: refused
            // at load instead of failing every login later.
            if ed25519_dalek::VerifyingKey::from_bytes(&decoded.unwrap().try_into().unwrap())
                .map_or(true, |key| key.is_weak())
            {
                return Err(format!("operator key {key} is not an Ed25519 public key"));
            }
            let mut permissions = BTreeSet::new();
            for permission in entry.permissions {
                let known = KNOWN.iter().find(|k| **k == permission).ok_or_else(|| {
                    format!("operator key {key}: unknown permission {permission}")
                })?;
                permissions.insert(*known);
            }
            if operators
                .insert(
                    key.clone(),
                    Operator {
                        public_key: key.clone(),
                        label: entry.label,
                        permissions,
                    },
                )
                .is_some()
            {
                return Err(format!("operator key {key} is listed twice"));
            }
        }
        Ok(Self { operators })
    }

    pub fn get(&self, public_key: &str) -> Option<&Operator> {
        self.operators.get(public_key)
    }

    pub async fn load(path: &Path) -> Result<Self, String> {
        let mut last = String::new();
        for attempt in 0..READ_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(READ_RETRY).await;
            }
            let owned = path.to_path_buf();
            let read = tokio::task::spawn_blocking(move || std::fs::read_to_string(owned))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
            match read {
                Ok(text) => match Self::parse(&text) {
                    Ok(list) => return Ok(list),
                    Err(error) => last = error,
                },
                Err(error) => last = format!("the operator allowlist cannot be read: {error}"),
            }
        }
        Err(last)
    }

    /// `load`, reusing the last parse of the same file while its modification
    /// and change times, size, inode and device are unchanged. A replaced or edited file
    /// is read again on the next call, so revoking an operator by swapping the
    /// file still takes effect at once; an unchanged file costs one `stat`.
    pub async fn load_cached(path: &Path) -> Result<Self, String> {
        type Stamp = (std::time::SystemTime, i64, i64, u64, u64, u64);
        static CACHE: std::sync::Mutex<BTreeMap<PathBuf, (Stamp, Allowlist)>> =
            std::sync::Mutex::new(BTreeMap::new());
        async fn stamp_of(path: &Path) -> Option<Stamp> {
            use std::os::unix::fs::MetadataExt;
            let meta = tokio::fs::metadata(path).await.ok()?;
            Some((
                meta.modified().ok()?,
                meta.ctime(),
                meta.ctime_nsec(),
                meta.len(),
                meta.ino(),
                meta.dev(),
            ))
        }
        let stamp = stamp_of(path).await;
        if let Some(stamp) = stamp {
            let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((cached, list)) = cache.get(path)
                && *cached == stamp
            {
                return Ok(list.clone());
            }
        }
        let list = Self::load(path).await?;
        // Cached only when the file did not change while it was read, so a
        // newer file is never stored under an older stamp.
        if let Some(stamp) = stamp
            && stamp_of(path).await == Some(stamp)
        {
            CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(path.to_path_buf(), (stamp, list.clone()));
        }
        Ok(list)
    }
}

#[derive(Debug, Clone)]
pub struct AllowlistSource {
    pub path: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> String {
        hex::encode(
            ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
                .verifying_key()
                .as_bytes(),
        )
    }

    #[test]
    fn a_weak_key_is_refused_at_load() {
        // The identity point: a valid encoding of small order.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        let text = format!(
            r#"{{"operators": [{{"public_key": "{}", "permissions": []}}]}}"#,
            hex::encode(identity)
        );
        assert!(Allowlist::parse(&text).is_err());
    }

    #[test]
    fn parses_operators_with_known_permissions() {
        let text = format!(
            r#"{{"operators": [{{"public_key": "{}", "label": "alice", "permissions": ["dashboard:read", "accounts:pause"]}}, {{"public_key": "{}", "permissions": []}}]}}"#,
            key(1),
            key(2)
        );
        let list = Allowlist::parse(&text).unwrap();
        let alice = list.get(&key(1)).unwrap();
        assert_eq!(alice.label.as_deref(), Some("alice"));
        assert!(alice.permissions.contains(ACCOUNTS_PAUSE));
        assert!(list.get(&key(2)).unwrap().permissions.is_empty());
        assert!(list.get(&key(3)).is_none());
    }

    #[test]
    fn refuses_anything_unexpected() {
        let k = key(1);
        for bad in [
            format!(
                r#"{{"operators": [{{"public_key": "{k}", "permissions": ["policies:write"]}}]}}"#
            ),
            format!(
                r#"{{"operators": [{{"public_key": "{k}", "permissions": []}}, {{"public_key": "{k}", "permissions": []}}]}}"#
            ),
            format!(
                r#"{{"operators": [{{"public_key": "{}", "permissions": []}}]}}"#,
                k.to_uppercase()
            ),
            r#"{"operators": [{"public_key": "abcd", "permissions": []}]}"#.to_owned(),
            format!(r#"{{"operators": ["{k}"]}}"#),
            format!(r#"{{"operators": [{{"public_key": "{k}", "permissions": [], "extra": 1}}]}}"#),
            "not json".to_owned(),
        ] {
            assert!(Allowlist::parse(&bad).is_err(), "{bad}");
        }
    }
}
