#![cfg(all(
    any(feature = "coreclr", feature = "mono"),
    target_arch = "x86_64",
    target_os = "linux"
))]

//! [`OriginalCall`] from inside a hook that restores the hooked method's
//! entry state, on both runtimes: the original of a method of every shape
//! runs once, returns what it returned without the hook, and what it throws
//! reaches the method's caller as the same object.

mod common;

use std::{
    ptr::NonNull,
    sync::{
        atomic::{AtomicI32, Ordering},
        Arc, Mutex,
    },
};

use common::hooked_methods::{assembly, Parameter, Returns, Shape, Target, ASSEMBLY, SHAPES, TYPE};
use hao_runtime::{
    gc_mode::CooperativeScope, HookedType, ManagedMethodName, ObjectHandle, OriginalArgument,
    OriginalCall, OriginalOutcome, OriginalResult, Runtime, SharedObjectHandle,
};
use hooking::{Dispatch, DispatchResult, HookBuilder, SavedRegisterHook};
use native::{Struct, StructValue, Type, Value};

/// One runtime hosts both tests of a module; they share static fields.
static FIELDS: Mutex<()> = Mutex::new(());

fn fields() -> std::sync::MutexGuard<'static, ()> {
    FIELDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn decimal() -> Struct {
    Struct::builder()
        .fields([Type::I32, Type::I32, Type::U64])
        .build()
}

fn vector() -> Struct {
    Struct::builder().fields([const { Type::F32 }; 3]).build()
}

fn hooked_type(parameter: Parameter) -> HookedType {
    match parameter {
        Parameter::Int32 => HookedType::Value(Type::I32),
        Parameter::Float32 => HookedType::Value(Type::F32),
        Parameter::Float64 => HookedType::Value(Type::F64),
        Parameter::Object => HookedType::Object,
        Parameter::Decimal => HookedType::Value(decimal().into()),
        Parameter::Vector => HookedType::Value(vector().into()),
    }
}

fn return_type(returns: Returns) -> HookedType {
    match returns {
        Returns::Nothing => HookedType::Value(Type::Void),
        Returns::Int32 => HookedType::Value(Type::I32),
        Returns::Float32 => HookedType::Value(Type::F32),
        Returns::Float64 => HookedType::Value(Type::F64),
        Returns::Object => HookedType::Object,
        Returns::Decimal => HookedType::Value(decimal().into()),
    }
}

fn prepare(runtime: &Runtime, shape: &Shape, by_name: bool) -> hao_runtime::Result<OriginalCall> {
    let parameters: Vec<HookedType> = shape.parameters.iter().copied().map(hooked_type).collect();
    let name = ManagedMethodName::new(ASSEMBLY, TYPE, shape.name);
    OriginalCall::prepare(
        runtime,
        &parameters,
        &return_type(shape.returns),
        by_name.then_some(&name),
    )
}

/// Reads the arguments a hooked call was made with, in the order the System
/// V convention has them.
struct ArgumentReader<'a> {
    dispatch: &'a Dispatch<'a>,
    integers: u8,
    floats: u8,
    stack: *const u64,
}

impl<'a> ArgumentReader<'a> {
    fn new(dispatch: &'a Dispatch<'a>) -> Self {
        Self {
            dispatch,
            integers: 0,
            floats: 0,
            // SAFETY: the dispatch is running; the stack arguments follow
            // the return address.
            stack: unsafe { dispatch.regs.entry_stack_pointer().add(1) }.cast(),
        }
    }

    fn next_on_stack(&mut self) -> u64 {
        // SAFETY: the method has an argument there, as the caller of this
        // knows from its shape.
        unsafe {
            let slot = self.stack.read();
            self.stack = self.stack.add(1);
            slot
        }
    }

    fn integer(&mut self) -> u64 {
        if self.integers == 6 {
            return self.next_on_stack();
        }
        self.integers += 1;
        self.dispatch.regs.read_int(self.integers - 1)
    }

    fn float(&mut self) -> u64 {
        if self.floats == 8 {
            return self.next_on_stack();
        }
        self.floats += 1;
        self.dispatch.regs.read_f64(self.floats - 1).to_bits()
    }

    /// A struct of two integer registers' size, passed whole.
    fn two_integers(&mut self) -> [u64; 2] {
        if self.integers > 4 {
            [self.next_on_stack(), self.next_on_stack()]
        } else {
            [self.integer(), self.integer()]
        }
    }
}

enum Read {
    /// Freed later: the hook ends with an object's address in its hands.
    Object(SharedObjectHandle),
    Value(Value),
}

fn struct_value(ty: Struct, halves: [u64; 2]) -> Value {
    let bytes = halves.map(u64::to_ne_bytes).concat();
    let size = Type::from(ty.clone()).size();
    Value::Struct(StructValue::new(ty, bytes[..size].to_vec()).unwrap())
}

fn read_arguments(runtime: &Runtime, shape: &Shape, dispatch: &Dispatch) -> Vec<Read> {
    let mut reader = ArgumentReader::new(dispatch);
    // Read before any handle is made, which is a call into the runtime.
    let raw: Vec<[u64; 2]> = shape
        .parameters
        .iter()
        .map(|parameter| match parameter {
            Parameter::Int32 | Parameter::Object => [reader.integer(), 0],
            Parameter::Float32 | Parameter::Float64 => [reader.float(), 0],
            Parameter::Decimal => reader.two_integers(),
            // As Mono passes it. No hook here reads one on CoreCLR.
            Parameter::Vector => reader.two_integers(),
        })
        .collect();
    shape
        .parameters
        .iter()
        .zip(raw)
        .map(|(parameter, raw)| match parameter {
            Parameter::Int32 => Read::Value(Value::I32(raw[0] as i32)),
            Parameter::Float32 => Read::Value(Value::F32(f32::from_bits(raw[0] as u32))),
            Parameter::Float64 => Read::Value(Value::F64(f64::from_bits(raw[0]))),
            Parameter::Decimal => Read::Value(struct_value(decimal(), raw)),
            Parameter::Vector => Read::Value(struct_value(vector(), raw)),
            // SAFETY: the hooked method's own argument, which nothing moves:
            // no other thread runs managed code, and nothing here allocates.
            Parameter::Object => Read::Object(SharedObjectHandle::from(
                unsafe { ObjectHandle::from_object_address(runtime, raw[0] as usize) }.unwrap(),
            )),
        })
        .collect()
}

/// What a hook does with its original.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Behaviour {
    /// Calls it, and returns or throws what it did.
    Unchanged,
    /// Calls it, and returns -5 for what it threw.
    Handles,
    /// Calls it twice; the last call counts.
    CallsTwice,
}

/// A hook on `shape`'s method, and what went wrong in it.
struct Hooked {
    hook: SavedRegisterHook<'static>,
    failures: Arc<Mutex<Vec<String>>>,
    entries: Arc<AtomicI32>,
    /// The entries that were not a call of an original on its way.
    calls: Arc<AtomicI32>,
}

impl Drop for Hooked {
    fn drop(&mut self) {
        // SAFETY: no thread is in the method or its hook.
        unsafe { self.hook.remove_hook() }.unwrap();
    }
}

/// The code of a method of the assembly, compiled.
fn code(runtime: &Runtime, method: &str) -> usize {
    let entry = runtime.method_pointer(ASSEMBLY, TYPE, method).unwrap() as usize;
    match runtime.backend() {
        // SAFETY: a method's entry point, which has been called.
        hao_runtime::Backend::CoreClr => unsafe {
            hao_runtime::jit::resolve_jit_body(entry).unwrap()
        },
        hao_runtime::Backend::Mono => entry,
    }
}

/// What the hook answers its library with for what the original did.
fn answer(outcome: OriginalOutcome, behaviour: Behaviour) -> hao_runtime::Result<DispatchResult> {
    let result = match outcome {
        OriginalOutcome::Threw(_) if behaviour == Behaviour::Handles => {
            return Ok(DispatchResult::OverrideInt(-5i64 as u64))
        }
        OriginalOutcome::Threw(caught) => {
            return caught.rethrow_on_resume().map(DispatchResult::ResumeAt)
        }
        OriginalOutcome::Returned(result) => result,
    };
    Ok(match result {
        OriginalResult::Object(handle) => {
            // Freed later: freeing it here would let the collector move the
            // object after its address was read.
            let handle = SharedObjectHandle::from(handle);
            DispatchResult::OverrideInt(handle.target_address()? as u64)
        }
        OriginalResult::Value(Value::I32(value)) => DispatchResult::OverrideInt(value as u64),
        OriginalResult::Value(Value::F32(value)) => {
            DispatchResult::OverrideFloat(f64::from_bits(value.to_bits().into()))
        }
        OriginalResult::Value(Value::F64(value)) => DispatchResult::OverrideFloat(value),
        OriginalResult::Value(Value::Void) => DispatchResult::OverrideInt(0),
        OriginalResult::Value(other) => {
            return Err(hao_runtime::Error::Other(format!(
                "no register returns {other:?}"
            )))
        }
    })
}

fn hook(
    runtime: &'static Runtime,
    shape: &'static Shape,
    original: OriginalCall,
    behaviour: Behaviour,
) -> Hooked {
    let failures = Arc::new(Mutex::new(Vec::new()));
    let entries = Arc::new(AtomicI32::new(0));
    let (in_hook, entered) = (failures.clone(), entries.clone());
    let calls = Arc::new(AtomicI32::new(0));
    let calls_seen = calls.clone();
    let hooked = code(runtime, shape.name);
    let dispatch = move |dispatch: Dispatch| {
        // SAFETY: managed code jumped to the hook with no transition.
        let _mode = (runtime.backend() == hao_runtime::Backend::CoreClr)
            .then(|| unsafe { CooperativeScope::enter() });
        entered.fetch_add(1, Ordering::SeqCst);
        if original.let_through() || OriginalCall::is_on_its_way_to(hooked) {
            return DispatchResult::Passthrough;
        }
        calls_seen.fetch_add(1, Ordering::SeqCst);
        let arguments = read_arguments(runtime, shape, &dispatch);
        let arguments: Vec<OriginalArgument<'_>> = arguments
            .iter()
            .map(|argument| match argument {
                Read::Object(handle) => OriginalArgument::Object(handle),
                Read::Value(value) => OriginalArgument::Value(value.clone()),
            })
            .collect();
        // SAFETY: the method's own arguments, for its own code.
        let call = || unsafe { original.call(dispatch.original.as_ptr() as usize, &arguments) };
        let answered = call()
            .and_then(|outcome| match behaviour {
                Behaviour::CallsTwice => call(),
                Behaviour::Unchanged | Behaviour::Handles => Ok(outcome),
            })
            .and_then(|outcome| answer(outcome, behaviour));
        answered.unwrap_or_else(|error| {
            in_hook.lock().unwrap().push(error.to_string());
            DispatchResult::OverrideInt(-7i64 as u64)
        })
    };
    let target = NonNull::new(hooked as *mut _).unwrap();
    // SAFETY: the start of the method's compiled code.
    let mut hook = unsafe { HookBuilder::at(target).detour_save_registers_fn(dispatch) }.unwrap();
    // SAFETY: no other thread runs the method.
    unsafe { hook.apply_hook() }.unwrap();
    Hooked {
        hook,
        failures,
        entries,
        calls,
    }
}

fn integer(runtime: &Runtime, method: &str, arguments: &[u64]) -> i32 {
    let entry = runtime.method_pointer(ASSEMBLY, TYPE, method).unwrap() as usize;
    // SAFETY: the integer methods here take integers.
    unsafe { runtime.invoke(entry, arguments) }.unwrap() as i32
}

/// What `shape`'s managed caller gets.
fn call_shape(runtime: &Runtime, shape: &Shape) -> f64 {
    let name = format!("Call{}", shape.name);
    let entry = runtime.method_pointer(ASSEMBLY, TYPE, &name).unwrap() as usize;
    // SAFETY: `static double CallName()`.
    unsafe { runtime.invoke_float(entry, &[]) }.unwrap()
}

/// Calls `shape`'s caller, whose method throws if `throws`. Gives what the
/// caller got, how many methods ran, and whether it caught the object that
/// was thrown last.
fn outcome(runtime: &Runtime, shape: &Shape, throws: bool) -> (f64, i32, bool) {
    integer(runtime, "Forget", &[]);
    integer(runtime, "SetFail", &[throws.into()]);
    let before = integer(runtime, "Runs", &[]);
    let got = call_shape(runtime, shape);
    integer(runtime, "SetFail", &[0]);
    let caught = integer(runtime, "HasCaught", &[]) == 1;
    assert_eq!(
        integer(runtime, "CaughtIsLast", &[]) == 1,
        caught,
        "{}: another object was caught",
        shape.name
    );
    (got, integer(runtime, "Runs", &[]) - before, caught)
}

/// Hooks `shape` and calls it for a while.
fn check(runtime: &'static Runtime, shape: &'static Shape, behaviour: Behaviour) {
    // Compiled by a first call, then hooked.
    assert_eq!(call_shape(runtime, shape), shape.sum(), "{}", shape.name);
    let original =
        prepare(runtime, shape, true).unwrap_or_else(|error| panic!("{}: {error}", shape.name));
    let hooked = hook(runtime, shape, original, behaviour);
    let runs = match behaviour {
        Behaviour::CallsTwice => 2,
        Behaviour::Unchanged | Behaviour::Handles => 1,
    };
    let throwing = match behaviour {
        Behaviour::Handles => (-5.0, runs, false),
        Behaviour::Unchanged | Behaviour::CallsTwice => (-1.0, runs, true),
    };
    // On a thread of its own: Mono scans native stacks, where an old frame
    // may still name an exception.
    std::thread::scope(|scope| {
        let rounds = scope.spawn(|| {
            for round in 0..20 {
                assert_eq!(
                    outcome(runtime, shape, false),
                    (shape.sum(), runs, false),
                    "{} {behaviour:?}, round {round}: {:?}",
                    shape.name,
                    hooked.failures.lock().unwrap()
                );
                assert_eq!(
                    outcome(runtime, shape, true),
                    throwing,
                    "{} {behaviour:?} throws, round {round}: {:?}",
                    shape.name,
                    hooked.failures.lock().unwrap()
                );
                if round % 10 == 0 {
                    integer(runtime, "Collect", &[2]);
                }
            }
        });
        rounds.join().unwrap();
    });
    assert!(hooked.entries.load(Ordering::SeqCst) >= 40, "never hooked");
    drop(hooked);
    assert_eq!(call_shape(runtime, shape), shape.sum(), "{}", shape.name);
    // Every exception's handle was freed: nothing keeps the last one alive.
    integer(runtime, "Forget", &[]);
    integer(runtime, "Collect", &[3]);
    assert_eq!(
        integer(runtime, "WeakIsAlive", &[]),
        0,
        "{}: the exception is still held",
        shape.name
    );
}

/// A hooked method whose hook calls another hooked method, and both throw.
fn check_nested(runtime: &'static Runtime) {
    let (outer, inner) = (Shape::named("Short"), Shape::named("Nothing"));
    call_shape(runtime, outer);
    call_shape(runtime, inner);
    let inner_hook = hook(
        runtime,
        inner,
        prepare(runtime, inner, true).unwrap(),
        Behaviour::Unchanged,
    );
    let call_inner = runtime
        .method_pointer(ASSEMBLY, TYPE, "CallNothing")
        .unwrap() as usize;
    let original = prepare(runtime, outer, true).unwrap();
    let failures = Arc::new(Mutex::new(Vec::new()));
    let in_hook = failures.clone();
    let dispatch = move |dispatch: Dispatch| {
        // SAFETY: managed code jumped to the hook with no transition.
        let _mode = (runtime.backend() == hao_runtime::Backend::CoreClr)
            .then(|| unsafe { CooperativeScope::enter() });
        let arguments = read_arguments(runtime, outer, &dispatch);
        let [Read::Object(item), Read::Value(number)] = arguments.as_slice() else {
            unreachable!("`Short` takes an object and an integer");
        };
        // SAFETY: `static double CallNothing()`, which catches.
        let inner = unsafe { runtime.try_call_f64(call_inner, &[]) };
        let arguments = [
            OriginalArgument::Object(item),
            OriginalArgument::Value(number.clone()),
        ];
        // SAFETY: the method's own arguments, for its own code.
        let outcome = unsafe { original.call(dispatch.original.as_ptr() as usize, &arguments) };
        match (
            inner,
            outcome.and_then(|outcome| answer(outcome, Behaviour::Unchanged)),
        ) {
            (Ok(-1.0), Ok(result)) => result,
            other => {
                in_hook.lock().unwrap().push(format!("{other:?}"));
                DispatchResult::OverrideInt(-7i64 as u64)
            }
        }
    };
    let target = NonNull::new(code(runtime, outer.name) as *mut _).unwrap();
    // SAFETY: the start of the method's compiled code, which no other thread
    // runs.
    let mut hook = unsafe {
        let mut hook = HookBuilder::at(target)
            .detour_save_registers_fn(dispatch)
            .unwrap();
        hook.apply_hook().unwrap();
        hook
    };
    for _ in 0..10 {
        assert_eq!(
            outcome(runtime, outer, true),
            (-1.0, 2, true),
            "{:?} {:?}",
            failures.lock().unwrap(),
            inner_hook.failures.lock().unwrap()
        );
    }
    // SAFETY: no thread is in the method or its hook.
    unsafe { hook.remove_hook() }.unwrap();
}

/// Two hooks on one method, each of which calls its original: one call of the
/// method is one call for each hook, and runs the method once.
fn check_stacked(runtime: &'static Runtime, shape: &'static Shape) {
    assert_eq!(call_shape(runtime, shape), shape.sum(), "{}", shape.name);
    let hook = || {
        let original = prepare(runtime, shape, true).unwrap();
        hook(runtime, shape, original, Behaviour::Unchanged)
    };
    let beneath = hook();
    let above = hook();
    for round in 1..=5 {
        for (throws, expected) in [(false, (shape.sum(), 1, false)), (true, (-1.0, 1, true))] {
            assert_eq!(outcome(runtime, shape, throws), expected, "{}", shape.name);
        }
        for hooked in [&beneath, &above] {
            let failures = hooked.failures.lock().unwrap();
            assert!(failures.is_empty(), "{}: {failures:?}", shape.name);
            assert_eq!(hooked.calls.load(Ordering::SeqCst), 2 * round);
        }
    }
    // Its bytes are the ones at the method, so it comes off first.
    drop(above);
    assert_eq!(outcome(runtime, shape, false), (shape.sum(), 1, false));
    assert_eq!(beneath.calls.load(Ordering::SeqCst), 11);
}

/// A call whose arguments are not what the hook was prepared for is refused,
/// and nothing runs.
fn check_wrong_arguments(runtime: &Runtime) {
    let original = prepare(runtime, Shape::named("Short"), true).unwrap();
    let null = unsafe { ObjectHandle::from_raw(runtime, 0) };
    let object = OriginalArgument::Object(&null);
    let number = OriginalArgument::Value(Value::I32(1));
    let runs = integer(runtime, "Runs", &[]);
    for (arguments, why) in [
        (vec![object.clone()], "takes 2 arguments"),
        (vec![number.clone(), number], "argument 0 is"),
        (vec![object.clone(), object.clone()], "argument 1 is"),
        (
            vec![object, OriginalArgument::Value(Value::I64(1))],
            "argument 1 is Value(I64(1))",
        ),
    ] {
        // SAFETY: refused before the address is used.
        let error = unsafe { original.call(usize::MAX, &arguments) }.unwrap_err();
        assert!(error.to_string().contains(why), "{error}");
    }
    assert_eq!(integer(runtime, "Runs", &[]), runs);
}

#[cfg(feature = "coreclr")]
mod coreclr {
    use std::sync::OnceLock;

    use super::*;

    fn runtime() -> Option<&'static Runtime> {
        static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
        RUNTIME
            .get_or_init(|| {
                hao_runtime::find_dotnet_root()?;
                let runtime = Runtime::coreclr().unwrap();
                runtime
                    .load_assembly_bytes(ASSEMBLY, &assembly(Target::CoreClr))
                    .unwrap();
                Some(runtime)
            })
            .as_ref()
    }

    #[test]
    fn an_original_runs_once_and_its_exception_reaches_the_caller() {
        let _fields = fields();
        let Some(runtime) = runtime() else {
            eprintln!("skipping: .NET is not installed");
            return;
        };
        let runs = integer(runtime, "Runs", &[]);
        for shape in SHAPES {
            let refused = match shape.name {
                "Seventeen" => "it takes 17 arguments, more than the 16 such a call passes",
                "PriceSplit" => "parameter 5 is a struct passed by value, past the registers",
                "PriceReturned" => "it returns a struct by value",
                "Position" => "parameter 1 is a struct passed by value",
                _ => continue,
            };
            let error = prepare(runtime, shape, true).unwrap_err();
            assert_eq!(error.to_string(), refused);
        }
        assert_eq!(integer(runtime, "Runs", &[]), runs, "nothing ran");
        check_wrong_arguments(runtime);
        for shape in SHAPES {
            if prepare(runtime, shape, false).is_ok() {
                check(runtime, shape, Behaviour::Unchanged);
            }
        }
        check(runtime, Shape::named("Short"), Behaviour::Handles);
        check(runtime, Shape::named("Short"), Behaviour::CallsTwice);
        check_nested(runtime);
        check_stacked(runtime, Shape::named("Short"));
    }

    /// A hook installed from inside another prepares its call there, for a
    /// shape no call was made with.
    #[test]
    fn a_call_can_be_prepared_from_inside_a_hook() {
        let _fields = fields();
        let Some(runtime) = runtime() else {
            eprintln!("skipping: .NET is not installed");
            return;
        };
        runtime.warm_try_call().unwrap();
        // Two floats, then an object: nothing else here has that shape.
        let parameters = [
            HookedType::Value(Type::F32),
            HookedType::Value(Type::F32),
            HookedType::Object,
        ];
        let shape = Shape::named("NoArguments");
        call_shape(runtime, shape);
        let prepared = Arc::new(Mutex::new(None));
        let in_hook = prepared.clone();
        let dispatch = move |_: Dispatch| {
            // SAFETY: managed code jumped to the hook with no transition.
            let _mode = unsafe { CooperativeScope::enter() };
            let returns = HookedType::Value(Type::F64);
            let original = OriginalCall::prepare(runtime, &parameters, &returns, None);
            *in_hook.lock().unwrap() = Some(original.map(drop).map_err(|e| e.to_string()));
            DispatchResult::Passthrough
        };
        let target = NonNull::new(code(runtime, shape.name) as *mut _).unwrap();
        // SAFETY: the start of the method's compiled code, which no other
        // thread runs.
        let mut hook = unsafe {
            let mut hook = HookBuilder::at(target)
                .detour_save_registers_fn(dispatch)
                .unwrap();
            hook.apply_hook().unwrap();
            hook
        };
        assert_eq!(call_shape(runtime, shape), shape.sum());
        assert_eq!(*prepared.lock().unwrap(), Some(Ok(())));
        // SAFETY: no thread is in the method or its hook.
        unsafe { hook.remove_hook() }.unwrap();
    }
}

#[cfg(feature = "mono")]
mod mono {
    use std::sync::OnceLock;

    use hao_runtime::MonoOptions;

    use super::*;

    fn runtime() -> Option<&'static Runtime> {
        static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
        RUNTIME
            .get_or_init(|| match Runtime::mono(&MonoOptions::default()) {
                Ok(runtime) => {
                    runtime
                        .load_assembly_bytes(ASSEMBLY, &assembly(Target::Mono))
                        .unwrap();
                    Some(runtime)
                }
                Err(error) => {
                    eprintln!("skipping: {error}");
                    None
                }
            })
            .as_ref()
    }

    #[test]
    fn an_original_runs_once_and_its_exception_reaches_the_caller() {
        let _fields = fields();
        let Some(runtime) = runtime() else { return };
        check_wrong_arguments(runtime);
        for shape in SHAPES {
            // Returned through a hidden argument this hook doesn't read.
            if shape.returns != Returns::Decimal {
                check(runtime, shape, Behaviour::Unchanged);
            }
        }
        for name in ["Short", "Seventeen"] {
            check(runtime, Shape::named(name), Behaviour::Handles);
            check(runtime, Shape::named(name), Behaviour::CallsTwice);
        }
        check_nested(runtime);
        for name in ["Short", "Seventeen", "Position"] {
            check_stacked(runtime, Shape::named(name));
        }
    }

    /// Without its name, a method the call helper can't call is refused.
    #[test]
    fn a_method_only_an_invoke_takes_has_to_be_named() {
        let _fields = fields();
        let Some(runtime) = runtime() else { return };
        let seventeen = Shape::named("Seventeen");
        let error = prepare(runtime, seventeen, false).unwrap_err().to_string();
        assert_eq!(
            error,
            "it takes 17 arguments, more than the 16 such a call passes, and the hooked method \
             is not known by name"
        );
        let refused = |parameters: &[HookedType], returns: HookedType, name: &str, why: &str| {
            let name = ManagedMethodName::new(ASSEMBLY, TYPE, name);
            let error = OriginalCall::prepare(runtime, parameters, &returns, Some(&name))
                .unwrap_err()
                .to_string();
            assert!(error.contains(why), "{error}");
        };
        let int = HookedType::Value(Type::I32);
        let position = [HookedType::Object, HookedType::Value(vector().into())];
        refused(&position, int.clone(), "Position", "the hook has 2");
        // A struct of another size, a number for a struct, and the reverse.
        let mut parameters = vec![HookedType::Object, HookedType::Value(vector().into())];
        parameters.push(HookedType::Value(vector().into()));
        refused(&parameters, int.clone(), "Position", "parameter 2 is");
        let pair = Struct::builder().fields([const { Type::F64 }; 2]).build();
        let parameters = [
            HookedType::Object,
            HookedType::Value(pair.into()),
            int.clone(),
        ];
        refused(&parameters, int.clone(), "Position", "parameter 1 is");
        let returns = HookedType::Value(vector().into());
        refused(
            std::slice::from_ref(&int),
            returns,
            "PriceReturned",
            "which can't be read as",
        );
        refused(&position, int, "NoSuchMethod", "Ops::NoSuchMethod");
    }

    /// The invoke hands a struct back too.
    #[test]
    fn a_struct_is_returned_by_an_invoke() {
        let _fields = fields();
        let Some(runtime) = runtime() else { return };
        let shape = Shape::named("PriceReturned");
        let original = prepare(runtime, shape, true).unwrap();
        // SAFETY: `static decimal PriceReturned(int)`, called by its name.
        let outcome =
            unsafe { original.call(0, &[OriginalArgument::Value(Value::I32(41))]) }.unwrap();
        let OriginalOutcome::Returned(OriginalResult::Value(Value::Struct(returned))) = outcome
        else {
            panic!("{outcome:?}");
        };
        // A decimal's flags and high word, then its low and middle ones.
        assert_eq!(returned.field(0).unwrap(), Value::I32(0));
        assert_eq!(returned.field(2).unwrap(), Value::U64(41));
    }

    /// A struct of one integer goes in and comes back as the integer, next
    /// to one that needs the invoke.
    #[test]
    fn a_struct_of_one_integer_is_the_integer() {
        let _fields = fields();
        let Some(runtime) = runtime() else { return };
        let name = ManagedMethodName::new(ASSEMBLY, TYPE, "Masked");
        let prepare = |mask: Type| {
            let parameters = [
                HookedType::Value(vector().into()),
                HookedType::Value(mask.clone()),
            ];
            OriginalCall::prepare(runtime, &parameters, &HookedType::Value(mask), Some(&name))
        };
        let original = prepare(Type::I32).unwrap();
        let at = StructValue::new(vector(), vec![0; 12]).unwrap();
        let arguments = [
            OriginalArgument::Value(Value::Struct(at)),
            OriginalArgument::Value(Value::I32(-8)),
        ];
        // SAFETY: `static Mask Masked(Vector, Mask)`, called by its name.
        let outcome = unsafe { original.call(0, &arguments) }.unwrap();
        assert!(
            matches!(
                outcome,
                OriginalOutcome::Returned(OriginalResult::Value(Value::I32(-7)))
            ),
            "{outcome:?}"
        );
        for wrong in [Type::I64, Type::F32] {
            let error = prepare(wrong).unwrap_err().to_string();
            assert!(error.contains("parameter 1 is"), "{error}");
        }
    }

    /// The hook lets its own call of the original through, and is entered
    /// for every call the method makes of itself.
    #[test]
    fn a_method_that_calls_itself_is_hooked_each_time() {
        let _fields = fields();
        let Some(runtime) = runtime() else { return };
        let shape: &'static Shape = &Shape {
            name: "Down",
            parameters: &[Parameter::Int32; 17],
            returns: Returns::Int32,
        };
        assert_eq!(integer(runtime, "CallDown", &[3]), 3);
        let original = prepare(runtime, shape, true).unwrap();
        let hooked = hook(runtime, shape, original, Behaviour::Unchanged);
        assert_eq!(integer(runtime, "CallDown", &[3]), 3);
        assert!(hooked.failures.lock().unwrap().is_empty());
        // Four calls, each entered once more for its original.
        assert_eq!(hooked.entries.load(Ordering::SeqCst), 8);
    }
}
