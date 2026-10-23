use chrono::{DateTime, Utc};
use coordinator_network_api::CommonError;
use diesel::prelude::*;
use diesel::result::Error as DieselError;
use diesel_async::{AsyncPgConnection, RunQueryDsl};

use crate::storage::schema::{session_signers, sessions};

#[derive(Debug, Clone)]
pub struct SessionGuard {
    pub family: &'static str,
    pub network: String,
    pub token_hash: [u8; 32],
    pub signer_id: String,
}

pub enum GuardError {
    NotAuthorized,
    Storage(DieselError),
}

impl From<DieselError> for GuardError {
    fn from(error: DieselError) -> Self {
        GuardError::Storage(error)
    }
}

impl From<GuardError> for CommonError {
    fn from(error: GuardError) -> Self {
        match error {
            GuardError::NotAuthorized => CommonError::AuthenticationFailed,
            GuardError::Storage(error) => CommonError::StorageError {
                detail: error.to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LockedSession {
    expires_at: DateTime<Utc>,
}

impl LockedSession {
    pub fn still_live(&self) -> Result<(), GuardError> {
        if self.expires_at > Utc::now() {
            Ok(())
        } else {
            Err(GuardError::NotAuthorized)
        }
    }
}

pub async fn lock_session_share(
    conn: &mut AsyncPgConnection,
    guard: &SessionGuard,
) -> Result<LockedSession, GuardError> {
    let locked: Option<(i64, DateTime<Utc>, Option<DateTime<Utc>>)> = sessions::table
        .filter(sessions::token_hash.eq(guard.token_hash.to_vec()))
        .filter(sessions::family.eq(guard.family))
        .filter(sessions::network.eq(&guard.network))
        .select((
            sessions::session_id,
            sessions::expires_at,
            sessions::revoked_at,
        ))
        .for_share()
        .first(conn)
        .await
        .optional()?;
    let Some((session_id, expires_at, revoked_at)) = locked else {
        return Err(GuardError::NotAuthorized);
    };
    if revoked_at.is_some() || expires_at <= Utc::now() {
        return Err(GuardError::NotAuthorized);
    }
    let held: i64 = session_signers::table
        .filter(session_signers::session_id.eq(session_id))
        .filter(session_signers::signer_id.eq(&guard.signer_id))
        .count()
        .get_result(conn)
        .await?;
    if held == 1 {
        Ok(LockedSession { expires_at })
    } else {
        Err(GuardError::NotAuthorized)
    }
}
