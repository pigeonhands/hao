//! Calls of a Mono method through the runtime's own invoke, as the method's
//! signature says each argument is passed.

use std::{cell::Cell, hint::black_box};

use crate::caught_exception::InvokeMethodOutcome;
use crate::{
    Backend, CaughtException, Error, HandleCallArgument, HandleCallResult, HandleCallResultKind,
    InvokeArg, MethodHandle, ObjectHandle, Result, Runtime,
};

/// The most arguments one invoke passes, the instance included: their
/// addresses are held in an array on the calling thread's stack.
const MAX_ARGUMENTS: usize = 64;

/// How a parameter or a result is passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PassedType {
    /// A reference: the object's address itself.
    Object,
    /// A `ref` or a pointer: the address it is.
    Address,
    /// An integer, a boolean, a character or an enum, by the address of its
    /// `size` bytes.
    Integer { size: usize, is_signed: bool },
    /// A `float`, by its address.
    Float32,
    /// A `double`, by its address.
    Float64,
    /// Any other value type, by the address of its `size` bytes.
    Struct { size: usize },
}

/// A method and what its signature says.
#[derive(Debug)]
pub(crate) struct InvokedMethod {
    pub(crate) handle: MethodHandle,
    /// The method's name, for errors.
    pub(crate) name: String,
    pub(crate) is_instance: bool,
    /// The declared parameters, not the instance.
    pub(crate) parameters: Vec<PassedType>,
    /// `None` for a method returning nothing.
    pub(crate) returns: Option<PassedType>,
}

/// One argument given for a call.
#[derive(Clone, Copy)]
pub(crate) enum GivenArgument<'a> {
    Object(&'a ObjectHandle),
    /// An integer extended to 64 bits, or an address.
    Integer(u64),
    Float32(f32),
    Float64(f64),
    /// A struct's bytes.
    Struct(&'a [u8]),
}

impl<'a> From<HandleCallArgument<'a>> for GivenArgument<'a> {
    fn from(argument: HandleCallArgument<'a>) -> Self {
        match argument {
            HandleCallArgument::Handle(handle) => GivenArgument::Object(handle),
            HandleCallArgument::Integer(value) => GivenArgument::Integer(value),
            HandleCallArgument::Float32(value) => GivenArgument::Float32(value),
            HandleCallArgument::Float64(value) => GivenArgument::Float64(value),
        }
    }
}

/// What an invoke returned, read as the method's return type.
pub(crate) enum ReturnedValue<'a> {
    Nothing,
    /// The address of an object, or 0. It is the object's while the thread
    /// stays in the runtime's hands.
    Object(usize),
    /// An integer extended to 64 bits as its type is signed or not.
    Integer(u64),
    Float32(f32),
    Float64(f64),
    /// A struct's bytes, in the box the runtime made of it.
    Struct(&'a [u8]),
}

/// A value's bytes, kept until the call is over.
#[derive(Clone, Copy)]
enum Bytes<'a> {
    /// No value: the argument is an address.
    None,
    Scalar([u8; 8], usize),
    Struct(&'a [u8]),
}

thread_local! {
    /// The call whose hook this thread has yet to enter.
    static ENTERING: Cell<Option<CallOfOriginal>> = const { Cell::new(None) };
}

/// Names the hook whose hooked method an invoke calls, so that the hook can
/// tell that entry from any other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CallOfOriginal {
    /// Any value that no other hook has.
    pub(crate) hook: usize,
    /// Where the hooked method's code starts.
    pub(crate) code: usize,
}

impl CallOfOriginal {
    /// Whether this entry of the hook is the call an invoke is making of the
    /// hooked method. Only the first entry after the invoke starts is: a
    /// call the method makes of itself is a call like any other.
    pub(crate) fn takes_entry(self) -> bool {
        let is_entered = ENTERING.get() == Some(self);
        if is_entered {
            ENTERING.set(None);
        }
        is_entered
    }

    /// Whether an invoke of this thread is calling the method whose code
    /// starts at `code`, and has not reached the hook that made it.
    pub(crate) fn is_entering(code: usize) -> bool {
        ENTERING.get().is_some_and(|entering| entering.code == code)
    }
}

/// Puts back what was being entered when an invoke ends, however it ends.
struct RestoreEntering(Option<CallOfOriginal>);

impl Drop for RestoreEntering {
    fn drop(&mut self) {
        ENTERING.set(self.0);
    }
}

fn refused(why: String) -> Error {
    Error::Other(why)
}

impl InvokedMethod {
    /// Whether every argument and the result fit a 64-bit slot.
    pub(crate) fn has_no_struct(&self) -> bool {
        !self
            .parameters
            .iter()
            .chain(&self.returns)
            .any(|ty| matches!(ty, PassedType::Struct { .. }))
    }

    /// The type of argument `index`, counted from the instance: `None` for
    /// one the method does not have.
    pub(crate) fn argument_type(&self, index: usize) -> Option<PassedType> {
        match (self.is_instance, index) {
            (true, 0) => Some(PassedType::Object),
            (true, _) => self.parameters.get(index - 1).copied(),
            (false, _) => self.parameters.get(index).copied(),
        }
    }

    /// How many arguments the method takes, its instance included.
    pub(crate) fn argument_count(&self) -> usize {
        usize::from(self.is_instance) + self.parameters.len()
    }

    /// [`Error::TooManyArguments`] for a method that takes more than an
    /// invoke passes here.
    pub(crate) fn check_argument_count(&self) -> Result<()> {
        crate::handle_call::check_argument_count(self.argument_count(), MAX_ARGUMENTS)
    }

    /// Invokes the method with `arguments` and reads its result as
    /// `result_kind`.
    ///
    /// # Safety
    /// The arguments are the method's: each object of a type its parameter
    /// accepts, each address valid for it. A `String` result is asked only
    /// of a method that returns a string.
    pub(crate) unsafe fn call(
        &self,
        runtime: &Runtime,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallResult> {
        let given: Vec<GivenArgument<'_>> = arguments.iter().copied().map(Into::into).collect();
        // SAFETY: the caller's contract.
        let outcome = unsafe {
            self.invoke(runtime, &given, None, |returned| {
                self.result_as(runtime, returned, result_kind)
            })
        }?;
        outcome.map_err(CaughtException::into_error)
    }

    fn result_as(
        &self,
        runtime: &Runtime,
        returned: ReturnedValue<'_>,
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallResult> {
        use HandleCallResultKind as Kind;
        Ok(match (result_kind, returned) {
            (Kind::Nothing, _) => HandleCallResult::Nothing,
            // A method returning nothing leaves nothing to read.
            (Kind::Integer, ReturnedValue::Nothing) => HandleCallResult::Integer(0),
            (Kind::String, ReturnedValue::Nothing | ReturnedValue::Object(0)) => {
                HandleCallResult::String(None)
            }
            (Kind::Handle, ReturnedValue::Nothing | ReturnedValue::Object(0)) => {
                // SAFETY: 0 is the handle for `null`, which owns nothing.
                HandleCallResult::Handle(unsafe { ObjectHandle::from_raw(runtime, 0) })
            }
            (Kind::Integer, ReturnedValue::Object(address)) => {
                HandleCallResult::Integer(address as u64)
            }
            (Kind::Handle, ReturnedValue::Object(address)) => {
                // SAFETY: the runtime just returned the address to this
                // thread, which it takes for one running managed code.
                HandleCallResult::Handle(unsafe {
                    ObjectHandle::from_object_address(runtime, address)
                }?)
            }
            (Kind::String, ReturnedValue::Object(address)) => {
                // SAFETY: as above, and the caller vouches that it is a
                // string.
                HandleCallResult::String(Some(unsafe {
                    crate::memory::read_managed_string(address, Backend::Mono)
                }?))
            }
            (Kind::Integer, ReturnedValue::Integer(value)) => HandleCallResult::Integer(value),
            (Kind::Float32, ReturnedValue::Float32(value)) => HandleCallResult::Float32(value),
            (Kind::Float64, ReturnedValue::Float64(value)) => HandleCallResult::Float64(value),
            (Kind::Float64, ReturnedValue::Float32(value)) => {
                HandleCallResult::Float64(value.into())
            }
            (
                Kind::Integer | Kind::Float32 | Kind::Float64 | Kind::String | Kind::Handle,
                ReturnedValue::Nothing
                | ReturnedValue::Object(_)
                | ReturnedValue::Integer(_)
                | ReturnedValue::Float32(_)
                | ReturnedValue::Float64(_)
                | ReturnedValue::Struct(_),
            ) => {
                return Err(refused(format!(
                    "`{}` returns {:?}, not the {result_kind:?} the call asks for",
                    self.name, self.returns
                )))
            }
        })
    }

    /// Invokes the method with `arguments` and hands its result to
    /// `read_result`, or returns what it threw. `original_of` names the hook
    /// that is on the method, when it is the hook that calls.
    ///
    /// The thread counts as running managed code from the reading of the
    /// objects' addresses to the end of `read_result`, and the addresses are
    /// on its stack, so the collector moves none of the objects.
    ///
    /// # Safety
    /// As for [`call`](Self::call).
    pub(crate) unsafe fn invoke<R>(
        &self,
        runtime: &Runtime,
        arguments: &[GivenArgument<'_>],
        original_of: Option<CallOfOriginal>,
        read_result: impl FnOnce(ReturnedValue<'_>) -> Result<R>,
    ) -> Result<std::result::Result<R, CaughtException>> {
        let taken = self.argument_count();
        if arguments.len() != taken {
            return Err(refused(format!(
                "`{}` takes {taken} arguments (its instance included), and was called with {}",
                self.name,
                arguments.len()
            )));
        }
        self.check_argument_count()?;
        let mut values = Vec::with_capacity(taken);
        for (index, given) in arguments.iter().enumerate() {
            let Some(ty) = self.argument_type(index) else {
                unreachable!("the number of arguments was checked");
            };
            values.push(bytes_of(ty, *given).ok_or_else(|| {
                refused(format!(
                    "argument {index} of `{}` is {ty:?}, and was given {}",
                    self.name,
                    given.describe()
                ))
            })?);
        }
        runtime.with_objects_held(|| {
            // On this thread's stack, where the collector finds them: a call
            // allocates before the method has its arguments.
            let mut addresses = [0usize; MAX_ARGUMENTS];
            for (address, given) in addresses.iter_mut().zip(arguments) {
                *address = match given {
                    GivenArgument::Object(handle) => handle.target_address()?,
                    GivenArgument::Integer(address) => *address as usize,
                    GivenArgument::Float32(_)
                    | GivenArgument::Float64(_)
                    | GivenArgument::Struct(_) => 0,
                };
            }
            let first = usize::from(self.is_instance);
            let this = if self.is_instance { addresses[0] } else { 0 };
            if self.is_instance && this == 0 {
                return Err(refused(format!(
                    "`{}` was called on a null object",
                    self.name
                )));
            }
            let invoke_arguments: Vec<InvokeArg<'_>> = values
                .iter()
                .zip(&addresses)
                .skip(first)
                .map(|(bytes, address)| match bytes {
                    Bytes::None => InvokeArg::Object(*address),
                    Bytes::Scalar(bytes, size) => InvokeArg::Value(&bytes[..*size]),
                    Bytes::Struct(bytes) => InvokeArg::Value(bytes),
                })
                .collect();
            let outcome = {
                let _restore =
                    original_of.map(|call| RestoreEntering(ENTERING.replace(Some(call))));
                // SAFETY: the handle is the method's, whose signature says
                // how each argument is passed; the objects are held in place
                // by `addresses`, and the rest is the caller's contract.
                unsafe {
                    runtime.invoke_method_keeping_exception(self.handle, this, &invoke_arguments)
                }
            };
            black_box(&addresses);
            match outcome? {
                InvokeMethodOutcome::Threw(caught) => Ok(Err(caught)),
                InvokeMethodOutcome::Returned(returned) => {
                    // SAFETY: the runtime just returned it to this thread.
                    let returned = unsafe { self.read(runtime, returned) }?;
                    read_result(returned).map(Ok)
                }
            }
        })?
    }

    /// What the invoke returned: the address of an object, which is the
    /// result itself or the box of a value.
    ///
    /// # Safety
    /// `returned` is what an invoke of this method returned to this thread,
    /// which has been running managed code since.
    unsafe fn read<'a>(&self, runtime: &Runtime, returned: usize) -> Result<ReturnedValue<'a>> {
        let ty = match self.returns {
            None => return Ok(ReturnedValue::Nothing),
            Some(PassedType::Object) => return Ok(ReturnedValue::Object(returned)),
            Some(value) => value,
        };
        // SAFETY: the box the runtime made of the value.
        let data = unsafe { runtime.unbox(returned) }? as *const u8;
        let size = match ty {
            PassedType::Object | PassedType::Address => size_of::<usize>(),
            PassedType::Integer { size, .. } => size,
            PassedType::Float32 => 4,
            PassedType::Float64 => 8,
            // SAFETY: the box holds the struct's `size` bytes, and stays
            // where it is as an object this thread has the address of.
            PassedType::Struct { size } => {
                return Ok(ReturnedValue::Struct(unsafe {
                    std::slice::from_raw_parts(data, size)
                }))
            }
        };
        let mut bytes = [0u8; 8];
        // SAFETY: the box holds a value of that type, at most eight bytes.
        unsafe { std::ptr::copy_nonoverlapping(data, bytes.as_mut_ptr(), size.min(8)) };
        let bits = u64::from_le_bytes(bytes);
        Ok(match ty {
            PassedType::Float32 => ReturnedValue::Float32(f32::from_bits(bits as u32)),
            PassedType::Float64 => ReturnedValue::Float64(f64::from_bits(bits)),
            PassedType::Integer {
                size,
                is_signed: true,
            } => ReturnedValue::Integer(sign_extended(bits, size)),
            PassedType::Integer {
                is_signed: false, ..
            }
            | PassedType::Object
            | PassedType::Address
            | PassedType::Struct { .. } => ReturnedValue::Integer(bits),
        })
    }
}

/// The low `size` bytes of `bits` as a signed integer, extended to 64 bits.
fn sign_extended(bits: u64, size: usize) -> u64 {
    let unused = 64 - 8 * size.clamp(1, 8) as u32;
    (((bits << unused) as i64) >> unused) as u64
}

/// `given` as the bytes of a value of type `ty`, or [`Bytes::None`] where
/// the parameter takes an address; `None` when the one is not the other.
fn bytes_of(ty: PassedType, given: GivenArgument<'_>) -> Option<Bytes<'_>> {
    let float32 = |value: f32| Bytes::Scalar((u64::from(value.to_bits())).to_le_bytes(), 4);
    let float64 = |value: f64| Bytes::Scalar(value.to_le_bytes(), 8);
    Some(match (ty, given) {
        (PassedType::Object, GivenArgument::Object(_) | GivenArgument::Integer(_))
        | (PassedType::Address, GivenArgument::Integer(_)) => Bytes::None,
        (PassedType::Integer { size, .. }, GivenArgument::Integer(value)) => {
            Bytes::Scalar(value.to_le_bytes(), size)
        }
        (PassedType::Float32, GivenArgument::Float32(value)) => float32(value),
        (PassedType::Float32, GivenArgument::Float64(value)) => float32(value as f32),
        (PassedType::Float64, GivenArgument::Float32(value)) => float64(value.into()),
        (PassedType::Float64, GivenArgument::Float64(value)) => float64(value),
        (PassedType::Struct { size }, GivenArgument::Struct(bytes)) if bytes.len() == size => {
            Bytes::Struct(bytes)
        }
        (PassedType::Struct { size }, GivenArgument::Integer(value))
            if size <= size_of_val(&value) =>
        {
            Bytes::Scalar(value.to_le_bytes(), size)
        }
        (
            PassedType::Object
            | PassedType::Address
            | PassedType::Integer { .. }
            | PassedType::Float32
            | PassedType::Float64
            | PassedType::Struct { .. },
            GivenArgument::Object(_)
            | GivenArgument::Integer(_)
            | GivenArgument::Float32(_)
            | GivenArgument::Float64(_)
            | GivenArgument::Struct(_),
        ) => return None,
    })
}

impl GivenArgument<'_> {
    fn describe(&self) -> String {
        match self {
            GivenArgument::Object(_) => "an object".to_owned(),
            GivenArgument::Integer(_) => "an integer".to_owned(),
            GivenArgument::Float32(_) => "a float".to_owned(),
            GivenArgument::Float64(_) => "a double".to_owned(),
            GivenArgument::Struct(bytes) => format!("a struct of {} bytes", bytes.len()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_extended_by_its_sign_and_width() {
        assert_eq!(sign_extended(0xFF, 1) as i64, -1);
        assert_eq!(sign_extended(0x7F, 1), 0x7F);
        assert_eq!(sign_extended(0xABCD_8000, 2) as i64, -32768);
        assert_eq!(sign_extended(0xFFFF_FFFE, 4) as i64, -2);
        assert_eq!(sign_extended(u64::MAX - 1, 8), u64::MAX - 1);
    }

    #[test]
    fn only_the_first_entry_of_the_named_hook_is_the_original_being_called() {
        let call = |hook, code| CallOfOriginal { hook, code };
        let (hook, other) = (call(1, 0x100), call(2, 0x200));
        assert!(!hook.takes_entry());
        {
            let _outer = RestoreEntering(ENTERING.replace(Some(hook)));
            assert!(!other.takes_entry());
            // A hook made over `hook` on its method, however often asked.
            assert!(CallOfOriginal::is_entering(0x100));
            assert!(!CallOfOriginal::is_entering(0x200));
            {
                let _inner = RestoreEntering(ENTERING.replace(Some(other)));
                assert!(other.takes_entry());
                assert!(!other.takes_entry(), "the method's call of itself");
            }
            assert!(hook.takes_entry(), "put back when the inner invoke ended");
            assert!(!CallOfOriginal::is_entering(0x100));
        }
        assert!(!hook.takes_entry());
    }
}
