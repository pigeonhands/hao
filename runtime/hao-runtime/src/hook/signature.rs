//! A hook target's real signature, as `Hao.HookTargets` describes it, and its
//! comparison with the closure's.
//!
//! The description is one line per item: `static` or `instance`, `struct` or
//! `class` (the declaring type), `generic` or `plain`, then the return type and
//! each parameter. A type is `&`, `*`, `object` or a value type's full name; a
//! struct's name is followed by `{`, its size, its fields and `}`.

use std::fmt;

use hao::dotnet::signature::PrimitiveType;
use hao::prelude::TypeSig;

use crate::call::{ClrKind, ClrValue};

/// How the managed calling convention passes a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Passed {
    /// `void`: no value (a return type only).
    Nothing,
    Primitive(Primitive),
    /// An object reference.
    Object,
    /// A managed reference (`ref`, `in`, `out`, or a struct method's `this`).
    ByRef,
    /// An unmanaged pointer.
    Pointer,
    /// A struct of primitive fields, passed by value.
    Struct(StructShape),
    /// A type a stub can't pass on, by name.
    Unsupported(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Primitive {
    Bool,
    Char,
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    IntPtr,
    UIntPtr,
    F32,
    F64,
}

impl Primitive {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "System.Boolean" => Self::Bool,
            "System.Char" => Self::Char,
            "System.SByte" => Self::I8,
            "System.Byte" => Self::U8,
            "System.Int16" => Self::I16,
            "System.UInt16" => Self::U16,
            "System.Int32" => Self::I32,
            "System.UInt32" => Self::U32,
            "System.Int64" => Self::I64,
            "System.UInt64" => Self::U64,
            "System.IntPtr" => Self::IntPtr,
            "System.UIntPtr" => Self::UIntPtr,
            "System.Single" => Self::F32,
            "System.Double" => Self::F64,
            _ => return None,
        })
    }

    pub(super) fn size(self) -> usize {
        match self {
            Self::Bool | Self::I8 | Self::U8 => 1,
            Self::Char | Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::IntPtr | Self::UIntPtr | Self::F64 => 8,
        }
    }

    fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    /// The type in a managed signature.
    pub(super) fn managed(self) -> TypeSig {
        match self {
            Self::Bool => TypeSig::BOOL,
            Self::Char => TypeSig::CHAR,
            _ => self.native(),
        }
    }

    /// The type in an unmanaged signature: never one the runtime would
    /// marshal (`bool` as a 4-byte `BOOL`, `char` as an ANSI byte).
    pub(super) fn native(self) -> TypeSig {
        TypeSig::Primitive(match self {
            Self::Bool | Self::U8 => PrimitiveType::U1,
            Self::Char | Self::U16 => PrimitiveType::U2,
            Self::I8 => PrimitiveType::I1,
            Self::I16 => PrimitiveType::I2,
            Self::I32 => PrimitiveType::I4,
            Self::U32 => PrimitiveType::U4,
            Self::I64 => PrimitiveType::I8,
            Self::U64 => PrimitiveType::U8,
            Self::IntPtr | Self::UIntPtr => PrimitiveType::I,
            Self::F32 => PrimitiveType::R4,
            Self::F64 => PrimitiveType::R8,
        })
    }
}

/// The fields of a struct laid out in declaration order with natural
/// alignment, enough to pass it the way the original type is passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StructShape {
    pub(super) name: String,
    pub(super) fields: Vec<Primitive>,
}

impl StructShape {
    fn size(&self) -> usize {
        let align = self.fields.iter().map(|f| f.size()).max().unwrap_or(1);
        let end = self.fields.iter().fold(0usize, |offset, field| {
            offset.next_multiple_of(field.size()) + field.size()
        });
        end.next_multiple_of(align)
    }
}

impl fmt::Display for Passed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nothing => f.write_str("void"),
            Self::Primitive(primitive) if primitive.is_float() => {
                write!(f, "a {}-byte float", primitive.size())
            }
            Self::Primitive(primitive) => write!(f, "a {}-byte integer", primitive.size()),
            Self::Object => f.write_str("an object"),
            Self::ByRef => f.write_str("a reference (pointer-sized)"),
            Self::Pointer => f.write_str("a pointer"),
            Self::Struct(shape) => write!(f, "struct {} (passed as a pointer)", shape.name),
            Self::Unsupported(name) => write!(f, "{name}"),
        }
    }
}

impl Passed {
    /// Reads one type from the description's lines.
    fn parse<'a>(lines: &mut std::iter::Peekable<impl Iterator<Item = &'a str>>) -> Option<Self> {
        let name = lines.next()?;
        if lines.next_if_eq(&"{").is_some() {
            let size: usize = lines.next()?.parse().ok()?;
            let mut fields = Some(Vec::new());
            loop {
                let field = match lines.next()? {
                    "}" => break,
                    "*" => Some(Primitive::IntPtr),
                    // `SizeOf` reports these fields' marshalled sizes, so the
                    // layout can't be checked against it.
                    "System.Boolean" | "System.Char" => None,
                    field => Primitive::from_name(field),
                };
                fields = fields.zip(field).map(|(mut fields, field)| {
                    fields.push(field);
                    fields
                });
            }
            let shape = fields.map(|fields| StructShape {
                name: name.to_string(),
                fields,
            });
            // An explicit packing or size makes the natural layout wrong.
            return Some(match shape {
                Some(shape) if shape.size() == size => Self::Struct(shape),
                _ => Self::Unsupported(name.to_string()),
            });
        }
        Some(match name {
            "&" => Self::ByRef,
            "*" => Self::Pointer,
            "object" => Self::Object,
            "System.Void" => Self::Nothing,
            name => match Primitive::from_name(name) {
                Some(primitive) => Self::Primitive(primitive),
                None => Self::Unsupported(name.to_string()),
            },
        })
    }

    /// Whether a Rust value declared as `value` stands for this one.
    fn accepts(&self, value: ClrValue) -> bool {
        let word = value.kind == ClrKind::Integer && value.size == size_of::<usize>();
        match self {
            Self::Nothing => value.kind == ClrKind::Void,
            Self::Primitive(primitive) => {
                let kind = if primitive.is_float() {
                    ClrKind::Float
                } else {
                    ClrKind::Integer
                };
                value.kind == kind && value.size == primitive.size()
            }
            Self::Object => word || value.kind == ClrKind::Object,
            Self::ByRef | Self::Pointer | Self::Struct(_) => word,
            Self::Unsupported(_) => false,
        }
    }
}

/// A hook target's signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TargetSignature {
    pub(super) returns: Passed,
    /// The arguments, the instance first for an instance method.
    pub(super) args: Vec<Passed>,
    /// A generic type's static method (or its struct's method) takes a hidden
    /// argument naming the instantiation.
    hidden_argument: bool,
}

impl TargetSignature {
    /// Parses `Hao.HookTargets::Describe`'s description.
    pub(super) fn parse(description: &str) -> Option<Self> {
        let mut lines = description.split('\n').peekable();
        let is_static = lines.next()? == "static";
        let is_struct = lines.next()? == "struct";
        let is_generic = lines.next()? == "generic";
        let returns = Passed::parse(&mut lines)?;
        let mut args = Vec::new();
        if !is_static {
            args.push(if is_struct {
                Passed::ByRef
            } else {
                Passed::Object
            });
        }
        while lines.peek().is_some() {
            args.push(Passed::parse(&mut lines)?);
        }
        Some(Self {
            returns,
            args,
            hidden_argument: is_generic && (is_static || is_struct),
        })
    }

    /// Checks that a closure taking `args` and returning `returns` can stand in
    /// for the method; the error says what differs.
    pub(super) fn check(&self, args: &[ClrValue], returns: ClrValue) -> Result<(), String> {
        if self.hidden_argument {
            return Err("a static or struct method of a generic type can't be hooked".into());
        }
        for (what, passed) in self.named() {
            if let Passed::Unsupported(name) = passed {
                return Err(format!(
                    "{what} is {name}, which a hook can't pass on; use hook_method_raw"
                ));
            }
        }
        if let Passed::Struct(shape) = &self.returns {
            return Err(format!(
                "it returns struct {}, which a hook can't pass on; use hook_method_raw",
                shape.name
            ));
        }
        if self.args.len() != args.len() {
            return Err(format!(
                "it takes {} arguments (counting the instance), the callback takes {}",
                self.args.len(),
                args.len()
            ));
        }
        for (index, (real, &declared)) in self.args.iter().zip(args).enumerate() {
            if !real.accepts(declared) {
                return Err(format!(
                    "argument {index} is {real}, the callback declares {declared}"
                ));
            }
        }
        if !self.returns.accepts(returns) {
            return Err(format!(
                "it returns {}, the callback returns {returns}",
                self.returns
            ));
        }
        Ok(())
    }

    fn named(&self) -> impl Iterator<Item = (String, &Passed)> {
        let args = self.args.iter().enumerate();
        args.map(|(index, arg)| (format!("argument {index}"), arg))
            .chain([("the return value".to_string(), &self.returns)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn value(kind: ClrKind, size: usize) -> ClrValue {
        ClrValue { kind, size }
    }
    const I32: ClrValue = value(ClrKind::Integer, 4);
    const WORD: ClrValue = value(ClrKind::Integer, 8);
    const F32: ClrValue = value(ClrKind::Float, 4);
    const OBJECT: ClrValue = value(ClrKind::Object, 8);
    const VOID: ClrValue = value(ClrKind::Void, 0);

    fn parse(lines: &[&str]) -> TargetSignature {
        TargetSignature::parse(&lines.join("\n")).unwrap()
    }

    #[test]
    fn an_instance_method_takes_its_instance_first() {
        let target = parse(&["instance", "class", "plain", "System.Void", "System.Int32"]);
        assert_eq!(target.check(&[OBJECT, I32], VOID), Ok(()));
        // The address of an object is as good as a `ClrObject`.
        assert_eq!(target.check(&[WORD, I32], VOID), Ok(()));
        assert!(target.check(&[I32], VOID).is_err());
    }

    #[test]
    fn a_mismatch_says_what_differs() {
        let target = parse(&["static", "class", "plain", "object", "System.Single"]);
        let error = target.check(&[I32], OBJECT).unwrap_err();
        assert!(error.contains("argument 0 is a 4-byte float"), "{error}");
        let error = target.check(&[F32], VOID).unwrap_err();
        assert!(error.contains("returns an object"), "{error}");
        // An object can't stand for something that isn't one.
        let target = parse(&["static", "class", "plain", "System.Void", "System.Int64"]);
        assert!(target.check(&[OBJECT], VOID).is_err());
    }

    #[test]
    fn a_plain_struct_argument_is_passed_by_pointer() {
        let target = parse(&[
            "static",
            "class",
            "plain",
            "System.Void",
            "Game.Args",
            "{",
            "16",
            "*",
            "System.Int32",
            "}",
            "&",
        ]);
        assert_eq!(target.args.len(), 2);
        assert_eq!(target.check(&[WORD, WORD], VOID), Ok(()));
    }

    #[test]
    fn a_struct_with_an_unexpected_size_or_field_is_refused() {
        for args in [
            // Packed: 1 + 8 bytes rather than 16.
            ["Game.Args", "{", "9", "System.Byte", "System.Int64", "}"],
            ["Game.Args", "{", "16", "object", "System.Int64", "}"],
        ] {
            let mut lines = vec!["static", "class", "plain", "System.Void"];
            lines.extend(args);
            let error = parse(&lines).check(&[WORD], VOID).unwrap_err();
            assert!(error.contains("Game.Args"), "{error}");
        }
    }

    #[test]
    fn a_generic_types_static_method_is_refused() {
        let target = parse(&["static", "class", "generic", "System.Void"]);
        assert!(target.check(&[], VOID).is_err());
        let target = parse(&["instance", "class", "generic", "System.Void"]);
        assert_eq!(target.check(&[OBJECT], VOID), Ok(()));
    }
}
