//! `Exception`, `ExceptionDispatchInfo`, and the constructors every BCL exception type shares, with
//! [`ExceptionConstructor`] to treat them alike.

use super::super::{SystemRuntimeExceptionServicesType, SystemType};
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
}

/// The constructors every BCL exception type has: `()`, `(string)` and
/// `(string, Exception)`. The single string is the message, except on
/// `ArgumentNullException`, `ArgumentOutOfRangeException` and
/// `ObjectDisposedException`, where it names the parameter or object.
macro_rules! exception_constructors {
    ($($ty:ident => $group:ident),* $(,)?) => {$(
        #[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
        #[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
        #[allow(non_camel_case_types, missing_docs)]
        #[registry(on = SystemType::$ty, member_of = WellKnownMethod::$ty)]
        pub enum $group {
            #[sig(ctor ".ctor" () -> void)]
            New,
            #[sig(ctor ".ctor" (string) -> void)]
            NewMessage,
            #[sig(ctor ".ctor" (string, { SystemType::Exception }) -> void)]
            NewInner,
        }

        impl From<$group> for ExceptionConstructorKind {
            fn from(method: $group) -> Self {
                match method {
                    $group::New => Self::New,
                    $group::NewMessage => Self::NewMessage,
                    $group::NewInner => Self::NewInner,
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
                        (SystemType::Exception, ExceptionConstructorKind::New)
                    }
                    WellKnownMethod::Exception(ExceptionMethod::NewMessage) => {
                        (SystemType::Exception, ExceptionConstructorKind::NewMessage)
                    }
                    WellKnownMethod::Exception(ExceptionMethod::NewInner) => {
                        (SystemType::Exception, ExceptionConstructorKind::NewInner)
                    }
                    $(WellKnownMethod::$ty(m) => (SystemType::$ty, m.into()),)*
                    other => return Err(other),
                };
                Ok(Self { exception, kind })
            }
        }

        impl ExceptionConstructor {
            /// The catalog method for this constructor, or `None` when the catalog
            /// has no constructors for `exception`.
            pub fn method(self) -> Option<WellKnownMethod> {
                use ExceptionConstructorKind as K;
                Some(match self.exception {
                    SystemType::Exception => WellKnownMethod::Exception(match self.kind {
                        K::New => ExceptionMethod::New,
                        K::NewMessage => ExceptionMethod::NewMessage,
                        K::NewInner => ExceptionMethod::NewInner,
                    }),
                    $(SystemType::$ty => WellKnownMethod::$ty(match self.kind {
                        K::New => $group::New,
                        K::NewMessage => $group::NewMessage,
                        K::NewInner => $group::NewInner,
                    }),)*
                    _ => return None,
                })
            }
        }
    };
}

/// A constructor of a BCL exception type, by its exception type and its shape,
/// so one match handles the same constructor of every exception type.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ExceptionConstructor {
    /// The exception type it constructs.
    pub exception: SystemType,
    /// Which of its constructors it is.
    pub kind: ExceptionConstructorKind,
}

/// The constructors every BCL exception type has.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ExceptionConstructorKind {
    /// `()`: the type's default message.
    New,
    /// `(string)`: the message, or the parameter or object name on
    /// `ArgumentNullException`, `ArgumentOutOfRangeException` and
    /// `ObjectDisposedException`.
    NewMessage,
    /// `(string message, Exception inner)`.
    NewInner,
}

exception_constructors! {
    SystemException => SystemExceptionMethod,
    AggregateException => AggregateExceptionMethod,
    ArgumentException => ArgumentExceptionMethod,
    ArgumentNullException => ArgumentNullExceptionMethod,
    ArgumentOutOfRangeException => ArgumentOutOfRangeExceptionMethod,
    InvalidOperationException => InvalidOperationExceptionMethod,
    NotSupportedException => NotSupportedExceptionMethod,
    NotImplementedException => NotImplementedExceptionMethod,
    FormatException => FormatExceptionMethod,
    NullReferenceException => NullReferenceExceptionMethod,
    IndexOutOfRangeException => IndexOutOfRangeExceptionMethod,
    InvalidCastException => InvalidCastExceptionMethod,
    ArithmeticException => ArithmeticExceptionMethod,
    OverflowException => OverflowExceptionMethod,
    DivideByZeroException => DivideByZeroExceptionMethod,
    TimeoutException => TimeoutExceptionMethod,
    ObjectDisposedException => ObjectDisposedExceptionMethod,
}
