#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! Handles made from a bare object address
//! ([`ObjectHandle::from_object_address`]), the address read back
//! ([`ObjectHandle::target_address`]) and second handles
//! ([`ObjectHandle::try_clone`]), across collections: from a no-collection
//! region on a thread outside managed code, and from a raw detour's
//! cooperative mode.

use std::sync::{Mutex, OnceLock};

use hao::{
    dotnet::{
        entries::{
            well_known::{GcMethod, StringMethod, SystemType},
            Method,
        },
        il::{Emitter, OpCode},
        md::streams::tables_stream::MethodImplFlags,
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{ClrObject, ObjectHandle, Runtime};

const ASSEMBLY: &str = "HandlesFromAddresses";
const TYPE: &str = "HandlesFromAddresses.Ops";

/// ```csharp
/// public static class HandlesFromAddresses.Ops {
///     public static string TextOf(object o) => o == null ? null : o.ToString();
///     public static int IsNull(object o) => o == null ? 1 : 0;
///     public static string Text() => string.Concat("item", "-7");
///     public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     public static void Garbage(int count) { while (count-- > 0) _ = new byte[1024]; }
///     public static void Compact() => GC.Collect(2, GCCollectionMode.Forced, true, true);
///     [NoInlining] public static int Detoured(object o, int x) => x + 1;   // long enough to patch
///     public static int CallDetoured(int x) => Detoured(string.Concat("seen", "-9"), x);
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
    let to_string = module
        .import_corlib_method(
            SystemType::Object,
            "ToString",
            MethodSig::new_instance(TypeSig::STRING, vec![]),
        )
        .unwrap();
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
    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };
    add("TextOf", TypeSig::STRING, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).if_else(
            |e| {
                e.ldarg(0).callvirt(to_string.clone());
            },
            |e| {
                e.ldnull();
            },
        );
        e.ret();
    });
    add("IsNull", TypeSig::INT32, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).ldnull().op(OpCode::Ceq).ret();
    });
    add("Text", TypeSig::STRING, vec![], &|e| {
        e.ldstr("item").ldstr("-7").call(concat.clone()).ret();
    });
    add("Collect", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        let (top, end) = (e.label(), e.label());
        e.mark(top);
        e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
        e.call(collect.clone());
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
        e.branch(OpCode::Br, top);
        e.mark(end);
        e.ret();
    });
    add("Garbage", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        let (top, end) = (e.label(), e.label());
        e.mark(top);
        e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
        e.new_array(byte.clone(), 1024).pop();
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
        e.branch(OpCode::Br, top);
        e.mark(end);
        e.ret();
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
        e.ldstr("seen").ldstr("-9").call(concat.clone());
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

/// Collects, then collects again compacting the heap, which moves what
/// survives down over the space dead objects leave.
fn collect(runtime: &Runtime) {
    unsafe { runtime.invoke(entry(runtime, "Collect"), &[3]) }.unwrap();
    unsafe { runtime.invoke(entry(runtime, "Compact"), &[]) }.unwrap();
}

/// The text of the string behind `handle`, read by managed code.
fn text_of(runtime: &Runtime, handle: &ObjectHandle) -> Option<String> {
    let text_of = entry(runtime, "TextOf");
    unsafe { runtime.call_on_handle_returning_string(text_of, handle, &[]) }.unwrap()
}

/// The text of the string behind `handle`, read from native code at the
/// address the handle reports, with no collection able to run in between.
fn text_at_target_address(runtime: &Runtime, handle: &ObjectHandle) -> (usize, Option<String>) {
    assert!(runtime.suppress_gc(1 << 20).unwrap());
    let address = handle.target_address().unwrap();
    // SAFETY: the handle keeps the string alive and nothing can move it.
    let text = runtime.read_managed_string(unsafe { ClrObject::from_addr(address) });
    runtime.resume_gc().unwrap();
    (address, text.unwrap())
}

#[test]
fn a_handle_from_an_address_and_its_clone_name_the_object_across_collections() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = COLLECTOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (text, garbage) = (entry(runtime, "Text"), entry(runtime, "Garbage"));
    // Compiled before the region: no helper is built while it is open.
    drop(unsafe { runtime.call_returning_handle(text, &[]) }.unwrap());
    collect(runtime);

    // The bare address of a fresh string, held only by this thread, with dead
    // arrays below it for a compacting collection to move it over.
    assert!(runtime.suppress_gc(4 << 20).unwrap());
    unsafe { runtime.invoke(garbage, &[512]) }.unwrap();
    let first_address = unsafe { runtime.invoke(text, &[]) }.unwrap() as usize;
    // SAFETY: the string was made inside the no-collection region.
    let original = unsafe { ObjectHandle::from_object_address(runtime, first_address) };
    runtime.resume_gc().unwrap();
    let original = original.unwrap();
    assert!(!original.is_null());

    collect(runtime);
    assert_eq!(text_of(runtime, &original).as_deref(), Some("item-7"));
    let (address, read) = text_at_target_address(runtime, &original);
    assert_ne!(address, 0);
    assert_eq!(read.as_deref(), Some("item-7"));
    eprintln!(
        "the string was at {first_address:#x} and is at {address:#x} after collecting ({})",
        if address == first_address {
            "not moved"
        } else {
            "moved"
        }
    );

    let clone = original.try_clone().unwrap();
    assert!(!clone.is_null());
    assert_ne!(clone.as_raw(), original.as_raw());
    drop(original);
    collect(runtime);
    assert_eq!(text_of(runtime, &clone).as_deref(), Some("item-7"));
    let (address, read) = text_at_target_address(runtime, &clone);
    assert_ne!(address, 0);
    assert_eq!(read.as_deref(), Some("item-7"));
}

#[test]
fn two_handles_to_one_object_report_one_address() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = COLLECTOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let original = unsafe { runtime.call_returning_handle(entry(runtime, "Text"), &[]) }.unwrap();
    let clone = original.try_clone().unwrap();
    collect(runtime);
    assert!(runtime.suppress_gc(1 << 20).unwrap());
    let addresses = (original.target_address(), clone.target_address());
    runtime.resume_gc().unwrap();
    assert_eq!(addresses.0.unwrap(), addresses.1.unwrap());
}

#[test]
fn address_zero_and_null_handles_stay_null() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let nothing = unsafe { ObjectHandle::from_object_address(runtime, 0) }.unwrap();
    assert!(nothing.is_null());
    assert_eq!(nothing.target_address().unwrap(), 0);
    let still_nothing = nothing.try_clone().unwrap();
    assert!(still_nothing.is_null());
    let is_null = unsafe { runtime.call_on_handle(entry(runtime, "IsNull"), &still_nothing, &[]) };
    assert_eq!(is_null.unwrap() as i32, 1);
}

static KEPT_BY_DETOUR: Mutex<Option<(ObjectHandle, ObjectHandle)>> = Mutex::new(None);
static ADDRESSES_INSIDE_DETOUR: OnceLock<(usize, usize)> = OnceLock::new();

/// Runs in place of `Detoured`, jumped to from managed code: cooperative mode,
/// so `object_address` is still the object its caller passed.
extern "C" fn detour(object_address: usize, x: i32) -> i32 {
    // SAFETY: managed code jumps here with no transition.
    let _mode = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
    let runtime = runtime().unwrap();
    // SAFETY: the thread has been in cooperative mode since it got the address.
    let kept = unsafe { ObjectHandle::from_object_address(runtime, object_address) }.unwrap();
    let clone = kept.try_clone().unwrap();
    let _ = ADDRESSES_INSIDE_DETOUR.set((object_address, kept.target_address().unwrap()));
    *KEPT_BY_DETOUR.lock().unwrap() = Some((kept, clone));
    x + 1
}

#[test]
fn a_raw_detour_keeps_its_argument_past_its_return() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = COLLECTOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    runtime.warm_try_call().unwrap();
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
    // Nothing allocated between the two reads, so nothing moved the string.
    let (given, read_back) = *ADDRESSES_INSIDE_DETOUR.get().unwrap();
    assert_eq!(given, read_back);

    // The string `CallDetoured` made has no other reference left.
    let (kept, clone) = KEPT_BY_DETOUR.lock().unwrap().take().unwrap();
    collect(runtime);
    assert_eq!(text_of(runtime, &kept).as_deref(), Some("seen-9"));
    drop(kept);
    collect(runtime);
    assert_eq!(text_of(runtime, &clone).as_deref(), Some("seen-9"));
    let (_, read) = text_at_target_address(runtime, &clone);
    assert_eq!(read.as_deref(), Some("seen-9"));
}
