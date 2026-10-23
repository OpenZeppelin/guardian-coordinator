use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use stellar_xdr::{Limits, ReadXdr};

pub const XDR_DEPTH_LIMIT: u32 = 500;

pub fn decode_lower_hex(value: &str) -> Option<Vec<u8>> {
    let canonical = value.len().is_multiple_of(2)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !canonical {
        return None;
    }
    hex::decode(value).ok()
}

pub fn decode_lower_hex_32(value: &str) -> Option<[u8; 32]> {
    decode_lower_hex(value)?.try_into().ok()
}

pub fn decode_canonical_base64(value: &str) -> Option<Vec<u8>> {
    let bytes = STANDARD.decode(value).ok()?;
    (STANDARD.encode(&bytes) == value).then_some(bytes)
}

pub fn encode_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn decode_xdr<T: ReadXdr>(bytes: &[u8]) -> Result<T, stellar_xdr::Error> {
    T::from_xdr(
        bytes,
        Limits {
            depth: XDR_DEPTH_LIMIT,
            len: bytes.len(),
        },
    )
}
