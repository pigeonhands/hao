//! The `Hao.Loader` methods that hold an object in place: a pinning
//! `GCHandle`, and a method that keeps the object in a pinned local while it
//! calls native code.

use hao::dotnet::entries::Entry;
use hao::prelude::well_known::SystemRuntimeInteropServicesType;
use hao::prelude::*;

use super::HelperImports;

/// `nint PinObject(object target)`.
pub(crate) const PIN_OBJECT: &str = "PinObject";
/// `long PinDuring(object target, nint callback, nint context)`.
pub(crate) const PIN_DURING: &str = "PinDuring";

/// `GCHandleType.Pinned`.
const PINNED: i32 = 3;

/// Adds the pinning helpers to the loader class:
///
/// ```csharp
/// // Throws ArgumentException for an object the runtime does not pin.
/// public static nint PinObject(object target)
///     => GCHandle.ToIntPtr(GCHandle.Alloc(target, GCHandleType.Pinned));
///
/// // `held` is a pinned local: the runtime does not move what it refers to
/// // while this method runs, whatever the object's type. The callback is
/// // native code, called with a GC transition, so collections go on.
/// public static long PinDuring(object target, nint callback, nint context) {
///     fixed (object held = target)        // IL only: `.locals (object pinned held)`
///         ((delegate* unmanaged[Cdecl]<nint, nint, void>)callback)(context, (nint)held);
///     return 0;
/// }
/// ```
pub(super) fn add_pin_helpers(
    module: &mut Module,
    loader: &Entry<TypeDef>,
    imports: &HelperImports,
) -> hao::error::Result<()> {
    let handle_type = module.corlib_type(SystemRuntimeInteropServicesType::GCHandleType)?;
    let alloc_of_type = module.import_corlib_method(
        SystemRuntimeInteropServicesType::GCHandle,
        "Alloc",
        MethodSig::new_static(
            imports.gchandle.clone(),
            vec![TypeSig::OBJECT, TypeSig::ValueType(handle_type)],
        ),
    )?;
    loader.add_method(
        Method::public_static(
            PIN_OBJECT,
            MethodSig::new_static(TypeSig::NATIVE_INT, vec![TypeSig::OBJECT]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0)
                .ldc_i4(PINNED)
                .call(alloc_of_type.clone())
                .call(imports.handle_to_int_ptr.clone())
                .ret();
        })),
    );
    loader.add_method(
        Method::public_static(
            PIN_DURING,
            MethodSig::new_static(
                TypeSig::INT64,
                vec![TypeSig::OBJECT, TypeSig::NATIVE_INT, TypeSig::NATIVE_INT],
            ),
        )
        .with_body(Emitter::build(|e| {
            let held = e.declare_local(TypeSig::pinned(TypeSig::OBJECT));
            e.ldarg(0).stloc(held);
            e.ldarg(2).ldloc(held).op(OpCode::Conv_U);
            e.ldarg(1).calli(MethodSig::native(
                TypeSig::VOID,
                vec![TypeSig::NATIVE_INT, TypeSig::NATIVE_INT],
            ));
            e.ldnull().stloc(held);
            e.ldc_i8(0).ret();
        })),
    );
    Ok(())
}
