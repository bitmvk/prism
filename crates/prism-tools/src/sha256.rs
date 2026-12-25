use sha2::{Digest, Sha256};

const HEX_DIGITS_OF_A_SHA256: usize = 64;

pub fn is_sha256(text: &str) -> bool {
    text.len() == HEX_DIGITS_OF_A_SHA256 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn sha256_of(bytes: &[u8]) -> String {
    let mut running = RunningSha256::default();
    running.add(bytes);
    running.in_lowercase_hex()
}

#[derive(Default)]
pub struct RunningSha256(Sha256);

impl RunningSha256 {
    pub fn add(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn in_lowercase_hex(self) -> String {
        format!("{:x}", self.0.finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLISHED_SHA256_OF_ABC: &str =
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn the_published_digest_comes_out_whole_or_in_pieces() {
        assert_eq!(sha256_of(b"abc"), PUBLISHED_SHA256_OF_ABC);
        let mut in_pieces = RunningSha256::default();
        in_pieces.add(b"a");
        in_pieces.add(b"bc");
        assert_eq!(in_pieces.in_lowercase_hex(), PUBLISHED_SHA256_OF_ABC);
    }

    #[test]
    fn a_sha256_is_64_hex_digits_in_either_case() {
        assert!(is_sha256(PUBLISHED_SHA256_OF_ABC));
        assert!(is_sha256(&PUBLISHED_SHA256_OF_ABC.to_uppercase()));
        assert!(!is_sha256(&PUBLISHED_SHA256_OF_ABC[1..]));
        assert!(!is_sha256(&PUBLISHED_SHA256_OF_ABC.replace('b', "g")));
    }
}
