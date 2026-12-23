#![cfg(all(feature = "coreclr", target_arch = "x86_64"))]

//! What is reached through a handle without an address leaving the runtime:
//! a reference field read ([`ObjectHandle::read_object_field`]) and written
//! ([`ObjectHandle::write_object_field`]), the elements of a collection
//! ([`ObjectHandle::enumerate_objects`]) and whether two handles name one
//! object ([`ObjectHandle::is_same_object`]), across collections that move
//! the objects.

use std::sync::{Mutex, OnceLock};

use hao::{
    dotnet::{
        entries::{
            well_known::{ArrayListMethod, GcMethod, StringMethod, SystemType},
            Field, Method, TypeDef,
        },
        il::{Emitter, OpCode},
        md::streams::tables_stream::{FieldFlags, MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{Error, ObjectHandle, Runtime};

const ASSEMBLY: &str = "HandleContents";
const TYPE: &str = "HandleContents.Ops";
const NODE: &str = "HandleContents.Node";

/// ```csharp
/// public class HandleContents.Node {
///     public object First;
///     public long Count;
///     public object Second;
/// }
///
/// public static class HandleContents.Ops {
///     public static object NewNode() => new Node {
///         First = string.Concat("first", "-1"), Count = 7, Second = string.Concat("second", "-2"),
///     };
///     public static object EmptyNode() => new Node();
///     public static object Text() => string.Concat("item", "-7");
///     public static object Items()
///         => new object[] { string.Concat("a", "-0"), null, string.Concat("c", "-2") };
///     public static object Listed() {
///         var list = new ArrayList();
///         list.Add(string.Concat("x", "-0"));
///         list.Add(string.Concat("y", "-1"));
///         return list;
///     }
///     public static string TextOf(object o) => o == null ? null : o.ToString();
///     public static object FirstOf(object node) => ((Node)node).First;
///     public static long CountOf(object node) => ((Node)node).Count;
///     public static int Generation(object o) => GC.GetGeneration(o);
///     public static object WeakTo(object o) => new WeakReference(o);
///     public static int IsAlive(object weak) => ((WeakReference)weak).IsAlive ? 1 : 0;
///     public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     public static void CollectYoung(int count) {
///         while (count-- > 0) { Garbage(512); GC.Collect(1); }
///     }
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
    let collect_generation = module
        .import_well_known_method(GcMethod::CollectGen)
        .unwrap();
    let new_list = module
        .import_well_known_method(ArrayListMethod::New)
        .unwrap();
    let list_add = module
        .import_well_known_method(ArrayListMethod::Add)
        .unwrap();
    let to_string = module
        .import_corlib_method(
            SystemType::Object,
            "ToString",
            MethodSig::new_instance(TypeSig::STRING, vec![]),
        )
        .unwrap();
    let object_constructor = module
        .import_corlib_method(
            SystemType::Object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let get_generation = module
        .import_corlib_method(
            SystemType::GC,
            "GetGeneration",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::OBJECT]),
        )
        .unwrap();
    let weak_reference = module.corlib_type("System.WeakReference").unwrap();
    let new_weak_reference = module
        .import_corlib_method(
            "System.WeakReference",
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::OBJECT]),
        )
        .unwrap();
    let is_alive = module
        .import_corlib_method(
            "System.WeakReference",
            "get_IsAlive",
            MethodSig::new_instance(TypeSig::BOOL, vec![]),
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
        Some(object.clone()),
    ));
    let field = |name: &str, ty: TypeSig| {
        node.add_field(Field::new(FieldFlags::Public, name, FieldSig::new(ty)))
    };
    let first = field("First", TypeSig::OBJECT);
    let count = field("Count", TypeSig::INT64);
    let second = field("Second", TypeSig::OBJECT);
    let new_node = node.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).call(object_constructor.clone()).ret();
    })));
    let node_type = hao::dotnet::entries::TypeDefOrRef::TypeDef(node.clone());

    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };
    let text = |e: &mut Emitter, head: &str, tail: &str| {
        e.ldstr(head).ldstr(tail).call(concat.clone());
    };
    let make_node = add("NewNode", TypeSig::OBJECT, vec![], &|e| {
        e.newobj(new_node.clone());
        e.dup();
        text(e, "first", "-1");
        e.stfld(first.clone());
        e.dup().ldc_i8(7).stfld(count.clone());
        e.dup();
        text(e, "second", "-2");
        e.stfld(second.clone());
        e.ret();
    });
    add("EmptyNode", TypeSig::OBJECT, vec![], &|e| {
        e.newobj(new_node.clone()).ret();
    });
    add("Text", TypeSig::OBJECT, vec![], &|e| {
        text(e, "item", "-7");
        e.ret();
    });
    add("Items", TypeSig::OBJECT, vec![], &|e| {
        e.new_array(object.clone(), 3);
        e.dup().ldc_i4(0);
        text(e, "a", "-0");
        e.stelem_ref();
        e.dup().ldc_i4(2);
        text(e, "c", "-2");
        e.stelem_ref();
        e.ret();
    });
    add("Listed", TypeSig::OBJECT, vec![], &|e| {
        e.newobj(new_list.clone());
        for (head, tail) in [("x", "-0"), ("y", "-1")] {
            e.dup();
            text(e, head, tail);
            e.callvirt(list_add.clone()).pop();
        }
        e.ret();
    });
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
    add("FirstOf", TypeSig::OBJECT, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).castclass(node_type.clone());
        e.ldfld(first.clone()).ret();
    });
    add("CountOf", TypeSig::INT64, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).castclass(node_type.clone());
        e.ldfld(count.clone()).ret();
    });
    add("Generation", TypeSig::INT32, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).call(get_generation.clone()).ret();
    });
    add("WeakTo", TypeSig::OBJECT, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).newobj(new_weak_reference.clone()).ret();
    });
    add("IsAlive", TypeSig::INT32, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).castclass(weak_reference.clone());
        e.callvirt(is_alive.clone()).ret();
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
    let garbage = add("Garbage", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        counted(e, &|e| {
            e.new_array(byte.clone(), 1024).pop();
        });
    });
    add("CollectYoung", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        counted(e, &|e| {
            e.ldc_i4(512).call(garbage.clone());
            e.ldc_i4(1).call(collect_generation.clone());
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

/// The offset of `field` in a `Node`.
fn offset(runtime: &Runtime, field: &str) -> usize {
    runtime.field_offset(ASSEMBLY, NODE, field).unwrap()
}

/// A no-collection region is one per process, and the generations the tests
/// check depend on which collections ran.
static COLLECTOR: Mutex<()> = Mutex::new(());

fn collector() -> std::sync::MutexGuard<'static, ()> {
    COLLECTOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Collects, then collects again compacting the heap, which moves what
/// survives down over the space dead objects leave.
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

/// Collects, and says whether that moved the handle's object.
fn collect_and_report(runtime: &Runtime, handle: &ObjectHandle, what: &str) {
    let before = address_now(runtime, handle);
    collect(runtime);
    let after = address_now(runtime, handle);
    eprintln!(
        "{what} was at {before:#x} and is at {after:#x} after collecting ({})",
        if before == after {
            "not moved"
        } else {
            "moved"
        }
    );
}

/// The text of the object behind `handle`, read by managed code.
fn text_of(runtime: &Runtime, handle: &ObjectHandle) -> Option<String> {
    let text_of = entry(runtime, "TextOf");
    unsafe { runtime.call_on_handle_returning_string(text_of, handle, &[]) }.unwrap()
}

fn generation(runtime: &Runtime, handle: &ObjectHandle) -> i32 {
    let generation = entry(runtime, "Generation");
    unsafe { runtime.call_on_handle(generation, handle, &[]) }.unwrap() as i32
}

fn null(runtime: &Runtime) -> ObjectHandle {
    // SAFETY: 0 is the handle for `null`.
    unsafe { ObjectHandle::from_raw(runtime, 0) }
}

#[test]
fn a_reference_field_is_read_into_a_handle_after_the_object_moved() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let (first, second) = (offset(runtime, "First"), offset(runtime, "Second"));
    assert_ne!(first, second);
    let node = fresh(runtime, "NewNode");
    collect_and_report(runtime, &node, "the node");

    // SAFETY: the offsets are those of `Node`'s two object fields.
    let (first, second) = unsafe {
        (
            node.read_object_field(first).unwrap(),
            node.read_object_field(second).unwrap(),
        )
    };
    assert_eq!(text_of(runtime, &first).as_deref(), Some("first-1"));
    assert_eq!(text_of(runtime, &second).as_deref(), Some("second-2"));

    // The handles to the fields' objects outlive the node.
    drop(node);
    collect(runtime);
    assert_eq!(text_of(runtime, &first).as_deref(), Some("first-1"));
    assert_eq!(text_of(runtime, &second).as_deref(), Some("second-2"));
}

#[test]
fn a_null_field_reads_as_a_null_handle_and_a_null_handle_has_no_fields() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let first = offset(runtime, "First");
    let empty = fresh(runtime, "EmptyNode");
    // SAFETY: the offset is that of `Node::First`.
    assert!(unsafe { empty.read_object_field(first) }.unwrap().is_null());

    let nothing = null(runtime);
    // SAFETY: nothing is read or written: the handle is null.
    unsafe {
        assert!(matches!(
            nothing.read_object_field(first),
            Err(Error::Memory(_))
        ));
        assert!(matches!(
            nothing.write_object_field(first, &empty),
            Err(Error::Memory(_))
        ));
    }
}

#[test]
fn a_young_object_written_into_an_old_one_survives_young_collections() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let first = offset(runtime, "First");
    let collect_young = entry(runtime, "CollectYoung");
    let first_of = entry(runtime, "FirstOf");
    let count_of = entry(runtime, "CountOf");

    let node = fresh(runtime, "NewNode");
    collect(runtime);
    collect(runtime);
    assert_eq!(generation(runtime, &node), 2, "the node is old");
    // Young collections with nothing young behind the node, so that the
    // collector no longer has its memory down as holding young references.
    unsafe { runtime.invoke(collect_young, &[4]) }.unwrap();

    let young = fresh(runtime, "Text");
    assert_eq!(generation(runtime, &young), 0, "the text is young");
    // Says whether the text is still alive, without keeping it alive.
    let weak =
        unsafe { runtime.call_on_handle_returning_handle(entry(runtime, "WeakTo"), &young, &[]) };
    let weak = weak.unwrap();
    let is_alive = entry(runtime, "IsAlive");
    // SAFETY: the offset is that of `Node::First`, an object field.
    unsafe { node.write_object_field(first, &young) }.unwrap();
    // The field is now the only strong reference to the text. A collection
    // of the young generations alone finds it only through the write
    // barrier's record of the store: without one the text dies here.
    drop(young);
    unsafe { runtime.invoke(collect_young, &[6]) }.unwrap();
    assert_eq!(
        unsafe { runtime.call_on_handle(is_alive, &weak, &[]) }.unwrap() as i32,
        1,
        "the field kept the text alive"
    );

    // SAFETY: as above.
    let written = unsafe { node.read_object_field(first) }.unwrap();
    assert_eq!(text_of(runtime, &written).as_deref(), Some("item-7"));
    assert!(generation(runtime, &written) > 0, "the text was promoted");
    // Managed code reading the field sees the same object.
    let read = unsafe { runtime.call_on_handle_returning_handle(first_of, &node, &[]) }.unwrap();
    assert!(read.is_same_object(&written).unwrap());
    // The field next to it is untouched.
    assert_eq!(
        unsafe { runtime.call_on_handle(count_of, &node, &[]) }.unwrap(),
        7
    );

    // A null handle stores `null`.
    // SAFETY: as above.
    unsafe { node.write_object_field(first, &null(runtime)) }.unwrap();
    assert!(unsafe { node.read_object_field(first) }.unwrap().is_null());
    let read = unsafe { runtime.call_on_handle_returning_handle(first_of, &node, &[]) }.unwrap();
    assert!(read.is_null());
}

#[test]
fn the_elements_of_an_array_come_back_rooted_with_null_as_a_null_handle() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let items = fresh(runtime, "Items");
    collect_and_report(runtime, &items, "the array");

    let elements = items.enumerate_objects(usize::MAX).unwrap();
    assert_eq!(elements.len(), 3);
    // The elements' handles outlive the array, wherever the elements move.
    drop(items);
    collect(runtime);
    assert_eq!(text_of(runtime, &elements[0]).as_deref(), Some("a-0"));
    assert!(elements[1].is_null());
    assert_eq!(text_of(runtime, &elements[2]).as_deref(), Some("c-2"));
}

#[test]
fn enumeration_stops_at_the_limit_and_walks_any_enumerable() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let listed = fresh(runtime, "Listed");
    collect(runtime);
    let texts = |handles: &[ObjectHandle]| -> Vec<String> {
        let texts = handles.iter().map(|handle| text_of(runtime, handle));
        texts.map(Option::unwrap).collect()
    };
    let all = listed.enumerate_objects(10).unwrap();
    assert_eq!(texts(&all), ["x-0", "y-1"]);
    assert_eq!(texts(&listed.enumerate_objects(2).unwrap()), ["x-0", "y-1"]);
    assert_eq!(texts(&listed.enumerate_objects(1).unwrap()), ["x-0"]);
    assert!(listed.enumerate_objects(0).unwrap().is_empty());

    // Each walk roots the elements again.
    let again = listed.enumerate_objects(10).unwrap();
    assert_ne!(again[0].as_raw(), all[0].as_raw());
    assert!(again[0].is_same_object(&all[0]).unwrap());
}

#[test]
fn what_is_not_enumerable_is_an_error_and_null_has_no_elements() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let node = fresh(runtime, "NewNode");
    match node.enumerate_objects(10) {
        Err(Error::Managed { type_name, .. }) => {
            assert_eq!(type_name, "System.InvalidCastException")
        }
        other => panic!("expected a cast failure, got {other:?}"),
    }
    assert!(null(runtime).enumerate_objects(10).unwrap().is_empty());
}

#[test]
fn two_handles_name_one_object_wherever_it_moves() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    let text = fresh(runtime, "Text");
    let clone = text.try_clone().unwrap();
    // Equal text, another object.
    let equal = fresh(runtime, "Text");
    collect_and_report(runtime, &text, "the text");

    assert!(text.is_same_object(&clone).unwrap());
    assert!(clone.is_same_object(&text).unwrap());
    assert!(text.is_same_object(&text).unwrap());
    assert!(!text.is_same_object(&equal).unwrap());
    assert_eq!(text_of(runtime, &equal), text_of(runtime, &text));

    let (nothing, also_nothing) = (null(runtime), null(runtime));
    assert!(nothing.is_same_object(&also_nothing).unwrap());
    assert!(!nothing.is_same_object(&text).unwrap());
    assert!(!text.is_same_object(&nothing).unwrap());
}

/// The offsets of `Node::First` and `Node::Second`, looked up before the
/// detour runs: it cannot look anything up.
static OFFSETS: OnceLock<(usize, usize)> = OnceLock::new();

/// What the detour read out of its node, and what its calls returned.
struct SeenByDetour {
    node: ObjectHandle,
    first: ObjectHandle,
    elements: hao_runtime::Result<Vec<ObjectHandle>>,
    first_is_first: bool,
    first_is_second: bool,
}
static SEEN_BY_DETOUR: Mutex<Option<SeenByDetour>> = Mutex::new(None);

/// Runs in place of `Detoured`, jumped to from managed code: cooperative mode,
/// so `node_address` is still the node its caller passed.
extern "C" fn detour(node_address: usize, x: i32) -> i32 {
    // SAFETY: managed code jumps here with no transition.
    let _mode = unsafe { hao_runtime::gc_mode::CooperativeScope::enter() };
    let runtime = runtime().unwrap();
    let &(first_offset, second_offset) = OFFSETS.get().unwrap();
    // SAFETY: the thread has been in cooperative mode since it got the
    // address, and the offsets are those of `Node`'s two object fields.
    let seen = unsafe {
        let node = ObjectHandle::from_object_address(runtime, node_address).unwrap();
        let first = node.read_object_field(first_offset).unwrap();
        let second = node.read_object_field(second_offset).unwrap();
        let first_is_second = first.is_same_object(&second).unwrap();
        // `node.Second = node.First`
        node.write_object_field(second_offset, &first).unwrap();
        let second = node.read_object_field(second_offset).unwrap();
        SeenByDetour {
            first_is_first: first.is_same_object(&second).unwrap(),
            first_is_second,
            elements: node.enumerate_objects(4),
            node,
            first,
        }
    };
    *SEEN_BY_DETOUR.lock().unwrap() = Some(seen);
    x + 1
}

#[test]
fn a_raw_detour_reads_writes_and_compares_through_handles() {
    let Some(runtime) = runtime() else {
        eprintln!("skipping: .NET is not installed");
        return;
    };
    let _collector = collector();
    runtime.warm_try_call().unwrap();
    let _ = OFFSETS.set((offset(runtime, "First"), offset(runtime, "Second")));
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
    let seen = SEEN_BY_DETOUR.lock().unwrap().take().unwrap();
    assert!(!seen.first_is_second);
    assert!(seen.first_is_first);
    // A node is not enumerable: the exception came back as an error there too.
    assert!(matches!(seen.elements, Err(Error::Managed { .. })));

    collect(runtime);
    assert_eq!(text_of(runtime, &seen.first).as_deref(), Some("first-1"));
    // SAFETY: the offset is that of `Node::Second`.
    let second = unsafe { seen.node.read_object_field(OFFSETS.get().unwrap().1) }.unwrap();
    assert_eq!(text_of(runtime, &second).as_deref(), Some("first-1"));
    assert!(second.is_same_object(&seen.first).unwrap());
}
