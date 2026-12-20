//! The id of a change (D-20261214-01): thirteen upper-case Crockford base32 characters (64 bits,
//! D-20261220-12), the first one of `G` to `Z`, so that neither an id nor a prefix of it is a hex SHA.

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LEAD: &[u8; 16] = b"GHJKMNPQRSTVWXYZ";
pub const LENGTH: usize = 13;
/// The shortest prefix that names a change.
pub const PREFIX_MIN: usize = 4;

/// The canonical form of 64 random bits: the only form that is ever written.
pub fn encode(bits: u64) -> String {
    let mut out = String::with_capacity(LENGTH);
    out.push(LEAD[(bits >> 60) as usize & 15] as char);
    for i in (0..LENGTH - 1).rev() {
        out.push(ALPHABET[(bits >> (5 * i)) as usize & 31] as char);
    }
    out
}

/// True for a full id in its canonical form (ref names, records).
pub fn is_canonical(text: &str) -> bool {
    shaped(text, LENGTH)
}

fn shaped(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|c| ALPHABET.contains(&c)) && leads(text)
}

/// An id as stored text names it (ref names, records, trailers): a 13-character id as it is, an old
/// 12-character id as the id plus `0` at the end (D-20261220-12). Nothing else.
pub fn read(text: &str) -> Option<String> {
    if shaped(text, LENGTH) {
        Some(text.to_string())
    } else if shaped(text, LENGTH - 1) {
        Some(format!("{text}0"))
    } else {
        None
    }
}

/// The 12-character name under which an older version stored a change of this id: the id without its
/// last character, when that is `0`.
pub fn legacy_name(cid: &str) -> Option<&str> {
    let old = cid.strip_suffix('0')?;
    (is_canonical(cid) && shaped(old, LENGTH - 1)).then_some(old)
}

/// True when the first character can start an id (`G` to `Z` without `I`, `L`, `O`): such a text is
/// no hex digit string, so an id and a commit hash never overlap.
pub fn leads(text: &str) -> bool {
    text.as_bytes().first().is_some_and(|c| LEAD.contains(c))
}

/// Tolerant reading of typed text: any case, `I` and `L` as 1, `O` as 0. `None` for another
/// character, fewer than [`PREFIX_MIN`] or more than [`LENGTH`] characters.
pub fn normalize(text: &str) -> Option<String> {
    let out: String = text
        .trim()
        .chars()
        .map(|c| match c.to_ascii_uppercase() {
            'I' | 'L' => '1',
            'O' => '0',
            other => other,
        })
        .collect();
    let known = out
        .chars()
        .all(|c| c.is_ascii() && ALPHABET.contains(&(c as u8)));
    (known && (PREFIX_MIN..=LENGTH).contains(&out.len())).then_some(out)
}

/// Random bits for a new id. `RandomState` is seeded from the operating system's randomness; `start`
/// still checks the id against the existing ones and creates its refs only when they are absent.
pub fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    hasher.write_u32(std::process::id());
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_leading_four_bits_choose_the_first_character() {
        assert_eq!(encode(1 << 60), "H000000000000");
        assert_eq!(encode(15 << 60), "Z000000000000");
        assert_eq!(encode((1 << 60) - 1), "GZZZZZZZZZZZZ");
    }

    #[test]
    fn the_first_character_is_never_a_hex_digit() {
        for lead in 0..16u64 {
            let id = encode(lead << 60);
            assert!(is_canonical(&id), "{id}");
            assert!(!id.as_bytes()[0].is_ascii_hexdigit(), "{id}");
        }
        assert_eq!(encode(0), "G000000000000");
        assert_eq!(encode(u64::MAX), "ZZZZZZZZZZZZZ");
    }

    #[test]
    fn an_id_has_thirteen_characters() {
        assert_eq!(LENGTH, 13);
        assert_eq!(encode(0x0123_4567_89AB_CDEF).len(), 13);
        assert!(is_canonical("K7M39QW2X4TB0"));
        assert!(!is_canonical("K7M39QW2X4TB"));
        assert_eq!(normalize("k7m39qw2x4tb0").as_deref(), Some("K7M39QW2X4TB0"));
    }

    #[test]
    fn an_old_twelve_character_id_reads_as_the_id_plus_a_zero() {
        assert_eq!(read("K7M39QW2X4TB").as_deref(), Some("K7M39QW2X4TB0"));
        assert_eq!(read("K7M39QW2X4TB0").as_deref(), Some("K7M39QW2X4TB0"));
        for bad in [
            "",
            "K7M39QW2X4T",
            "K7M39QW2X4TB00",
            "k7m39qw2x4tb",
            "A7M39QW2X4TB",
            "K7M39QW2X4TU",
            "K7M3",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
        assert_eq!(legacy_name("K7M39QW2X4TB0"), Some("K7M39QW2X4TB"));
        assert_eq!(legacy_name("K7M39QW2X4TB1"), None);
        assert_eq!(legacy_name("K7M39QW2X4TB"), None);
    }

    #[test]
    fn only_the_letters_g_to_z_start_an_id() {
        for lead in ["G", "K", "Z", "V"] {
            assert!(leads(&format!("{lead}123")), "{lead}");
        }
        for other in ["", "0", "9", "A", "F", "I", "L", "O", "U", "1234", "ö"] {
            assert!(!leads(other), "{other:?}");
        }
    }

    #[test]
    fn typed_text_is_normalised() {
        assert_eq!(normalize(" k7m3 ").as_deref(), Some("K7M3"));
        assert_eq!(normalize("kilo").as_deref(), Some("K110"));
        for bad in ["K7M", "K7MU", "chg-K7M3", "K7M39QW2X4TB0X", "K7M3é"] {
            assert_eq!(normalize(bad), None, "{bad}");
        }
    }
}
