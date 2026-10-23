use coordinator_network_api::Liveness;

use crate::error::StellarError;

pub const NETWORK_RESET_MARGIN_LEDGERS: i64 = 720;

pub fn liveness(
    latest_ledger: u32,
    signature_expiration_ledger: u32,
    created_at_ledger: Option<i64>,
    network_matches: bool,
    nonce_consumed: bool,
) -> Liveness {
    let behind_creation = created_at_ledger
        .is_some_and(|created| i64::from(latest_ledger) + NETWORK_RESET_MARGIN_LEDGERS < created);
    if !network_matches || behind_creation {
        Liveness::Absent
    } else if is_expired(latest_ledger, signature_expiration_ledger) {
        Liveness::Expired
    } else if nonce_consumed {
        Liveness::Consumed
    } else {
        Liveness::Active
    }
}

pub fn is_expired(latest_ledger: u32, signature_expiration_ledger: u32) -> bool {
    latest_ledger >= signature_expiration_ledger
}

pub fn check_create_window(
    latest_ledger: u32,
    signature_expiration_ledger: u32,
    max_proposal_lifetime_ledgers: u32,
) -> Result<(), StellarError> {
    if signature_expiration_ledger <= latest_ledger {
        return Err(StellarError::EntryExpired {
            signature_expiration_ledger,
            latest_ledger,
        });
    }
    if u64::from(signature_expiration_ledger)
        > u64::from(latest_ledger) + u64::from(max_proposal_lifetime_ledgers)
    {
        return Err(StellarError::ExpirationTooFar {
            signature_expiration_ledger,
            latest_ledger,
            max_proposal_lifetime_ledgers,
        });
    }
    Ok(())
}

pub fn check_rule_valid(
    context_rule_id: u32,
    valid_until: Option<u32>,
    latest_ledger: u32,
) -> Result<(), StellarError> {
    match valid_until {
        Some(valid_until) if valid_until <= latest_ledger => Err(StellarError::RuleExpired {
            context_rule_id,
            valid_until,
            latest_ledger,
        }),
        _ => Ok(()),
    }
}
