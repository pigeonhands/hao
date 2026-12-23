#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

//! The pump on Godot's per-frame callback, against a stand-in `GodotSharp`
//! whose `FrameCallback` is declared like the real one and called the way the
//! engine calls it: through the function pointer C# hands the engine.
//!
//! The pump is process-global, so each test runs its scenario in a process of
//! its own: this binary again, told which by an environment variable.

use std::{
    ffi::{c_char, c_void, CStr},
    path::PathBuf,
    process::Command,
    ptr::NonNull,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use hao::prelude::well_known::{SystemRuntimeInteropServicesType, SystemType};
use hao::prelude::*;
use hao_godot::{dispatch, lifecycle};
use hao_runtime::Runtime;

const SCENARIO_VARIABLE: &str = "HAO_GODOT_FRAME_PUMP_SCENARIO";

/// ```csharp
/// namespace Godot.Bridge;
/// public static class ScriptManagerBridge {
///     static int frames;
///     [UnmanagedCallersOnly] internal static void FrameCallback() {
///         try { frames++; } catch (Exception) { }
///     }
///     // What the engine is given at startup.
///     [UnmanagedCallersOnly] public static nint Create() => (nint)(delegate* unmanaged<void>)&FrameCallback;
///     [UnmanagedCallersOnly] public static int Frames() => frames;
/// }
/// ```
fn stand_in() -> Vec<u8> {
    let mut module = Module::new(
        "GodotSharp",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let unmanaged_callers_only = module
        .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)
        .unwrap();
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let bridge = module
        .add_static_class("Godot.Bridge", "ScriptManagerBridge")
        .unwrap();
    let frames = bridge.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "frames",
        FieldSig::new(TypeSig::INT32),
    ));
    let mut frame_callback = Method::public_static(
        "FrameCallback",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    )
    .with_attribute(unmanaged_callers_only.clone())
    .with_body(Emitter::build(|e| {
        e.try_catch(
            exception.clone(),
            |e| {
                e.ldsfld(frames.clone()).ldc_i4(1).op(OpCode::Add);
                e.stsfld(frames.clone());
            },
            |e| {
                e.pop();
            },
        );
        e.ret();
    }));
    frame_callback.flags.remove(MethodFlags::Public);
    frame_callback.flags |= MethodFlags::Assem;
    let frame_callback = bridge.add_method(frame_callback);
    bridge.add_method(
        Method::public_static("Create", MethodSig::new_static(TypeSig::NATIVE_INT, vec![]))
            .with_attribute(unmanaged_callers_only.clone())
            .with_body(Emitter::build(|e| {
                e.ldftn(frame_callback).ret();
            })),
    );
    bridge.add_method(
        Method::public_static("Frames", MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_attribute(unmanaged_callers_only)
            .with_body(Emitter::build(|e| {
                e.ldsfld(frames).ret();
            })),
    );
    module.write().unwrap()
}

/// ```csharp
/// public static class Game.Main { [UnmanagedCallersOnly] public static void _Process() { } }
/// ```
fn game() -> Vec<u8> {
    let mut module = Module::new(
        "Game",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let unmanaged_callers_only = module
        .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)
        .unwrap();
    let main = module.add_static_class("Game", "Main").unwrap();
    main.add_method(
        Method::public_static("_Process", MethodSig::new_static(TypeSig::VOID, vec![]))
            .with_attribute(unmanaged_callers_only)
            .with_body(Emitter::build(|e| {
                e.ret();
            })),
    );
    module.write().unwrap()
}

/// Frames the pump ran, and how many of them outside managed code.
static TICKS: AtomicUsize = AtomicUsize::new(0);
static OUTSIDE_MANAGED_CODE: AtomicUsize = AtomicUsize::new(0);

fn count_ticks() {
    lifecycle::on_process(|| {
        TICKS.fetch_add(1, Ordering::SeqCst);
        let outside = !hao_runtime::gc_mode::is_cooperative();
        OUTSIDE_MANAGED_CODE.fetch_add(outside as usize, Ordering::SeqCst);
    });
}

fn native<R>(
    runtime: &Runtime,
    assembly: &str,
    type_name: &str,
    method: &str,
) -> extern "C" fn() -> R {
    let address = runtime
        .function_pointer(assembly, type_name, method)
        .unwrap();
    // SAFETY: every method asked for here is an `[UnmanagedCallersOnly]` one
    // without parameters that returns an `R`.
    unsafe { std::mem::transmute(address) }
}

/// The engine's side: the function pointer it was given, and the count that
/// says the managed method itself ran.
struct Engine {
    frame: extern "C" fn(),
    frames: extern "C" fn() -> i32,
}

impl Engine {
    fn start(runtime: &Runtime) -> Self {
        let bridge = "Godot.Bridge.ScriptManagerBridge";
        let create = native::<usize>(runtime, "GodotSharp", bridge, "Create");
        Self {
            // SAFETY: `FrameCallback` takes and returns nothing.
            frame: unsafe { std::mem::transmute::<usize, extern "C" fn()>(create()) },
            frames: native::<i32>(runtime, "GodotSharp", bridge, "Frames"),
        }
    }

    /// Runs frames, often enough and for long enough that the runtime
    /// compiles the method again, and checks that each ran both the method
    /// and the callbacks, once.
    fn run_and_check(&self) {
        let ticks = TICKS.load(Ordering::SeqCst);
        let outside = OUTSIDE_MANAGED_CODE.load(Ordering::SeqCst);
        let frames = (self.frames)();
        for _ in 0..4 {
            for _ in 0..100 {
                (self.frame)();
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        assert_eq!((self.frames)() - frames, 400, "the method itself");
        assert_eq!(
            TICKS.load(Ordering::SeqCst) - ticks,
            400,
            "one tick a frame"
        );
        assert_eq!(
            OUTSIDE_MANAGED_CODE.load(Ordering::SeqCst) - outside,
            400,
            "callbacks run in preemptive mode"
        );
        assert!(lifecycle::wait_for_first_frame(Duration::ZERO));
        assert!(lifecycle::is_main_thread());
        assert_eq!(dispatch::call(|| 7).unwrap(), 7);
    }

    /// The first bytes of the frame callback's native entry.
    fn entry_code(&self) -> [u8; 16] {
        // SAFETY: the entry is code, at least this long up to its page's end.
        unsafe { std::ptr::read_unaligned(self.frame as *const () as *const [u8; 16]) }
    }
}

type Dlsym = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
static DLSYM: hooking::Original<Dlsym> = hooking::Original::new();

/// Finds the pump's entry points in any library: a test binary exports
/// nothing, so the rewritten method's import would not.
unsafe extern "C" fn find_the_pump(library: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: `dlsym` is given a name.
    let symbol = unsafe { CStr::from_ptr(name) };
    if symbol == c"hao_godot_frame_tick" {
        return lifecycle::hao_godot_frame_tick as *const () as *mut c_void;
    }
    if symbol == c"hao_godot_tick" {
        return lifecycle::hao_godot_tick as *const () as *mut c_void;
    }
    // SAFETY: set before the hook is applied; the caller's own arguments.
    unsafe { DLSYM.get()(library, name) }
}

/// The library the imports name, whose symbols [`find_the_pump`] adds to.
const LIBRARY: &str = "libc.so.6";

fn export_the_pump() {
    extern "C" {
        fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    let dlsym = NonNull::new(dlsym as *const () as *mut c_void).unwrap();
    let detour = NonNull::new(find_the_pump as *const () as *mut c_void).unwrap();
    // SAFETY: the detour and the slot have `dlsym`'s signature.
    unsafe { hooking::detour_raw(dlsym, detour, Some(&DLSYM)) }
        .unwrap()
        .leak();
}

/// Writes `bytes` as `name` to a directory of this process's own. Before
/// opens are intercepted: writing the file is an open of it too.
fn assembly_file(name: &str, bytes: &[u8]) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("hao-godot-pump-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join(name);
    std::fs::write(&file, bytes).unwrap();
    file
}

fn wait_for_the_hook() {
    let started = Instant::now();
    while !lifecycle::is_pump_active() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "never hooked once the assembly had loaded"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// GodotSharp was there before the mod: its compiled method is hooked.
fn loaded_before() {
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes("GodotSharp", &stand_in())
        .unwrap();
    let engine = Engine::start(&runtime);
    (engine.frame)();
    count_ticks();
    lifecycle::hook_frame_callback("unused");
    assert!(!lifecycle::is_pump_active());
    lifecycle::ensure_frame_pump(&runtime).unwrap();
    lifecycle::ensure_frame_pump(&runtime).unwrap();
    assert!(lifecycle::is_pump_active());
    assert!(
        !lifecycle::wait_for_first_frame(Duration::from_millis(50)),
        "no frame has run since"
    );
    engine.run_and_check();
    assert!(
        lifecycle::start_pump(loaded_before as *const () as usize).is_err(),
        "a second hook"
    );
}

/// GodotSharp loads after the runtime was attached, and nothing rewrites it.
fn loaded_later() {
    let runtime = Runtime::coreclr().unwrap();
    count_ticks();
    lifecycle::ensure_frame_pump(&runtime).unwrap();
    lifecycle::ensure_frame_pump(&runtime).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!lifecycle::is_pump_active());
    runtime
        .load_assembly_bytes("GodotSharp", &stand_in())
        .unwrap();
    wait_for_the_hook();
    Engine::start(&runtime).run_and_check();
}

/// GodotSharp is rewritten as it loads, and not hooked as well.
fn rewritten() {
    export_the_pump();
    count_ticks();
    lifecycle::hook_frame_callback(LIBRARY);
    lifecycle::hook_frame_callback(LIBRARY);
    let file = assembly_file("GodotSharp.dll", &stand_in());
    let runtime = Runtime::coreclr().unwrap();
    hao_runtime::rewrite::arm_interception();
    lifecycle::ensure_frame_pump(&runtime).unwrap();
    runtime.load_assembly(file).unwrap();
    assert!(lifecycle::is_pump_active(), "not rewritten");
    let engine = Engine::start(&runtime);
    let code = engine.entry_code();
    lifecycle::ensure_frame_pump(&runtime).unwrap();
    // Longer than the thread the first `ensure_frame_pump` left waiting takes
    // to look again.
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(engine.entry_code(), code, "hooked as well");
    engine.run_and_check();
}

/// A file that can't be rewritten: the assembly that then loads is hooked.
fn rewrite_fails() {
    count_ticks();
    lifecycle::hook_frame_callback(LIBRARY);
    let file = assembly_file("GodotSharp.dll", b"not an assembly");
    let runtime = Runtime::coreclr().unwrap();
    let _ = hao_runtime::set_runtime(runtime.clone());
    hao_runtime::rewrite::arm_interception();
    assert_eq!(std::fs::read(file).unwrap(), b"not an assembly");
    assert!(!lifecycle::is_pump_active());
    runtime
        .load_assembly_bytes("GodotSharp", &stand_in())
        .unwrap();
    wait_for_the_hook();
    Engine::start(&runtime).run_and_check();
}

/// A method of the game runs the pump until Godot's frame callback does.
fn second_pump() {
    export_the_pump();
    count_ticks();
    lifecycle::intercept_process("Game.dll", "Game.Main", "_Process", LIBRARY);
    let file = assembly_file("Game.dll", &game());
    let runtime = Runtime::coreclr().unwrap();
    hao_runtime::rewrite::arm_interception();
    runtime.load_assembly(file).unwrap();
    let process = native::<()>(&runtime, "Game", "Game.Main", "_Process");
    process();
    process();
    assert_eq!(TICKS.load(Ordering::SeqCst), 2);

    runtime
        .load_assembly_bytes("GodotSharp", &stand_in())
        .unwrap();
    lifecycle::ensure_frame_pump(&runtime).unwrap();
    let engine = Engine::start(&runtime);
    engine.run_and_check();
    let ticks = TICKS.load(Ordering::SeqCst);
    process();
    assert_eq!(TICKS.load(Ordering::SeqCst), ticks, "a second tick a frame");
}

const SCENARIOS: [(&str, fn()); 5] = [
    ("loaded_before", loaded_before),
    ("loaded_later", loaded_later),
    ("rewritten", rewritten),
    ("rewrite_fails", rewrite_fails),
    ("second_pump", second_pump),
];

/// Runs the scenario the environment names: a test only in the processes the
/// tests below start.
#[test]
fn scenario() {
    let Some(name) = std::env::var_os(SCENARIO_VARIABLE) else {
        return;
    };
    let (_, run) = SCENARIOS
        .iter()
        .find(|(scenario, _)| name == *scenario)
        .unwrap();
    // What the scenario logged is shown if it fails.
    #[cfg(feature = "logging")]
    hao_godot::init_logging();
    run();
    let _ = std::fs::remove_dir_all(
        std::env::temp_dir().join(format!("hao-godot-pump-{}", std::process::id())),
    );
}

fn run_scenario(name: &str) {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["scenario", "--exact", "--nocapture"])
        .env(SCENARIO_VARIABLE, name)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}: {}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn an_assembly_loaded_before_the_mod_is_hooked() {
    run_scenario("loaded_before");
}

#[test]
fn an_assembly_loaded_later_is_hooked_once_it_is_there() {
    run_scenario("loaded_later");
}

#[test]
fn a_rewritten_assembly_runs_the_pump_and_is_not_hooked_as_well() {
    run_scenario("rewritten");
}

#[test]
fn an_assembly_that_cannot_be_rewritten_is_hooked() {
    run_scenario("rewrite_fails");
}

#[test]
fn the_frame_callback_takes_over_from_another_pump() {
    run_scenario("second_pump");
}
