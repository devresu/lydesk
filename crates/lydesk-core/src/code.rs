use rand::rngs::OsRng;
use rand::Rng;
use subtle::ConstantTimeEq;

/// Unambiguous 32-character alphabet (omits 0, O, 1, I to avoid visual confusion).
pub const CODE_DIGITS: &[u8] = b"23456789";
pub const CODE_LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
pub const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
pub const CODE_LEN: usize = 5;

/// Generates a cryptographically random 5-character code guaranteed to contain
/// at least one letter and at least one digit.
pub fn generate_code() -> String {
    let mut rng = OsRng;
    loop {
        let mut buf = [0u8; CODE_LEN];
        let mut has_letter = false;
        let mut has_digit = false;
        for b in &mut buf {
            let idx = rng.gen_range(0..CODE_ALPHABET.len());
            let ch = CODE_ALPHABET[idx];
            if CODE_LETTERS.contains(&ch) {
                has_letter = true;
            }
            if CODE_DIGITS.contains(&ch) {
                has_digit = true;
            }
            *b = ch;
        }
        if has_letter && has_digit {
            return String::from_utf8(buf.to_vec()).expect("ASCII alphabet");
        }
    }
}

/// Uppercases and removes spaces/hyphens from a user-entered code.
pub fn normalize_code(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Returns true if the normalized string is a valid 5-character alphanumeric code.
pub fn is_valid_code(raw: &str) -> bool {
    let norm = normalize_code(raw);
    norm.len() == CODE_LEN && norm.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Constant-time comparison of two normalized codes.
pub fn codes_equal_ct(a: &str, b: &str) -> bool {
    let na = normalize_code(a);
    let nb = normalize_code(b);
    if na.len() != nb.len() {
        return false;
    }
    na.as_bytes().ct_eq(nb.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_codes_have_letter_and_digit() {
        for _ in 0..200 {
            let c = generate_code();
            assert_eq!(c.len(), 5);
            assert!(is_valid_code(&c));
            assert!(c.bytes().any(|b| b.is_ascii_alphabetic()));
            assert!(c.bytes().any(|b| b.is_ascii_digit()));
            assert!(!c.contains(['0', '1', 'O', 'I']));
        }
    }

    #[test]
    fn normalize_and_ct_compare() {
        assert_eq!(normalize_code(" k7-m4 x "), "K7M4X");
        assert!(codes_equal_ct("k7m4x", "K7-M4X"));
        assert!(!codes_equal_ct("K7M4X", "K7M4Y"));
        assert!(!codes_equal_ct("K7M4", "K7M4X"));
        assert!(!is_valid_code("K7M4"));
        assert!(!is_valid_code("K7M4X9"));
        assert!(!is_valid_code("K7$4X"));
    }
}
