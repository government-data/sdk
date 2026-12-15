//! The enrolment token (decision 0035): what the publisher sends an entity
//! instead of a code and a certificate round trip. One use, a few days.
//!
//! Format, `QDT-XXXX-XXXX-XXXX-XXXX-XXXX`:
//!
//! - `QDT-`, then 20 characters of Crockford's base32, upper case
//!   (`0123456789ABCDEFGHJKMNPQRSTVWXYZ`), in five groups of four joined by
//!   `-`;
//! - the first 19 are random (95 bits); the 20th is a check character: the
//!   alphabet's character at `(Σ (2i+1)·vᵢ) mod 32` over the 19 values `vᵢ`
//!   (`i` from 0). Any one mistyped character, and most swaps of two
//!   neighbours, are caught before anything is asked of the service.
//!
//! Read leniently: case, spaces, `-`, `_` and a missing `QDT` prefix do not
//! matter, and `O` reads as `0`, `I` and `L` as `1`, `U` as `V` (the letters
//! the alphabet leaves out because they are mistaken for those). The
//! service keeps only the SHA-256 of the canonical form.

use sha2::{Digest, Sha256};

/// Crockford's base32, upper case.
pub const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// What every token starts with.
pub const PREFIX: &str = "QDT";
/// Random characters, then one check character.
const RANDOM_CHARS: usize = 19;

/// A new token from 95 random bits (the low 95 of `random`).
pub fn new_token(random: [u8; 12]) -> String {
    let mut value = u128::from_be_bytes({
        let mut b = [0u8; 16];
        b[4..].copy_from_slice(&random);
        b
    });
    let mut values = [0u8; RANDOM_CHARS];
    for v in values.iter_mut().rev() {
        *v = (value & 31) as u8;
        value >>= 5;
    }
    format_values(&values)
}

/// The check value of the random values.
fn check_value(values: &[u8]) -> u8 {
    let sum: u32 = values
        .iter()
        .enumerate()
        .map(|(i, v)| (2 * i as u32 + 1) * u32::from(*v))
        .sum();
    (sum % 32) as u8
}

fn format_values(values: &[u8; RANDOM_CHARS]) -> String {
    let mut chars: Vec<u8> = values.iter().map(|v| ALPHABET[*v as usize]).collect();
    chars.push(ALPHABET[check_value(values) as usize]);
    let groups: Vec<String> = chars
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect();
    format!("{PREFIX}-{}", groups.join("-"))
}

/// The value of one character as typed, after the lenient readings.
fn value_of(c: char) -> Option<u8> {
    let c = match c.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        'U' => 'V',
        c => c,
    };
    ALPHABET
        .iter()
        .position(|a| char::from(*a) == c)
        .and_then(|p| u8::try_from(p).ok())
}

/// The canonical token from what a person typed or pasted, or why not.
pub fn normalize(text: &str) -> Result<String, String> {
    let mut compact: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_'))
        .collect::<String>()
        .to_ascii_uppercase();
    if compact.starts_with(PREFIX) && compact.len() == PREFIX.len() + RANDOM_CHARS + 1 {
        compact.drain(..PREFIX.len());
    }
    if compact.len() != RANDOM_CHARS + 1 {
        return Err(format!(
            "an enrolment token is QDT- and 20 characters (QDT-XXXX-XXXX-XXXX-XXXX-XXXX); this has {}",
            compact.len()
        ));
    }
    let mut values = Vec::with_capacity(RANDOM_CHARS + 1);
    for c in compact.chars() {
        values.push(value_of(c).ok_or_else(|| {
            format!(
                "{c:?} is not a character of an enrolment token (0-9 and letters but I, L, O, U)"
            )
        })?);
    }
    let (random, check) = values.split_at(RANDOM_CHARS);
    if check_value(random) != check[0] {
        return Err(
            "the enrolment token does not check: a character is mistyped; copy it again".into(),
        );
    }
    let random: [u8; RANDOM_CHARS] = random.try_into().map_err(|_| "length".to_string())?;
    Ok(format_values(&random))
}

/// The SHA-256 (lowercase hex) of the canonical token: what is stored.
pub fn sha256(canonical: &str) -> String {
    hex::encode(Sha256::digest(canonical.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_token_has_the_shape_and_checks() {
        let t = new_token([0xAB; 12]);
        assert_eq!(t.len(), 28);
        assert!(t.starts_with("QDT-"));
        assert_eq!(t.matches('-').count(), 5);
        assert_eq!(normalize(&t).unwrap(), t);
        assert_ne!(new_token([0; 12]), new_token([1; 12]));
    }

    #[test]
    fn known_vectors() {
        // The test vectors install.sh's shell check is held to.
        assert_eq!(new_token([0; 12]), "QDT-0000-0000-0000-0000-0000");
        let t = new_token([0xFF; 12]);
        assert_eq!(t, "QDT-ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZQ");
        assert_eq!(
            new_token([0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0, 0x12, 0x34, 0x56, 0x78]),
            "QDT-4HMA-SW9N-F6YY-0938-NKR7"
        );
    }

    #[test]
    fn typing_slips_are_forgiven_and_a_wrong_character_is_caught() {
        let t = new_token([0x5A; 12]);
        let lower = t.to_ascii_lowercase().replace('-', " ");
        assert_eq!(normalize(&lower).unwrap(), t);
        assert_eq!(normalize(&t[4..]).unwrap(), t);
        assert_eq!(normalize(&format!("  {t}\r\n")).unwrap(), t);
        let o = "QDT-0000-0000-0000-0000-0000".replace('0', "o");
        assert_eq!(normalize(&o).unwrap(), "QDT-0000-0000-0000-0000-0000");
        // One character changed, anywhere: refused.
        let chars: Vec<char> = t.chars().collect();
        for i in [4, 9, 14, 19, 24, 27] {
            let mut c = chars.clone();
            c[i] = if c[i] == 'X' { 'Y' } else { 'X' };
            let s: String = c.into_iter().collect();
            assert!(normalize(&s).unwrap_err().contains("does not check"), "{s}");
        }
        assert!(normalize("QDT-1234").unwrap_err().contains("20 characters"));
        assert!(normalize("QDT-0000-0000-0000-0000-000!")
            .unwrap_err()
            .contains("not a character"));
    }

    #[test]
    fn the_hash_is_of_the_canonical_form() {
        let t = new_token([9; 12]);
        assert_eq!(sha256(&t), sha256(&normalize(&t.to_lowercase()).unwrap()));
        assert_eq!(sha256(&t).len(), 64);
    }
}
