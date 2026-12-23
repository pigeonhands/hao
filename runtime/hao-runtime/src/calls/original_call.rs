//! Calling the method a hook is on from inside the hook, with what it throws
//! caught and any argument type the method takes.
//!
//! A hook that calls the hooked method (its *original*) has native frames
//! between the method and its caller, and neither runtime takes an exception
//! across them. The call has to be made through something of the runtime's
//! that catches, beneath the hook's frames, and what does depends on the
//! method's types and on the runtime. An [`OriginalCall`] settles that when
//! the hook is installed: the hook's own thread cannot compile a helper on
//! CoreCLR, and a method that cannot be called is best refused before
//! anything runs.
//!
//! | The method | CoreCLR | Mono |
//! |---|---|---|
//! | up to [`MAX_HANDLE_CALL_ARGUMENTS`] integers, floats and objects | the call helper for its shape | the same |
//! | a 16-byte struct of integers (a `decimal`) among them | passed as the convention passes it | the same |
//! | any other struct by value, a struct returned, or more arguments | refused | the runtime's invoke, for a method given by name |
//!
//! What the method threw comes back as a [`CaughtException`]: once the hook
//! is off the stack it can be thrown again into the method's caller
//! ([`caught_exception`](crate::caught_exception)), and preparing the call
//! prepares that too.
//!
//! # The runtime's invoke enters the hook again
//!
//! The call helper calls the address it is given, which is the hook's way
//! past itself to the original code (a trampoline). The runtime's invoke
//! knows only the method, whose code starts with the hook's jump, so the
//! hook is entered once more, for the call it is itself making. The first
//! thing a hook does is therefore to ask [`OriginalCall::let_through`], and
//! to go straight on to the original code when it says so.
//!
//! The hook may not be the only one on the method. One made over it is
//! entered first, for a call it has seen already, so every hook on a method
//! asks [`OriginalCall::is_on_its_way_to`] as well, whether or not it calls
//! an original itself. One made before it is entered after, as in any call.
//!
//! ```no_run
//! use std::sync::OnceLock;
//!
//! use hao_runtime::{
//!     HookedType, ManagedMethodName, OriginalArgument, OriginalCall, OriginalOutcome,
//!     OriginalResult, Result, Runtime,
//! };
//! use native::{Type, Value};
//!
//! static HEAL: OnceLock<OriginalCall> = OnceLock::new();
//!
//! /// Before `void Game.Player.Heal(int amount)` is hooked.
//! fn prepare(runtime: &Runtime) -> Result<()> {
//!     let name = ManagedMethodName::new("Game", "Game.Player", "Heal");
//!     let call = OriginalCall::prepare(
//!         runtime,
//!         &[HookedType::Object, HookedType::Value(Type::I32)],
//!         &HookedType::Value(Type::Void),
//!         Some(&name),
//!     )?;
//!     let _ = HEAL.set(call);
//!     Ok(())
//! }
//!
//! /// What the hooking library does next.
//! enum Next {
//!     Return,
//!     ResumeAt(usize),
//! }
//!
//! /// The hook: heals twice as much. `original` is its way to the method's code.
//! fn on_heal(player: &hao_runtime::ObjectHandle, amount: i32, original: usize) -> Result<Next> {
//!     let heal = HEAL.get().expect("prepared before the hook was installed");
//!     if heal.let_through() {
//!         return Ok(Next::ResumeAt(original));
//!     }
//!     let arguments = [
//!         OriginalArgument::Object(player),
//!         OriginalArgument::Value(Value::I32(amount * 2)),
//!     ];
//!     // SAFETY: `original` is `Heal`'s code, which takes these.
//!     Ok(match unsafe { heal.call(original, &arguments) }? {
//!         OriginalOutcome::Returned(OriginalResult::Value(_) | OriginalResult::Object(_)) => {
//!             Next::Return
//!         }
//!         OriginalOutcome::Threw(caught) => Next::ResumeAt(caught.rethrow_on_resume()?),
//!     })
//! }
//! ```

use native::{DataModel, Struct, Type, Value};

use crate::object_handle::shared::free_pending_handles_in_passing;
use crate::{
    Backend, CaughtException, Error, HandleCallArgument, HandleCallArgumentKind, HandleCallOutcome,
    HandleCallResult, HandleCallResultKind, ManagedMethodName, ObjectHandle, Result, Runtime,
    MAX_HANDLE_CALL_ARGUMENTS,
};

#[cfg(feature = "mono")]
mod invoked;

/// The type of an argument or of the result, as a hook has it.
#[derive(Debug, Clone, PartialEq)]
pub enum HookedType {
    /// An object of any reference type, which the hook has in a handle.
    Object,
    /// A value: an integer, a float, an address, a struct, or
    /// [`Type::Void`] for a result there is none of. A struct holding one
    /// integer may be given as that integer. An object given as a
    /// [`Type::Pointer`] is its bare address, which nothing keeps up to date
    /// when the collector moves the object.
    Value(Type),
}

/// An argument of an [`OriginalCall::call`].
#[derive(Debug, Clone)]
pub enum OriginalArgument<'a> {
    /// The object behind a handle, `null` for a null handle.
    Object(&'a ObjectHandle),
    /// A value of the type the hook has for the argument.
    Value(Value),
}

/// What the method returned, of the type the hook has for its result.
#[derive(Debug)]
pub enum OriginalResult {
    /// A new handle to the object; a null handle for `null`.
    Object(ObjectHandle),
    /// The value; [`Value::Void`] for a method returning nothing.
    Value(Value),
}

/// How an [`OriginalCall::call`] ended.
#[derive(Debug)]
pub enum OriginalOutcome {
    /// The method returned.
    Returned(OriginalResult),
    /// The method threw.
    Threw(CaughtException),
}

/// How a hook calls the method it is on: prepared when the hook is
/// installed, used from inside it. See the [module docs](self).
#[derive(Debug)]
pub struct OriginalCall {
    runtime: Runtime,
    parameters: Vec<HookedType>,
    returns: HookedType,
    route: Route,
}

#[derive(Debug)]
enum Route {
    /// Through the runtime's call helper for the shape.
    Helper(HelperCall),
    /// Through the runtime's invoke of the method.
    #[cfg(feature = "mono")]
    Invoke(invoked::InvokedOriginal),
}

impl OriginalCall {
    /// Settles how the hooked method is called, and compiles what the call
    /// goes through and what throws its exception again. `parameters` are
    /// the hook's types for the method's arguments, the instance first, and
    /// `returns` that of its result; a hook that does not look at the result
    /// may give [`Type::Void`]. `method` is the method itself, where the hook
    /// knows it by name: Mono needs that for a method the call helper can't
    /// call.
    ///
    /// Call it when the hook is installed. A thread inside another hook can
    /// do that too.
    ///
    /// # Errors
    /// When the method can't be called from the hook, with the reason. The
    /// hook can still be installed, as one that never calls its original.
    pub fn prepare(
        runtime: &Runtime,
        parameters: &[HookedType],
        returns: &HookedType,
        method: Option<&ManagedMethodName>,
    ) -> Result<Self> {
        let route = match HelperCall::new(parameters, returns) {
            Ok(call) => {
                call.prepare(runtime)?;
                Route::Helper(call)
            }
            Err(why) => Self::invoke_route(runtime, parameters, returns, method, why)?,
        };
        Ok(Self {
            runtime: runtime.clone(),
            parameters: parameters.to_vec(),
            returns: returns.clone(),
            route,
        })
    }

    /// The route through the runtime's invoke, for a method the call helper
    /// can't call because of `why`.
    fn invoke_route(
        runtime: &Runtime,
        parameters: &[HookedType],
        returns: &HookedType,
        method: Option<&ManagedMethodName>,
        why: String,
    ) -> Result<Route> {
        match runtime.backend() {
            Backend::CoreClr => Err(Error::Other(why)),
            #[cfg(feature = "mono")]
            Backend::Mono => {
                let Some(method) = method else {
                    return Err(Error::Other(format!(
                        "{why}, and the hooked method is not known by name"
                    )));
                };
                let invoked = invoked::InvokedOriginal::new(runtime, method, parameters, returns)
                    .map_err(|also| Error::Other(format!("{why}, and {also}")))?;
                runtime.rethrow_entry()?;
                Ok(Route::Invoke(invoked))
            }
            #[cfg(not(feature = "mono"))]
            Backend::Mono => {
                let _ = (parameters, returns, method);
                Err(Error::Other(why))
            }
        }
    }

    /// Whether this entry of the hook is the call that [`call`](Self::call)
    /// is making of the original, which the hook has to let through to the
    /// method's own code. Ask once per entry, before anything else.
    ///
    /// Only the first entry after the call starts is: when the method calls
    /// itself, those calls are hooked like any other. Always `false` for a
    /// method the call helper calls.
    pub fn let_through(&self) -> bool {
        match &self.route {
            Route::Helper(_) => false,
            #[cfg(feature = "mono")]
            Route::Invoke(invoked) => invoked.let_through(),
        }
    }

    /// Whether an [`OriginalCall`] of this thread is calling the method whose
    /// code starts at `code`, and has yet to reach the hook that made it.
    ///
    /// For a hook made over that one on the same method, which the call
    /// comes through on the way: it has run for this call of the method, so
    /// it goes straight on to the code beneath it. Ask at each entry, after
    /// [`let_through`](Self::let_through) for a hook that has an
    /// `OriginalCall` of its own. Always `false` on CoreCLR.
    ///
    /// ```
    /// use hao_runtime::OriginalCall;
    ///
    /// /// Whether the hook at `hooked` leaves this entry alone.
    /// /// `own` is for a hook that calls its original.
    /// fn passes(hooked: usize, own: Option<&OriginalCall>) -> bool {
    ///     own.is_some_and(OriginalCall::let_through) || OriginalCall::is_on_its_way_to(hooked)
    /// }
    ///
    /// // No original is being called.
    /// assert!(!passes(0x1000, None));
    /// ```
    pub fn is_on_its_way_to(code: usize) -> bool {
        #[cfg(feature = "mono")]
        {
            crate::invoked_method::CallOfOriginal::is_entering(code)
        }
        #[cfg(not(feature = "mono"))]
        {
            let _ = code;
            false
        }
    }

    /// Calls the original with `arguments`. `original` is the hook's way to
    /// the method's own code, past the hook itself.
    ///
    /// Handles that dropped [`SharedObjectHandle`](crate::SharedObjectHandle)s
    /// left behind are freed first, which lets the collector run on a
    /// CoreCLR thread in cooperative mode: hold no object by its bare
    /// address across this.
    ///
    /// # Errors
    /// When the call can't be made. The method has not run then.
    ///
    /// # Safety
    /// `original` runs the hooked method, whose arguments and result are of
    /// the types given to [`prepare`](Self::prepare), and `arguments` are
    /// valid for it. The calling thread is the hook's.
    pub unsafe fn call(
        &self,
        original: usize,
        arguments: &[OriginalArgument<'_>],
    ) -> Result<OriginalOutcome> {
        free_pending_handles_in_passing();
        if arguments.len() != self.parameters.len() {
            return Err(Error::Other(format!(
                "the hooked method takes {} arguments, and was called with {}",
                self.parameters.len(),
                arguments.len()
            )));
        }
        for (index, (argument, ty)) in arguments.iter().zip(&self.parameters).enumerate() {
            let is_of_type = match (argument, ty) {
                (OriginalArgument::Object(_), HookedType::Object) => true,
                (OriginalArgument::Value(value), HookedType::Value(ty)) => value.ty() == *ty,
                (OriginalArgument::Object(_), HookedType::Value(_))
                | (OriginalArgument::Value(_), HookedType::Object) => false,
            };
            if !is_of_type {
                return Err(Error::Other(format!(
                    "argument {index} is {argument:?}, and the hook has {ty:?} there"
                )));
            }
        }
        // SAFETY (each): the caller's contract.
        match &self.route {
            Route::Helper(call) => unsafe {
                call.call(&self.runtime, original, arguments, &self.returns)
            },
            #[cfg(feature = "mono")]
            Route::Invoke(invoked) => unsafe {
                invoked.call(&self.runtime, arguments, &self.returns)
            },
        }
    }
}

/// How one argument is passed to the call helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Passed {
    Object,
    Integer,
    Float32,
    Float64,
    /// A 16-byte struct of integers, as the two integers the System V
    /// convention passes it as.
    TwoIntegers,
    /// A struct as the address of a copy of it: how the Windows convention
    /// passes any that is larger than a register.
    CopyAddress,
}

impl Passed {
    fn kinds(self) -> &'static [HandleCallArgumentKind] {
        use HandleCallArgumentKind::{Float32, Float64, Handle, Integer};
        match self {
            Passed::Object => &[Handle],
            Passed::Integer | Passed::CopyAddress => &[Integer],
            Passed::Float32 => &[Float32],
            Passed::Float64 => &[Float64],
            Passed::TwoIntegers => &[Integer, Integer],
        }
    }

    /// How many of the convention's integer registers it takes.
    fn integer_registers(self) -> usize {
        match self {
            Passed::Object | Passed::Integer | Passed::CopyAddress => 1,
            Passed::TwoIntegers => 2,
            Passed::Float32 | Passed::Float64 => 0,
        }
    }
}

/// The integer registers of the System V convention, which passes a struct
/// in whole or not at all.
const INTEGER_REGISTERS: usize = 6;

/// A call through the runtime's call helper.
#[derive(Debug)]
struct HelperCall {
    passed: Vec<Passed>,
    result_kind: HandleCallResultKind,
}

impl HelperCall {
    /// The call of a method of these types, or why the helper can't make it.
    fn new(parameters: &[HookedType], returns: &HookedType) -> std::result::Result<Self, String> {
        let mut passed = Vec::with_capacity(parameters.len());
        let mut registers = 0;
        for (index, ty) in parameters.iter().enumerate() {
            let how = passed_as(ty, registers).map_err(|why| format!("parameter {index} {why}"))?;
            registers += how.integer_registers();
            passed.push(how);
        }
        let slots: usize = passed.iter().map(|how| how.kinds().len()).sum();
        if slots > MAX_HANDLE_CALL_ARGUMENTS {
            return Err(format!(
                "it takes {} arguments, more than the {MAX_HANDLE_CALL_ARGUMENTS} such a call passes",
                parameters.len()
            ));
        }
        let result_kind = match returns {
            HookedType::Object => HandleCallResultKind::Handle,
            HookedType::Value(Type::Void) => HandleCallResultKind::Nothing,
            HookedType::Value(Type::F32) => HandleCallResultKind::Float32,
            HookedType::Value(Type::F64) => HandleCallResultKind::Float64,
            HookedType::Value(ty) if is_integer_or_address(ty) => HandleCallResultKind::Integer,
            HookedType::Value(_) => return Err("it returns a struct by value".to_owned()),
        };
        Ok(Self {
            passed,
            result_kind,
        })
    }

    /// Compiles what the call goes through, and what throws its exception
    /// again.
    fn prepare(&self, runtime: &Runtime) -> Result<()> {
        let kinds: Vec<HandleCallArgumentKind> = self
            .passed
            .iter()
            .flat_map(|how| how.kinds())
            .copied()
            .collect();
        let compile = || {
            runtime.warm_try_call()?;
            runtime.warm_handle_call(&kinds, self.result_kind)?;
            runtime.rethrow_entry().map(drop)
        };
        // A hook installed from inside another: the thread has to be out of
        // managed code while the runtime compiles.
        if crate::gc_mode::is_cooperative() {
            runtime.in_gc_safe_region(compile)?
        } else {
            compile()
        }
    }

    /// # Safety
    /// As for [`OriginalCall::call`], with the arguments checked.
    unsafe fn call(
        &self,
        runtime: &Runtime,
        original: usize,
        arguments: &[OriginalArgument<'_>],
        returns: &HookedType,
    ) -> Result<OriginalOutcome> {
        // The copies some arguments are the addresses of, kept until the
        // call is over.
        let copies: Vec<[u64; 2]> = arguments.iter().map(two_integers).collect();
        let mut passed = Vec::with_capacity(MAX_HANDLE_CALL_ARGUMENTS);
        for ((how, argument), copy) in self.passed.iter().zip(arguments).zip(&copies) {
            match (how, argument) {
                (Passed::TwoIntegers, _) => {
                    passed.extend(copy.iter().map(|half| HandleCallArgument::Integer(*half)));
                }
                (Passed::CopyAddress, _) => {
                    passed.push(HandleCallArgument::Integer(copy.as_ptr() as u64));
                }
                (_, OriginalArgument::Object(handle)) => {
                    passed.push(HandleCallArgument::Handle(handle));
                }
                (_, OriginalArgument::Value(Value::F32(value))) => {
                    passed.push(HandleCallArgument::Float32(*value));
                }
                (_, OriginalArgument::Value(Value::F64(value))) => {
                    passed.push(HandleCallArgument::Float64(*value));
                }
                (_, OriginalArgument::Value(value)) => passed.push(HandleCallArgument::Integer(
                    integer_bits(value).ok_or_else(|| {
                        Error::Other(format!("{value:?} is not passed as an integer"))
                    })?,
                )),
            }
        }
        // SAFETY: the caller's contract; the arguments are passed as the
        // convention passes their types.
        let outcome = unsafe {
            runtime.call_with_handles_keeping_exception(original, &passed, self.result_kind)
        }?;
        let result = match outcome {
            HandleCallOutcome::Threw(caught) => return Ok(OriginalOutcome::Threw(caught)),
            HandleCallOutcome::Returned(result) => result,
        };
        Ok(OriginalOutcome::Returned(match (result, returns) {
            (HandleCallResult::Handle(handle), _) => OriginalResult::Object(handle),
            (HandleCallResult::Integer(bits), HookedType::Value(ty)) => {
                OriginalResult::Value(integer_from_bits(ty, bits))
            }
            (HandleCallResult::Float32(value), _) => OriginalResult::Value(Value::F32(value)),
            (HandleCallResult::Float64(value), _) => OriginalResult::Value(Value::F64(value)),
            (
                HandleCallResult::Nothing
                | HandleCallResult::String(_)
                | HandleCallResult::Integer(_),
                _,
            ) => OriginalResult::Value(Value::Void),
        }))
    }
}

/// How the call helper is given an argument of type `ty`, with
/// `registers_taken` integer registers' worth of arguments before it.
fn passed_as(ty: &HookedType, registers_taken: usize) -> std::result::Result<Passed, String> {
    let ty = match ty {
        HookedType::Object => return Ok(Passed::Object),
        HookedType::Value(ty) => ty,
    };
    match ty {
        Type::F32 => Ok(Passed::Float32),
        Type::F64 => Ok(Passed::Float64),
        Type::Void => Err("is nothing".to_owned()),
        Type::Struct(fields) if is_sixteen_bytes_of_integers(fields) => {
            if cfg!(windows) {
                Ok(Passed::CopyAddress)
            } else if registers_taken + 1 == INTEGER_REGISTERS {
                // The struct goes on the stack and a later integer in the
                // register, which two integers would not.
                Err("is a struct passed by value, past the registers".to_owned())
            } else {
                Ok(Passed::TwoIntegers)
            }
        }
        ty if is_integer_or_address(ty) => Ok(Passed::Integer),
        _ => Err("is a struct passed by value".to_owned()),
    }
}

/// Whether the struct is passed as two integers under the System V
/// convention, by both runtimes. One with an address in it is not taken for
/// one: that may be an object's, which the call helper would not keep up to
/// date.
fn is_sixteen_bytes_of_integers(fields: &Struct) -> bool {
    cfg!(target_arch = "x86_64")
        && Type::Struct(fields.clone()).size() == 16
        && fields
            .scalars(DataModel::host())
            .iter()
            .all(|(_, ty)| ty.is_integer() && !matches!(ty, Type::Pointer))
}

fn is_integer_or_address(ty: &Type) -> bool {
    ty.is_integer() || matches!(ty, Type::Pointer)
}

/// The 16 bytes of a struct of that size; zeros for any other argument.
fn two_integers(argument: &OriginalArgument<'_>) -> [u64; 2] {
    let mut halves = [0u64; 2];
    if let OriginalArgument::Value(value @ Value::Struct(_)) = argument {
        if value.ty().size() == size_of_val(&halves) {
            // SAFETY: the value is as large as `halves`.
            unsafe { value.write_to(halves.as_mut_ptr().cast()) };
        }
    }
    halves
}

/// An integer or an address extended to 64 bits as its type is signed or
/// not; `None` for any other value.
fn integer_bits(value: &Value) -> Option<u64> {
    Some(match *value {
        Value::I8(value) => value as u64,
        Value::U8(value) => value.into(),
        Value::I16(value) => value as u64,
        Value::U16(value) => value.into(),
        Value::I32(value) => value as u64,
        Value::U32(value) => value.into(),
        Value::I64(value) => value as u64,
        Value::U64(value) => value,
        Value::Ptr(address) => address as u64,
        Value::Void | Value::F32(_) | Value::F64(_) | Value::Struct(_) => return None,
        // `native` may grow kinds of values this doesn't know.
        _ => return None,
    })
}

/// The low bytes of `bits` as a value of the integer or address type `ty`.
fn integer_from_bits(ty: &Type, bits: u64) -> Value {
    let bytes = bits.to_le_bytes();
    // SAFETY: such a type has at most eight bytes, and any bits are a value
    // of it.
    unsafe { Value::read(ty, bytes.as_ptr().cast()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn integers(count: usize) -> Vec<HookedType> {
        vec![HookedType::Value(Type::I32); count]
    }

    fn decimal() -> HookedType {
        let fields = [Type::I32, Type::I32, Type::U64];
        HookedType::Value(Struct::builder().fields(fields).build().into())
    }

    const NOTHING: HookedType = HookedType::Value(Type::Void);

    #[test]
    fn a_method_the_helper_cant_call_says_why() {
        let vector = HookedType::Value(
            Struct::builder()
                .fields([const { Type::F32 }; 3])
                .build()
                .into(),
        );
        let with_address = Struct::builder().fields([Type::Pointer, Type::I64]).build();
        let why = |parameters: &[HookedType], returns: &HookedType| {
            HelperCall::new(parameters, returns).unwrap_err()
        };
        assert_eq!(
            why(&[HookedType::Object, vector.clone()], &NOTHING),
            "parameter 1 is a struct passed by value"
        );
        assert_eq!(
            why(&[HookedType::Value(with_address.into())], &NOTHING),
            "parameter 0 is a struct passed by value"
        );
        assert_eq!(why(&[], &vector), "it returns a struct by value");
        assert_eq!(why(&[], &decimal()), "it returns a struct by value");
        assert_eq!(why(&[NOTHING], &NOTHING), "parameter 0 is nothing");
        assert_eq!(
            why(&integers(17), &NOTHING),
            "it takes 17 arguments, more than the 16 such a call passes"
        );
        assert!(HelperCall::new(&integers(16), &NOTHING).is_ok());
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", not(windows)))]
    fn a_struct_of_integers_goes_in_two_registers_or_on_the_stack_whole() {
        for before in 0..9 {
            let mut parameters = integers(before);
            parameters.push(decimal());
            let call = HelperCall::new(&parameters, &NOTHING);
            match before {
                5 => assert_eq!(
                    call.unwrap_err(),
                    "parameter 5 is a struct passed by value, past the registers"
                ),
                _ => assert_eq!(call.unwrap().passed[before], Passed::TwoIntegers),
            }
        }
        // A float takes no integer register, a struct two.
        let float = HookedType::Value(Type::F64);
        let mut parameters = integers(5);
        parameters[0] = float;
        parameters.push(decimal());
        assert!(HelperCall::new(&parameters, &NOTHING).is_ok());
        let mut parameters = vec![decimal(); 2];
        parameters.extend(integers(1));
        parameters.push(decimal());
        assert!(HelperCall::new(&parameters, &NOTHING).is_err());
    }

    #[test]
    fn an_integer_keeps_its_sign_and_its_width() {
        assert_eq!(integer_bits(&Value::I8(-1)), Some(u64::MAX));
        assert_eq!(integer_bits(&Value::U8(255)), Some(255));
        assert_eq!(integer_bits(&Value::F32(1.0)), None);
        assert_eq!(
            integer_from_bits(&Type::I32, 0xAAAA_FFFF_FFFE),
            Value::I32(-2)
        );
        assert_eq!(integer_from_bits(&Type::U8, 0xAA01), Value::U8(1));
    }
}
