//! ULIDs (48-bit millisecond time, 80 random bits, Crockford base32) for
//! chat ids and snapshot names (spec 6.10). Sorting the text sorts by time.

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A fresh ULID.
pub fn new() -> String {
    let mut random = [0u8; 10];
    getrandom::fill(&mut random).expect("the OS random source works");
    encode(crate::clock::now_millis(), random)
}

fn encode(millis: u64, random: [u8; 10]) -> String {
    let mut value: u128 = u128::from(millis & 0xFFFF_FFFF_FFFF) << 80;
    for (i, byte) in random.iter().enumerate() {
        value |= u128::from(*byte) << (8 * (9 - i));
    }
    let mut out = [0u8; 26];
    for i in (0..26).rev() {
        out[i] = ALPHABET[(value & 31) as usize];
        value >>= 5;
    }
    String::from_utf8(out.to_vec()).expect("ASCII")
}

/// True for 26 Crockford base32 characters with a valid first character.
pub fn is_valid(text: &str) -> bool {
    text.len() == 26 && text.bytes().all(|b| ALPHABET.contains(&b)) && text.as_bytes()[0] <= b'7'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_and_order() {
        let a = encode(1, [0; 10]);
        let b = encode(2, [0; 10]);
        assert_eq!(a.len(), 26);
        assert!(a < b);
        assert!(is_valid(&new()));
        assert!(!is_valid("../../etc/passwd"));
        assert!(!is_valid("8ZZZZZZZZZZZZZZZZZZZZZZZZZ"));
    }
}
