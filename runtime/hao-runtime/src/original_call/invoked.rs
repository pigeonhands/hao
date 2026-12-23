//! The original called through Mono's own invoke of the method, which takes
//! each value by address: a struct and any number of arguments go like any
//! other.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use native::{StructValue, Type, Value};

use super::{
    integer_bits, integer_from_bits, is_integer_or_address, HookedType, OriginalArgument,
    OriginalOutcome, OriginalResult,
};
use crate::invoked_method::{
    CallOfOriginal, GivenArgument, InvokedMethod, PassedType, ReturnedValue,
};
use crate::{Error, ManagedMethodName, ObjectHandle, Result, Runtime};

/// A prepared invoke of a hooked method.
#[derive(Debug)]
pub(super) struct InvokedOriginal {
    method: Arc<InvokedMethod>,
    /// Tells this hook's calls of its original from another's.
    hook: CallOfOriginal,
}

impl InvokedOriginal {
    /// The invoke of `name`, whose hook has these types, or why there is
    /// none.
    pub(super) fn new(
        runtime: &Runtime,
        name: &ManagedMethodName,
        parameters: &[HookedType],
        returns: &HookedType,
    ) -> Result<Self> {
        static HOOKS: AtomicUsize = AtomicUsize::new(1);
        let method = runtime.0.invoked_method(name)?;
        if method.argument_count() != parameters.len() {
            return Err(Error::Other(format!(
                "the method takes {} arguments and the hook has {}",
                method.argument_count(),
                parameters.len()
            )));
        }
        method.check_argument_count()?;
        for (index, hooked) in parameters.iter().enumerate() {
            let own = method.argument_type(index);
            // The instance of a method on a struct is the struct's address.
            let is_address = matches!(hooked, HookedType::Value(Type::Pointer));
            let is_instance = method.is_instance && index == 0;
            if !(own.is_some_and(|own| is_same_kind(own, hooked)) || is_instance && is_address) {
                return Err(Error::Other(format!(
                    "parameter {index} is {own:?} in the method's signature, which can't be \
                     passed from {hooked:?}"
                )));
            }
        }
        // A hook that has the method return nothing reads no result.
        let is_read = *returns != HookedType::Value(Type::Void);
        if is_read && !method.returns.is_some_and(|own| is_same_kind(own, returns)) {
            return Err(Error::Other(format!(
                "the method returns {:?}, which can't be read as {returns:?}",
                method.returns
            )));
        }
        // The method is hooked, so it has code: this only looks it up.
        let code = match name.param_count.map(i32::try_from) {
            None => {
                runtime.method_pointer_from_loaded(&name.assembly, &name.type_name, &name.method)
            }
            Some(Ok(count)) => runtime.find_method_from_loaded(
                &name.assembly,
                &name.type_name,
                &name.method,
                count,
            ),
            Some(Err(error)) => Err(Error::Other(error.to_string())),
        }? as usize;
        Ok(Self {
            method,
            hook: CallOfOriginal {
                hook: HOOKS.fetch_add(1, Ordering::Relaxed),
                code,
            },
        })
    }

    pub(super) fn let_through(&self) -> bool {
        self.hook.takes_entry()
    }

    /// # Safety
    /// As for [`OriginalCall::call`](super::OriginalCall::call), with the
    /// arguments checked.
    pub(super) unsafe fn call(
        &self,
        runtime: &Runtime,
        arguments: &[OriginalArgument<'_>],
        returns: &HookedType,
    ) -> Result<OriginalOutcome> {
        let given = arguments
            .iter()
            .map(|argument| {
                Ok(match argument {
                    OriginalArgument::Object(handle) => GivenArgument::Object(handle),
                    OriginalArgument::Value(Value::F32(value)) => GivenArgument::Float32(*value),
                    OriginalArgument::Value(Value::F64(value)) => GivenArgument::Float64(*value),
                    OriginalArgument::Value(Value::Struct(value)) => {
                        GivenArgument::Struct(value.bytes())
                    }
                    OriginalArgument::Value(value) => {
                        GivenArgument::Integer(integer_bits(value).ok_or_else(|| {
                            Error::Other(format!("{value:?} can't be passed to a method"))
                        })?)
                    }
                })
            })
            .collect::<Result<Vec<GivenArgument<'_>>>>()?;
        // SAFETY: the caller's contract; the types were compared with the
        // method's when this was made.
        let outcome = unsafe {
            self.method
                .invoke(runtime, &given, Some(self.hook), |returned| {
                    result_as(runtime, returned, returns)
                })
        }?;
        Ok(match outcome {
            Ok(result) => OriginalOutcome::Returned(result),
            Err(caught) => OriginalOutcome::Threw(caught),
        })
    }
}

/// Whether a value the method has as `own` can be passed from and read as
/// `hooked`.
fn is_same_kind(own: PassedType, hooked: &HookedType) -> bool {
    match (own, hooked) {
        (PassedType::Object, HookedType::Object) => true,
        (
            PassedType::Object | PassedType::Address | PassedType::Integer { .. },
            HookedType::Value(ty),
        ) => is_integer_or_address(ty),
        (PassedType::Float32 | PassedType::Float64, HookedType::Value(ty)) => ty.is_float(),
        // A struct of one integer (a mask, an id) is passed as the integer,
        // and a hook may have it as that.
        (PassedType::Struct { size }, HookedType::Value(ty)) => {
            (matches!(ty, Type::Struct(_)) || is_integer_or_address(ty)) && ty.size() == size
        }
        (
            PassedType::Address
            | PassedType::Integer { .. }
            | PassedType::Float32
            | PassedType::Float64
            | PassedType::Struct { .. },
            HookedType::Object,
        ) => false,
    }
}

/// What the method returned as the hook's type for it, which is of the
/// [same kind](is_same_kind).
fn result_as(
    runtime: &Runtime,
    returned: ReturnedValue<'_>,
    returns: &HookedType,
) -> Result<OriginalResult> {
    let ty = match (returns, &returned) {
        (HookedType::Object, ReturnedValue::Object(0)) => {
            // SAFETY: 0 is the handle for `null`, which owns nothing.
            return Ok(OriginalResult::Object(unsafe {
                ObjectHandle::from_raw(runtime, 0)
            }));
        }
        (HookedType::Object, ReturnedValue::Object(address)) => {
            // SAFETY: the runtime just returned the address to this thread,
            // which it takes for one running managed code.
            return unsafe { ObjectHandle::from_object_address(runtime, *address) }
                .map(OriginalResult::Object);
        }
        (HookedType::Value(Type::Void), _) => return Ok(OriginalResult::Value(Value::Void)),
        (HookedType::Value(ty), _) => Some(ty),
        (HookedType::Object, _) => None,
    };
    let value = match (returned, ty) {
        (ReturnedValue::Object(address), Some(ty)) => integer_from_bits(ty, address as u64),
        (ReturnedValue::Integer(bits), Some(ty)) => integer_from_bits(ty, bits),
        (ReturnedValue::Float32(value), Some(Type::F64)) => Value::F64(value.into()),
        (ReturnedValue::Float32(value), Some(_)) => Value::F32(value),
        (ReturnedValue::Float64(value), Some(Type::F32)) => Value::F32(value as f32),
        (ReturnedValue::Float64(value), Some(_)) => Value::F64(value),
        (ReturnedValue::Struct(bytes), Some(Type::Struct(ty))) => Value::Struct(
            StructValue::new(ty.clone(), bytes.to_vec())
                .map_err(|error| Error::Other(error.to_string()))?,
        ),
        (ReturnedValue::Struct(bytes), Some(ty))
            if is_integer_or_address(ty) && bytes.len() == ty.size() =>
        {
            // SAFETY: `bytes` holds as many as the type has, and any bits
            // are a value of it.
            unsafe { Value::read(ty, bytes.as_ptr().cast()) }
        }
        (ReturnedValue::Nothing | ReturnedValue::Struct(_), Some(_)) | (_, None) => {
            return Err(Error::Other(format!(
                "the method did not return a {returns:?}"
            )))
        }
    };
    Ok(OriginalResult::Value(value))
}
