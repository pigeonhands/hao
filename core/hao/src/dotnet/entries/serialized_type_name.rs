//! Reflection type names, the form custom attribute blobs store `System.Type`
//! values and enum types in (II.23.3): `Ns.Outer+Inner`1[[Arg, ArgAssembly]][],
//! Assembly, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null`.
//!
//! A `\` escapes the next character, so names may contain the separators
//! `, + [ ] * &` themselves.

use std::fmt::{self, Display, Write};

/// Characters with a meaning in a reflection type name, escaped with `\`
/// when they are part of a name.
const SPECIAL: &[char] = &['\\', ',', '+', '[', ']', '*', '&'];

/// How deeply generic arguments may nest. Real names nest a few levels;
/// anything deeper is forged input.
const MAX_GENERIC_NESTING: usize = 32;

/// A parsed reflection type name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SerializedTypeName {
    /// The top-level `Namespace.Name`, then the name of each nested type in
    /// turn, unescaped.
    pub names: Vec<String>,
    /// Generic arguments, in order.
    pub generic_args: Vec<SerializedTypeName>,
    /// Array, pointer and by-ref suffixes as written: `[]`, `[,]`, `*`, `&`.
    pub suffixes: String,
    /// The assembly qualification after the type, e.g.
    /// `Lib, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null`.
    pub assembly: Option<String>,
}

impl SerializedTypeName {
    /// Parses `text`, or `None` if it isn't a well-formed type name.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parser = Parser {
            chars: text.chars().collect(),
            position: 0,
            nesting: 0,
        };
        let name = parser.type_name(true, false)?;
        parser.skip_spaces();
        (parser.position == parser.chars.len()).then_some(name)
    }

    /// The top-level type's namespace and name, split at its last `.`.
    pub fn namespace_and_name(&self) -> (&str, &str) {
        let top = self.names.first().map(String::as_str).unwrap_or_default();
        top.rsplit_once('.').unwrap_or(("", top))
    }

    /// The names of the nested types below the top-level one, outermost first.
    pub fn nested_names(&self) -> &[String] {
        self.names.get(1..).unwrap_or_default()
    }

    /// The simple name of the qualifying assembly, e.g. `Lib`.
    pub fn assembly_simple_name(&self) -> Option<&str> {
        let assembly = self.assembly.as_deref()?;
        Some(assembly.split(',').next().unwrap_or(assembly).trim())
    }
}

impl Display for SerializedTypeName {
    /// Writes the name back in canonical form: names escaped and every
    /// generic argument in its bracketed (assembly-qualifiable) form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, name) in self.names.iter().enumerate() {
            if index > 0 {
                f.write_char('+')?;
            }
            for c in name.chars() {
                if SPECIAL.contains(&c) {
                    f.write_char('\\')?;
                }
                f.write_char(c)?;
            }
        }
        if !self.generic_args.is_empty() {
            f.write_char('[')?;
            for (index, argument) in self.generic_args.iter().enumerate() {
                if index > 0 {
                    f.write_char(',')?;
                }
                write!(f, "[{argument}]")?;
            }
            f.write_char(']')?;
        }
        f.write_str(&self.suffixes)?;
        if let Some(assembly) = &self.assembly {
            write!(f, ", {assembly}")?;
        }
        Ok(())
    }
}

struct Parser {
    chars: Vec<char>,
    position: usize,
    nesting: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.position).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.position + offset).copied()
    }

    fn skip_spaces(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.position += 1;
        }
    }

    fn expect(&mut self, c: char) -> Option<()> {
        (self.peek()? == c).then(|| self.position += 1)
    }

    /// One unescaped identifier, up to the next unescaped separator.
    fn identifier(&mut self) -> Option<String> {
        self.skip_spaces();
        let mut name = String::new();
        while let Some(c) = self.peek() {
            match c {
                '\\' => {
                    name.push(self.peek_at(1)?);
                    self.position += 2;
                }
                ',' | '+' | '[' | ']' | '*' | '&' => break,
                c => {
                    name.push(c);
                    self.position += 1;
                }
            }
        }
        let name = name.trim_end().to_string();
        (!name.is_empty()).then_some(name)
    }

    /// A type name. `allow_assembly` accepts a trailing `, Assembly`;
    /// `in_brackets` stops that qualification at the closing `]`.
    fn type_name(&mut self, allow_assembly: bool, in_brackets: bool) -> Option<SerializedTypeName> {
        let mut names = vec![self.identifier()?];
        while self.peek() == Some('+') {
            self.position += 1;
            names.push(self.identifier()?);
        }

        let mut generic_args = Vec::new();
        if self.peek() == Some('[') && !matches!(self.peek_at(1), Some(']' | ',' | '*')) {
            self.position += 1;
            if self.nesting >= MAX_GENERIC_NESTING {
                return None;
            }
            self.nesting += 1;
            loop {
                self.skip_spaces();
                let argument = if self.peek() == Some('[') {
                    self.position += 1;
                    let argument = self.type_name(true, true)?;
                    self.skip_spaces();
                    self.expect(']')?;
                    argument
                } else {
                    self.type_name(false, false)?
                };
                generic_args.push(argument);
                self.skip_spaces();
                match self.peek()? {
                    ',' => self.position += 1,
                    ']' => {
                        self.position += 1;
                        break;
                    }
                    _ => return None,
                }
            }
            self.nesting -= 1;
        }

        let mut suffixes = String::new();
        loop {
            match self.peek() {
                Some(c @ ('*' | '&')) => {
                    suffixes.push(c);
                    self.position += 1;
                }
                Some('[') => {
                    let close = self.chars[self.position..].iter().position(|c| *c == ']')?;
                    let suffix: String = self.chars[self.position..=self.position + close]
                        .iter()
                        .collect();
                    if !suffix[1..suffix.len() - 1]
                        .chars()
                        .all(|c| matches!(c, ',' | '*' | ' '))
                    {
                        return None;
                    }
                    suffixes.push_str(&suffix);
                    self.position += close + 1;
                }
                _ => break,
            }
        }

        self.skip_spaces();
        let mut assembly = None;
        if allow_assembly && self.peek() == Some(',') {
            self.position += 1;
            let start = self.position;
            while let Some(c) = self.peek() {
                if in_brackets && c == ']' {
                    break;
                }
                self.position += 1;
            }
            let text: String = self.chars[start..self.position].iter().collect();
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            assembly = Some(text.to_string());
        }

        Some(SerializedTypeName {
            names,
            generic_args,
            suffixes,
            assembly,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_generic_qualified_names() {
        let name = SerializedTypeName::parse(
            "Ns.Outer+Inner`2[[System.Int32, mscorlib],System.String][], Lib, Version=1.0.0.0",
        )
        .unwrap();
        assert_eq!(name.names, ["Ns.Outer", "Inner`2"]);
        assert_eq!(name.namespace_and_name(), ("Ns", "Outer"));
        assert_eq!(name.nested_names(), ["Inner`2"]);
        assert_eq!(name.generic_args.len(), 2);
        assert_eq!(name.generic_args[0].assembly.as_deref(), Some("mscorlib"));
        assert_eq!(name.generic_args[1].names, ["System.String"]);
        assert_eq!(name.suffixes, "[]");
        assert_eq!(name.assembly_simple_name(), Some("Lib"));
        assert_eq!(
            name.to_string(),
            "Ns.Outer+Inner`2[[System.Int32, mscorlib],[System.String]][], Lib, Version=1.0.0.0"
        );
    }

    #[test]
    fn escapes_round_trip() {
        let text = r"Ns.Odd\,Name\+X\[\]";
        let name = SerializedTypeName::parse(text).unwrap();
        assert_eq!(name.names, ["Ns.Odd,Name+X[]"]);
        assert_eq!(name.to_string(), text);
    }

    #[test]
    fn array_suffixes_are_not_generic_arguments() {
        let name = SerializedTypeName::parse("System.Int32[,][*]*&").unwrap();
        assert!(name.generic_args.is_empty());
        assert_eq!(name.suffixes, "[,][*]*&");
    }

    #[test]
    fn malformed_names_are_rejected() {
        for text in ["", "Ns.A[[B", "Ns.A[[B]", r"Ns.A\", "Ns.A, "] {
            assert_eq!(SerializedTypeName::parse(text), None, "{text:?}");
        }
        let deep = format!("A{}", "[[A".repeat(100));
        assert_eq!(SerializedTypeName::parse(&deep), None);
    }
}
