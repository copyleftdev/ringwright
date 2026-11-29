//! Content digests over canonical JSON.

use crate::schema::{Failure, Res};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Canonical JSON: object keys sorted, no insignificant whitespace.
pub fn canonical<T: Serialize>(value: &T) -> Res<String> {
    let v = serde_json::to_value(value).map_err(Failure::internal)?;
    serde_json::to_string(&v).map_err(Failure::internal)
}

/// SHA-256 of the canonical JSON of `value`, in hex.
pub fn digest_of<T: Serialize>(value: &T) -> Res<String> {
    let digest = sha256_hex(canonical(value)?.as_bytes());
    assert_eq!(digest.len(), 64);
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn digest_ignores_key_order_and_matches_a_known_vector() {
        let a = digest_of(&json!({ "b": 1, "a": [1.5, "x"] })).unwrap();
        let b = digest_of(&json!({ "a": [1.5, "x"], "b": 1 })).unwrap();
        assert_eq!(a, b);
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
