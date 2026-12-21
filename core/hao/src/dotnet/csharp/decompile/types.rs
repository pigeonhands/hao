//! Best-effort static types of expressions, used to pick between `x`,
//! `x != 0` and `x != null` for a truth test, to type literals (`true`,
//! `'a'`) and to declare and name locals.

use std::collections::HashMap;

use super::ast::{BinOp, CallKind, Const, Expr, UnOp};
use crate::dotnet::{
    entries::{Method, TypeDefOrRef},
    il::MemberToken,
    signature::{MemberRefSig, MethodSig, PrimitiveType, TypeSig},
};

/// What the decompiler knows about the method's variables.
pub(crate) struct Types<'a> {
    pub method: &'a Method,
    pub locals: &'a [TypeSig],
    /// Types of stack temps, from the values stored in them.
    pub temps: HashMap<u32, TypeSig>,
}

/// The signature of a method token.
pub(crate) fn method_sig(token: &MemberToken) -> Option<MethodSig> {
    token.method_sig()
}

/// The name of a method or field token.
pub(crate) fn member_name(token: &MemberToken) -> String {
    token.name()
}

/// The type a method or field token belongs to.
pub(crate) fn declaring_type(token: &MemberToken) -> Option<TypeDefOrRef> {
    token.declaring_type()
}

/// The type of a field token.
pub(crate) fn field_type(token: &MemberToken) -> Option<TypeSig> {
    match token {
        MemberToken::Field(f) => Some(f.get().signature.ty.clone()),
        MemberToken::MemberRef(m) => match &m.get().signature {
            MemberRefSig::Field(f) => Some(f.ty.clone()),
            MemberRefSig::Method(_) => None,
        },
        _ => None,
    }
}

/// A type token as a signature.
pub(crate) fn token_type(token: &MemberToken) -> Option<TypeSig> {
    Some(match token {
        MemberToken::TypeSpec(t) => t.get().signature.clone(),
        MemberToken::TypeDef(t) => {
            if t.get().is_value_type() {
                TypeSig::ValueType(TypeDefOrRef::TypeDef(t.clone()))
            } else {
                TypeSig::Class(TypeDefOrRef::TypeDef(t.clone()))
            }
        }
        MemberToken::TypeRef(t) => primitive_of(&TypeDefOrRef::TypeRef(t.clone()))
            .unwrap_or_else(|| TypeSig::Class(TypeDefOrRef::TypeRef(t.clone()))),
        _ => return None,
    })
}

/// `System.Int32` and friends as their primitive signature.
fn primitive_of(ty: &TypeDefOrRef) -> Option<TypeSig> {
    if ty.namespace() != "System" {
        return None;
    }
    let p = PrimitiveType::from_clr_name(&ty.name())?;
    Some(TypeSig::Primitive(p))
}

/// Whether values of `ty` are references (compared with `null`).
pub(crate) fn is_reference(ty: &TypeSig) -> bool {
    match ty.unmodified() {
        TypeSig::Primitive(p) => matches!(p, PrimitiveType::String | PrimitiveType::Object),
        TypeSig::Class(_) | TypeSig::SzArray(_) | TypeSig::Array { .. } => true,
        TypeSig::GenericInst { generic, .. } => matches!(**generic, TypeSig::Class(_)),
        _ => false,
    }
}

/// Whether `ty` is an integer, char or pointer (compared with `0`).
pub(crate) fn is_numeric(ty: &TypeSig) -> bool {
    match ty.unmodified() {
        TypeSig::Primitive(p) => !matches!(
            p,
            PrimitiveType::Boolean
                | PrimitiveType::String
                | PrimitiveType::Object
                | PrimitiveType::Void
                | PrimitiveType::TypedByRef
        ),
        TypeSig::Ptr(_) => true,
        TypeSig::ValueType(t) => t.resolve().is_some_and(|t| t.get().is_enum()),
        _ => false,
    }
}

impl Types<'_> {
    /// The type of argument `index` (IL numbering); `None` for `this`.
    pub fn arg(&self, index: u16) -> Option<TypeSig> {
        let index = if self.method.is_static() {
            index as usize
        } else if index == 0 {
            return self
                .method
                .declaring_type
                .upgrade()
                .map(|t| TypeSig::Class(TypeDefOrRef::TypeDef(t)));
        } else {
            index as usize - 1
        };
        self.method.signature.params.get(index).cloned()
    }

    /// The type of `e`, when it can be worked out.
    pub fn of(&self, e: &Expr) -> Option<TypeSig> {
        Some(match e {
            Expr::Arg(i) => self.arg(*i)?,
            Expr::Local(i) => self.locals.get(*i as usize)?.clone(),
            Expr::Temp(t) => self.temps.get(t)?.clone(),
            Expr::Exception => TypeSig::OBJECT,
            Expr::Const(c) => match c {
                Const::I4(_) => TypeSig::INT32,
                Const::I8(_) => TypeSig::INT64,
                Const::R4(_) => TypeSig::Primitive(PrimitiveType::R4),
                Const::R8(_) => TypeSig::FLOAT64,
                Const::Str(_) => TypeSig::STRING,
                Const::Bool(_) => TypeSig::BOOL,
                Const::Char(_) => TypeSig::CHAR,
                Const::Null => return None,
            },
            Expr::Unsigned(_, p) => TypeSig::Primitive(*p),
            Expr::Unary(UnOp::Not, _) => TypeSig::BOOL,
            Expr::Unary(_, a) => self.of(a)?,
            Expr::Binary(op, a, b) => {
                if op.is_comparison() || matches!(op, BinOp::AndAlso | BinOp::OrElse) {
                    TypeSig::BOOL
                } else {
                    match (self.of(a), self.of(b)) {
                        (Some(t), _) if t == TypeSig::STRING => t,
                        (_, Some(t)) if t == TypeSig::STRING && *op == BinOp::Add => t,
                        (Some(t), _) => t,
                        (None, t) => t?,
                    }
                }
            }
            Expr::Conv(p, _) => TypeSig::Primitive(*p),
            Expr::Cast(t, _) | Expr::As(t, _) => token_type(t)?,
            Expr::Call { kind, method, .. } => {
                if *kind == CallKind::New {
                    let ty = declaring_type(method)?;
                    match &ty {
                        TypeDefOrRef::TypeSpec(s) => s.get().signature.clone(),
                        TypeDefOrRef::TypeDef(t) if t.get().is_value_type() => {
                            TypeSig::ValueType(ty.clone())
                        }
                        _ => TypeSig::Class(ty),
                    }
                } else {
                    let ret = method.with_method_sig(|sig| sig.ret.clone())?;
                    if contains_generic(&ret) {
                        return None;
                    }
                    ret
                }
            }
            Expr::Property { accessor, .. } => {
                let ret = accessor.with_method_sig(|sig| sig.ret.clone())?;
                if contains_generic(&ret) {
                    return None;
                }
                ret
            }
            Expr::Field { field, .. } => {
                let ty = field_type(field)?;
                if contains_generic(&ty) {
                    return None;
                }
                ty
            }
            Expr::Elem(a, _) => match self.of(a)? {
                TypeSig::SzArray(t) => *t,
                TypeSig::Array { element, .. } => *element,
                _ => return None,
            },
            Expr::Len(_) => TypeSig::INT32,
            Expr::NewArr(t, _) | Expr::ArrayInit(t, _) => TypeSig::sz_array(token_type(t)?),
            Expr::Deref(a) => match self.of(a)? {
                TypeSig::ByRef(t) | TypeSig::Ptr(t) => *t,
                _ => return None,
            },
            Expr::AddrOf(a) => TypeSig::ByRef(Box::new(self.of(a)?)),
            Expr::Ternary(_, a, b) => self.of(a).or_else(|| self.of(b))?,
            Expr::Assign(a, _) | Expr::Compound(_, a, _) => self.of(a)?,
            Expr::IncDec { target, .. } => self.of(target)?,
            Expr::SizeOf(_) => TypeSig::INT32,
            Expr::Default(t) => token_type(t)?,
            _ => return None,
        })
    }

    /// Whether `e` is a `bool`.
    pub fn is_bool(&self, e: &Expr) -> bool {
        match e {
            Expr::Binary(op, ..) => {
                op.is_comparison() || matches!(op, BinOp::AndAlso | BinOp::OrElse)
            }
            Expr::Unary(UnOp::Not, _) | Expr::Const(Const::Bool(_)) => true,
            e => self.of(e).is_some_and(|t| *t.unmodified() == TypeSig::BOOL),
        }
    }

    /// `e` as a condition: `e`, `e != 0` or `e != null`.
    pub fn truthy(&self, e: Expr) -> Expr {
        if self.is_bool(&e) {
            return e;
        }
        match self.of(&e) {
            Some(t) if is_numeric(&t) => Expr::binary(BinOp::Ne, e, Expr::i4(0)),
            Some(t) if is_reference(&t) || matches!(t, TypeSig::Var(_) | TypeSig::MVar(_)) => {
                Expr::binary(BinOp::Ne, e, Expr::Const(Const::Null))
            }
            _ if matches!(e, Expr::As(..)) => Expr::binary(BinOp::Ne, e, Expr::Const(Const::Null)),
            _ => e,
        }
    }

    /// `e` stored into something of type `ty`: integer constants become
    /// `true`/`false` or chars, `0` becomes `null` for references.
    pub fn coerce(&self, e: Expr, ty: Option<&TypeSig>) -> Expr {
        let Some(ty) = ty else { return e };
        match (e, ty.unmodified()) {
            (Expr::Const(Const::I4(v)), TypeSig::Primitive(PrimitiveType::Boolean))
                if v == 0 || v == 1 =>
            {
                Expr::Const(Const::Bool(v == 1))
            }
            (Expr::Const(Const::I4(v)), TypeSig::Primitive(PrimitiveType::Char))
                if (0..=0xFFFF).contains(&v) =>
            {
                Expr::Const(Const::Char(v as u16))
            }
            (Expr::Const(Const::I4(v)), TypeSig::Primitive(PrimitiveType::U4)) if v < 0 => {
                Expr::Unsigned(v as u32 as u64, PrimitiveType::U4)
            }
            (Expr::Const(Const::I8(v)), TypeSig::Primitive(PrimitiveType::U8)) if v < 0 => {
                Expr::Unsigned(v as u64, PrimitiveType::U8)
            }
            (
                Expr::Conv(PrimitiveType::I8 | PrimitiveType::U8, inner),
                TypeSig::Primitive(PrimitiveType::U8),
            ) if matches!(*inner, Expr::Const(Const::I4(v)) if v < 0) => {
                let Expr::Const(Const::I4(v)) = *inner else {
                    unreachable!()
                };
                Expr::Unsigned(v as i64 as u64, PrimitiveType::U8)
            }
            (Expr::Ternary(c, a, b), t) => {
                let t = t.clone();
                Expr::Ternary(
                    c,
                    Box::new(self.coerce(*a, Some(&t))),
                    Box::new(self.coerce(*b, Some(&t))),
                )
            }
            (e, _) => e,
        }
    }

    /// A comparison, with literals typed to match the other side and
    /// `x == false` written as `!x`.
    pub fn compare(&self, op: BinOp, a: Expr, b: Expr) -> Expr {
        let zero = |e: &Expr| matches!(e, Expr::Const(Const::I4(0) | Const::Null));
        if matches!(op, BinOp::Eq | BinOp::Ne) && zero(&b) && self.is_bool(&a) {
            return if op == BinOp::Eq { a.not() } else { a };
        }
        if matches!(op, BinOp::Eq | BinOp::Ne)
            && matches!(b, Expr::Const(Const::I4(1)))
            && self.is_bool(&a)
        {
            return if op == BinOp::Ne { a.not() } else { a };
        }
        let a_ref = self.of(&a).is_some_and(|t| is_reference(&t)) || matches!(a, Expr::As(..));
        if a_ref && zero(&b) {
            // `cgt.un x, null` is how C# writes `x != null`.
            let op = if op == BinOp::Gt { BinOp::Ne } else { op };
            return Expr::binary(op, a, Expr::Const(Const::Null));
        }
        let ty = self.of(&a);
        let b = self.coerce(b, ty.as_ref());
        let ty = self.of(&b);
        let a = self.coerce(a, ty.as_ref());
        let op = if self.is_float(&a) || self.is_float(&b) {
            op.on_floats()
        } else {
            op
        };
        Expr::binary(op, a, b)
    }

    /// Whether `e` is a `float` or `double`.
    pub fn is_float(&self, e: &Expr) -> bool {
        self.of(e).is_some_and(|t| {
            matches!(
                t.unmodified(),
                TypeSig::Primitive(PrimitiveType::R4 | PrimitiveType::R8)
            )
        })
    }

    /// A `.un` comparison: unordered on floats (true when either is NaN),
    /// unsigned on integers.
    pub fn compare_unsigned_or_unordered(&self, op: BinOp, a: Expr, b: Expr) -> Expr {
        if self.is_float(&a) || self.is_float(&b) {
            return match op.inverse() {
                Some(ordered) if !matches!(op, BinOp::Eq | BinOp::Ne) => {
                    self.compare(ordered, a, b).not()
                }
                _ => self.compare(op, a, b),
            };
        }
        let a_ref = self.of(&a).is_some_and(|t| is_reference(&t)) || matches!(a, Expr::As(..));
        let null = matches!(b, Expr::Const(Const::Null));
        if matches!(op, BinOp::Eq | BinOp::Ne) || a_ref || null || self.is_bool(&a) {
            return self.compare(op, a, b);
        }
        let (a, b) = (self.as_unsigned(a), self.as_unsigned(b));
        self.compare(op, a, b)
    }

    /// `e` read as an unsigned integer: cast unless it already is one; a
    /// negative literal becomes an unsigned literal.
    pub fn as_unsigned(&self, e: Expr) -> Expr {
        match e {
            Expr::Const(Const::I4(v)) if v >= 0 => return e,
            Expr::Const(Const::I8(v)) if v >= 0 => return e,
            Expr::Const(Const::I4(v)) => return Expr::Unsigned(v as u32 as u64, PrimitiveType::U4),
            Expr::Const(Const::I8(v)) => return Expr::Unsigned(v as u64, PrimitiveType::U8),
            _ => {}
        }
        let target = match self.of(&e).as_ref().map(TypeSig::unmodified) {
            Some(TypeSig::Primitive(p)) => match p {
                PrimitiveType::U1
                | PrimitiveType::U2
                | PrimitiveType::U4
                | PrimitiveType::U8
                | PrimitiveType::U
                | PrimitiveType::Char
                | PrimitiveType::Boolean
                | PrimitiveType::R4
                | PrimitiveType::R8 => return e,
                PrimitiveType::I8 => PrimitiveType::U8,
                PrimitiveType::I => PrimitiveType::U,
                PrimitiveType::I1 | PrimitiveType::I2 | PrimitiveType::I4 => PrimitiveType::U4,
                PrimitiveType::Void
                | PrimitiveType::String
                | PrimitiveType::Object
                | PrimitiveType::TypedByRef => return e,
            },
            Some(TypeSig::Ptr(_) | TypeSig::FnPtr(_)) => return e,
            _ => PrimitiveType::U4,
        };
        Expr::Conv(target, Box::new(e))
    }
}

/// Whether `ty` mentions a generic parameter (whose name depends on context).
pub(crate) fn contains_generic(ty: &TypeSig) -> bool {
    match ty {
        TypeSig::Var(_) | TypeSig::MVar(_) => true,
        TypeSig::Ptr(t) | TypeSig::ByRef(t) | TypeSig::Pinned(t) | TypeSig::SzArray(t) => {
            contains_generic(t)
        }
        TypeSig::Modified { ty, .. } => contains_generic(ty),
        TypeSig::Array { element, .. } => contains_generic(element),
        TypeSig::GenericInst { args, .. } => args.iter().any(contains_generic),
        _ => false,
    }
}
