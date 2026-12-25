//! The `Hao.PinHelpers` class, whose methods hold an object in place: a
//! pinning `GCHandle`, and a method that keeps the object in a pinned local
//! while it calls native code.

use hao::prelude::well_known::{GcHandleMethod, SystemRuntimeInteropServicesType};
use hao::prelude::*;

/// The class holding the pinning helpers.
pub(crate) const CLASS: &str = "Hao.PinHelpers";
/// `nint PinObject(object target)`.
pub(crate) const PIN_OBJECT: &str = "PinObject";
/// `long PinDuring(object target, nint callback, nint context)`.
pub(crate) const PIN_DURING: &str = "PinDuring";

/// `GCHandleType.Pinned`.
const PINNED: i32 = 3;

/// Adds the pinning helpers to the loader assembly.
pub(super) fn add_pin_helpers(module: &mut Module) -> hao::error::Result<()> {
    hao::dotnet_class! { module =>
        static class "Hao".PinHelpers {
            import {
                class SystemRuntimeInteropServicesType::GCHandle {
                    GcHandleMethod::AllocOfType,
                    GcHandleMethod::ToIntPtr,
                }
            }

            // Throws ArgumentException for an object the runtime does not pin.
            fn PinObject(target: object) -> nint = managed {
                body {
                    let handle: GCHandle = GCHandle.AllocOfType(target, const PINNED);
                    return GCHandle.ToIntPtr(handle);
                },
            };

            // The runtime does not move what a pinned local refers to while
            // the method runs, whatever the object's type.
            fn PinDuring(target: object, callback: nint, context: nint) -> i64 = managed {
                body {
                    let held: { TypeSig::pinned(TypeSig::OBJECT) } = target;
                    // callback(context, address of held): native code, called
                    // with a GC transition, so collections go on.
                    raw |e| {
                        context.load(e);
                        held.load(e);
                        e.op(OpCode::Conv_U);
                        callback.load(e);
                        e.calli(MethodSig::native(
                            TypeSig::VOID,
                            vec![TypeSig::NATIVE_INT, TypeSig::NATIVE_INT],
                        ));
                    }
                    held = null;
                    return 0;
                },
            };
        }
    }?;
    Ok(())
}
