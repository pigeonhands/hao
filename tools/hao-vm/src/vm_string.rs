//! [`VmString`]: the interpreter's immutable, shared .NET string.

use std::fmt;
use std::ops::Deref;
use std::rc::Rc;

/// A known .NET string held by a [`Value::Str`](crate::Value::Str).
///
/// Strings are immutable on the CLR and copied by reference, so cloning one is
/// a reference-count bump rather than a copy of its text.
#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VmString(Rc<str>);

impl Deref for VmString {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl From<&str> for VmString {
    fn from(text: &str) -> Self {
        VmString(text.into())
    }
}

impl From<String> for VmString {
    fn from(text: String) -> Self {
        VmString(text.into())
    }
}

impl From<&String> for VmString {
    fn from(text: &String) -> Self {
        VmString(text.as_str().into())
    }
}

impl PartialEq<str> for VmString {
    fn eq(&self, other: &str) -> bool {
        &*self.0 == other
    }
}

impl PartialEq<&str> for VmString {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

impl fmt::Debug for VmString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}
