//! A compile-time constant value carried by a literal instruction.

/// A constant value, as pushed by a literal instruction (`ldc.*`, `ldstr`,
/// `ldnull`) or recovered from one.
///
/// This is the IL-level view of a literal. [`Instruction::const_value`] and
/// [`CallArg::Static`] produce the subset the IL itself distinguishes —
/// [`I4`](Const::I4)/[`I8`](Const::I8)/[`R4`](Const::R4)/[`R8`](Const::R8)/
/// [`Str`](Const::Str)/[`Null`](Const::Null). The [`Bool`](Const::Bool) and
/// [`Char`](Const::Char) variants exist for higher-level consumers (such as the
/// C# decompiler) that reinterpret an `int32` from its type context; the IL
/// itself has no separate boolean or char push.
///
/// [`Instruction::const_value`]: crate::dotnet::il::Instruction::const_value
/// [`CallArg::Static`]: crate::dotnet::il::CallArg::Static
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum Const {
    /// A 32-bit integer (`ldc.i4` and its short forms).
    I4(i32),
    /// A 64-bit integer (`ldc.i8`).
    I8(i64),
    /// A 32-bit float (`ldc.r4`).
    R4(f32),
    /// A 64-bit float (`ldc.r8`).
    R8(f64),
    /// A string literal (`ldstr`).
    Str(String),
    /// The null reference (`ldnull`).
    Null,
    /// A boolean, reinterpreted from an `int32` by a typed consumer.
    Bool(bool),
    /// A UTF-16 code unit, reinterpreted from an `int32` by a typed consumer.
    Char(u16),
}
