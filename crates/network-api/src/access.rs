use crate::error::CommonError;
use crate::proposals::{Actor, Member};

pub fn acting_signer(session: Option<&[Actor]>, signer_id: &str) -> Result<Actor, CommonError> {
    session
        .into_iter()
        .flatten()
        .find(|signer| signer.signer_id == signer_id)
        .cloned()
        .ok_or(CommonError::AuthenticationFailed)
}

pub fn is_member(members: &[Member], signer: &Actor) -> bool {
    members
        .iter()
        .any(|m| m.signer_id == signer.signer_id && m.kind == signer.signer_kind)
}

pub fn authorized_as<'a>(members: &[Member], session: &'a [Actor]) -> Option<&'a Actor> {
    session.iter().find(|signer| is_member(members, signer))
}

pub fn require_session_member<'a>(
    members: &[Member],
    session: &'a [Actor],
) -> Result<&'a Actor, CommonError> {
    authorized_as(members, session).ok_or(CommonError::SignerNotAuthorized)
}

pub fn require_member(members: &[Member], actor: &Actor) -> Result<(), CommonError> {
    if is_member(members, actor) {
        Ok(())
    } else {
        Err(CommonError::SignerNotAuthorized)
    }
}

pub fn require_proposer(proposer: &str, actor: &Actor) -> Result<(), CommonError> {
    if proposer == actor.signer_id {
        Ok(())
    } else {
        Err(CommonError::AuthorizationFailed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor(id: &str, kind: &str) -> Actor {
        Actor {
            signer_id: id.into(),
            signer_kind: kind.into(),
        }
    }

    fn member(id: &str, kind: &str) -> Member {
        Member {
            signer_id: id.into(),
            kind: kind.into(),
        }
    }

    #[test]
    fn the_first_session_signer_that_is_a_member_authorizes() {
        let session = [actor("a", "ed25519"), actor("b", "webauthn")];
        let members = [member("b", "webauthn"), member("a", "ed25519")];
        assert_eq!(authorized_as(&members, &session), Some(&session[0]));
    }

    #[test]
    fn a_matching_id_with_another_kind_is_not_a_member() {
        let members = [member("a", "unsupported")];
        assert!(!is_member(&members, &actor("a", "ed25519")));
    }

    #[test]
    fn no_session_means_no_acting_signer() {
        assert_eq!(
            acting_signer(None, "a"),
            Err(CommonError::AuthenticationFailed)
        );
    }
}
