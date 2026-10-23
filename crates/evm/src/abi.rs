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
    let word = data.get(at..at + 32)?;
    if word[..24].iter().any(|b| *b != 0) {
        return None;
    }
    usize::try_from(u64::from_be_bytes(word[24..].try_into().ok()?)).ok()
}

pub fn decode_bytes_array(data: &[u8]) -> Option<Vec<Vec<u8>>> {
    let base = word_as_usize(data, 0)?;
    let count = word_as_usize(data, base)?;
    let heads = base + 32;
    let mut out = Vec::with_capacity(count.min(64));
    for i in 0..count {
        let element = heads + word_as_usize(data, heads + 32 * i)?;
        let len = word_as_usize(data, element)?;
        out.push(data.get(element + 32..element + 32 + len)?.to_vec());
    }
    Some(out)
}
