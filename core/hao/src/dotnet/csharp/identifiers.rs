//! C# identifiers from metadata names: keywords get an `@`, and parameter
//! names are made present and unique.

use std::{borrow::Cow, collections::HashSet};

use crate::dotnet::entries::Method;

/// C#'s reserved keywords.
pub(crate) const KEYWORDS: &[&str] = &[
    "abstract",
    "as",
    "base",
    "bool",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "checked",
    "class",
    "const",
    "continue",
    "decimal",
    "default",
    "delegate",
    "do",
    "double",
    "else",
    "enum",
    "event",
    "explicit",
    "extern",
    "false",
    "finally",
    "fixed",
    "float",
    "for",
    "foreach",
    "goto",
    "if",
    "implicit",
    "in",
    "int",
    "interface",
    "internal",
    "is",
    "lock",
    "long",
    "namespace",
    "new",
    "null",
    "object",
    "operator",
    "out",
    "override",
    "params",
    "private",
    "protected",
    "public",
    "readonly",
    "ref",
    "return",
    "sbyte",
    "sealed",
    "short",
    "sizeof",
    "stackalloc",
    "static",
    "string",
    "struct",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "uint",
    "ulong",
    "unchecked",
    "unsafe",
    "ushort",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
];

/// Whether `name` is a reserved C# keyword.
pub(crate) fn is_keyword(name: &str) -> bool {
    KEYWORDS.contains(&name)
}

/// `name` usable as an identifier: `@class` for the keyword `class`.
pub(crate) fn identifier(name: &str) -> Cow<'_, str> {
    if is_keyword(name) {
        Cow::Owned(format!("@{name}"))
    } else {
        Cow::Borrowed(name)
    }
}

/// The names `m`'s parameters are written with: `argN` for a missing or
/// empty name, keywords escaped, and repeats numbered (`x`, `x2`).
pub(crate) fn param_names(m: &Method) -> Vec<String> {
    let mut taken = HashSet::new();
    (0..m.signature.params.len())
        .map(|i| {
            let name = m.param_name(i);
            let base = if name.is_empty() {
                format!("arg{i}")
            } else {
                identifier(&name).into_owned()
            };
            let mut unique = base.clone();
            let mut n = 2;
            while !taken.insert(unique.clone()) {
                unique = format!("{base}{n}");
                n += 1;
            }
            unique
        })
        .collect()
}
