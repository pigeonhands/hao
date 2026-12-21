//! [`VmString`]: the interpreter's immutable, shared .NET string.

use std::fmt;
use std::rc::Rc;

/// A known .NET string held by a [`Value::Str`](crate::Value::Str): a sequence
/// of UTF-16 code units, as on the CLR.
///
/// Lengths and indices count code units, so `Length`, `s[i]` and `Substring`
/// are slices of [`units`](Self::units), and a string may hold a lone
/// surrogate (half of a pair), which a Rust `String` can't. Strings are
/// immutable and copied by reference, so cloning one is a reference-count
/// bump. Ordering compares code units, which is .NET's ordinal order.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VmString(Rc<[u16]>);

impl VmString {
    /// A string of the UTF-16 code units `units`.
    pub fn from_units(units: impl Into<Rc<[u16]>>) -> Self {
        VmString(units.into())
    }

    /// The string's UTF-16 code units.
    pub fn units(&self) -> &[u16] {
        &self.0
    }

    /// The length in UTF-16 code units, which is .NET's `String.Length`.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether this is the empty string.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The text as a Rust string, or `None` if it holds a lone surrogate.
    #[allow(clippy::inherent_to_string)]
    pub fn to_string(&self) -> Option<String> {
        String::from_utf16(&self.0).ok()
    }

    /// The text as a Rust string, with any lone surrogate replaced by U+FFFD.
    pub fn to_string_lossy(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }
}

impl Default for VmString {
    fn default() -> Self {
        VmString(Rc::new([]))
    }
}

impl From<&str> for VmString {
    fn from(text: &str) -> Self {
        VmString(text.encode_utf16().collect())
    }
}

impl From<String> for VmString {
    fn from(text: String) -> Self {
        VmString::from(text.as_str())
    }
}

impl From<&String> for VmString {
    fn from(text: &String) -> Self {
        VmString::from(text.as_str())
    }
}

impl PartialEq<str> for VmString {
    fn eq(&self, other: &str) -> bool {
        self.0.iter().copied().eq(other.encode_utf16())
    }
}

impl PartialEq<&str> for VmString {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

/// Prints the text quoted, as `str`'s `Debug` does; a lone surrogate prints as
/// a `\u{…}` escape.
impl fmt::Debug for VmString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use fmt::Write;
        f.write_char('"')?;
        for decoded in char::decode_utf16(self.0.iter().copied()) {
            match decoded {
                Ok(c) => {
                    for escaped in c.escape_debug() {
                        f.write_char(escaped)?;
                    }
                }
                Err(lone) => write!(f, "\\u{{{:x}}}", lone.unpaired_surrogate())?,
            }
        }
        f.write_char('"')
    }
}

#[cfg(test)]
mod tests {
    use super::VmString;

    #[test]
    fn counts_and_slices_code_units() {
        let text = VmString::from("a\u{1F600}b");
        assert_eq!(text.len(), 4);
        let high_half = VmString::from_units(&text.units()[1..2]);
        assert_eq!(high_half.to_string(), None);
        assert_eq!(high_half.to_string_lossy(), "\u{FFFD}");
        assert_eq!(format!("{high_half:?}"), "\"\\u{d83d}\"");
        assert_eq!(format!("{text:?}"), "\"a\u{1F600}b\"");
        assert_eq!(text, "a\u{1F600}b");
    }
}
