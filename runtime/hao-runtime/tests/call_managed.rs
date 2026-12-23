#![cfg(any(all(feature = "coreclr", target_arch = "x86_64"), feature = "mono"))]

//! [`Runtime::call_managed`] on both runtimes: every kind of argument in
//! every place a call function of its own has trouble with, every kind of
//! result, and an exception from each route as an error.

mod common;

use common::objects::{
    collect, entry, load, text, text_of, Target, ASSEMBLY, PLAYER, THROWN, TYPE,
};
use hao_runtime::{
    CallTarget, Error, HandleCallArgument as Argument, HandleCallResult as Returned,
    HandleCallResultKind as Kind, ManagedMethodName, ObjectHandle, Result, Runtime,
};

/// How a test names the method it calls.
#[derive(Clone, Copy, PartialEq, Debug)]
enum By {
    Address,
    Name,
}

/// Calls `type_name::method`.
fn call_on(
    runtime: &Runtime,
    by: By,
    type_name: &str,
    method: &str,
    arguments: &[Argument<'_>],
    kind: Kind,
) -> Result<Returned> {
    let address = runtime.method_pointer(ASSEMBLY, type_name, method).unwrap() as usize;
    let name = ManagedMethodName::new(ASSEMBLY, type_name, method);
    let target = match by {
        By::Address => CallTarget::Address(address),
        By::Name => CallTarget::Method {
            name: &name,
            address,
        },
    };
    // SAFETY: each caller below passes what the method takes.
    unsafe { runtime.call_managed(target, arguments, kind) }
}

fn call(
    runtime: &Runtime,
    by: By,
    method: &str,
    arguments: &[Argument<'_>],
    kind: Kind,
) -> Result<Returned> {
    call_on(runtime, by, TYPE, method, arguments, kind)
}

fn null(runtime: &Runtime) -> ObjectHandle {
    // SAFETY: 0 is the handle for `null`, which owns nothing.
    unsafe { ObjectHandle::from_raw(runtime, 0) }
}

/// The result as an `int`, whose upper half a call may leave unspecified.
fn int(result: Result<Returned>) -> i32 {
    match result.unwrap() {
        Returned::Integer(value) => value as i32,
        other => panic!("asked for an integer, got {other:?}"),
    }
}

fn double(result: Result<Returned>) -> f64 {
    match result.unwrap() {
        Returned::Float64(value) => value,
        other => panic!("asked for a double, got {other:?}"),
    }
}

fn float(result: Result<Returned>) -> f32 {
    match result.unwrap() {
        Returned::Float32(value) => value,
        other => panic!("asked for a float, got {other:?}"),
    }
}

fn string(result: Result<Returned>) -> Option<String> {
    match result.unwrap() {
        Returned::String(value) => value,
        other => panic!("asked for a string, got {other:?}"),
    }
}

fn object(result: Result<Returned>) -> ObjectHandle {
    match result.unwrap() {
        Returned::Handle(value) => value,
        other => panic!("asked for an object, got {other:?}"),
    }
}

fn nothing(result: Result<Returned>) {
    assert!(matches!(result, Ok(Returned::Nothing)), "{result:?}");
}

/// What `TakesFloat` and the like stored.
fn last(runtime: &Runtime) -> f64 {
    double(call(runtime, By::Address, "Last", &[], Kind::Float64))
}

fn integer(value: i64) -> Argument<'static> {
    Argument::Integer(value as u64)
}

/// Calls without objects: integers in their own widths, one float last, and
/// a result of each kind.
fn plain_arguments(runtime: &Runtime, by: By) {
    let narrow = [integer(-5), integer(250), integer(-300), integer(65_000)];
    assert_eq!(
        int(call(runtime, by, "Narrow", &narrow, Kind::Integer)),
        -5 + 250 - 300 + 65_000
    );
    assert_eq!(
        double(call(runtime, by, "Halved", &[integer(-7)], Kind::Float64)),
        -3.5
    );
    assert_eq!(
        float(call(
            runtime,
            by,
            "HalvedSingle",
            &[integer(-7)],
            Kind::Float32
        )),
        -3.5
    );
    nothing(call(
        runtime,
        by,
        "TakesFloat",
        &[Argument::Float32(1.5)],
        Kind::Nothing,
    ));
    assert_eq!(last(runtime), 1.5);
    nothing(call(
        runtime,
        by,
        "TakesDouble",
        &[Argument::Float64(-0.1)],
        Kind::Nothing,
    ));
    assert_eq!(last(runtime), -0.1);
    nothing(call(
        runtime,
        by,
        "TakesIntegerThenFloat",
        &[integer(3), Argument::Float32(0.25)],
        Kind::Nothing,
    ));
    assert_eq!(last(runtime), 3.25);
    assert_eq!(
        string(call(runtime, by, "Text", &[], Kind::String)).as_deref(),
        Some("item-7")
    );
    let made = object(call(runtime, by, "Text", &[], Kind::Handle));
    collect(runtime);
    assert_eq!(text_of(runtime, &made).as_deref(), Some("item-7"));
    nothing(call(runtime, by, "Garbage", &[integer(1)], Kind::Nothing));
    assert_eq!(
        int(call(runtime, by, "DayAfter", &[integer(5)], Kind::Integer)),
        6
    );
}

/// Objects and nulls first, last, in the middle, beside floats, past the
/// registers and in a full set of them.
fn objects_anywhere(runtime: &Runtime, by: By) {
    let item = text(runtime);
    let other = runtime.new_string_handle("other").unwrap();
    let null = null(runtime);
    let (item, other, null) = (
        Argument::Handle(&item),
        Argument::Handle(&other),
        Argument::Handle(&null),
    );
    collect(runtime);
    let same = |first, second| int(call(runtime, by, "Same", &[first, second], Kind::Integer));
    assert_eq!(
        (same(item, item), same(item, other), same(null, item)),
        (1, 0, 0)
    );
    assert_eq!((same(null, null), same(item, null)), (1, 0));
    let same_after = [integer(9), item, item];
    assert_eq!(
        int(call(runtime, by, "SameAfter", &same_after, Kind::Integer)),
        9
    );
    let weight = |object| {
        double(call(
            runtime,
            by,
            "Weight",
            &[integer(4), object],
            Kind::Float64,
        ))
    };
    assert_eq!((weight(item), weight(null)), (4.5, -1.0));
    nothing(call(
        runtime,
        by,
        "TakesObjectThenFloat",
        &[item, Argument::Float32(0.5)],
        Kind::Nothing,
    ));
    assert_eq!(last(runtime), 0.5);
    nothing(call(
        runtime,
        by,
        "TakesObjectThenFloat",
        &[null, Argument::Float32(0.5)],
        Kind::Nothing,
    ));
    assert_eq!(last(runtime), -1.0);
    nothing(call(
        runtime,
        by,
        "TakesTwoThenDouble",
        &[integer(2), item, item, Argument::Float64(0.75)],
        Kind::Nothing,
    ));
    assert_eq!(last(runtime), 2.75);
    let float_first = |object| {
        let arguments = [Argument::Float32(0.5), object, integer(3)];
        float(call(runtime, by, "FloatFirst", &arguments, Kind::Float32))
    };
    assert_eq!((float_first(item), float_first(null)), (3.5, -1.0));
    let eight = |object| {
        let mut arguments: Vec<Argument<'_>> = (1..=7).map(integer).collect();
        arguments.push(object);
        int(call(runtime, by, "Eight", &arguments, Kind::Integer))
    };
    assert_eq!((eight(item), eight(null)), (128, 28));
    let joined = [item, other, integer(5)];
    assert_eq!(
        string(call(runtime, by, "Joined", &joined, Kind::String)).as_deref(),
        Some("item-7other5")
    );
    assert_eq!(
        string(call(runtime, by, "TextOf", &[null], Kind::String)),
        None
    );
    // The collector runs, and moves what it can, inside the call.
    let kept = object(call(
        runtime,
        by,
        "SameAfterCollecting",
        &[other],
        Kind::Handle,
    ));
    assert_eq!(text_of(runtime, &kept).as_deref(), Some("other"));
}

fn instance_methods(runtime: &Runtime, by: By) {
    let player = object(call(runtime, by, "NewPlayer", &[integer(6)], Kind::Handle));
    let item = text(runtime);
    let on_player = |method: &str, arguments: &[Argument<'_>], kind| {
        let mut all = vec![Argument::Handle(&player)];
        all.extend_from_slice(arguments);
        call_on(runtime, by, PLAYER, method, &all, kind)
    };
    assert_eq!(int(on_player("GetLevel", &[], Kind::Integer)), 6);
    assert_eq!(
        int(on_player("AddLevels", &[integer(-2)], Kind::Integer)),
        4
    );
    assert_eq!(
        string(on_player("Describe", &[], Kind::String)).as_deref(),
        Some("player")
    );
    assert!(object(on_player("GetHeld", &[], Kind::Handle)).is_null());
    nothing(on_player("Hold", &[Argument::Handle(&item)], Kind::Nothing));
    let held = object(on_player("GetHeld", &[], Kind::Handle));
    assert!(held.is_same_object(&item).unwrap());
    assert_eq!(
        int(on_player(
            "Holds",
            &[Argument::Handle(&item)],
            Kind::Integer
        )),
        4
    );
    assert_eq!(
        double(on_player(
            "Scaled",
            &[Argument::Float64(0.5)],
            Kind::Float64
        )),
        2.0
    );
    assert_eq!(
        float(on_player(
            "ScaledSingle",
            &[Argument::Float32(0.5)],
            Kind::Float32
        )),
        2.0
    );
    assert_thrown(on_player("Throw", &[integer(1)], Kind::Integer), "Throw");
}

fn assert_thrown(result: Result<Returned>, what: &str) {
    assert!(
        matches!(&result, Err(Error::Managed { type_name, message })
            if type_name == THROWN && message == "boom"),
        "{what}: {result:?}"
    );
}

/// An exception from a call without arguments, on a first object, and beside
/// an object further on.
fn exceptions(runtime: &Runtime, by: By) {
    let item = text(runtime);
    for _ in 0..3 {
        let result = call(runtime, by, "ThrowsNothingTaken", &[], Kind::Integer);
        assert_thrown(result, "ThrowsNothingTaken");
        let arguments = [Argument::Handle(&item)];
        let result = call(runtime, by, "Throws", &arguments, Kind::Integer);
        assert_thrown(result, "Throws");
    }
    // One the runtime itself raises, for a null where there may be none.
    let null = null(runtime);
    let result = call(
        runtime,
        by,
        "Length",
        &[Argument::Handle(&null)],
        Kind::Integer,
    );
    assert!(
        matches!(&result, Err(Error::Managed { type_name, .. })
            if type_name == "System.NullReferenceException"),
        "{result:?}"
    );
}

fn every_call(runtime: &Runtime) {
    for by in [By::Address, By::Name] {
        plain_arguments(runtime, by);
        objects_anywhere(runtime, by);
        instance_methods(runtime, by);
        exceptions(runtime, by);
    }
}

/// A call frees what dropped shared handles left behind.
fn a_call_frees_pending_handles(runtime: &Runtime) {
    let shared = hao_runtime::SharedObjectHandle::from(text(runtime));
    drop(shared);
    nothing(call(
        runtime,
        By::Address,
        "Garbage",
        &[integer(1)],
        Kind::Nothing,
    ));
    assert_eq!(hao_runtime::free_pending_handles(), 0);
}

#[cfg(all(feature = "coreclr", target_arch = "x86_64"))]
mod coreclr {
    use std::sync::{Mutex, OnceLock};

    use hao_runtime::gc_mode::CooperativeScope;

    use super::*;

    fn runtime() -> Option<&'static Runtime> {
        static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
        RUNTIME
            .get_or_init(|| {
                hao_runtime::find_dotnet_root()?;
                let runtime = Runtime::coreclr().unwrap();
                load(&runtime, Target::CoreClr);
                Some(runtime)
            })
            .as_ref()
    }

    /// What the detour calls, looked up before it runs.
    struct ForDetour {
        same_after: usize,
        only_from_a_detour: usize,
        takes_two_then_double: usize,
        float_first: usize,
        throws: usize,
        text: usize,
        item: ObjectHandle,
    }

    static FOR_DETOUR: OnceLock<ForDetour> = OnceLock::new();
    static SEEN: Mutex<Vec<(&str, Result<Returned>)>> = Mutex::new(Vec::new());

    extern "C" fn detour(_object: usize, x: i32) -> i32 {
        // SAFETY: managed code jumps here with no transition.
        let _mode = unsafe { CooperativeScope::enter() };
        let runtime = runtime().unwrap();
        let methods = FOR_DETOUR.get().unwrap();
        let (item, null) = (&methods.item, &null(runtime));
        let x = integer(x.into());
        // SAFETY: each method takes what it is given.
        let call = |name, address, arguments: &[Argument<'_>], kind| unsafe {
            let result = runtime.call_managed(CallTarget::Address(address), arguments, kind);
            SEEN.lock().unwrap().push((name, result));
        };
        let object = Argument::Handle(item);
        call("fixed helper", methods.text, &[], Kind::String);
        call("receiver", methods.throws, &[object], Kind::Integer);
        call(
            "prepared",
            methods.same_after,
            &[x, object, object],
            Kind::Integer,
        );
        let four = [x, integer(1), object, object];
        call(
            "by address",
            methods.only_from_a_detour,
            &four,
            Kind::Integer,
        );
        let four = [
            x,
            integer(1),
            Argument::Handle(null),
            Argument::Handle(null),
        ];
        call(
            "nulls by address",
            methods.only_from_a_detour,
            &four,
            Kind::Integer,
        );
        let and_double = [x, object, object, Argument::Float64(0.5)];
        call(
            "by address and a double",
            methods.takes_two_then_double,
            &and_double,
            Kind::Nothing,
        );
        let float_first = [Argument::Float32(0.5), object, x];
        call("no route", methods.float_first, &float_first, Kind::Float32);
        42
    }

    /// One test, in order: the detour needs shapes that nothing prepared.
    #[test]
    fn every_call_is_made_from_a_host_thread_and_a_raw_detour() {
        let Some(runtime) = runtime() else {
            eprintln!("skipping: .NET is not installed");
            return;
        };
        runtime.warm_try_call().unwrap();
        use hao_runtime::HandleCallArgumentKind::{Handle, Integer};
        runtime
            .warm_handle_call(&[Integer, Handle, Handle], Kind::Integer)
            .unwrap();
        let methods = ForDetour {
            same_after: entry(runtime, "SameAfter"),
            only_from_a_detour: entry(runtime, "OnlyFromADetour"),
            takes_two_then_double: entry(runtime, "TakesTwoThenDouble"),
            float_first: entry(runtime, "FloatFirst"),
            throws: entry(runtime, "Throws"),
            text: entry(runtime, "Text"),
            item: text(runtime),
        };
        assert!(FOR_DETOUR.set(methods).is_ok());
        let call_detoured = entry(runtime, "CallDetoured");
        // SAFETY: `detour` has `Detoured`'s signature and stays alive.
        let hook = unsafe {
            runtime.hook_method_raw(ASSEMBLY, TYPE, "Detoured", detour as *const () as *mut u8)
        }
        .unwrap();
        // SAFETY: `int CallDetoured(int)` is static.
        let returned = unsafe { runtime.invoke(call_detoured, &[8]) }.unwrap();
        assert_eq!(returned as i32, 42);
        drop(hook);

        let mut seen = std::mem::take(&mut *SEEN.lock().unwrap()).into_iter();
        let mut next = |name: &str| {
            let (seen, result) = seen.next().unwrap();
            assert_eq!(seen, name);
            result
        };
        assert_eq!(string(next("fixed helper")).as_deref(), Some("item-7"));
        assert_thrown(next("receiver"), "on a receiver in a detour");
        assert_eq!(int(next("prepared")), 8);
        assert_eq!(int(next("by address")), 9);
        assert_eq!(int(next("nulls by address")), 9);
        nothing(next("by address and a double"));
        assert_eq!(last(runtime), 8.5);
        let no_route = next("no route");
        assert!(
            matches!(&no_route, Err(Error::Other(why)) if why.contains("warm_handle_call")),
            "{no_route:?}"
        );

        every_call(runtime);
        a_call_frees_pending_handles(runtime);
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
                    load(&runtime, Target::Mono);
                    Some(runtime)
                }
                Err(error) => {
                    eprintln!("skipping: {error}");
                    None
                }
            })
            .as_ref()
    }

    /// The methods share a field that some of them store to.
    #[test]
    fn every_call_is_made() {
        let Some(runtime) = runtime() else { return };
        every_call(runtime);
        a_call_frees_pending_handles(runtime);
    }

    #[test]
    fn a_named_method_converts_what_it_is_given_and_what_it_returns() {
        let Some(runtime) = runtime() else { return };
        let named = |method, arguments: &[Argument<'_>], kind| {
            call(runtime, By::Name, method, arguments, kind)
        };
        // A narrow result is extended, and a `float` read as a `double`.
        let minus_one = named("MinusOne", &[], Kind::Integer);
        assert!(matches!(minus_one, Ok(Returned::Integer(u64::MAX))));
        assert_eq!(
            double(named("HalvedSingle", &[integer(3)], Kind::Float64)),
            1.5
        );
        // Either kind of float for either parameter.
        let arguments = [integer(1), Argument::Float64(0.5)];
        let player = object(named("NewPlayer", &[integer(6)], Kind::Handle));
        nothing(named("TakesIntegerThenFloat", &arguments, Kind::Nothing));
        let scaled = call_on(
            runtime,
            By::Name,
            PLAYER,
            "Scaled",
            &[Argument::Handle(&player), Argument::Float32(0.5)],
            Kind::Float64,
        );
        assert_eq!(double(scaled), 3.0);
        // A result nobody asked for is dropped, one there is none of is 0.
        nothing(named("Text", &[], Kind::Nothing));
        assert_eq!(int(named("Garbage", &[integer(0)], Kind::Integer)), 0);
        // An address where the method takes one, and null as a number.
        let mut count = 41i32;
        let address = Argument::Integer(&raw mut count as u64);
        assert_eq!(int(named("Increment", &[address], Kind::Integer)), 42);
        assert_eq!(count, 42);
        let pointer = named("PointerTo", &[address], Kind::Integer).unwrap();
        assert!(
            matches!(pointer, Returned::Integer(value) if value == &raw mut count as u64),
            "{pointer:?}"
        );
        assert_eq!(string(named("TextOf", &[integer(0)], Kind::String)), None);
        // More arguments than the helper for an address takes.
        let seventeen: Vec<Argument<'_>> = (1..=17).map(integer).collect();
        assert_eq!(
            int(named("Seventeen", &seventeen, Kind::Integer)),
            17 * 18 / 2
        );
    }

    #[test]
    fn a_named_method_refuses_what_it_does_not_take_before_it_runs() {
        let Some(runtime) = runtime() else { return };
        let item = text(runtime);
        let item = Argument::Handle(&item);
        let refused = |type_name, method, arguments: &[Argument<'_>], kind, why: &str| {
            let result = call_on(runtime, By::Name, type_name, method, arguments, kind);
            assert!(
                matches!(&result, Err(Error::Other(message)) if message.contains(why)),
                "{method}: {result:?}"
            );
        };
        let null = null(runtime);
        let null = Argument::Handle(&null);
        refused(
            PLAYER,
            "Describe",
            &[null],
            Kind::String,
            "`ManagedObjects.Player::Describe` was called on a null object",
        );
        refused(
            PLAYER,
            "Describe",
            &[integer(0)],
            Kind::String,
            "on a null object",
        );
        refused(
            TYPE,
            "Same",
            &[item],
            Kind::Integer,
            "takes 2 arguments (its instance included), and was called with 1",
        );
        refused(
            TYPE,
            "ThrowsNothingTaken",
            &[integer(1)],
            Kind::Integer,
            "takes 0 arguments",
        );
        refused(
            TYPE,
            "Halved",
            &[item],
            Kind::Float64,
            "was given an object",
        );
        refused(
            TYPE,
            "TakesFloat",
            &[integer(1)],
            Kind::Nothing,
            "was given an integer",
        );
        refused(
            TYPE,
            "Same",
            &[item, Argument::Float32(1.0)],
            Kind::Integer,
            "argument 1",
        );
        refused(
            TYPE,
            "Halved",
            &[integer(1)],
            Kind::Integer,
            "not the Integer the call asks for",
        );
        refused(TYPE, "Text", &[], Kind::Float64, "not the Float64");
    }

    /// What the runtime's invoke can't be used for goes to the address, with
    /// its exceptions still caught.
    #[test]
    fn a_method_no_invoke_takes_is_called_at_its_address() {
        let Some(runtime) = runtime() else { return };
        // The address says which overload is meant; the name does not.
        let overloaded = runtime
            .find_method_from_loaded_sig(ASSEMBLY, TYPE, "Overloaded", &["object"])
            .unwrap() as usize;
        let name = ManagedMethodName::new(ASSEMBLY, TYPE, "Overloaded");
        let item = text(runtime);
        for name in [&name, &name.clone().with_param_count(1)] {
            let target = CallTarget::Method {
                name,
                address: overloaded,
            };
            // SAFETY: `int Overloaded(object)` is static.
            let result =
                unsafe { runtime.call_managed(target, &[Argument::Handle(&item)], Kind::Integer) };
            assert_eq!(int(result), 100);
        }
        let mut count = 7i32;
        let address = Argument::Integer(&raw mut count as u64);
        // A `ref` result is the address, not what is there.
        let by_ref = call(runtime, By::Name, "RefTo", &[address], Kind::Integer).unwrap();
        assert!(
            matches!(by_ref, Returned::Integer(value) if value == &raw mut count as u64),
            "{by_ref:?}"
        );
        // A name nothing goes by.
        let unknown = ManagedMethodName::new(ASSEMBLY, TYPE, "NoSuchMethod");
        for _ in 0..2 {
            let target = CallTarget::Method {
                name: &unknown,
                address: entry(runtime, "ThrowsNothingTaken"),
            };
            // SAFETY: the address is of a static method taking nothing.
            let result = unsafe { runtime.call_managed(target, &[], Kind::Integer) };
            assert_thrown(result, "at the address of a method not found by name");
        }
    }

    #[cfg(all(feature = "coreclr", target_arch = "x86_64"))]
    #[test]
    fn there_is_no_code_to_keep() {
        let Some(runtime) = runtime() else { return };
        assert!(runtime.keep_compiled_code(entry(runtime, "Text")).is_ok());
    }

    #[test]
    fn a_nested_type_is_named_after_a_plus() {
        let Some(runtime) = runtime() else { return };
        let address = runtime
            .method_pointer(ASSEMBLY, &format!("{TYPE}/Inner"), "Twice")
            .unwrap() as usize;
        let name =
            ManagedMethodName::new(ASSEMBLY, format!("{TYPE}+Inner"), "Twice").with_param_count(1);
        let target = CallTarget::Method {
            name: &name,
            address,
        };
        // SAFETY: `int Twice(int)` is static.
        let result = unsafe { runtime.call_managed(target, &[integer(4)], Kind::Integer) };
        assert_eq!(int(result), 8);
        // Checked against the signature, so it was found by that name.
        // SAFETY: a call with too few arguments is refused before it is made.
        let refused = unsafe { runtime.call_managed(target, &[], Kind::Integer) };
        assert!(matches!(refused, Err(Error::Other(_))), "{refused:?}");
    }
}
