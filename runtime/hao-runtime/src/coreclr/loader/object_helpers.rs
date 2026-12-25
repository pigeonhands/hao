//! The `Hao.ObjectHelpers` class, whose methods reach into an object for the
//! handle operations: a reference field read and written, two handles
//! compared, and the elements of an enumerable rooted one by one.
//!
//! None is `[UnmanagedCallersOnly]`: each is called like any other managed
//! method, through the invoke helpers or their cooperative twins.

use hao::prelude::well_known::{
    ArrayListMethod, IDisposableMethod, IEnumerableMethod, IEnumeratorMethod, MarshalMethod,
    SystemCollectionsType, SystemRuntimeInteropServicesType, SystemType,
};
use hao::prelude::*;

use super::handle_helpers::HandleHelpers;

/// The class holding the object helpers.
pub(crate) const CLASS: &str = "Hao.ObjectHelpers";
/// `object ReadObjectField(object target, nint offset)`.
pub(crate) const READ_OBJECT_FIELD: &str = "ReadObjectField";
/// `void WriteObjectField(object target, nint offset, nint value)`.
pub(crate) const WRITE_OBJECT_FIELD: &str = "WriteObjectField";
/// `long SameObject(nint first, nint second)`.
pub(crate) const SAME_OBJECT: &str = "SameObject";
/// `nint EnumerateHandles(object enumerable, long limit, nint count)`.
pub(crate) const ENUMERATE_HANDLES: &str = "EnumerateHandles";

const POINTER_SIZE: i32 = size_of::<usize>() as i32;
/// The bytes of an object before its first field: the method-table pointer.
const OBJECT_HEADER: i32 = POINTER_SIZE;

// Its one field is where any object's fields start.
hao::dotnet_class! {
    class "Hao".RawData as RawData {
        field Data: u8;
    }
}

/// Adds the object helpers to the loader assembly.
pub(super) fn add_object_helpers(
    module: &mut Module,
    handles: &HandleHelpers,
) -> hao::error::Result<()> {
    RawData::register(module)?;
    hao::dotnet_class! { module =>
        static class "Hao".ObjectHelpers {
            import {
                class SystemType::IDisposable { IDisposableMethod::Dispose }
                class SystemCollectionsType::IEnumerable { IEnumerableMethod::GetEnumerator }
                class SystemCollectionsType::IEnumerator {
                    IEnumeratorMethod::MoveNext,
                    IEnumeratorMethod::GetCurrent,
                }
                class SystemCollectionsType::ArrayList {
                    ArrayListMethod::New,
                    ArrayListMethod::Add,
                    ArrayListMethod::ToArray,
                }
                class SystemRuntimeInteropServicesType::Marshal { MarshalMethod::AllocCoTaskMem }
            }

            // The reference field `offset` bytes from the object's address.
            // Any object is passed as `RawData`, as `Unsafe.As<RawData>` does.
            fn FieldAt(target: bind(RawData), offset: nint) -> &object = managed {
                body {
                    let first_field: &u8 = &target.Data;
                    let header: nint = const OBJECT_HEADER;
                    let past_header: nint = offset - header;
                    let field: &object = first_field + past_header;
                    return field;
                },
            };

            fn ReadObjectField(target: object, offset: nint) -> object = managed {
                methods { field_at: static FieldAt },
                body {
                    let field: &object = field_at(target, offset);
                    return *field;
                },
            };

            // The store is an ordinary reference store through a `ref`, so the
            // JIT emits the collector's write barrier for it.
            fn WriteObjectField(target: object, offset: nint, value: nint) -> () = managed {
                methods {
                    field_at: static FieldAt,
                    handle_target: static handles.handle_target,
                },
                body {
                    let stored: object = handle_target(value);
                    let field: &object = field_at(target, offset);
                    *field = stored;
                },
            };

            fn SameObject(first: nint, second: nint) -> i64 = managed {
                methods { handle_target: static handles.handle_target },
                body {
                    let first_object: object = handle_target(first);
                    let second_object: object = handle_target(second);
                    return first_object == second_object;
                },
            };

            // Walks the enumerable to its end or to `limit` elements before
            // rooting any, so an exception from the walk leaves no handle
            // behind. Returns a CoTaskMem array of handles, 0 for a null
            // element, and writes its length to the `long` at `count`.
            fn EnumerateHandles(enumerable: object, limit: i64, count: nint) -> nint = managed {
                methods { new_handle: static handles.new_handle },
                body {
                    let list: ArrayList = new ArrayList();
                    let sequence: IEnumerable = enumerable as! IEnumerable;
                    let enumerator: IEnumerator = sequence.GetEnumerator();
                    let walked: i64 = 0;
                    while walked < limit && enumerator.MoveNext() {
                        let current: object = enumerator.GetCurrent();
                        _ = list.Add(current);
                        walked += 1;
                    }
                    if enumerator is IDisposable {
                        let disposable: IDisposable = enumerator as! IDisposable;
                        disposable.Dispose();
                    }

                    let elements: [object] = list.ToArray();
                    let length: i32 = elements.Length;
                    let pointer_size: i32 = const POINTER_SIZE;
                    let size: i32 = length * pointer_size;
                    let rooted: nint = Marshal.AllocCoTaskMem(size);
                    let slot: *nint = rooted;
                    for element: object in elements {
                        *slot = new_handle(element);
                        slot += pointer_size;
                    }
                    let written_count: *i64 = count;
                    *written_count = length as i64;
                    return rooted;
                },
            };
        }
    }?;
    Ok(())
}
