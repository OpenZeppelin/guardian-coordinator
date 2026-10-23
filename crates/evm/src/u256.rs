pub type U256 = [u8; 32];

pub fn parse_decimal(raw: &str) -> Option<U256> {
    let canonical = !raw.is_empty()
        && raw.bytes().all(|b| b.is_ascii_digit())
        && (raw == "0" || !raw.starts_with('0'));
    if !canonical {
        return None;
    }
    let mut value = [0u8; 32];
    for digit in raw.bytes().map(|b| b - b'0') {
        let mut carry = u16::from(digit);
        for byte in value.iter_mut().rev() {
            let next = u16::from(*byte) * 10 + carry;
            *byte = (next & 0xff) as u8;
            carry = next >> 8;
        }
        if carry != 0 {
            return None;
        }
    }
    Some(value)
}

pub fn to_decimal(value: &U256) -> String {
    let mut digits = Vec::new();
    let mut work = *value;
    while work.iter().any(|b| *b != 0) {
        let mut remainder = 0u16;
        for byte in work.iter_mut() {
            let current = (remainder << 8) | u16::from(*byte);
            *byte = (current / 10) as u8;
            remainder = current % 10;
        }
        digits.push(b'0' + remainder as u8);
    }
    if digits.is_empty() {
        return "0".into();
    }
    digits.reverse();
    String::from_utf8(digits).expect("ASCII digits")
}

pub fn nonce_key(nonce: &U256) -> U256 {
    let mut key = [0u8; 32];
    key[8..].copy_from_slice(&nonce[..24]);
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_round_trips_at_the_extremes() {
        let max = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
        assert_eq!(parse_decimal(max), Some([0xff; 32]));
        assert_eq!(to_decimal(&[0xff; 32]), max);
        assert_eq!(to_decimal(&parse_decimal("0").unwrap()), "0");
        assert_eq!(
            to_decimal(&parse_decimal("18446744073709551617").unwrap()),
            "18446744073709551617"
        );
    }

    #[test]
    fn refuses_overflow_and_non_canonical_input() {
        let overflow =
            "115792089237316195423570985008687907853269984665640564039457584007913129639936";
        assert_eq!(parse_decimal(overflow), None);
        for bad in ["", "01", "-1", "+1", "1e3", " 1", "0x10"] {
            assert_eq!(parse_decimal(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn nonce_key_is_the_high_192_bits() {
        let nonce = parse_decimal("18446744073709551617").unwrap();
        assert_eq!(to_decimal(&nonce_key(&nonce)), "1");
        assert_eq!(to_decimal(&nonce_key(&parse_decimal("5").unwrap())), "0");
    }
}
