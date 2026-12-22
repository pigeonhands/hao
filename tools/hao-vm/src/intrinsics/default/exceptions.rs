//! BCL exceptions: `new InvalidOperationException("…")`, the base constructor
//! an in-module exception type calls, `Exception.Message`, and the BCL
//! exception hierarchy `catch` clauses match against.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{
    ExceptionConstructor, ExceptionConstructorKind, SystemCollectionsGenericType, SystemIoType,
    SystemRuntimeCompilerServicesType, SystemThreadingTasksType, SystemType, WellKnown,
};

use crate::emul::Emulator;
use crate::value::{Native, NativeObject, Value, VmString};

/// An instance of a BCL exception type.
#[derive(Debug, Clone)]
pub struct ExceptionObject {
    /// The exception's type.
    pub ty: WellKnown,
    /// Its `Message`, when the constructor's arguments decide it; `None` for
    /// the type's default message (runtime- and culture-dependent text).
    pub message: Option<VmString>,
}

impl NativeObject for ExceptionObject {
    fn type_name(&self) -> &'static str {
        "Exception"
    }
}

/// The base type of a BCL exception type; `None` for `System.Exception` itself
/// and for a type that isn't a BCL exception this table knows.
pub(crate) fn parent(ty: WellKnown) -> Option<WellKnown> {
    use SystemType as S;
    let system = |t: SystemType| Some(WellKnown::System(t));
    match ty {
        WellKnown::System(system_type) => match system_type {
            S::SystemException | S::AggregateException => system(S::Exception),
            S::ArgumentException
            | S::InvalidOperationException
            | S::NotSupportedException
            | S::NotImplementedException
            | S::FormatException
            | S::NullReferenceException
            | S::IndexOutOfRangeException
            | S::InvalidCastException
            | S::ArithmeticException
            | S::TimeoutException
            | S::OperationCanceledException
            | S::TypeInitializationException => system(S::SystemException),
            S::ArgumentNullException | S::ArgumentOutOfRangeException => {
                system(S::ArgumentException)
            }
            S::OverflowException | S::DivideByZeroException => system(S::ArithmeticException),
            S::ObjectDisposedException => system(S::InvalidOperationException),
            _ => None,
        },
        WellKnown::SystemThreadingTasks(SystemThreadingTasksType::TaskCanceledException) => {
            system(S::OperationCanceledException)
        }
        WellKnown::SystemCollectionsGeneric(SystemCollectionsGenericType::KeyNotFoundException) => {
            system(S::SystemException)
        }
        WellKnown::SystemIo(SystemIoType::IOException | SystemIoType::InvalidDataException) => {
            system(S::SystemException)
        }
        WellKnown::SystemIo(
            SystemIoType::FileNotFoundException | SystemIoType::DirectoryNotFoundException,
        ) => Some(WellKnown::SystemIo(SystemIoType::IOException)),
        WellKnown::SystemRuntimeCompilerServices(
            SystemRuntimeCompilerServicesType::SwitchExpressionException,
        ) => system(S::InvalidOperationException),
        _ => None,
    }
}

/// Whether `ty` is a BCL exception type this module models.
pub(crate) fn is_exception(ty: WellKnown) -> bool {
    ty == WellKnown::System(SystemType::Exception) || parent(ty).is_some()
}

/// Whether an instance of the BCL exception type `ty` is a `target`: `target`
/// is `ty` or one of its bases, or `System.Object`.
fn bcl_instance_of(ty: WellKnown, target: &TypeDefOrRef) -> bool {
    if target.is_system_type(SystemType::Object) {
        return true;
    }
    let Some(target) = target.well_known() else {
        return false;
    };
    let mut level = Some(ty);
    while let Some(t) = level {
        if t == target {
            return true;
        }
        level = parent(t);
    }
    false
}

/// Whether an instance of the BCL exception type `ty` is a `target`, when that
/// is known: no for an in-module type or an unrelated BCL exception type,
/// unknown for another BCL type (an interface such as `ISerializable`).
pub(crate) fn exception_instance_of(ty: WellKnown, target: &TypeDefOrRef) -> Option<bool> {
    if bcl_instance_of(ty, target) {
        return Some(true);
    }
    if matches!(target, TypeDefOrRef::TypeDef(_)) || target.resolve().is_some() {
        return Some(false);
    }
    match target.well_known() {
        Some(known) if is_exception(known) => Some(false),
        _ => None,
    }
}

/// Pops a BCL exception constructor's arguments and builds the exception.
fn pop_exception(
    ctor: ExceptionConstructor,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<ExceptionObject> {
    use ExceptionConstructorKind as K;
    let params = callee.method_sig()?.params;
    let args = emu.pop_many(params.len());
    // These take a parameter or object name as their single string, not a
    // message.
    let name_only = matches!(
        ctor.exception,
        WellKnown::System(
            SystemType::ArgumentNullException
                | SystemType::ArgumentOutOfRangeException
                | SystemType::ObjectDisposedException
        )
    );
    let text = |v: &Value| match v {
        Value::Str(s) => Some(s.clone()),
        _ => None,
    };
    let message = match ctor.kind {
        K::NewMessage if !name_only => text(&args[0]),
        K::NewInner => text(&args[0]),
        // The type's default message: runtime- and culture-dependent text.
        K::New | K::NewMessage => None,
        // The message with the parameter or object name (and the actual
        // value) appended, which .NET Framework and .NET Core word
        // differently: left unknown.
        K::NewMessageParamName
        | K::NewMessageParamNameInner
        | K::NewParamNameMessage
        | K::NewParamNameValueMessage => None,
        // The default message with the unmatched value appended: left unknown.
        K::NewUnmatchedValue => None,
    };
    Some(ExceptionObject {
        ty: ctor.exception,
        message,
    })
}

/// The BCL exception the runtime itself throws (a failed cast, a division
/// by zero), with its default message.
pub(crate) fn runtime(ty: impl Into<WellKnown>) -> Value {
    Value::Native(Native::new(ExceptionObject {
        ty: ty.into(),
        message: None,
    }))
}

/// A BCL exception the runtime throws with this message.
pub(crate) fn with_message(ty: impl Into<WellKnown>, message: &str) -> Value {
    Value::Native(Native::new(ExceptionObject {
        ty: ty.into(),
        message: Some(message.into()),
    }))
}

/// `newobj` of a BCL exception type.
pub(crate) fn construct(
    ctor: ExceptionConstructor,
    callee: &MemberToken,
    emu: &mut Emulator,
) -> Option<()> {
    let exception = pop_exception(ctor, emu, callee)?;
    emu.push(Value::Native(Native::new(exception)));
    Some(())
}

/// The base constructor call (`call Exception::.ctor`) of an in-module type
/// deriving from a BCL exception: the instance keeps the BCL part.
pub(crate) fn base_ctor(
    ctor: ExceptionConstructor,
    callee: &MemberToken,
    emu: &mut Emulator,
) -> Option<()> {
    let exception = pop_exception(ctor, emu, callee)?;
    let Value::Object(object) = emu.pop() else {
        return None;
    };
    object.borrow_mut().native_base = Some(Native::new(exception));
    Some(())
}

/// Whether `value` is an `OperationCanceledException` (a
/// `TaskCanceledException` included): `None` when its type isn't known.
pub(crate) fn is_cancellation(value: &Value) -> Option<bool> {
    let mut level = Some(exception_of(value)?.ty);
    while let Some(ty) = level {
        if ty == WellKnown::System(SystemType::OperationCanceledException) {
            return Some(true);
        }
        level = parent(ty);
    }
    Some(false)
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
            let (namespace, name) = e.ty.full_name();
            format!("{namespace}.{name}")
        }
        _ => return "an exception of unknown type".into(),
    };
    match exception.and_then(|e| e.message) {
        Some(message) => format!("{name}: {}", message.to_string_lossy()),
        None => name,
    }
}
