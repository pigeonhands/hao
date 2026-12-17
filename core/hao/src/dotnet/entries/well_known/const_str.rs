//! `const` string helpers for the registry derives: a type registry whose
//! namespace is a namespace-enum variant builds its `full_name()` strings at
//! compile time, and a namespace registry checks its type registries name it.

/// Whether `a` and `b` are the same string.
pub const fn eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The length of `parts` joined.
pub const fn concat_len(parts: &[&str]) -> usize {
    let mut len = 0;
    let mut i = 0;
    while i < parts.len() {
        len += parts[i].len();
        i += 1;
    }
    len
}

/// `parts` joined, as `N` bytes (`N` is [`concat_len`] of them).
pub const fn concat<const N: usize>(parts: &[&str]) -> [u8; N] {
    let mut out = [0u8; N];
    let mut at = 0;
    let mut i = 0;
    while i < parts.len() {
        let part = parts[i].as_bytes();
        let mut j = 0;
        while j < part.len() {
            out[at] = part[j];
            at += 1;
            j += 1;
        }
        i += 1;
    }
    out
}

/// `bytes` as a string: they are joined strings, so always UTF-8.
pub const fn as_str(bytes: &'static [u8]) -> &'static str {
    match core::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => panic!("joined strings are UTF-8"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_and_compares_at_compile_time() {
        const PARTS: &[&str] = &["System", ".", "Object"];
        const BYTES: [u8; concat_len(PARTS)] = concat(PARTS);
        const FULL: &str = as_str(&BYTES);
        assert_eq!(FULL, "System.Object");
        const { assert!(eq(FULL, "System.Object")) };
        assert!(!eq("System", "Syste"));
    }
}
