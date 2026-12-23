//! The `Hao.Loader` methods that reach into an object for the handle
//! operations: a reference field read and written, two handles compared, and
//! the elements of an enumerable rooted one by one.
//!
//! None is `[UnmanagedCallersOnly]`: each is called like any other managed
//! method, through the invoke helpers or their cooperative twins.

use hao::dotnet::entries::Entry;
use hao::prelude::well_known::{
    ArrayListMethod, IDisposableMethod, IEnumerableMethod, IEnumeratorMethod,
    SystemCollectionsType, SystemRuntimeInteropServicesType, SystemType,
};
use hao::prelude::*;

use super::HelperImports;

/// `object ReadObjectField(object target, nint offset)`.
pub(crate) const READ_OBJECT_FIELD: &str = "ReadObjectField";
/// `void WriteObjectField(object target, nint offset, nint value)`.
pub(crate) const WRITE_OBJECT_FIELD: &str = "WriteObjectField";
/// `long SameObject(nint first, nint second)`.
pub(crate) const SAME_OBJECT: &str = "SameObject";
/// `nint EnumerateHandles(object enumerable, long limit, nint count)`.
pub(crate) const ENUMERATE_HANDLES: &str = "EnumerateHandles";

/// The bytes of an object before its first field: the method-table pointer.
const OBJECT_HEADER: i32 = size_of::<usize>() as i32;

/// Pushes the target of the `GCHandle` in argument `argument`, `null` for 0.
fn handle_target(e: &mut Emitter, imports: &HelperImports, argument: u16, handle_local: u16) {
    e.ldarg(argument).if_else(
        |e| {
            e.ldarg(argument)
                .call(imports.handle_from_int_ptr.clone())
                .stloc(handle_local)
                .ldloca(handle_local)
                .call(imports.handle_target.clone());
        },
        |e| {
            e.ldnull();
        },
    );
}

/// Adds the object helpers to the loader class:
///
/// ```csharp
/// public class Hao.RawData { public byte Data; }   // where an object's fields start
///
/// // Unsafe.As<RawData>(target).Data is the first byte after the object's
/// // header, so the field at `offset` from the object's address is
/// // `offset - sizeof(nint)` further on.
/// static ref object FieldAt(object target, nint offset)
///     => ref Unsafe.As<byte, object>(
///            ref Unsafe.Add(ref Unsafe.As<RawData>(target).Data, offset - sizeof(nint)));
///
/// public static object ReadObjectField(object target, nint offset) => FieldAt(target, offset);
///
/// // The store is an ordinary reference store through a `ref`, so the JIT
/// // emits the collector's write barrier for it.
/// public static void WriteObjectField(object target, nint offset, nint value)
///     => FieldAt(target, offset) = value == 0 ? null : GCHandle.FromIntPtr(value).Target;
///
/// public static long SameObject(nint first, nint second)
///     => ReferenceEquals(first == 0 ? null : GCHandle.FromIntPtr(first).Target,
///                        second == 0 ? null : GCHandle.FromIntPtr(second).Target) ? 1 : 0;
///
/// // Walks the enumerable to its end or to `limit` elements before rooting
/// // any, so an exception from the walk leaves no handle behind.
/// public static nint EnumerateHandles(object enumerable, long limit, nint count) {
///     var list = new ArrayList();
///     IEnumerator enumerator = ((IEnumerable)enumerable).GetEnumerator();
///     while (list.Count < limit && enumerator.MoveNext()) list.Add(enumerator.Current);
///     (enumerator as IDisposable)?.Dispose();
///     object[] elements = list.ToArray();
///     nint* handles = (nint*)Marshal.AllocCoTaskMem(elements.Length * sizeof(nint));
///     for (int index = 0; index < elements.Length; index++)
///         handles[index] = elements[index] == null
///             ? 0 : GCHandle.ToIntPtr(GCHandle.Alloc(elements[index]));
///     *(long*)count = elements.Length;
///     return (nint)handles;
/// }
/// ```
///
/// The field helpers are written as the IL those `Unsafe` calls compile to:
/// a field address taken on a reference typed as `RawData`, moved by a byte
/// count and read or stored through as an object reference.
pub(super) fn add_object_helpers(
    module: &mut Module,
    loader: &Entry<TypeDef>,
    imports: &HelperImports,
) -> hao::error::Result<()> {
    let object = module.corlib_type(SystemType::Object)?;
    let raw_data = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Hao",
        "RawData",
        Some(object.clone()),
    ));
    let data = raw_data.add_field(Field::new(
        FieldFlags::Public,
        "Data",
        FieldSig::new(TypeSig::U1),
    ));
    // Pushes the address of the field at the offset in argument 1 of the
    // object in argument 0.
    let field_address = |e: &mut Emitter| {
        e.ldarg(0).ldflda(data.clone());
        e.ldarg(1).ldc_i4(OBJECT_HEADER).op(OpCode::Sub);
        e.op(OpCode::Add);
    };
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        loader.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        );
    };

    add(
        READ_OBJECT_FIELD,
        TypeSig::OBJECT,
        vec![TypeSig::OBJECT, TypeSig::NATIVE_INT],
        &|e| {
            field_address(e);
            e.op(OpCode::Ldind_Ref).ret();
        },
    );
    add(
        WRITE_OBJECT_FIELD,
        TypeSig::VOID,
        vec![TypeSig::OBJECT, TypeSig::NATIVE_INT, TypeSig::NATIVE_INT],
        &|e| {
            let handle = e.declare_local(imports.gchandle.clone());
            let value = e.declare_local(TypeSig::OBJECT);
            handle_target(e, imports, 2, handle);
            e.stloc(value);
            field_address(e);
            e.ldloc(value).op(OpCode::Stind_Ref).ret();
        },
    );
    add(
        SAME_OBJECT,
        TypeSig::INT64,
        vec![TypeSig::NATIVE_INT, TypeSig::NATIVE_INT],
        &|e| {
            let handle = e.declare_local(imports.gchandle.clone());
            handle_target(e, imports, 0, handle);
            handle_target(e, imports, 1, handle);
            e.op(OpCode::Ceq).op(OpCode::Conv_I8).ret();
        },
    );

    let enumerable = module.corlib_type(SystemCollectionsType::IEnumerable)?;
    let enumerator_type = module.corlib_type(SystemCollectionsType::IEnumerator)?;
    let list_type = module.corlib_type(SystemCollectionsType::ArrayList)?;
    let disposable = module.corlib_type(SystemType::IDisposable)?;
    let get_enumerator = module.import_well_known_method(IEnumerableMethod::GetEnumerator)?;
    let move_next = module.import_well_known_method(IEnumeratorMethod::MoveNext)?;
    let get_current = module.import_well_known_method(IEnumeratorMethod::GetCurrent)?;
    let new_list = module.import_well_known_method(ArrayListMethod::New)?;
    let list_add = module.import_well_known_method(ArrayListMethod::Add)?;
    let list_to_array = module.import_well_known_method(ArrayListMethod::ToArray)?;
    let dispose = module.import_well_known_method(IDisposableMethod::Dispose)?;
    let allocate = module.import_corlib_method(
        SystemRuntimeInteropServicesType::Marshal,
        "AllocCoTaskMem",
        MethodSig::new_static(TypeSig::NATIVE_INT, vec![TypeSig::INT32]),
    )?;
    add(
        ENUMERATE_HANDLES,
        TypeSig::NATIVE_INT,
        vec![TypeSig::OBJECT, TypeSig::INT64, TypeSig::NATIVE_INT],
        &|e| {
            let list = e.declare_local(TypeSig::Class(list_type.clone()));
            let enumerator = e.declare_local(TypeSig::Class(enumerator_type.clone()));
            let walked = e.declare_local(TypeSig::INT64);
            let disposed = e.declare_local(TypeSig::Class(disposable.clone()));
            let elements = e.declare_local(TypeSig::SzArray(Box::new(TypeSig::OBJECT)));
            let handles = e.declare_local(TypeSig::NATIVE_INT);
            let index = e.declare_local(TypeSig::INT32);
            let element = e.declare_local(TypeSig::OBJECT);

            e.newobj(new_list.clone()).stloc(list);
            e.ldarg(0)
                .castclass(enumerable.clone())
                .callvirt(get_enumerator.clone())
                .stloc(enumerator);
            e.while_loop(
                |e| {
                    e.ldloc(walked).ldarg(1).op(OpCode::Clt).if_else(
                        |e| {
                            e.ldloc(enumerator).callvirt(move_next.clone());
                        },
                        |e| {
                            e.ldc_i4(0);
                        },
                    );
                },
                |e| {
                    e.ldloc(list)
                        .ldloc(enumerator)
                        .callvirt(get_current.clone())
                        .callvirt(list_add.clone())
                        .pop();
                    e.ldloc(walked)
                        .ldc_i4(1)
                        .op(OpCode::Conv_I8)
                        .op(OpCode::Add)
                        .stloc(walked);
                },
            );
            e.ldloc(enumerator)
                .isinst(disposable.clone())
                .stloc(disposed);
            e.ldloc(disposed).if_then(|e| {
                e.ldloc(disposed).callvirt(dispose.clone());
            });

            e.ldloc(list)
                .callvirt(list_to_array.clone())
                .stloc(elements);
            e.ldloc(elements)
                .op(OpCode::Ldlen)
                .op(OpCode::Conv_I4)
                .ldc_i4(size_of::<usize>() as i32)
                .op(OpCode::Mul)
                .call(allocate.clone())
                .stloc(handles);
            e.while_loop(
                |e| {
                    e.ldloc(index)
                        .ldloc(elements)
                        .op(OpCode::Ldlen)
                        .op(OpCode::Conv_I4)
                        .op(OpCode::Clt);
                },
                |e| {
                    e.ldloc(elements).ldloc(index).ldelem_ref().stloc(element);
                    e.ldloc(handles)
                        .ldloc(index)
                        .ldc_i4(size_of::<usize>() as i32)
                        .op(OpCode::Mul)
                        .op(OpCode::Conv_I)
                        .op(OpCode::Add);
                    e.ldloc(element).if_else(
                        |e| {
                            e.ldloc(element)
                                .call(imports.handle_alloc.clone())
                                .call(imports.handle_to_int_ptr.clone());
                        },
                        |e| {
                            e.ldc_i4(0).op(OpCode::Conv_I);
                        },
                    );
                    e.op(OpCode::Stind_I);
                    e.ldloc(index).ldc_i4(1).op(OpCode::Add).stloc(index);
                },
            );
            e.ldarg(2)
                .ldloc(elements)
                .op(OpCode::Ldlen)
                .op(OpCode::Conv_I8)
                .op(OpCode::Stind_I8);
            e.ldloc(handles).ret();
        },
    );
    Ok(())
}
