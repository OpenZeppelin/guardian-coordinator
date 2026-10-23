use ed25519_dalek::SigningKey;

fn main() {
    let seed = std::env::args()
        .nth(1)
        .and_then(|s| u8::from_str_radix(&s, 16).ok())
        .expect("usage: test_key <seed byte in hex>");
    let key = SigningKey::from_bytes(&[seed; 32]);
    println!("{}", hex::encode(key.verifying_key().as_bytes()));
}
