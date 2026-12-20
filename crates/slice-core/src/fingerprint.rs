//! Names a setup's GitHub code without holding it. `slice-merge install` keeps the fingerprint of the code it
//! exchanged in the App's folder, and Slice compares it with the code it kept to find the App that code made.

/// The fingerprint of GitHub's one-time setup `code`: its BLAKE3 hash, as 64 lowercase hex digits. The code can't be
/// read back from it.
pub fn code_fingerprint(code: &str) -> String {
    blake3::hash(code.as_bytes()).to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::code_fingerprint;

    #[test]
    fn a_code_s_fingerprint_is_its_blake3_hash_in_lowercase_hex() {
        assert_eq!(
            code_fingerprint("abc"),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        assert_eq!(
            code_fingerprint(""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
    }

    #[test]
    fn different_codes_have_different_fingerprints_and_the_code_is_not_in_it() {
        let code = "c0de-one-time";
        let fingerprint = code_fingerprint(code);
        assert_eq!(fingerprint, code_fingerprint(code), "stable");
        assert_ne!(fingerprint, code_fingerprint("c0de-one-timE"));
        assert_ne!(fingerprint, code_fingerprint(" c0de-one-time"));
        assert!(!fingerprint.contains(code));
        let huge = "x".repeat(1 << 20);
        assert_eq!(code_fingerprint(&huge).len(), 64);
    }
}
