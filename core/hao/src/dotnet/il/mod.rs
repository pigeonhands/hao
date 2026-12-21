//! CIL method bodies (ECMA-335 II.25.4, III): reading, editing and building them.
//!
//! A method's code is a [`MethodBody`]: a list of [`Instruction`]s (an
//! [`OpCode`] plus an [`Operand`]), its local variable types and its exception
//! handlers. Branches target instruction indices ([`Label`]), so a body can be
//! edited freely; byte offsets, short/long branch forms and `max_stack` are
//! worked out when the module is written.
//!
//! [`Emitter`] builds a body, resolving forward branches and `try` blocks. This
//! one computes `x * x` through a local:
//!
//! ```
//! use hao::dotnet::{
//!     il::{Emitter, OpCode},
//!     signature::TypeSig,
//! };
//!
//! let mut e = Emitter::new();
//! let square = e.declare_local(TypeSig::INT32);
//! e.ldarg(0).ldarg(0).op(OpCode::Mul).stloc(square);
//! e.ldloc(square).ret();
//! let body = e.finish();
//!
//! assert_eq!(body.locals, [TypeSig::INT32]);
//! let code: Vec<String> = body.instructions.iter().map(|i| i.opcode.to_string()).collect();
//! assert_eq!(code, ["ldarg.0", "ldarg.0", "mul", "stloc.0", "ldloc.0", "ret"]);
//! ```
//!
//! Set it as a method's [`body`](crate::dotnet::entries::Method::body). The
//! [`callchain!`](crate::callchain) and [`managed_body!`](crate::managed_body)
//! macros build common shapes of body declaratively.

mod analysis;
pub mod callchain;
pub mod cfg;
mod constant;
pub mod debug;
mod emit;
mod emitter;
mod macros;
pub mod managed_body;
mod member_access;
mod member_resolve;
mod opcodes;
mod purity;
mod reader;
mod slots;
mod stack;
mod writer;

pub use crate::callchain;
pub use crate::managed_body;
pub use analysis::CallArg;
pub use callchain::ChainImports;
pub use cfg::BlockGraph;
pub use constant::Const;
pub use debug::{
    CustomDebugInformationKind, Document, DocumentHash, DocumentLanguage, HashAlgorithm,
    LocalScope, LocalVariable, MethodDebug, SequencePoint, SourceSpan,
};
pub use emit::{EmitCall, EmitType};
pub use emitter::{EmitLabel, Emitter};
pub use managed_body::{CallKind, ElemKind, ManagedLocal, ManagedMethod};
pub use opcodes::*;
pub(crate) use reader::{BodyReader, BodyResolver};
pub use slots::SlotAccess;
pub(crate) use stack::stack_effect;
pub use stack::{compute_max_stack, stack_heights, StackError};
pub(crate) use writer::{body_il_offsets, encode_body, BodyEncoder};

use crate::dotnet::entries::well_known::TypeRegistry;
use crate::dotnet::{
    entries::{
        well_known::{WellKnown, WellKnownMethod},
        Entry, Field, MemberRef, MemberRefParent, Method, MethodDefOrRef, MethodSpec, TypeDef,
        TypeDefOrRef, TypeRef, TypeSpec,
    },
    signature::{MethodSig, TypeSig},
};

/// Index of an instruction in [`MethodBody::instructions`].
/// Equal to `instructions.len()` for the end of the method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Label(pub usize);

/// A metadata token operand, resolved to its entry: the type, field or method
/// an instruction such as `call`, `ldfld` or `newarr` refers to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum MemberToken {
    /// A type defined in this module.
    TypeDef(Entry<TypeDef>),
    /// A type from another assembly or module.
    TypeRef(Entry<TypeRef>),
    /// A constructed type (generic instance, array, pointer).
    TypeSpec(Entry<TypeSpec>),
    /// A field defined in this module.
    Field(Entry<Field>),
    /// A method defined in this module.
    Method(Entry<Method>),
    /// A method or field of another type, by reference.
    MemberRef(Entry<MemberRef>),
    /// A generic method instance.
    MethodSpec(Entry<MethodSpec>),
}

impl From<&MemberToken> for MemberToken {
    fn from(value: &MemberToken) -> Self {
        value.clone()
    }
}

impl From<TypeDefOrRef> for MemberToken {
    fn from(value: TypeDefOrRef) -> Self {
        match value {
            TypeDefOrRef::TypeDef(t) => Self::TypeDef(t),
            TypeDefOrRef::TypeRef(t) => Self::TypeRef(t),
            TypeDefOrRef::TypeSpec(t) => Self::TypeSpec(t),
        }
    }
}

macro_rules! member_token_from {
    ($($variant:ident),*) => {$(
        impl From<Entry<$variant>> for MemberToken {
            fn from(value: Entry<$variant>) -> Self {
                Self::$variant(value)
            }
        }
    )*};
}

member_token_from!(TypeDef, TypeRef, TypeSpec, Field, Method, MemberRef, MethodSpec);

impl From<crate::dotnet::entries::MethodDefOrRef> for MemberToken {
    fn from(value: crate::dotnet::entries::MethodDefOrRef) -> Self {
        match value {
            crate::dotnet::entries::MethodDefOrRef::Method(m) => Self::Method(m),
            crate::dotnet::entries::MethodDefOrRef::MemberRef(m) => Self::MemberRef(m),
        }
    }
}

impl MemberToken {
    /// The well-known BCL method this token refers to, if any, resolved by the
    /// referenced method's declaring type and name — e.g. a `call` to
    /// `System.Text.Encoding::GetString` returns
    /// `Some(WellKnownMethod::Encoding(EncodingMethod::GetString))`. Returns
    /// `None` for an in-module method or any non-method token.
    pub fn well_known_method(&self) -> Option<WellKnownMethod> {
        self.registry_method::<WellKnownMethod>()
    }

    /// The method of registry `R` this token refers to, if any: its declaring
    /// type is one of `R::Declaring`'s, and its name (and, among overloads, its
    /// parameters and return type) one of the type's methods in `R`. `None`
    /// for a member reference to a field.
    pub fn registry_method<R: crate::dotnet::entries::well_known::MethodRegistry>(
        &self,
    ) -> Option<R> {
        self.with_method_ref(|name, declaring: R::Declaring, sig| {
            let sig = sig?;
            R::from_declaring_name_and_signature(declaring, name, &sig.params, &sig.ret)
        })?
    }

    /// The well-known BCL field this token refers to, if any, by the field's
    /// declaring type and name: an `ldsfld` of `System.String::Empty` gives
    /// `Some(WellKnownField::String(StringField::Empty))`. A field of a
    /// generic instance (a TypeSpec parent) is looked up on its open type.
    /// `None` for a method token or a field of a type that isn't well-known.
    pub fn well_known_field(&self) -> Option<crate::dotnet::entries::well_known::WellKnownField> {
        use crate::dotnet::entries::well_known::WellKnownField;
        use crate::dotnet::signature::MemberRefSig;
        match self {
            Self::MemberRef(m) => {
                let m = m.get();
                if !matches!(m.signature, MemberRefSig::Field(_)) {
                    return None;
                }
                let declaring = match &m.parent {
                    MemberRefParent::TypeRef(t) => t.get().well_known()?,
                    MemberRefParent::TypeSpec(t) => {
                        WellKnown::from_type(&TypeDefOrRef::TypeSpec(t.clone()))?
                    }
                    MemberRefParent::TypeDef(_)
                    | MemberRefParent::ModuleRef(_)
                    | MemberRefParent::Method(_) => return None,
                };
                WellKnownField::from_declaring_and_name(declaring, &m.name)
            }
            // A field defined here is well-known only when this module is the
            // library declaring it.
            Self::Field(f) => {
                let f = f.get();
                let ty = f.declaring_type.upgrade()?;
                let declaring = {
                    let ty = ty.get();
                    WellKnown::from_full_name(&ty.namespace, &ty.name)?
                };
                WellKnownField::from_declaring_and_name(declaring, &f.name)
            }
            _ => None,
        }
    }

    /// Runs `f` on the referenced method's name, its declaring type as one of
    /// registry `T`'s, and its signature, borrowed from the entries: `None` when
    /// the token isn't a method or `T` doesn't have the type.
    fn with_method_ref<T: TypeRegistry, R>(
        &self,
        f: impl FnOnce(&str, T, Option<&MethodSig>) -> R,
    ) -> Option<R> {
        fn of_ref<T: TypeRegistry, R>(
            m: &Entry<MemberRef>,
            f: impl FnOnce(&str, T, Option<&MethodSig>) -> R,
        ) -> Option<R> {
            let m = m.get();
            let declaring = match &m.parent {
                MemberRefParent::TypeRef(t) => T::from_type(&TypeDefOrRef::TypeRef(t.clone()))?,
                // A member of an instantiated generic (`IEnumerable<int>`): the
                // parent is a TypeSpec, which names its open generic type.
                MemberRefParent::TypeSpec(t) => T::from_type(&TypeDefOrRef::TypeSpec(t.clone()))?,
                _ => return None,
            };
            let sig = match &m.signature {
                crate::dotnet::signature::MemberRefSig::Method(sig) => Some(sig),
                _ => None,
            };
            Some(f(&m.name, declaring, sig))
        }
        fn of_def<T: TypeRegistry, R>(
            m: &Entry<Method>,
            f: impl FnOnce(&str, T, Option<&MethodSig>) -> R,
        ) -> Option<R> {
            let m = m.get();
            let declaring = T::from_type(&TypeDefOrRef::TypeDef(m.declaring_type.upgrade()?))?;
            Some(f(&m.name, declaring, Some(&m.signature)))
        }
        match self {
            Self::MemberRef(m) => of_ref(m, f),
            Self::Method(m) => of_def(m, f),
            Self::MethodSpec(ms) => match &ms.get().method {
                MethodDefOrRef::Method(m) => of_def(m, f),
                MethodDefOrRef::MemberRef(m) => of_ref(m, f),
            },
            _ => None,
        }
    }

    /// The token as a type, or `None` if it is a field or method.
    pub fn as_type(&self) -> Option<TypeDefOrRef> {
        Some(match self {
            Self::TypeDef(t) => TypeDefOrRef::TypeDef(t.clone()),
            Self::TypeRef(t) => TypeDefOrRef::TypeRef(t.clone()),
            Self::TypeSpec(t) => TypeDefOrRef::TypeSpec(t.clone()),
            _ => return None,
        })
    }

    /// A human-readable `Namespace.Type::Member` name for the token, for
    /// diagnostics. Unresolved parts fall back to an empty string.
    pub fn display_name(&self) -> String {
        match self {
            Self::Method(m) => {
                let g = m.get();
                let ty = g
                    .declaring_type
                    .upgrade()
                    .map(|t| t.get().full_name())
                    .unwrap_or_default();
                format!("{ty}::{}", g.name)
            }
            Self::Field(f) => {
                let g = f.get();
                let ty = g
                    .declaring_type
                    .upgrade()
                    .map(|t| t.get().full_name())
                    .unwrap_or_default();
                format!("{ty}::{}", g.name)
            }
            Self::MemberRef(mr) => {
                let g = mr.get();
                let class = g
                    .parent
                    .as_type()
                    .map(|t| t.full_name())
                    .unwrap_or_default();
                format!("{class}::{}", g.name)
            }
            Self::MethodSpec(s) => {
                // A generic method instance; name it by its underlying def/ref so
                // the declaring type is included (e.g. for AppendFormatted<T>).
                use crate::dotnet::entries::MethodDefOrRef;
                match &s.get().method {
                    MethodDefOrRef::Method(m) => {
                        let g = m.get();
                        let ty = g
                            .declaring_type
                            .upgrade()
                            .map(|t| t.get().full_name())
                            .unwrap_or_default();
                        format!("{ty}::{}", g.name)
                    }
                    MethodDefOrRef::MemberRef(mr) => {
                        let g = mr.get();
                        let class = g
                            .parent
                            .as_type()
                            .map(|t| t.full_name())
                            .unwrap_or_default();
                        format!("{class}::{}", g.name)
                    }
                }
            }
            Self::TypeDef(t) => t.get().full_name(),
            Self::TypeRef(t) => t.get().full_name(),
            Self::TypeSpec(_) => "<typespec>".into(),
        }
    }

    /// The signature of a method operand, used to work out stack usage.
    pub fn method_sig(&self) -> Option<MethodSig> {
        match self {
            Self::Method(m) => Some(m.get().signature.clone()),
            Self::MemberRef(m) => match &m.get().signature {
                crate::dotnet::signature::MemberRefSig::Method(sig) => Some(sig.clone()),
                _ => None,
            },
            Self::MethodSpec(m) => match &m.get().method {
                crate::dotnet::entries::MethodDefOrRef::Method(m) => {
                    Some(m.get().signature.clone())
                }
                crate::dotnet::entries::MethodDefOrRef::MemberRef(m) => match &m.get().signature {
                    crate::dotnet::signature::MemberRefSig::Method(sig) => Some(sig.clone()),
                    _ => None,
                },
            },
            _ => None,
        }
    }

    /// The number of declared parameters of a method operand, excluding `this`.
    pub fn param_count(&self) -> Option<usize> {
        self.with_method_sig(|sig| sig.params.len())
    }

    /// Whether a method operand has a `this` receiver (an instance method).
    pub fn has_this(&self) -> bool {
        self.with_method_sig(MethodSig::has_this).unwrap_or(false)
    }

    /// Whether a method operand returns a value (its return type is not `void`).
    pub fn returns_value(&self) -> Option<bool> {
        self.with_method_sig(|sig| !sig.ret.is_void())
    }

    /// Whether this is a constructor method (named `.ctor`).
    pub fn is_ctor(&self) -> bool {
        use crate::dotnet::entries::MethodSpecialName;
        match self {
            Self::Method(m) => m.get().is_ctor(),
            Self::MemberRef(m) => m.get().name.parse() == Ok(MethodSpecialName::Ctor),
            _ => false,
        }
    }

    /// The member's simple name (just the method/field/type name, without its
    /// declaring type or namespace); empty for a [`TypeSpec`](Self::TypeSpec).
    /// See [`display_name`](Self::display_name) for a qualified form.
    pub fn name(&self) -> String {
        match self {
            Self::Method(m) => m.get().name.clone(),
            Self::MemberRef(m) => m.get().name.clone(),
            Self::MethodSpec(m) => m.get().method.name(),
            Self::Field(f) => f.get().name.clone(),
            Self::TypeDef(t) => t.get().name.clone(),
            Self::TypeRef(t) => t.get().name.clone(),
            Self::TypeSpec(_) => String::new(),
        }
    }

    /// The type that declares this member (a method's or field's owning type).
    /// `None` for type tokens and unresolved parents — use [`as_type`](Self::as_type)
    /// for the type a type token *is*.
    pub fn declaring_type(&self) -> Option<TypeDefOrRef> {
        match self {
            Self::Method(m) => m.get().declaring_type.upgrade().map(TypeDefOrRef::TypeDef),
            Self::Field(f) => f.get().declaring_type.upgrade().map(TypeDefOrRef::TypeDef),
            Self::MemberRef(m) => m.get().parent.as_type(),
            Self::MethodSpec(m) => match &m.get().method {
                MethodDefOrRef::Method(d) => {
                    d.get().declaring_type.upgrade().map(TypeDefOrRef::TypeDef)
                }
                MethodDefOrRef::MemberRef(r) => r.get().parent.as_type(),
            },
            _ => None,
        }
    }
}

/// An instruction's operand. Which variant an opcode takes is given by its
/// [`OpCode::operand_type`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum Operand {
    /// No operand (`add`, `ret`, `ldarg.0`, ...).
    None,
    /// An `int32` immediate: `ldc.i4`, `ldc.i4.s` (which must fit in `i8`).
    Int32(i32),
    /// An `int64` immediate, for `ldc.i8`.
    Int64(i64),
    /// A `float32` immediate, for `ldc.r4`.
    Float32(f32),
    /// A `float64` immediate, for `ldc.r8`.
    Float64(f64),
    /// A branch target: the instruction the branch jumps to.
    Target(Label),
    /// The jump table of `switch`, one target per case.
    Switch(Vec<Label>),
    /// A local variable index (`ldloc.s`, `stloc`, `ldloca`, ...).
    Local(u16),
    /// An argument index (`ldarg.s`, `starg`, `ldarga`, ...). Index 0 is `this` in
    /// instance methods.
    Arg(u16),
    /// A type, field or method (`call`, `newobj`, `ldfld`, `box`, `ldtoken`, ...).
    Token(MemberToken),
    /// A string literal, for `ldstr`.
    String(String),
    /// A `ldstr` literal that isn't valid UTF-16 (it holds an unpaired
    /// surrogate, as string-encrypting obfuscators often produce), kept as its
    /// raw UTF-16 code units so it round-trips exactly. The reader yields this
    /// only for such literals; every valid one is a [`String`](Self::String).
    RawString(Vec<u16>),
    /// The call-site signature of `calli`.
    Sig(MethodSig),
}

impl From<&str> for Operand {
    fn from(value: &str) -> Self {
        Self::String(value.into())
    }
}

impl From<String> for Operand {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<MemberToken> for Operand {
    fn from(value: MemberToken) -> Self {
        Self::Token(value)
    }
}

/// One IL instruction: an opcode and its operand.
///
/// Branch operands are instruction indices ([`Label`]), not byte offsets, so
/// instructions can be inserted and removed without re-encoding; offsets are
/// worked out when the body is written. The constructors pick the short form
/// where there is one.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Instruction {
    /// What the instruction does.
    pub opcode: OpCode,
    /// Its operand; [`Operand::None`] for opcodes that take none.
    pub operand: Operand,
}

impl Instruction {
    /// An instruction with any operand. Nothing checks that the operand fits the
    /// opcode.
    pub fn new(opcode: OpCode, operand: Operand) -> Self {
        Self { opcode, operand }
    }

    /// An instruction without an operand, e.g. `add` or `ldnull`.
    pub fn simple(opcode: OpCode) -> Self {
        Self::new(opcode, Operand::None)
    }

    /// `pop`: discards the top of the stack.
    pub fn pop() -> Self {
        Self::simple(OpCode::Pop)
    }

    /// `ret`: returns from the method, with the return value (if any) on the stack.
    pub fn ret() -> Self {
        Self::simple(OpCode::Ret)
    }

    /// `ldstr`: pushes a string literal.
    pub fn ldstr(value: impl Into<String>) -> Self {
        Self::new(OpCode::Ldstr, Operand::String(value.into()))
    }

    /// `call`: calls a method without virtual dispatch (static methods, base
    /// calls, value-type methods).
    pub fn call(method: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Call, Operand::Token(method.into()))
    }

    /// `callvirt`: calls an instance method with virtual dispatch and a null check.
    pub fn callvirt(method: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Callvirt, Operand::Token(method.into()))
    }

    /// A single-target branch: `opcode` (e.g. [`OpCode::Br`], [`OpCode::Brtrue`],
    /// [`OpCode::Beq`]) jumping to `target`. The writer keeps the form given,
    /// widening a short form whose offset doesn't fit a byte but never
    /// shrinking a long one, so pass the long opcode unless the short encoding
    /// is wanted, or call [`MethodBody::optimize_branches`] to pick the
    /// smallest form of every branch.
    pub fn branch(opcode: OpCode, target: Label) -> Self {
        Self::new(opcode, Operand::Target(target))
    }

    /// `br`: an unconditional branch to `target`.
    pub fn br(target: Label) -> Self {
        Self::branch(OpCode::Br, target)
    }

    /// Calls the native function at `address` with the arguments on the stack.
    /// `signature` is usually [`MethodSig::native`].
    pub fn call_native(address: usize, signature: MethodSig) -> [Self; 3] {
        [
            Self::new(OpCode::Ldc_I8, Operand::Int64(address as i64)),
            Self::simple(OpCode::Conv_I),
            Self::new(OpCode::Calli, Operand::Sig(signature)),
        ]
    }

    /// `newobj`: creates an object by calling `constructor` (a `.ctor`) and pushes it.
    pub fn newobj(constructor: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Newobj, Operand::Token(constructor.into()))
    }

    /// `newarr`: pops a length and pushes a new single-dimension array whose
    /// elements have type `element_type`.
    pub fn newarr(element_type: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Newarr, Operand::Token(element_type.into()))
    }

    /// `ldtoken`: pushes the runtime handle for a type, method, or field.
    pub fn ldtoken(member: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldtoken, Operand::Token(member.into()))
    }

    /// `ldftn`: pushes a function pointer (`native int`) to `method`, e.g. to pass
    /// to a delegate's `.ctor`.
    pub fn ldftn(method: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldftn, Operand::Token(method.into()))
    }

    /// `ldvirtftn`: pops an object and pushes a function pointer (`native int`) to
    /// the virtual `method` as resolved on that object.
    pub fn ldvirtftn(method: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldvirtftn, Operand::Token(method.into()))
    }

    /// Retargets this instruction to a plain `call` of `method`: sets the opcode
    /// to `Call` and the operand to its token. Used to rewrite a call so it goes
    /// through a proxy method instead of the original target.
    pub fn retarget_call(&mut self, method: impl Into<MemberToken>) {
        self.opcode = OpCode::Call;
        self.operand = Operand::Token(method.into());
    }

    /// `ldfld`: pops an object and pushes the value of its instance `field`.
    pub fn ldfld(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldfld, Operand::Token(field.into()))
    }

    /// `ldflda`: pops an object and pushes the address of its instance `field`.
    pub fn ldflda(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldflda, Operand::Token(field.into()))
    }

    /// `stfld`: pops an object and a value and stores the value into instance `field`.
    pub fn stfld(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Stfld, Operand::Token(field.into()))
    }

    /// `ldsfld`: pushes the value of static `field`.
    pub fn ldsfld(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldsfld, Operand::Token(field.into()))
    }

    /// `stsfld`: pops a value and stores it into static `field`.
    pub fn stsfld(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Stsfld, Operand::Token(field.into()))
    }

    /// The single instruction that loads `value` onto the stack: an `ldc.i4`/
    /// `ldc.i8`/`ldc.r4`/`ldc.r8` for a numeric or boolean/char constant,
    /// `ldstr` for a string, or `ldnull` for
    /// [`ConstantValue::Null`](crate::dotnet::entries::ConstantValue::Null).
    pub fn load_constant(value: &crate::dotnet::entries::ConstantValue) -> Self {
        use crate::dotnet::entries::ConstantValue as C;
        match value {
            C::Bool(v) => Self::ldc_i4(i32::from(*v)),
            C::Char(v) => Self::ldc_i4(i32::from(*v)),
            C::I1(v) => Self::ldc_i4(i32::from(*v)),
            C::U1(v) => Self::ldc_i4(i32::from(*v)),
            C::I2(v) => Self::ldc_i4(i32::from(*v)),
            C::U2(v) => Self::ldc_i4(i32::from(*v)),
            C::I4(v) => Self::ldc_i4(*v),
            C::U4(v) => Self::ldc_i4(*v as i32),
            C::I8(v) => Self::new(OpCode::Ldc_I8, Operand::Int64(*v)),
            C::U8(v) => Self::new(OpCode::Ldc_I8, Operand::Int64(*v as i64)),
            C::R4(v) => Self::new(OpCode::Ldc_R4, Operand::Float32(*v)),
            C::R8(v) => Self::new(OpCode::Ldc_R8, Operand::Float64(*v)),
            C::String(s) => Self::ldstr(s.clone()),
            C::Null => Self::simple(OpCode::Ldnull),
        }
    }

    /// `ldc.i4` using the shortest encoding for `value`.
    pub fn ldc_i4(value: i32) -> Self {
        const SHORT: [OpCode; 10] = [
            OpCode::Ldc_I4_M1,
            OpCode::Ldc_I4_0,
            OpCode::Ldc_I4_1,
            OpCode::Ldc_I4_2,
            OpCode::Ldc_I4_3,
            OpCode::Ldc_I4_4,
            OpCode::Ldc_I4_5,
            OpCode::Ldc_I4_6,
            OpCode::Ldc_I4_7,
            OpCode::Ldc_I4_8,
        ];
        match value {
            -1..=8 => Self::simple(SHORT[(value + 1) as usize]),
            -128..=127 => Self::new(OpCode::Ldc_I4_S, Operand::Int32(value)),
            _ => Self::new(OpCode::Ldc_I4, Operand::Int32(value)),
        }
    }

    /// `ldarg` using the shortest encoding for `index`.
    pub fn ldarg(index: u16) -> Self {
        match index {
            0 => Self::simple(OpCode::Ldarg_0),
            1 => Self::simple(OpCode::Ldarg_1),
            2 => Self::simple(OpCode::Ldarg_2),
            3 => Self::simple(OpCode::Ldarg_3),
            4..=255 => Self::new(OpCode::Ldarg_S, Operand::Arg(index)),
            _ => Self::new(OpCode::Ldarg, Operand::Arg(index)),
        }
    }

    /// `ldloc` using the shortest encoding for `index`.
    pub fn ldloc(index: u16) -> Self {
        match index {
            0 => Self::simple(OpCode::Ldloc_0),
            1 => Self::simple(OpCode::Ldloc_1),
            2 => Self::simple(OpCode::Ldloc_2),
            3 => Self::simple(OpCode::Ldloc_3),
            4..=255 => Self::new(OpCode::Ldloc_S, Operand::Local(index)),
            _ => Self::new(OpCode::Ldloc, Operand::Local(index)),
        }
    }

    /// `stloc` using the shortest encoding for `index`.
    pub fn stloc(index: u16) -> Self {
        match index {
            0 => Self::simple(OpCode::Stloc_0),
            1 => Self::simple(OpCode::Stloc_1),
            2 => Self::simple(OpCode::Stloc_2),
            3 => Self::simple(OpCode::Stloc_3),
            4..=255 => Self::new(OpCode::Stloc_S, Operand::Local(index)),
            _ => Self::new(OpCode::Stloc, Operand::Local(index)),
        }
    }

    /// Encoded size in bytes.
    pub fn size(&self) -> usize {
        self.opcode.size()
            + match &self.operand {
                Operand::Switch(targets) => targets.len() * 4,
                _ => 0,
            }
    }

    /// Whether this is a method call: `call`, `callvirt`, `newobj` or `calli`.
    pub fn is_call(&self) -> bool {
        matches!(
            self.opcode,
            OpCode::Call | OpCode::Callvirt | OpCode::Newobj | OpCode::Calli
        )
    }

    /// Whether this is a managed method call naming a method token: `call` or
    /// `callvirt` only. Narrower than [`is_call`](Self::is_call), which also
    /// matches `newobj` (construction) and `calli` (indirect).
    pub fn is_managed_call(&self) -> bool {
        self.opcode.is_managed_call()
    }

    /// For a token-based call (`call`/`callvirt`/`newobj`), the method being
    /// called. `None` for non-calls and for `calli` (which carries a signature,
    /// not a token).
    pub fn callee(&self) -> Option<&MemberToken> {
        match &self.operand {
            Operand::Token(token) if self.is_call() => Some(token),
            _ => None,
        }
    }

    /// The signature of the method a call targets — from the callee token, or the
    /// inline signature of `calli`. `None` if this is not a call.
    pub fn call_sig(&self) -> Option<MethodSig> {
        self.with_call_sig(MethodSig::clone)
    }

    /// Runs `f` on the signature [`call_sig`](Self::call_sig) would clone,
    /// borrowed in place.
    fn with_call_sig<R>(&self, f: impl FnOnce(&MethodSig) -> R) -> Option<R> {
        match &self.operand {
            Operand::Token(token) if self.is_call() => token.with_method_sig(f),
            Operand::Sig(sig) if self.opcode == OpCode::Calli => Some(f(sig)),
            _ => None,
        }
    }

    /// How a call dispatches: [`Ctor`](CallKind::Ctor) for `newobj`,
    /// [`Virtual`](CallKind::Virtual) for `callvirt`, and
    /// [`Instance`](CallKind::Instance)/[`Static`](CallKind::Static) for
    /// `call`/`calli` depending on whether the signature has a `this`. `None` for
    /// non-calls.
    pub fn call_kind(&self) -> Option<CallKind> {
        Some(match self.opcode {
            OpCode::Newobj => CallKind::Ctor,
            OpCode::Callvirt => CallKind::Virtual,
            OpCode::Call | OpCode::Calli => {
                if self.with_call_sig(MethodSig::has_this).unwrap_or(false) {
                    CallKind::Instance
                } else {
                    CallKind::Static
                }
            }
            _ => return None,
        })
    }

    /// The number of argument values a call consumes from the stack: the declared
    /// parameters and varargs, plus the receiver for an instance `call`/`callvirt`
    /// (but not for `newobj`, whose object is produced, not popped). `None` for
    /// non-calls — this is the count [`MethodBody::call_arguments`] recovers.
    /// The function pointer `calli` pops after its arguments is not an argument.
    ///
    /// [`MethodBody::call_arguments`]: MethodBody::call_arguments
    pub fn arg_count(&self) -> Option<usize> {
        let with_receiver = self.opcode != OpCode::Newobj;
        self.with_call_sig(|sig| sig.stack_argument_count(with_receiver))
    }

    /// How many values this instruction pops and pushes, as `(pop, push)`. `ret`
    /// pops one when `returns_value` (the enclosing method returns a value), so
    /// pass that through from the owning method's signature.
    pub fn stack_delta(&self, returns_value: bool) -> (i32, i32) {
        stack_effect(self, returns_value)
    }

    /// The constant this instruction pushes, if it is a literal push (`ldc.*`,
    /// `ldstr`, `ldnull`), including the short `ldc.i4.*` forms. `None` otherwise.
    ///
    /// An `ldstr` whose literal isn't valid UTF-16 ([`Operand::RawString`], an
    /// unpaired surrogate) is `None` too: [`Const::Str`] holds a `String`, which
    /// can't represent it, and a lossy conversion would hand back a different
    /// literal. Read the code units from the operand instead.
    pub fn const_value(&self) -> Option<Const> {
        Some(match (self.opcode, &self.operand) {
            (OpCode::Ldnull, _) => Const::Null,
            (OpCode::Ldstr, Operand::String(s)) => Const::Str(s.clone()),
            (OpCode::Ldc_I4 | OpCode::Ldc_I4_S, Operand::Int32(v)) => Const::I4(*v),
            (OpCode::Ldc_I4_M1, _) => Const::I4(-1),
            (OpCode::Ldc_I4_0, _) => Const::I4(0),
            (OpCode::Ldc_I4_1, _) => Const::I4(1),
            (OpCode::Ldc_I4_2, _) => Const::I4(2),
            (OpCode::Ldc_I4_3, _) => Const::I4(3),
            (OpCode::Ldc_I4_4, _) => Const::I4(4),
            (OpCode::Ldc_I4_5, _) => Const::I4(5),
            (OpCode::Ldc_I4_6, _) => Const::I4(6),
            (OpCode::Ldc_I4_7, _) => Const::I4(7),
            (OpCode::Ldc_I4_8, _) => Const::I4(8),
            (OpCode::Ldc_I8, Operand::Int64(v)) => Const::I8(*v),
            (OpCode::Ldc_R4, Operand::Float32(v)) => Const::R4(*v),
            (OpCode::Ldc_R8, Operand::Float64(v)) => Const::R8(*v),
            _ => return None,
        })
    }

    /// Whether this instruction is a single-target branch (`br`, `brtrue`, `beq`,
    /// …). `switch` is excluded; it has many targets.
    pub fn is_branch(&self) -> bool {
        matches!(self.operand, Operand::Target(_))
    }

    /// The target of a single-target branch, if any (not `switch`).
    pub fn branch_target(&self) -> Option<Label> {
        match self.operand {
            Operand::Target(label) => Some(label),
            _ => None,
        }
    }
}

/// Byte offset of every instruction, plus one extra for the end of the code.
pub fn instruction_offsets(instructions: &[Instruction]) -> Vec<u32> {
    let mut offsets = Vec::with_capacity(instructions.len() + 1);
    let mut offset = 0;
    for instruction in instructions {
        offsets.push(offset);
        offset += instruction.size() as u32;
    }
    offsets.push(offset);
    offsets
}

/// What kind of exception handler an [`ExceptionHandler`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum HandlerKind {
    /// `catch (T)`: runs when the exception is a `T`.
    Catch(TypeDefOrRef),
    /// `catch when (...)`: the filter code starts at the label and decides
    /// whether the handler runs.
    Filter(Label),
    /// `finally`: always runs when the protected block exits.
    Finally,
    /// `fault`: runs only when the protected block exits by an exception.
    Fault,
}

/// A protected region of a method body and its handler. Ranges are
/// half-open: `try_start..try_end` and `handler_start..handler_end`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ExceptionHandler {
    /// The kind of handler, with its catch type or filter.
    pub kind: HandlerKind,
    /// First instruction of the `try` block.
    pub try_start: Label,
    /// The instruction after the `try` block.
    pub try_end: Label,
    /// First instruction of the handler.
    pub handler_start: Label,
    /// The instruction after the handler.
    pub handler_end: Label,
}

impl ExceptionHandler {
    /// `"catch"`, `"filter"`, `"finally"` or `"fault"`.
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            HandlerKind::Catch(_) => "catch",
            HandlerKind::Filter(_) => "filter",
            HandlerKind::Finally => "finally",
            HandlerKind::Fault => "fault",
        }
    }
}

/// The IL code of a method: its locals, instructions and exception handlers.
///
/// Build one with [`Emitter`], or edit a loaded one in place with
/// [`insert`](Self::insert), [`prefix`](Self::prefix), [`postfix`](Self::postfix)
/// and [`remove`](Self::remove), which keep branch targets pointing at the same
/// instructions.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MethodBody {
    /// The deepest the evaluation stack gets. Writing computes it again and uses
    /// the larger value, so `0` is fine for new bodies.
    pub max_stack: u16,
    /// Whether locals start zeroed (`localsinit`). Verifiable code needs it if
    /// there are locals; [`Emitter::declare_local`] sets it.
    pub init_locals: bool,
    /// Local variable types, indexed by `ldloc`/`stloc`.
    pub locals: Vec<TypeSig>,
    /// The code. [`Label`]s index into this.
    pub instructions: Vec<Instruction>,
    /// `try` regions, innermost first.
    pub exception_handlers: Vec<ExceptionHandler>,
    /// Debug information (source lines, local names) for a Portable PDB. `None`
    /// by default; set it (or use [`Emitter`]'s sequence-point helpers) to make
    /// the written module debuggable. It never affects the emitted IL.
    pub debug: Option<MethodDebug>,
}

impl MethodBody {
    fn remap_labels(&mut self, remap: impl Fn(usize) -> usize) {
        let f = |l: &mut Label| l.0 = remap(l.0);
        for instruction in &mut self.instructions {
            match &mut instruction.operand {
                Operand::Target(t) => f(t),
                Operand::Switch(targets) => targets.iter_mut().for_each(f),
                _ => {}
            }
        }
        for h in &mut self.exception_handlers {
            f(&mut h.try_start);
            f(&mut h.try_end);
            f(&mut h.handler_start);
            f(&mut h.handler_end);
            if let HandlerKind::Filter(start) = &mut h.kind {
                f(start);
            }
        }
        // Keep debug info pinned to the same instructions across edits.
        if let Some(debug) = &mut self.debug {
            for sp in &mut debug.sequence_points {
                sp.instruction = remap(sp.instruction);
            }
            for scope in &mut debug.scopes {
                scope.start = remap(scope.start);
                scope.end = remap(scope.end);
            }
        }
    }

    /// Inserts instructions before `index`. Branches and exception ranges that
    /// pointed at `index` or later keep pointing at the same instructions.
    pub fn insert(&mut self, index: usize, instructions: impl IntoIterator<Item = Instruction>) {
        let new: Vec<Instruction> = instructions.into_iter().collect();
        let count = new.len();
        self.remap_labels(|l| if l >= index { l + count } else { l });
        self.instructions.splice(index..index, new);
    }

    /// Runs `instructions` when the method starts, before its original code.
    pub fn prefix(&mut self, instructions: impl IntoIterator<Item = Instruction>) {
        self.insert(0, instructions);
    }

    /// Runs the instructions from `postfix` before every `ret`, with the return
    /// value (if any) on the stack; they must leave the value to return. Branches
    /// to a `ret` run the postfix too.
    pub fn postfix(&mut self, postfix: impl Fn() -> Vec<Instruction>) {
        let rets: Vec<usize> = (0..self.instructions.len())
            .filter(|&i| self.instructions[i].opcode == OpCode::Ret)
            .collect();
        for ret in rets.into_iter().rev() {
            let mut code = postfix().into_iter();
            let Some(first) = code.next() else { return };
            // The `ret` becomes the postfix's first instruction, so branches to it run the postfix.
            self.instructions[ret] = first;
            self.insert(ret + 1, code.chain([Instruction::ret()]));
        }
    }

    /// Removes the instruction at `index`. Branches to it now target the next instruction.
    pub fn remove(&mut self, index: usize) -> Instruction {
        self.remap_labels(|l| if l > index { l - 1 } else { l });
        self.instructions.remove(index)
    }

    /// Replaces every operand equal to `from`, returning how many were replaced.
    pub fn replace_operand(&mut self, from: &Operand, to: Operand) -> usize {
        let mut count = 0;
        for instruction in &mut self.instructions {
            if instruction.operand == *from {
                instruction.operand = to.clone();
                count += 1;
            }
        }
        count
    }

    /// Index of the first instruction matching `f`.
    pub fn position(&self, f: impl Fn(&Instruction) -> bool) -> Option<usize> {
        self.instructions.iter().position(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn const_value_reads_literal_pushes() {
        assert_eq!(
            Instruction::ldstr("hi").const_value(),
            Some(Const::Str("hi".into()))
        );
        assert_eq!(
            Instruction::simple(OpCode::Ldnull).const_value(),
            Some(Const::Null)
        );
        assert_eq!(
            Instruction::simple(OpCode::Ldc_I4_1).const_value(),
            Some(Const::I4(1))
        );
        assert_eq!(
            Instruction::simple(OpCode::Ldc_I4_M1).const_value(),
            Some(Const::I4(-1))
        );
        assert_eq!(
            Instruction::ldc_i4(1000).const_value(),
            Some(Const::I4(1000))
        );
        assert_eq!(
            Instruction::new(OpCode::Ldc_I8, Operand::Int64(9)).const_value(),
            Some(Const::I8(9))
        );
        assert_eq!(Instruction::simple(OpCode::Add).const_value(), None);
    }

    #[test]
    fn ftn_and_retarget_helpers() {
        use crate::dotnet::entries::{Entry, TypeRef};
        let token = MemberToken::TypeRef(Entry::new(TypeRef {
            namespace: "System".into(),
            name: "Int32".into(),
            ..Default::default()
        }));

        let ldftn = Instruction::ldftn(token.clone());
        assert_eq!(ldftn.opcode, OpCode::Ldftn);
        assert_eq!(ldftn.operand, Operand::Token(token.clone()));

        let ldvirtftn = Instruction::ldvirtftn(token.clone());
        assert_eq!(ldvirtftn.opcode, OpCode::Ldvirtftn);

        // retarget_call rewrites an existing instruction to a plain `call`.
        let mut call = Instruction::callvirt(token.clone());
        call.retarget_call(token.clone());
        assert_eq!(call.opcode, OpCode::Call);
        assert_eq!(call.operand, Operand::Token(token));
        assert!(call.is_call());
    }

    #[test]
    fn branch_helpers() {
        let br = Instruction::new(OpCode::Br_S, Operand::Target(Label(3)));
        assert!(br.is_branch());
        assert_eq!(br.branch_target(), Some(Label(3)));
        let add = Instruction::simple(OpCode::Add);
        assert!(!add.is_branch());
        assert_eq!(add.branch_target(), None);
    }

    #[test]
    fn is_managed_call_excludes_newobj_and_calli() {
        use crate::dotnet::entries::{Entry, TypeRef};
        use crate::dotnet::signature::MethodSig;
        let token = MemberToken::TypeRef(Entry::new(TypeRef {
            namespace: "System".into(),
            name: "Object".into(),
            ..Default::default()
        }));

        for opcode in [OpCode::Call, OpCode::Callvirt] {
            assert!(opcode.is_managed_call());
            let instr = Instruction::new(opcode, Operand::Token(token.clone()));
            assert!(instr.is_managed_call());
            assert!(instr.is_call());
        }

        // newobj and calli are calls, but not managed-token calls.
        let newobj = Instruction::newobj(token.clone());
        assert!(newobj.is_call());
        assert!(!newobj.is_managed_call());
        assert!(!OpCode::Newobj.is_managed_call());

        let calli = Instruction::new(OpCode::Calli, Operand::Sig(MethodSig::default()));
        assert!(calli.is_call());
        assert!(!calli.is_managed_call());
        assert!(!OpCode::Calli.is_managed_call());

        assert!(!Instruction::simple(OpCode::Add).is_managed_call());
    }

    #[test]
    fn branch_constructors() {
        let br = Instruction::br(Label(7));
        assert_eq!(br.opcode, OpCode::Br);
        assert_eq!(br.operand, Operand::Target(Label(7)));
        assert_eq!(br.branch_target(), Some(Label(7)));

        let brtrue = Instruction::branch(OpCode::Brtrue, Label(2));
        assert_eq!(brtrue.opcode, OpCode::Brtrue);
        assert_eq!(brtrue.operand, Operand::Target(Label(2)));
        assert!(brtrue.is_branch());
    }

    #[test]
    fn postfix_runs_before_every_return() {
        let mut body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0),
                Instruction::new(OpCode::Brtrue_S, Operand::Target(Label(3))),
                Instruction::ldc_i4(1),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        body.postfix(|| vec![Instruction::ldc_i4(5), Instruction::simple(OpCode::Add)]);
        let opcodes: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
        assert_eq!(
            opcodes,
            [
                OpCode::Ldarg_0,
                OpCode::Brtrue_S,
                OpCode::Ldc_I4_1,
                OpCode::Ldc_I4_5,
                OpCode::Add,
                OpCode::Ret
            ]
        );
        // The branch to the old `ret` now runs the postfix.
        assert_eq!(body.instructions[1].operand, Operand::Target(Label(3)));
    }

    #[test]
    fn insert_and_remove_keep_branch_targets() {
        let mut body = MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Nop),
                Instruction::new(OpCode::Br_S, Operand::Target(Label(0))),
                Instruction::simple(OpCode::Ret),
            ],
            exception_handlers: vec![ExceptionHandler {
                kind: HandlerKind::Finally,
                try_start: Label(0),
                try_end: Label(2),
                handler_start: Label(2),
                handler_end: Label(3),
            }],
            ..Default::default()
        };
        body.insert(
            0,
            [
                Instruction::simple(OpCode::Ldnull),
                Instruction::simple(OpCode::Pop),
            ],
        );
        assert_eq!(body.instructions[3].operand, Operand::Target(Label(2)));
        assert_eq!(body.exception_handlers[0].handler_end, Label(5));

        body.remove(2);
        assert_eq!(body.instructions[2].operand, Operand::Target(Label(2)));
        assert_eq!(body.exception_handlers[0].try_start, Label(2));
    }
}
