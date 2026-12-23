//! The id of a change (D-20261214-01, D-30): upper-case Crockford base32 characters, the first one of
//! `G` to `Z`, so that neither an id nor a prefix of it is a hex SHA. An id has [`MIN_LENGTH`] to
//! [`MAX_LENGTH`] characters and is read exactly as it is written: there is no alias and no migration.
//! The generator writes [`GENERATED_LENGTH`] characters.

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LEAD: &[u8; 16] = b"GHJKMNPQRSTVWXYZ";
/// The shortest id.
pub const MIN_LENGTH: usize = 12;
/// The longest id.
pub const MAX_LENGTH: usize = 64;
/// The length of a new id: 4 bits in the first character and 5 in each further one, all 64 bits of
/// [`random`]. An id of any length from [`MIN_LENGTH`] to [`MAX_LENGTH`] is read.
pub const GENERATED_LENGTH: usize = 13;
/// The shortest prefix that names a change.
pub const PREFIX_MIN: usize = 4;

/// The form of the low `4 + 5 * (GENERATED_LENGTH - 1)` bits of `bits`: the only form that is ever written.
pub fn encode(bits: u64) -> String {
    let mut out = String::with_capacity(GENERATED_LENGTH);
    out.push(LEAD[(bits >> (5 * (GENERATED_LENGTH - 1))) as usize & 15] as char);
    for i in (0..GENERATED_LENGTH - 1).rev() {
        out.push(ALPHABET[(bits >> (5 * i)) as usize & 31] as char);
    }
    out
}

/// True for a full id (ref names, records, trailers): [`MIN_LENGTH`] to [`MAX_LENGTH`] characters of the
/// alphabet, the first one of `G` to `Z`.
pub fn is_canonical(text: &str) -> bool {
    (MIN_LENGTH..=MAX_LENGTH).contains(&text.len())
        && text.bytes().all(|c| ALPHABET.contains(&c))
        && leads(text)
}

/// True when the first character can start an id (`G` to `Z` without `I`, `L`, `O`): such a text is
/// no hex digit string, so an id and a commit hash never overlap.
pub fn leads(text: &str) -> bool {
    text.as_bytes().first().is_some_and(|c| LEAD.contains(c))
}

/// Tolerant reading of typed text: any case, `I` and `L` as 1, `O` as 0. `None` for another
/// character, fewer than [`PREFIX_MIN`] or more than [`MAX_LENGTH`] characters.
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
    (known && (PREFIX_MIN..=MAX_LENGTH).contains(&out.len())).then_some(out)
}

/// Random bits for a new id. `RandomState` is SipHash with keys from the operating system's randomness:
/// no secret comes from it, but its 64 bits are spread well enough that two ids do not meet by chance,
/// and `start` still checks the id against the existing ones and creates its refs only when they are
/// absent.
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
    fn a_new_id_has_13_characters_and_every_random_bit_counts() {
        assert_eq!(GENERATED_LENGTH, 13);
        for bit in 0..64 {
            assert_ne!(encode(1 << bit), encode(0), "bit {bit}");
        }
    }

    #[test]
    fn the_generator_follows_its_constant() {
        // another length changes GENERATED_LENGTH and the bit width only
        let bits = 4 + 5 * (GENERATED_LENGTH - 1);
        let top = u64::MAX >> (64 - bits);
        assert_eq!(encode(top).len(), GENERATED_LENGTH);
        assert_eq!(encode(0).len(), GENERATED_LENGTH);
        assert_eq!(encode(top), "Z".repeat(GENERATED_LENGTH));
        assert_eq!(
            encode(1 << (bits - 4)),
            format!("H{}", "0".repeat(GENERATED_LENGTH - 1))
        );
        assert!((MIN_LENGTH..=MAX_LENGTH).contains(&GENERATED_LENGTH));
    }

    #[test]
    fn an_id_has_twelve_to_sixty_four_characters() {
        assert_eq!((MIN_LENGTH, MAX_LENGTH), (12, 64));
        for length in [12, 13, 20, 64] {
            let id = format!("K{}", "7".repeat(length - 1));
            assert!(is_canonical(&id), "{length}");
            assert_eq!(normalize(&id.to_lowercase()).as_deref(), Some(id.as_str()));
        }
        for length in [1, 4, 11, 65, 100] {
            let id = format!("K{}", "7".repeat(length - 1));
            assert!(!is_canonical(&id), "{length}");
        }
        assert!(normalize(&format!("K{}", "7".repeat(64))).is_none());
        assert!(normalize(&format!("K{}", "7".repeat(63))).is_some());
    }

    #[test]
    fn a_twelve_character_id_stays_twelve_and_a_thirteen_character_id_is_its_own() {
        for id in ["K7M39QW2X4TB", "K7M39QW2X4TB0", "K7M39QW2X4TB1"] {
            assert!(is_canonical(id), "{id}");
            assert_eq!(normalize(id).as_deref(), Some(id));
        }
        for bad in [
            "",
            "K7M39QW2X4T",
            "k7m39qw2x4tb",
            "A7M39QW2X4TB",
            "K7M39QW2X4TU",
            "K7M3",
        ] {
            assert!(!is_canonical(bad), "{bad}");
        }
    }

    #[test]
    fn only_the_letters_g_to_z_start_an_id() {
        for lead in ["G", "K", "Z", "V"] {
            assert!(leads(&format!("{lead}123")), "{lead}");
            assert!(is_canonical(&format!("{lead}00000000000")), "{lead}");
        }
        for other in ["", "0", "9", "A", "F", "I", "L", "O", "U", "1234", "ö"] {
            assert!(!leads(other), "{other:?}");
        }
        for other in ["A", "F", "0", "9", "I", "L", "O", "U"] {
            assert!(!is_canonical(&format!("{other}00000000000")), "{other}");
        }
    }

    #[test]
    fn typed_text_is_normalised() {
        assert_eq!(normalize(" k7m3 ").as_deref(), Some("K7M3"));
        assert_eq!(normalize("kilo").as_deref(), Some("K110"));
        for bad in ["K7M", "K7MU", "chg-K7M3", "K7M3é"] {
            assert_eq!(normalize(bad), None, "{bad}");
        }
    }
}
