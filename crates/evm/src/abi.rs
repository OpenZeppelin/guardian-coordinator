use crate::crypto::{keccak, word_address, word_u64};

fn selector(signature: &str) -> [u8; 4] {
    keccak(signature.as_bytes())[..4]
        .try_into()
        .expect("4 bytes")
}

pub fn get_signer_count(account: &[u8; 20]) -> Vec<u8> {
    let mut data = selector("getSignerCount(address)").to_vec();
    data.extend(word_address(account));
    data
}

pub fn get_signers(account: &[u8; 20], start: u64, end: u64) -> Vec<u8> {
    let mut data = selector("getSigners(address,uint64,uint64)").to_vec();
    data.extend(word_address(account));
    data.extend(word_u64(start));
    data.extend(word_u64(end));
    data
}

pub fn threshold(account: &[u8; 20]) -> Vec<u8> {
    let mut data = selector("threshold(address)").to_vec();
    data.extend(word_address(account));
    data
}

pub fn is_validator_installed(validator: &[u8; 20]) -> Vec<u8> {
    let mut data = selector("isModuleInstalled(uint256,address,bytes)").to_vec();
    data.extend(word_u64(1));
    data.extend(word_address(validator));
    data.extend(word_u64(0x60));
    data.extend(word_u64(0));
    data
}

pub fn get_nonce(sender: &[u8; 20], key: [u8; 32]) -> Vec<u8> {
    let mut data = selector("getNonce(address,uint192)").to_vec();
    data.extend(word_address(sender));
    data.extend(key);
    data
}

pub fn decode_bool(data: &[u8]) -> Option<bool> {
    let word = decode_word(data)?;
    if word[..31].iter().any(|b| *b != 0) || word[31] > 1 {
        return None;
    }
    Some(word[31] == 1)
}

pub fn decode_u64(data: &[u8]) -> Option<u64> {
    let word = decode_word(data)?;
    if word[..24].iter().any(|b| *b != 0) {
        return None;
    }
    Some(u64::from_be_bytes(word[24..].try_into().ok()?))
}

pub fn decode_word(data: &[u8]) -> Option<[u8; 32]> {
    (data.len() == 32).then(|| data.try_into().expect("32 bytes"))
}

fn word_as_usize(data: &[u8], at: usize) -> Option<usize> {
    let word = data.get(at..at.checked_add(32)?)?;
    if word[..24].iter().any(|b| *b != 0) {
        return None;
    }
    usize::try_from(u64::from_be_bytes(word[24..].try_into().ok()?)).ok()
}

pub fn decode_bytes_array(
    data: &[u8],
    max_elements: usize,
    max_element_bytes: usize,
) -> Option<Vec<Vec<u8>>> {
    let base = word_as_usize(data, 0)?;
    let count = word_as_usize(data, base)?;
    if count > max_elements {
        return None;
    }
    let heads = base.checked_add(32)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let head = heads.checked_add(i.checked_mul(32)?)?;
        let element = heads.checked_add(word_as_usize(data, head)?)?;
        let len = word_as_usize(data, element)?;
        if len > max_element_bytes {
            return None;
        }
        let start = element.checked_add(32)?;
        out.push(data.get(start..start.checked_add(len)?)?.to_vec());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(n: u64) -> [u8; 32] {
        let mut word = [0u8; 32];
        word[24..].copy_from_slice(&n.to_be_bytes());
        word
    }

    fn padded(bytes: &[u8]) -> Vec<u8> {
        let mut out = word(bytes.len() as u64).to_vec();
        out.extend_from_slice(bytes);
        out.resize(32 + bytes.len().div_ceil(32) * 32, 0);
        out
    }

    fn array(elements: &[&[u8]]) -> Vec<u8> {
        let mut data = word(32).to_vec();
        data.extend(word(elements.len() as u64));
        let mut tail = Vec::new();
        for element in elements {
            data.extend(word((32 * elements.len() + tail.len()) as u64));
            tail.extend(padded(element));
        }
        data.extend(tail);
        data
    }

    #[test]
    fn calls_start_with_the_selectors_of_the_deployed_contracts() {
        let account = [0x11; 20];
        let selector = |data: Vec<u8>| hex::encode(&data[..4]);
        assert_eq!(selector(is_validator_installed(&account)), "112d3a7d");
        assert_eq!(selector(get_signer_count(&account)), "f5be0b18");
        assert_eq!(selector(get_signers(&account, 0, 3)), "67994686");
        assert_eq!(selector(threshold(&account)), "c86ec2bf");
        assert_eq!(selector(get_nonce(&account, [0; 32])), "35567e1a");

        let signers = get_signers(&account, 2, 5);
        assert_eq!(signers.len(), 4 + 3 * 32);
        assert_eq!(signers[4..16], [0; 12]);
        assert_eq!(signers[16..36], account);
        assert_eq!(signers[4 + 63], 2);
        assert_eq!(signers[4 + 95], 5);

        let installed = is_validator_installed(&account);
        assert_eq!(installed[4 + 31], 1, "module type 1 is a validator");
        assert_eq!(installed[4 + 44..4 + 64], account);
        assert_eq!(installed[4 + 95], 0x60, "offset of the empty context");
        assert_eq!(installed[4 + 96..], [0; 32], "an empty bytes value");
    }

    #[test]
    fn a_well_formed_array_decodes() {
        let data = array(&[&[0x11; 20], &[0x22; 20]]);
        assert_eq!(
            decode_bytes_array(&data, 2, 20),
            Some(vec![vec![0x11; 20], vec![0x22; 20]])
        );
        assert_eq!(decode_bytes_array(&array(&[]), 2, 20), Some(Vec::new()));
    }

    #[test]
    fn more_elements_than_allowed_are_refused() {
        let data = array(&[&[0x11; 20], &[0x22; 20], &[0x33; 20]]);
        assert_eq!(decode_bytes_array(&data, 2, 20), None);
    }

    #[test]
    fn an_element_longer_than_allowed_is_refused() {
        let data = array(&[&[0x11; 21]]);
        assert_eq!(decode_bytes_array(&data, 1, 20), None);
    }

    #[test]
    fn heads_that_share_one_large_element_are_refused() {
        let count = 1024u64;
        let mut data = word(32).to_vec();
        data.extend(word(count));
        for _ in 0..count {
            data.extend(word(32 * count));
        }
        data.extend(padded(&[0xaa; 32 * 1024]));
        assert_eq!(decode_bytes_array(&data, 64, 20), None);
    }

    #[test]
    fn offsets_and_lengths_that_overflow_are_refused() {
        let huge = u64::MAX - 8;
        let mut base = word(huge).to_vec();
        base.extend(word(1));
        assert_eq!(decode_bytes_array(&base, 64, 20), None);

        let mut head = word(32).to_vec();
        head.extend(word(1));
        head.extend(word(huge));
        assert_eq!(decode_bytes_array(&head, 64, 20), None);

        let mut len = word(32).to_vec();
        len.extend(word(1));
        len.extend(word(32));
        len.extend(word(huge));
        assert_eq!(decode_bytes_array(&len, 64, usize::MAX), None);
    }

    #[test]
    fn truncated_data_is_refused() {
        let data = array(&[&[0x11; 20]]);
        for cut in [0, 31, 63, 95, data.len() - 13] {
            assert_eq!(decode_bytes_array(&data[..cut], 1, 20), None, "cut {cut}");
        }
    }
}
