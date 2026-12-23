#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! A method's code is found behind however many stubs the runtime has put in
//! front of it: static and virtual methods are resolved, and hooked, in each
//! state tiered compilation takes them through.

use std::{
    sync::atomic::{AtomicI32, Ordering},
    time::Duration,
};

use hao::{
    dotnet::{
        entries::{well_known::SystemType, Method, TypeDef},
        il::{Emitter, OpCode},
        md::streams::tables_stream::{MethodFlags, MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{jit, ObjectHandle, Runtime};

const ASSEMBLY: &str = "ManyMethods";
const WORK: &str = "ManyMethods.Work";
const SHAPE: &str = "ManyMethods.Shape";
/// Methods of each kind.
const METHODS: usize = 150;

/// ```csharp
/// public static class ManyMethods.Work {
///     [NoInlining] public static int Step0(int x) => x / 7 * 7 + x % 7 + 1;   // long enough to patch
///     // ... to Step149
///     public static object NewShape() => new Shape();
/// }
/// public class ManyMethods.Shape {
///     // The entry point handed out for a virtual method is a stub of its own.
///     [NoInlining] public virtual int Turn0(int x) => x / 7 * 7 + x % 7 + 1;
///     // ... to Turn149
/// }
/// ```
fn assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let object = module.corlib_type(SystemType::Object).unwrap();
    let object_constructor = module
        .import_corlib_method(
            SystemType::Object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    // `x / 7 * 7 + x % 7 + 1`, for `x` in argument `argument`.
    let increment = |argument: u16| {
        Emitter::build(|e| {
            e.ldarg(argument).ldc_i4(7).op(OpCode::Div);
            e.ldc_i4(7).op(OpCode::Mul);
            e.ldarg(argument).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
            e.ldc_i4(1).op(OpCode::Add).ret();
        })
    };
    let work = module.add_static_class(ASSEMBLY, "Work").unwrap();
    let shape = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ASSEMBLY,
        "Shape",
        Some(object),
    ));
    let new_shape = shape.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).call(object_constructor.clone()).ret();
    })));
    for index in 0..METHODS {
        let signature = MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
        let mut step =
            Method::public_static(format!("Step{index}"), signature).with_body(increment(0));
        step.impl_flags |= MethodImplFlags::NoInlining;
        work.add_method(step);

        let mut turn = Method::new(
            MethodFlags::Public
                | MethodFlags::Virtual
                | MethodFlags::HideBySig
                | MethodFlags::NewSlot,
            format!("Turn{index}"),
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(increment(1));
        turn.impl_flags |= MethodImplFlags::NoInlining;
        shape.add_method(turn);
    }
    work.add_method(
        Method::public_static("NewShape", MethodSig::new_static(TypeSig::OBJECT, vec![]))
            .with_body(Emitter::build(|e| {
                e.newobj(new_shape.clone()).ret();
            })),
    );
    module.write().unwrap()
}

/// Calls that ran the detour.
static DETOURED: AtomicI32 = AtomicI32::new(0);

/// Runs in place of a `Step`.
extern "C" fn step_detour(x: i32) -> i32 {
    DETOURED.fetch_add(1, Ordering::SeqCst);
    x + 1000
}

/// Runs in place of a `Turn`.
extern "C" fn turn_detour(_shape: usize, x: i32) -> i32 {
    DETOURED.fetch_add(1, Ordering::SeqCst);
    x + 1000
}

/// Whether the code at `address` starts as one of the runtime's stubs does:
/// a jump through a slot, a relative jump, or the load of a call counter.
fn starts_as_a_stub(address: usize) -> bool {
    // SAFETY: a resolved address is the start of mapped code.
    let start = unsafe { std::slice::from_raw_parts(address as *const u8, 3) };
    matches!(start, [0xff, 0x25, _] | [0xe9, _, _] | [0x48, 0x8b, 0x05])
}

/// One method under test: how it is found, called and detoured.
struct Subject<'a> {
    runtime: &'a Runtime,
    type_name: &'static str,
    name: String,
    entry: usize,
    /// The object a `Turn` is called on.
    receiver: Option<&'a ObjectHandle>,
}

impl Subject<'_> {
    fn call(&self, x: i32) -> i32 {
        // SAFETY: the method takes an `int`, after its receiver if it has one.
        let returned = unsafe {
            match self.receiver {
                Some(receiver) => self
                    .runtime
                    .call_on_handle(self.entry, receiver, &[x as u64]),
                None => self.runtime.invoke(self.entry, &[x as u64]),
            }
        };
        returned.unwrap() as i32
    }

    /// Resolves the method's code from its entry point and checks that it is
    /// code. `when` says what has happened to the method, for a failure.
    fn resolve(&self, when: &str) {
        let name = &self.name;
        // SAFETY: `entry` is the method's entry point.
        let code = unsafe { jit::resolve_jit_body(self.entry) }
            .unwrap_or_else(|error| panic!("{name}, {when}: {error}"));
        assert!(
            !starts_as_a_stub(code),
            "{name}, {when}: resolved to a stub at {code:#x}: {}",
            unsafe { jit::peek_bytes(code, 16) }
        );
    }

    /// Hooks the method, checks that a call runs the detour, and removes the
    /// hook again.
    fn hook(&self, when: &str) {
        let name = &self.name;
        let detour = match self.receiver {
            Some(_) => turn_detour as *const () as *mut u8,
            None => step_detour as *const () as *mut u8,
        };
        // SAFETY: the detour has the method's signature and stays alive.
        let hook = unsafe {
            self.runtime
                .hook_method_raw(ASSEMBLY, self.type_name, name, detour)
        }
        .unwrap_or_else(|error| panic!("{name}, {when}: {error}"));
        let before = DETOURED.load(Ordering::SeqCst);
        assert_eq!(self.call(41), 1041, "{name}, {when}");
        assert_eq!(
            DETOURED.load(Ordering::SeqCst),
            before + 1,
            "{name}, {when}"
        );
        hook.remove().unwrap();
        assert_eq!(self.call(41), 42, "{name}, {when}");
    }
}

#[test]
fn a_method_s_code_is_resolved_and_hooked_in_every_tiering_state() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime.load_assembly_bytes(ASSEMBLY, &assembly()).unwrap();
    let new_shape = runtime.method_pointer(ASSEMBLY, WORK, "NewShape").unwrap() as usize;
    // SAFETY: `ManyMethods.Work::NewShape()`.
    let shape = unsafe { runtime.call_returning_handle(new_shape, &[]) }.unwrap();
    let subject = |type_name: &'static str, name: String| Subject {
        entry: runtime.method_pointer(ASSEMBLY, type_name, &name).unwrap() as usize,
        receiver: (type_name == SHAPE).then_some(&shape),
        runtime: &runtime,
        type_name,
        name,
    };
    let subjects: Vec<Subject<'_>> = (0..METHODS)
        .flat_map(|index| {
            [
                subject(WORK, format!("Step{index}")),
                subject(SHAPE, format!("Turn{index}")),
            ]
        })
        .collect();

    // Called once (compiled), then past the thirty calls after which the
    // runtime counts calls, then past the count at which it recompiles; with
    // a pause after each, since it does both in the background once nothing
    // new has been compiled for a while.
    let mut resolutions = 0;
    for (stage, calls) in [1, 40, 40, 200, 200].into_iter().enumerate() {
        for (index, subject) in subjects.iter().enumerate() {
            for _ in 0..calls {
                assert_eq!(subject.call(41), 42);
            }
            subject.resolve(&format!("stage {stage}, just called"));
            resolutions += 1;
            // A few of each kind at each stage; a hook takes a while to make.
            if index % 60 < 2 {
                subject.hook(&format!("stage {stage}, just called"));
            }
        }
        std::thread::sleep(Duration::from_millis(150));
        for (index, subject) in subjects.iter().enumerate() {
            subject.resolve(&format!("stage {stage}, after a pause"));
            resolutions += 1;
            if index % 60 >= 58 {
                subject.hook(&format!("stage {stage}, after a pause"));
            }
        }
    }
    assert_eq!(resolutions, 2 * METHODS * 2 * 5);
}
