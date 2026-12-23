#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! Objects held in place: a pinning handle ([`ObjectHandle::pin`]) keeps its
//! address across compacting collections, an object the runtime does not pin
//! is a named error, and [`ObjectHandle::with_pinned_address`] holds any
//! object for the length of a closure, from a raw detour too.

use std::sync::{Mutex, OnceLock};

use hao::{
    dotnet::{
        entries::{
            well_known::{GcMethod, StringMethod, SystemType},
            Field, Method, TypeDef,
        },
        il::{Emitter, OpCode},
        md::streams::tables_stream::{FieldFlags, MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{ClrObject, Error, ObjectHandle, Runtime};

const ASSEMBLY: &str = "PinnedHandles";
const TYPE: &str = "PinnedHandles.Ops";
const NODE: &str = "PinnedHandles.Node";

/// ```csharp
/// public class PinnedHandles.Node {
///     public object Label;
///     public long Count;
/// }
///
/// public static class PinnedHandles.Ops {
///     public static object NewNode() => new Node { Label = string.Concat("node", "-5"), Count = 7 };
///     public static object Text() => string.Concat("item", "-7");
///     public static object Bytes() => new byte[] { 10, 20, 30, 40 };
///     public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     public static void Garbage(int count) { while (count-- > 0) _ = new byte[1024]; }
///     public static void Compact() => GC.Collect(2, GCCollectionMode.Forced, true, true);
///     [NoInlining] public static int Detoured(object o, int x) => x + 1;   // long enough to patch
///     public static int CallDetoured(int x) => Detoured(NewNode(), x);
/// }
/// ```
fn assembly() -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    let object_constructor = module
        .import_corlib_method(
            SystemType::Object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let byte = module.corlib_type(SystemType::Byte).unwrap();
    let collection_mode = module.corlib_type(SystemType::GCCollectionMode).unwrap();
    let collect_compacting = module
        .import_corlib_method(
            SystemType::GC,
            "Collect",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![
                    TypeSig::INT32,
                    TypeSig::ValueType(collection_mode),
                    TypeSig::BOOL,
                    TypeSig::BOOL,
                ],
            ),
        )
        .unwrap();

    let node = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ASSEMBLY,
        "Node",
        Some(object),
    ));
    let label = node.add_field(Field::new(
        FieldFlags::Public,
        "Label",
        FieldSig::new(TypeSig::OBJECT),
    ));
    let count = node.add_field(Field::new(
        FieldFlags::Public,
        "Count",
        FieldSig::new(TypeSig::INT64),
    ));
    let new_node = node.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).call(object_constructor.clone()).ret();
    })));

    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };
    let make_node = add("NewNode", TypeSig::OBJECT, vec![], &|e| {
        e.newobj(new_node.clone());
        e.dup().ldstr("node").ldstr("-5").call(concat.clone());
        e.stfld(label.clone());
        e.dup().ldc_i8(7).stfld(count.clone());
        e.ret();
    });
    add("Text", TypeSig::OBJECT, vec![], &|e| {
        e.ldstr("item").ldstr("-7").call(concat.clone()).ret();
    });
    add("Bytes", TypeSig::OBJECT, vec![], &|e| {
        e.new_array(byte.clone(), 4);
        for (index, value) in [10, 20, 30, 40].into_iter().enumerate() {
            e.dup().ldc_i4(index as i32).ldc_i4(value);
            e.op(OpCode::Stelem_I1);
        }
        e.ret();
    });
    let counted = |e: &mut Emitter, each: &dyn Fn(&mut Emitter)| {
        let (top, end) = (e.label(), e.label());
        e.mark(top);
        e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
        each(e);
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
        e.branch(OpCode::Br, top);
        e.mark(end);
        e.ret();
    };
    add("Collect", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        counted(e, &|e| {
            e.call(collect.clone());
        });
    });
    add("Garbage", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        counted(e, &|e| {
            e.new_array(byte.clone(), 1024).pop();
        });
    });
    add("Compact", TypeSig::VOID, vec![], &|e| {
        // generation 2, GCCollectionMode.Forced, blocking, compacting
        e.ldc_i4(2).ldc_i4(1).ldc_i4(1).ldc_i4(1);
        e.call(collect_compacting.clone()).ret();
    });
    let detoured = add(
        "Detoured",
        TypeSig::INT32,
        vec![TypeSig::OBJECT, TypeSig::INT32],
        &|e| {
            // x == (x / 7) * 7 + x % 7
            e.ldarg(1)
                .ldc_i4(7)
                .op(OpCode::Div)
                .ldc_i4(7)
                .op(OpCode::Mul);
            e.ldarg(1).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
            e.ldc_i4(1).op(OpCode::Add).ret();
        },
    );
    detoured.get_mut().impl_flags |= MethodImplFlags::NoInlining;
    add("CallDetoured", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        e.call(make_node.clone());
        e.ldarg(0).call(detoured.clone()).ret();
    });
    module.write().unwrap()
}

fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            hao_runtime::find_dotnet_root()?;
            let runtime = Runtime::coreclr().unwrap();
            runtime.load_assembly_bytes(ASSEMBLY, &assembly()).unwrap();
            Some(runtime)
        })
        .as_ref()
}

fn entry(runtime: &Runtime, method: &str) -> usize {
    runtime.method_pointer(ASSEMBLY, TYPE, method).unwrap() as usize
}

/// A no-collection region is one per process, and a collection another test
/// induces would end it early.
static COLLECTOR: Mutex<()> = Mutex::new(());

fn collector() -> std::sync::MutexGuard<'static, ()> {
    COLLECTOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Collects, then collects again compacting the heap, which moves what
/// survives and is not pinned down over the space dead objects leave.
fn collect(runtime: &Runtime) {
    unsafe { runtime.invoke(entry(runtime, "Collect"), &[3]) }.unwrap();
    unsafe { runtime.invoke(entry(runtime, "Compact"), &[]) }.unwrap();
}

/// A handle to what the parameterless `method` returns, made after enough
/// dead arrays for a compacting collection to move the object over.
fn fresh(runtime: &Runtime, method: &str) -> ObjectHandle {
    unsafe { runtime.invoke(entry(runtime, "Garbage"), &[512]) }.unwrap();
    unsafe { runtime.call_returning_handle(entry(runtime, method), &[]) }.unwrap()
}

/// Where the handle's object is right now.
fn address_now(runtime: &Runtime, handle: &ObjectHandle) -> usize {
    assert!(runtime.suppress_gc(1 << 20).unwrap());
    let address = handle.target_address();
    runtime.resume_gc().unwrap();
    address.unwrap()
}

/// The string at `address`, which the caller knows to be held in place.
fn string_at(runtime: &Runtime, address: usize) -> Option<String> {
    // SAFETY: the caller's pin keeps a live string at the address.
    let object = unsafe { ClrObject::from_addr(address) };
    runtime.read_managed_string(object).unwrap()
}

#[test]
fn a_pinned_string_stays_put_while_its_unpinned_twin_moves() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let (text, twin) = (fresh(runtime, "Text"), fresh(runtime, "Text"));
    let twin_before = address_now(runtime, &twin);

    let pinned = text.pin().unwrap();
    assert_ne!(pinned.address(), 0);
    assert_eq!(pinned.address(), address_now(runtime, &text));
    assert!(pinned.handle().is_same_object(&text).unwrap());
    for _ in 0..3 {
        unsafe { runtime.invoke(entry(runtime, "Garbage"), &[512]) }.unwrap();
        collect(runtime);
        assert_eq!(address_now(runtime, &text), pinned.address());
        assert_eq!(
            string_at(runtime, pinned.address()).as_deref(),
            Some("item-7")
        );
    }
    let twin_after = address_now(runtime, &twin);
    eprintln!(
        "the pinned string stayed at {:#x}; its unpinned twin went from {twin_before:#x} to \
         {twin_after:#x} ({})",
        pinned.address(),
        if twin_before == twin_after {
            "not moved"
        } else {
            "moved"
        }
    );

    // The pin outlives the handle it was made from.
    let address = pinned.address();
    drop(text);
    collect(runtime);
    assert_eq!(string_at(runtime, address).as_deref(), Some("item-7"));
    drop(pinned);
}

#[test]
fn a_pinned_byte_array_is_read_and_written_at_its_address() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let bytes = fresh(runtime, "Bytes");
    let pinned = bytes.pin().unwrap();
    collect(runtime);
    // A `byte[]`: the method table, the length, then the elements.
    let elements = (pinned.address() + 16) as *mut u8;
    // SAFETY: the array has four elements and cannot move while pinned.
    unsafe {
        assert_eq!(((pinned.address() + 8) as *const i32).read(), 4);
        assert_eq!(std::slice::from_raw_parts(elements, 4), [10, 20, 30, 40]);
        elements.add(1).write(21);
    }
    collect(runtime);
    // SAFETY: as above.
    assert_eq!(
        unsafe { std::slice::from_raw_parts(elements, 4) },
        [10, 21, 30, 40]
    );
}

#[test]
fn an_object_with_references_in_it_is_not_pinnable_and_null_pins_to_null() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let node = fresh(runtime, "NewNode");
    match node.pin() {
        Err(Error::NotPinnable(reason)) => assert!(!reason.is_empty()),
        other => panic!("expected a class instance not to be pinnable, got {other:?}"),
    }
    // The handle is as good as before.
    assert_ne!(address_now(runtime, &node), 0);

    // SAFETY: 0 is the handle for `null`.
    let nothing = unsafe { ObjectHandle::from_raw(runtime, 0) };
    let pinned = nothing.pin().unwrap();
    assert_eq!(pinned.address(), 0);
    assert!(pinned.handle().is_null());
    assert_eq!(nothing.with_pinned_address(|address| address).unwrap(), 0);
}

#[test]
fn any_object_is_held_in_place_while_a_closure_runs() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let count = runtime.field_offset(ASSEMBLY, NODE, "Count").unwrap();
    let node = fresh(runtime, "NewNode");
    let before = address_now(runtime, &node);

    let (held_at, counted) = node
        .with_pinned_address(|address| {
            assert!(!hao_runtime::gc_mode::is_cooperative());
            assert_eq!(address, before);
            // Compacting collections, from inside the closure.
            for _ in 0..3 {
                unsafe { runtime.invoke(entry(runtime, "Garbage"), &[512]) }.unwrap();
                collect(runtime);
                assert_eq!(address_now(runtime, &node), address);
            }
            // SAFETY: the node is held at `address`, and `count` is the
            // offset of its `long Count`.
            (address, unsafe { ((address + count) as *const i64).read() })
        })
        .unwrap();
    assert_eq!(counted, 7);

    collect(runtime);
    let after = address_now(runtime, &node);
    eprintln!(
        "the node was held at {held_at:#x} through three compacting collections and is at \
         {after:#x} after one more ({})",
        if after == held_at {
            "not moved"
        } else {
            "moved"
        }
    );
}

#[test]
fn a_panic_in_the_closure_comes_out_after_the_runtime_s_frames() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let node = fresh(runtime, "NewNode");
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        node.with_pinned_address(|_| -> usize { panic!("dropped it") })
    }));
    let message = panicked.unwrap_err();
    assert_eq!(message.downcast_ref::<&str>(), Some(&"dropped it"));
    // The runtime is none the worse for it.
    let address = node.with_pinned_address(|address| address).unwrap();
    assert_ne!(address, 0);
}

/// What the detour saw: the address it was called with, the address the
/// closure was given, and whether the closure ran marked as cooperative.
static SEEN_BY_DETOUR: Mutex<Option<(usize, usize, bool, bool)>> = Mutex::new(None);
static COUNT_OFFSET: OnceLock<usize> = OnceLock::new();

/// Runs in place of `Detoured`, jumped to from managed code: cooperative mode,
/// so `node_address` is still the node its caller passed.
extern "C" fn detour(node_address: usize, x: i32) -> i32 {
    // SAFETY: managed code jumps here with no transition.
    let _mode = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
    let runtime = runtime().unwrap();
    // SAFETY: the thread has been in cooperative mode since it got the address.
    let node = unsafe { ObjectHandle::from_object_address(runtime, node_address) }.unwrap();
    let count = *COUNT_OFFSET.get().unwrap();
    let (held_at, cooperative_inside, counted) = node
        .with_pinned_address(|address| {
            // SAFETY: the node is held at `address`.
            let counted = unsafe { ((address + count) as *const i64).read() };
            (address, hao_runtime::gc_mode::is_cooperative(), counted)
        })
        .unwrap();
    let cooperative_after = hao_runtime::gc_mode::is_cooperative();
    *SEEN_BY_DETOUR.lock().unwrap() = Some((
        node_address,
        held_at,
        cooperative_inside || !cooperative_after,
        counted == 7,
    ));
    x + 1
}

#[test]
fn a_raw_detour_holds_an_object_in_place_for_a_closure() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    runtime.warm_try_call().unwrap();
    let _ = COUNT_OFFSET.set(runtime.field_offset(ASSEMBLY, NODE, "Count").unwrap());
    let call_detoured = entry(runtime, "CallDetoured");
    // SAFETY: `detour` has `Detoured`'s signature and stays alive.
    let _hook = unsafe {
        runtime.hook_method_raw(ASSEMBLY, TYPE, "Detoured", detour as *const () as *mut u8)
    }
    .unwrap();
    assert_eq!(
        unsafe { runtime.invoke(call_detoured, &[41]) }.unwrap() as i32,
        42
    );
    let (given, held_at, wrong_mode, counted) = SEEN_BY_DETOUR.lock().unwrap().take().unwrap();
    assert_eq!(given, held_at);
    assert!(
        !wrong_mode,
        "preemptive in the closure, cooperative after it"
    );
    assert!(counted);
}
