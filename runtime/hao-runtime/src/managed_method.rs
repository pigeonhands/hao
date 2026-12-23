//! Calling a managed method by whatever route suits the arguments, the
//! thread and the runtime.
//!
//! This crate has a call function for each way of calling a compiled method,
//! and each has its limits: how many arguments it passes, where a float may
//! be, what it can return, whether it catches an exception, and whether the
//! calling thread can use it. [`Runtime::call_managed`] knows them and picks.
//!
//! # On CoreCLR
//!
//! Every route reports an exception as [`Error::Managed`].
//!
//! 1. A call without objects, of a shape the fixed helpers have (integers,
//!    then perhaps one float for a method that returns nothing), goes
//!    through them.
//! 2. So does a call on a receiver, null or not, followed by integers.
//! 3. Any other goes through [`Runtime::call_with_handles`], which reads
//!    each object out of its handle inside managed code.
//! 4. That call needs a helper for its shape, and a thread in cooperative
//!    mode (a raw detour, see [`gc_mode`](crate::gc_mode)) cannot generate
//!    one. For a shape nothing prepared, each object is held in place
//!    ([`ObjectHandle::with_pinned_address`]) and passed by its address
//!    through the fixed helpers. A shape they do not have either is an error
//!    that says to prepare it ([`Runtime::warm_handle_call`]).
//!
//! # On Mono
//!
//! Nothing stands between a compiled method called directly and the native
//! frames of its caller, so an exception it throws ends the process. Neither
//! of these calls directly.
//!
//! 1. A method given by name ([`CallTarget::Method`]) is invoked by the
//!    runtime, with what the runtime knows of the method: each argument goes
//!    in its parameter's own width, a `float` parameter takes a
//!    [`Float64`](HandleCallArgument::Float64) and the other way round, a
//!    result narrower than 64 bits is extended, and a wrong number or kind
//!    of arguments or a null instance is an error before anything runs.
//! 2. A method given by its address alone, or one the runtime's invoke
//!    cannot be used for (it takes or returns a struct by value or returns a
//!    `ref`, or its name matches several overloads), is called at its
//!    address through
//!    [`Runtime::call_with_handles_keeping_exception`].
//!
//! [`Error::Managed`]: crate::Error::Managed

use std::fmt;

use crate::object_handle::shared::free_pending_handles_in_passing;
use crate::{
    Backend, HandleCallArgument, HandleCallArgumentKind, HandleCallOutcome, HandleCallResult,
    HandleCallResultKind, ObjectHandle, Result, Runtime,
};

/// The names a managed method goes by.
///
/// ```
/// use hao_runtime::ManagedMethodName;
///
/// let heal = ManagedMethodName::new("Assembly-CSharp", "Game.Player", "Heal");
/// assert_eq!(heal.to_string(), "Game.Player::Heal");
/// // One of several overloads, by how many parameters it has.
/// let heal = heal.with_param_count(2);
/// assert_eq!(heal.param_count, Some(2));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ManagedMethodName {
    /// The assembly's simple name, such as `Assembly-CSharp`.
    pub assembly: String,
    /// The declaring type's full name. A nested type follows its outer type
    /// after a `+`: `Game.Player+State`.
    pub type_name: String,
    /// The method's own name.
    pub method: String,
    /// How many parameters it has, not counting `this`, to tell overloads
    /// apart.
    pub param_count: Option<usize>,
}

impl ManagedMethodName {
    /// The method `method` of `type_name` in `assembly`, whatever parameters
    /// it has.
    pub fn new(
        assembly: impl Into<String>,
        type_name: impl Into<String>,
        method: impl Into<String>,
    ) -> Self {
        Self {
            assembly: assembly.into(),
            type_name: type_name.into(),
            method: method.into(),
            param_count: None,
        }
    }

    /// The overload with `param_count` parameters.
    pub fn with_param_count(self, param_count: usize) -> Self {
        Self {
            param_count: Some(param_count),
            ..self
        }
    }
}

/// `Type::Method`.
impl fmt::Display for ManagedMethodName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}::{}", self.type_name, self.method)
    }
}

/// What a [`Runtime::call_managed`] call calls.
#[derive(Debug, Clone, Copy)]
pub enum CallTarget<'a> {
    /// The method whose compiled code is at this address.
    Address(usize),
    /// A method whose names are known too. Mono then checks the arguments
    /// against its signature and converts them (see the
    /// [module docs](crate::managed_method)).
    Method {
        /// The method's names.
        name: &'a ManagedMethodName,
        /// The address of its compiled code.
        address: usize,
    },
}

impl CallTarget<'_> {
    /// The address of the method's compiled code.
    pub fn address(&self) -> usize {
        match *self {
            CallTarget::Address(address) | CallTarget::Method { address, .. } => address,
        }
    }
}

impl Runtime {
    /// Calls a managed method with `arguments` (`this` first for an instance
    /// method) by the route the arguments, the calling thread and the
    /// runtime need, and reads its result as `result_kind`. The
    /// [module docs](crate::managed_method) list the routes.
    ///
    /// An exception the method throws is [`Error::Managed`] on both
    /// runtimes. Objects go in as handles and an object comes back in one, so
    /// the collector may run at any point. It may do so before the call too,
    /// also on a CoreCLR thread in cooperative mode: handles that dropped
    /// [`SharedObjectHandle`](crate::SharedObjectHandle)s left behind are
    /// freed first, so hold no other object by its bare address across this.
    ///
    /// ```no_run
    /// use hao_runtime::{
    ///     CallTarget, HandleCallArgument, HandleCallResult, HandleCallResultKind,
    ///     ManagedMethodName, ObjectHandle, Result, Runtime,
    /// };
    ///
    /// /// `Item Game.Player.Find(string name, float radius)`.
    /// fn find(runtime: &Runtime, player: &ObjectHandle, name: &str) -> Result<ObjectHandle> {
    ///     let find = ManagedMethodName::new("Game", "Game.Player", "Find");
    ///     let address = runtime.method_pointer("Game", "Game.Player", "Find")? as usize;
    ///     let name = runtime.new_string_handle(name)?;
    ///     let arguments = [
    ///         HandleCallArgument::Handle(player),
    ///         HandleCallArgument::Handle(&name),
    ///         HandleCallArgument::Float32(2.5),
    ///     ];
    ///     let target = CallTarget::Method { name: &find, address };
    ///     // SAFETY: `address` is that method's, which takes these and returns an object.
    ///     match unsafe { runtime.call_managed(target, &arguments, HandleCallResultKind::Handle) }? {
    ///         HandleCallResult::Handle(item) => Ok(item),
    ///         other => unreachable!("asked for an object, got {other:?}"),
    ///     }
    /// }
    /// ```
    ///
    /// # Safety
    /// As for [`call_with_handles`](Self::call_with_handles): the target's
    /// address is a native-callable managed method taking `arguments` and
    /// returning what `result_kind` says. A [`CallTarget::Method`]'s name is
    /// that same method's.
    ///
    /// [`Error::Managed`]: crate::Error::Managed
    pub unsafe fn call_managed(
        &self,
        target: CallTarget<'_>,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallResult> {
        free_pending_handles_in_passing();
        // SAFETY (each): the caller's contract.
        match self.backend() {
            Backend::CoreClr => unsafe {
                self.call_managed_on_coreclr(target.address(), arguments, result_kind)
            },
            Backend::Mono => unsafe { self.call_managed_on_mono(target, arguments, result_kind) },
        }
    }

    /// # Safety
    /// As for [`call_managed`](Self::call_managed).
    unsafe fn call_managed_on_mono(
        &self,
        target: CallTarget<'_>,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallResult> {
        #[cfg(feature = "mono")]
        if let CallTarget::Method { name, .. } = target {
            match self.0.invoked_method(name) {
                Ok(method) if method.has_no_struct() => {
                    // SAFETY: the caller's contract; the method is the
                    // target.
                    return unsafe { method.call(self, arguments, result_kind) };
                }
                Ok(_) => tracing::debug!("`{name}` has a struct by value: called at its address"),
                Err(why) => tracing::debug!("`{name}` is called at its address: {why}"),
            }
        }
        // SAFETY: the caller's contract.
        let outcome = unsafe {
            self.call_with_handles_keeping_exception(target.address(), arguments, result_kind)
        }?;
        match outcome {
            HandleCallOutcome::Returned(result) => Ok(result),
            HandleCallOutcome::Threw(caught) => Err(caught.into_error()),
        }
    }

    /// # Safety
    /// As for [`call_managed`](Self::call_managed).
    unsafe fn call_managed_on_coreclr(
        &self,
        address: usize,
        arguments: &[HandleCallArgument<'_>],
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallResult> {
        match Route::of(arguments, result_kind) {
            Route::FixedHelper => {
                let (integers, last_float) = fixed_helper_arguments(arguments, &[]);
                // SAFETY: the caller's contract.
                return unsafe {
                    self.call_fixed_helper(address, &integers, last_float, result_kind)
                };
            }
            Route::OnReceiver => {
                if let [HandleCallArgument::Handle(receiver), rest @ ..] = arguments {
                    let (rest, _) = fixed_helper_arguments(rest, &[]);
                    // SAFETY: the caller's contract.
                    return unsafe { self.call_on_receiver(address, receiver, &rest, result_kind) };
                }
            }
            Route::WithHandles => {}
        }
        if crate::gc_mode::is_cooperative() {
            let kinds: Vec<HandleCallArgumentKind> =
                arguments.iter().map(HandleCallArgument::kind).collect();
            // On such a thread this only looks the shape up.
            if let Err(not_prepared) = self.warm_handle_call(&kinds, result_kind) {
                if !fixed_helper_takes(&kinds, result_kind) {
                    return Err(not_prepared);
                }
                // SAFETY: the caller's contract.
                return unsafe {
                    self.call_by_address(address, arguments, &mut Vec::new(), result_kind)
                };
            }
        }
        // SAFETY: the caller's contract.
        unsafe { self.call_with_handles(address, arguments, result_kind) }
    }

    /// Calls the method at `address` with the object of `receiver`, then
    /// `rest`.
    ///
    /// # Safety
    /// As for [`call_managed`](Self::call_managed).
    unsafe fn call_on_receiver(
        &self,
        address: usize,
        receiver: &ObjectHandle,
        rest: &[u64],
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallResult> {
        // SAFETY (each): the caller's contract.
        match result_kind {
            HandleCallResultKind::Nothing => {
                unsafe { self.call_on_handle(address, receiver, rest) }
                    .map(|_| HandleCallResult::Nothing)
            }
            HandleCallResultKind::Integer => {
                unsafe { self.call_on_handle(address, receiver, rest) }
                    .map(HandleCallResult::Integer)
            }
            HandleCallResultKind::Handle => {
                unsafe { self.call_on_handle_returning_handle(address, receiver, rest) }
                    .map(HandleCallResult::Handle)
            }
            HandleCallResultKind::String => {
                unsafe { self.call_on_handle_returning_string(address, receiver, rest) }
                    .map(HandleCallResult::String)
            }
            HandleCallResultKind::Float32 | HandleCallResultKind::Float64 => {
                unreachable!("`Route::of` sends a float result elsewhere")
            }
        }
    }

    /// Calls the method at `address` with the objects of `arguments` held in
    /// place, once all of them from `addresses.len()` on are.
    ///
    /// # Safety
    /// As for [`call_managed`](Self::call_managed), for a shape
    /// [`fixed_helper_takes`]; `addresses` holds those of the first handles
    /// in `arguments`, each held in place until this returns.
    unsafe fn call_by_address(
        &self,
        address: usize,
        arguments: &[HandleCallArgument<'_>],
        addresses: &mut Vec<u64>,
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallResult> {
        let mut handles = arguments.iter().filter_map(|argument| match argument {
            HandleCallArgument::Handle(handle) => Some(*handle),
            HandleCallArgument::Integer(_)
            | HandleCallArgument::Float32(_)
            | HandleCallArgument::Float64(_) => None,
        });
        match handles.nth(addresses.len()) {
            Some(next) => next.with_pinned_address(|object| {
                addresses.push(object as u64);
                // SAFETY: the caller's contract; `object` is held in place
                // while this closure runs.
                unsafe { self.call_by_address(address, arguments, addresses, result_kind) }
            })?,
            None => {
                let (integers, last_float) = fixed_helper_arguments(arguments, addresses);
                // SAFETY: the caller's contract.
                unsafe { self.call_fixed_helper(address, &integers, last_float, result_kind) }
            }
        }
    }

    /// Calls the method at `address` with `integers` and then `last_float`.
    ///
    /// # Safety
    /// As for [`call_managed`](Self::call_managed), for a shape
    /// [`fixed_helper_takes`].
    unsafe fn call_fixed_helper(
        &self,
        address: usize,
        integers: &[u64],
        last_float: Option<LastFloat>,
        result_kind: HandleCallResultKind,
    ) -> Result<HandleCallResult> {
        // SAFETY (each): the caller's contract.
        match (last_float, result_kind) {
            (Some(LastFloat::Float32(value)), _) => {
                unsafe { self.try_call_void_f32(address, integers, value) }
                    .map(|()| HandleCallResult::Nothing)
            }
            (Some(LastFloat::Float64(value)), _) => {
                unsafe { self.try_call_void_f64(address, integers, value) }
                    .map(|()| HandleCallResult::Nothing)
            }
            (None, HandleCallResultKind::Nothing) => {
                unsafe { self.try_call_integers(address, integers) }
                    .map(|_| HandleCallResult::Nothing)
            }
            (None, HandleCallResultKind::Integer) => {
                unsafe { self.try_call_integers(address, integers) }.map(HandleCallResult::Integer)
            }
            (None, HandleCallResultKind::Float64) => {
                unsafe { self.try_call_f64(address, integers) }.map(HandleCallResult::Float64)
            }
            (None, HandleCallResultKind::String) => {
                unsafe { self.call_returning_string(address, integers) }
                    .map(HandleCallResult::String)
            }
            (None, HandleCallResultKind::Handle) => {
                unsafe { self.call_returning_handle(address, integers) }
                    .map(HandleCallResult::Handle)
            }
            (None, HandleCallResultKind::Float32) => {
                unreachable!("`fixed_helper_takes` refuses a `float` result")
            }
        }
    }
}

/// The most integers and objects a fixed helper passes.
const FIXED_HELPER_ARGUMENTS: usize = 6;

/// How CoreCLR is asked to make a call, before the thread is looked at.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// Through a fixed helper taking the arguments as they are.
    FixedHelper,
    /// Through a fixed helper that reads the first one out of its handle.
    OnReceiver,
    /// Through the helper generated for the shape.
    WithHandles,
}

impl Route {
    fn of(arguments: &[HandleCallArgument<'_>], result_kind: HandleCallResultKind) -> Self {
        let kinds: Vec<HandleCallArgumentKind> =
            arguments.iter().map(HandleCallArgument::kind).collect();
        let is_integer = |kind: &HandleCallArgumentKind| *kind == HandleCallArgumentKind::Integer;
        if !fixed_helper_takes(&kinds, result_kind) {
            return Route::WithHandles;
        }
        match kinds.as_slice() {
            kinds if !kinds.contains(&HandleCallArgumentKind::Handle) => Route::FixedHelper,
            [HandleCallArgumentKind::Handle, rest @ ..]
                if rest.iter().all(is_integer) && result_kind != HandleCallResultKind::Float64 =>
            {
                Route::OnReceiver
            }
            _ => Route::WithHandles,
        }
    }
}

/// Whether the fixed helpers make a call of this shape when each object is
/// passed by its address: integers and objects, and then perhaps a float for
/// a method returning nothing.
fn fixed_helper_takes(kinds: &[HandleCallArgumentKind], result_kind: HandleCallResultKind) -> bool {
    let is_float = |kind: &HandleCallArgumentKind| {
        matches!(
            kind,
            HandleCallArgumentKind::Float32 | HandleCallArgumentKind::Float64
        )
    };
    let (before, returns) = match kinds {
        [before @ .., last] if is_float(last) => {
            (before, result_kind == HandleCallResultKind::Nothing)
        }
        kinds => (kinds, result_kind != HandleCallResultKind::Float32),
    };
    returns && before.len() <= FIXED_HELPER_ARGUMENTS && !before.iter().any(is_float)
}

/// The float a call passes after its other arguments.
#[derive(Debug, Clone, Copy, PartialEq)]
enum LastFloat {
    Float32(f32),
    Float64(f64),
}

/// `arguments` as the fixed helpers take them, the handles replaced in turn
/// by `addresses`.
fn fixed_helper_arguments(
    arguments: &[HandleCallArgument<'_>],
    addresses: &[u64],
) -> (Vec<u64>, Option<LastFloat>) {
    let mut addresses = addresses.iter();
    let mut integers = Vec::with_capacity(arguments.len());
    let mut last_float = None;
    for argument in arguments {
        match *argument {
            HandleCallArgument::Handle(_) => {
                integers.push(addresses.next().copied().unwrap_or(0));
            }
            HandleCallArgument::Integer(value) => integers.push(value),
            HandleCallArgument::Float32(value) => last_float = Some(LastFloat::Float32(value)),
            HandleCallArgument::Float64(value) => last_float = Some(LastFloat::Float64(value)),
        }
    }
    (integers, last_float)
}

#[cfg(test)]
mod tests {
    use super::*;
    use HandleCallArgumentKind::{Float32, Float64, Handle, Integer};
    use HandleCallResultKind as Returns;

    #[test]
    fn the_fixed_helpers_take_six_and_a_last_float_only_for_nothing() {
        for returns in [
            Returns::Nothing,
            Returns::Integer,
            Returns::Float64,
            Returns::String,
            Returns::Handle,
        ] {
            assert!(fixed_helper_takes(&[], returns));
            assert!(fixed_helper_takes(&[Integer, Handle, Integer], returns));
            assert!(fixed_helper_takes(&[Integer; 6], returns));
            assert!(!fixed_helper_takes(&[Integer; 7], returns));
            for float in [Float32, Float64] {
                assert_eq!(
                    fixed_helper_takes(&[Integer, float], returns),
                    returns == Returns::Nothing
                );
                assert!(!fixed_helper_takes(&[float, Integer], returns));
                assert!(!fixed_helper_takes(&[float, float], returns));
            }
        }
        assert!(!fixed_helper_takes(&[Integer], Returns::Float32));
        let mut kinds = vec![Handle; 6];
        kinds.push(Float64);
        assert!(fixed_helper_takes(&kinds, Returns::Nothing));
        kinds.insert(0, Integer);
        assert!(!fixed_helper_takes(&kinds, Returns::Nothing));
    }

    #[test]
    fn arguments_are_split_into_integers_and_the_last_float() {
        let arguments = [
            HandleCallArgument::Integer(u64::MAX),
            HandleCallArgument::Integer(1),
            HandleCallArgument::Float64(0.5),
        ];
        assert_eq!(
            fixed_helper_arguments(&arguments, &[]),
            (vec![u64::MAX, 1], Some(LastFloat::Float64(0.5)))
        );
    }
}
