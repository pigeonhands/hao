//! `Exception`, `ExceptionDispatchInfo`, and the constructors every BCL exception type shares, with
//! [`ExceptionConstructor`] to treat them alike.

use super::super::{
    SystemCollectionsGenericType, SystemIoType, SystemRuntimeCompilerServicesType,
    SystemRuntimeExceptionServicesType, SystemThreadingTasksType, SystemType, WellKnown,
};
use super::WellKnownMethod;
use crate::MethodRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemType::Exception, member_of = WellKnownMethod::Exception)]
pub enum ExceptionMethod {
    #[sig(instance "get_HResult" () -> i32)]
    GetHResult,
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(ctor ".ctor" (string) -> void)]
    NewMessage,
    #[sig(ctor ".ctor" (string, { SystemType::Exception }) -> void)]
    NewInner,
    #[sig(virtual "get_Message" () -> string)]
    GetMessage,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemRuntimeExceptionServicesType::ExceptionDispatchInfo, member_of = WellKnownMethod::ExceptionDispatchInfo)]
pub enum ExceptionDispatchInfoMethod {
    /// Rethrows an exception, keeping the stack trace it was caught with.
    #[sig(static "Throw" ({ SystemType::Exception }) -> void)]
    Throw,
    /// Keeps an exception with its stack trace, for [`ThrowCaptured`](Self::ThrowCaptured).
    #[sig(static "Capture" ({ SystemType::Exception }) -> { SystemRuntimeExceptionServicesType::ExceptionDispatchInfo })]
    Capture,
    /// The instance `Throw()`: rethrows what [`Capture`](Self::Capture) kept.
    /// .NET Framework and Mono have no static [`Throw`](Self::Throw).
    #[sig(instance "Throw" () -> void)]
    ThrowCaptured,
}

/// The constructors every BCL exception type has: `()`, `(string)` and
/// `(string, Exception)`. The single string is the message, except on
/// `ArgumentNullException`, `ArgumentOutOfRangeException` and
/// `ObjectDisposedException`, where it names the parameter or object.
///
/// A type with more constructors lists them in braces after its group; each
/// is named as the [`ExceptionConstructorKind`] it is.
macro_rules! exception_constructors {
    ($($types:ident :: $ty:ident => $group:ident $({
        $(#[sig($($extra_sig:tt)*)] $extra:ident),* $(,)?
    })?),* $(,)?) => {$(
        #[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
        #[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
        #[allow(non_camel_case_types, missing_docs)]
        #[registry(on = $types::$ty, member_of = WellKnownMethod::$ty)]
        pub enum $group {
            #[sig(ctor ".ctor" () -> void)]
            New,
            #[sig(ctor ".ctor" (string) -> void)]
            NewMessage,
            #[sig(ctor ".ctor" (string, { SystemType::Exception }) -> void)]
            NewInner,
            $($(#[sig($($extra_sig)*)] $extra,)*)?
        }

        impl From<$group> for ExceptionConstructorKind {
            fn from(method: $group) -> Self {
                match method {
                    $group::New => Self::New,
                    $group::NewMessage => Self::NewMessage,
                    $group::NewInner => Self::NewInner,
                    $($($group::$extra => Self::$extra,)*)?
                }
            }
        }
    )*

        impl TryFrom<WellKnownMethod> for ExceptionConstructor {
            type Error = WellKnownMethod;

            /// The exception constructor `method` is, whatever its exception type.
            fn try_from(method: WellKnownMethod) -> Result<Self, Self::Error> {
                let (exception, kind) = match method {
                    WellKnownMethod::Exception(ExceptionMethod::New) => {
                        (SystemType::Exception.into(), ExceptionConstructorKind::New)
                    }
                    WellKnownMethod::Exception(ExceptionMethod::NewMessage) => {
                        (SystemType::Exception.into(), ExceptionConstructorKind::NewMessage)
                    }
                    WellKnownMethod::Exception(ExceptionMethod::NewInner) => {
                        (SystemType::Exception.into(), ExceptionConstructorKind::NewInner)
                    }
                    $(WellKnownMethod::$ty(m) => ($types::$ty.into(), m.into()),)*
                    other => return Err(other),
                };
                Ok(Self { exception, kind })
            }
        }

        impl ExceptionConstructor {
            /// The catalog method for this constructor, or `None` when the catalog
            /// has no such constructor for `exception` (its type isn't cataloged,
            /// or it lacks that overload, as `InvalidOperationException` has no
            /// parameter-name constructor).
            pub fn method(self) -> Option<WellKnownMethod> {
                use ExceptionConstructorKind as K;
                if self.exception == WellKnown::from(SystemType::Exception) {
                    return Some(WellKnownMethod::Exception(match self.kind {
                        K::New => ExceptionMethod::New,
                        K::NewMessage => ExceptionMethod::NewMessage,
                        K::NewInner => ExceptionMethod::NewInner,
                        K::NewMessageParamName
                        | K::NewMessageParamNameInner
                        | K::NewParamNameMessage
                        | K::NewParamNameValueMessage
                        | K::NewUnmatchedValue => return None,
                    }));
                }
                $(if self.exception == WellKnown::from($types::$ty) {
                    return Some(WellKnownMethod::$ty(
                        #[allow(unreachable_patterns)] // a type may have every overload
                        match self.kind {
                            K::New => $group::New,
                            K::NewMessage => $group::NewMessage,
                            K::NewInner => $group::NewInner,
                            $($(K::$extra => $group::$extra,)*)?
                            _ => return None,
                        }
                    ));
                })*
                None
            }
        }
    };
}

/// A constructor of a BCL exception type, by its exception type and its shape,
/// so one match handles the same constructor of every exception type.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ExceptionConstructor {
    /// The exception type it constructs.
    pub exception: WellKnown,
    /// Which of its constructors it is.
    pub kind: ExceptionConstructorKind,
}

/// The constructors of BCL exception types: the first three every type has,
/// the rest only the argument exceptions (and `ObjectDisposedException`).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
pub enum ExceptionConstructorKind {
    /// `()`: the type's default message.
    New,
    /// `(string)`: the message, or the parameter or object name on
    /// `ArgumentNullException`, `ArgumentOutOfRangeException` and
    /// `ObjectDisposedException`.
    NewMessage,
    /// `(string message, Exception inner)`.
    NewInner,
    /// `(string message, string paramName)`: `ArgumentException`.
    NewMessageParamName,
    /// `(string message, string paramName, Exception inner)`: `ArgumentException`.
    NewMessageParamNameInner,
    /// `(string paramName, string message)`: `ArgumentNullException` and
    /// `ArgumentOutOfRangeException`; `(string objectName, string message)` on
    /// `ObjectDisposedException`.
    NewParamNameMessage,
    /// `(string paramName, object actualValue, string message)`:
    /// `ArgumentOutOfRangeException`.
    NewParamNameValueMessage,
    /// `(object unmatchedValue)`: `SwitchExpressionException`, the value no
    /// arm of a `switch` expression matched.
    NewUnmatchedValue,
}

exception_constructors! {
    SystemType::SystemException => SystemExceptionMethod,
    SystemType::AggregateException => AggregateExceptionMethod,
    SystemType::ArgumentException => ArgumentExceptionMethod {
        #[sig(ctor ".ctor" (string, string) -> void)]
        NewMessageParamName,
        #[sig(ctor ".ctor" (string, string, { SystemType::Exception }) -> void)]
        NewMessageParamNameInner,
    },
    SystemType::ArgumentNullException => ArgumentNullExceptionMethod {
        #[sig(ctor ".ctor" (string, string) -> void)]
        NewParamNameMessage,
    },
    SystemType::ArgumentOutOfRangeException => ArgumentOutOfRangeExceptionMethod {
        #[sig(ctor ".ctor" (string, string) -> void)]
        NewParamNameMessage,
        #[sig(ctor ".ctor" (string, object, string) -> void)]
        NewParamNameValueMessage,
    },
    SystemType::InvalidOperationException => InvalidOperationExceptionMethod,
    SystemType::NotSupportedException => NotSupportedExceptionMethod,
    SystemType::NotImplementedException => NotImplementedExceptionMethod,
    SystemType::FormatException => FormatExceptionMethod,
    SystemType::NullReferenceException => NullReferenceExceptionMethod,
    SystemType::IndexOutOfRangeException => IndexOutOfRangeExceptionMethod,
    SystemType::InvalidCastException => InvalidCastExceptionMethod,
    SystemType::ArithmeticException => ArithmeticExceptionMethod,
    SystemType::OverflowException => OverflowExceptionMethod,
    SystemType::DivideByZeroException => DivideByZeroExceptionMethod,
    SystemType::TimeoutException => TimeoutExceptionMethod,
    SystemType::ObjectDisposedException => ObjectDisposedExceptionMethod {
        #[sig(ctor ".ctor" (string, string) -> void)]
        NewParamNameMessage,
    },
    SystemType::OperationCanceledException => OperationCanceledExceptionMethod,
    SystemThreadingTasksType::TaskCanceledException => TaskCanceledExceptionMethod,
    SystemCollectionsGenericType::KeyNotFoundException => KeyNotFoundExceptionMethod,
    SystemIoType::IOException => IOExceptionMethod,
    SystemIoType::FileNotFoundException => FileNotFoundExceptionMethod,
    SystemIoType::DirectoryNotFoundException => DirectoryNotFoundExceptionMethod,
    SystemIoType::InvalidDataException => InvalidDataExceptionMethod,
    SystemRuntimeCompilerServicesType::SwitchExpressionException => SwitchExpressionExceptionMethod {
        #[sig(ctor ".ctor" (object) -> void)]
        NewUnmatchedValue,
    },
}
