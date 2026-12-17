//! BCL exceptions: `new InvalidOperationException("…")`, the base constructor
//! an in-module exception type calls, `Exception.Message`, and the BCL
//! exception hierarchy `catch` clauses match against.

use hao::dotnet::entries::{MemberRefParent, TypeDefOrRef};
use hao::dotnet::il::{Instruction, MemberToken, Operand};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{SystemType, WellKnown};

use crate::emul::Emulator;
use crate::value::{Native, NativeObject, Value};

use super::callee_sig;

/// An instance of a BCL exception type.
#[derive(Debug, Clone)]
pub struct ExceptionObject {
    /// The exception's type.
    pub ty: SystemType,
    /// Its `Message`, when the constructor's arguments decide it; `None` for
    /// the type's default message (runtime- and culture-dependent text).
    pub message: Option<String>,
}

impl NativeObject for ExceptionObject {
    fn type_name(&self) -> &'static str {
        "Exception"
    }
}

/// The base type of a BCL exception type; `None` for `System.Exception` itself
/// and for a type that isn't a BCL exception this table knows.
pub(crate) fn parent(ty: SystemType) -> Option<SystemType> {
    use SystemType as S;
    Some(match ty {
        S::SystemException | S::AggregateException => S::Exception,
        S::ArgumentException
        | S::InvalidOperationException
        | S::NotSupportedException
        | S::NotImplementedException
        | S::FormatException
        | S::NullReferenceException
        | S::IndexOutOfRangeException
        | S::InvalidCastException
        | S::ArithmeticException
        | S::TimeoutException => S::SystemException,
        S::ArgumentNullException | S::ArgumentOutOfRangeException => S::ArgumentException,
        S::OverflowException | S::DivideByZeroException => S::ArithmeticException,
        S::ObjectDisposedException => S::InvalidOperationException,
        _ => return None,
    })
}

/// Whether `ty` is a BCL exception type this module models.
pub(crate) fn is_exception(ty: SystemType) -> bool {
    ty == SystemType::Exception || parent(ty).is_some()
}

/// Whether an instance of the BCL exception type `ty` is a `target`: `target`
/// is `ty` or one of its bases, or `System.Object`.
fn bcl_instance_of(ty: SystemType, target: &TypeDefOrRef) -> bool {
    if target.is_system_type(SystemType::Object) {
        return true;
    }
    let mut level = Some(ty);
    while let Some(t) = level {
        if target.is_system_type(t) {
            return true;
        }
        level = parent(t);
    }
    false
}

/// Whether an instance of the BCL exception type `ty` is a `target`, when that
/// is known: no for an in-module type or an unrelated BCL exception type,
/// unknown for another BCL type (an interface such as `ISerializable`).
pub(crate) fn exception_instance_of(ty: SystemType, target: &TypeDefOrRef) -> Option<bool> {
    if bcl_instance_of(ty, target) {
        return Some(true);
    }
    if matches!(target, TypeDefOrRef::TypeDef(_)) || target.resolve().is_some() {
        return Some(false);
    }
    match target.well_known() {
        Some(WellKnown::System(t)) if is_exception(t) => Some(false),
        _ => None,
    }
}

/// The BCL exception type a constructor token belongs to.
fn exception_ctor_type(token: &MemberToken) -> Option<SystemType> {
    if !token.is_ctor() {
        return None;
    }
    let MemberToken::MemberRef(r) = token else {
        return None;
    };
    let r = r.get();
    let MemberRefParent::TypeRef(parent) = &r.parent else {
        return None;
    };
    let known = parent.get().well_known();
    match known? {
        WellKnown::System(ty) if is_exception(ty) => Some(ty),
        _ => None,
    }
}

/// The BCL exception type `insn` (a `newobj` or base-constructor `call`)
/// constructs.
pub(crate) fn exception_ctor(insn: &Instruction) -> Option<SystemType> {
    match &insn.operand {
        Operand::Token(token) => exception_ctor_type(token),
        _ => None,
    }
}

/// Pops a BCL exception constructor's arguments and builds the exception.
fn pop_exception(
    ty: SystemType,
    emu: &mut Emulator,
    insn: &Instruction,
) -> Option<ExceptionObject> {
    let params = callee_sig(insn)?.params;
    let mut args: Vec<Value> = (0..params.len()).map(|_| emu.pop()).collect();
    args.reverse();
    // These take a parameter or object name first, not a message.
    let name_first = matches!(
        ty,
        SystemType::ArgumentNullException
            | SystemType::ArgumentOutOfRangeException
            | SystemType::ObjectDisposedException
    );
    let text = |v: &Value| match v {
        Value::Str(s) => Some(s.clone()),
        _ => None,
    };
    let message = match params.as_slice() {
        [s] if *s == TypeSig::STRING && !name_first => text(&args[0]),
        // `(string message, Exception inner)`, on every exception type.
        [s, TypeSig::Class(_)] if *s == TypeSig::STRING => text(&args[0]),
        // The other shapes either name a parameter, whose text .NET Framework
        // and .NET Core append differently, or leave the default message.
        _ => None,
    };
    Some(ExceptionObject { ty, message })
}

/// The BCL exception the runtime itself throws (a failed cast, a division
/// by zero), with its default message.
pub(crate) fn runtime(ty: SystemType) -> Value {
    Value::Native(Native::new(ExceptionObject { ty, message: None }))
}

/// `newobj` of a BCL exception type.
pub(crate) fn construct(ty: SystemType, insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let exception = pop_exception(ty, emu, insn)?;
    emu.push(Value::Native(Native::new(exception)));
    Some(())
}

/// The base constructor call (`call Exception::.ctor`) of an in-module type
/// deriving from a BCL exception: the instance keeps the BCL part.
pub(crate) fn base_ctor(ty: SystemType, insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let exception = pop_exception(ty, emu, insn)?;
    let Value::Object(object) = emu.pop() else {
        return None;
    };
    object.borrow_mut().native_base = Some(Native::new(exception));
    Some(())
}

/// The BCL exception part of a value: a BCL exception itself, or an in-module
/// exception's base.
pub(crate) fn exception_of(value: &Value) -> Option<ExceptionObject> {
    let native = match value {
        Value::Native(n) => n.clone(),
        Value::Object(o) => o.borrow().native_base.clone()?,
        _ => return None,
    };
    native.with(|e: &ExceptionObject| e.clone())
}

/// `Exception.Message`: the text when known, else unknown.
pub(crate) fn get_message(emu: &mut Emulator) -> Option<()> {
    let receiver = emu.pop();
    let message = exception_of(&receiver)
        .and_then(|e| e.message)
        .map_or(Value::Unknown, Value::Str);
    emu.push(message);
    Some(())
}

/// A thrown value, described for a report: `System.FormatException: bad
/// input`.
pub(crate) fn describe(value: &Value) -> String {
    let exception = exception_of(value);
    let name = match (value, &exception) {
        (Value::Object(o), _) => o.borrow().ty.get().full_name(),
        (_, Some(e)) => {
            let (namespace, name) = WellKnown::System(e.ty).full_name();
            format!("{namespace}.{name}")
        }
        _ => return "an exception of unknown type".into(),
    };
    match exception.and_then(|e| e.message) {
        Some(message) => format!("{name}: {message}"),
        None => name,
    }
}
