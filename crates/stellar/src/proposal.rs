use sha2::{Digest, Sha256};

use crate::ids::{ContractAddress, NetworkName};

const PROPOSAL_ID_TAG: &[u8] = b"guardian.stellar.proposal.v1";

pub fn proposal_id_preimage(
    network: &NetworkName,
    account: &ContractAddress,
    auth_digest: &[u8; 32],
) -> Vec<u8> {
    let mut preimage = PROPOSAL_ID_TAG.to_vec();
    preimage.push(0);
    preimage.extend_from_slice(network.as_str().as_bytes());
    preimage.push(0);
    preimage.extend_from_slice(account.to_strkey().as_bytes());
    preimage.push(0);
    preimage.extend_from_slice(auth_digest);
    preimage
}

pub fn proposal_id(
    network: &NetworkName,
    account: &ContractAddress,
    auth_digest: &[u8; 32],
) -> [u8; 32] {
    Sha256::digest(proposal_id_preimage(network, account, auth_digest)).into()
}
