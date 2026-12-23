//! The `Hao.Loader` method that throws a kept exception again.

use hao::dotnet::entries::Entry;
use hao::prelude::well_known::ExceptionDispatchInfoMethod;
use hao::prelude::*;

use super::HelperImports;

/// `void Rethrow(nint exception)`.
pub(crate) const RETHROW: &str = "Rethrow";

/// Adds the rethrow helper to the loader class:
///
/// ```csharp
/// public static void Rethrow(nint exception) {
///     GCHandle handle = GCHandle.FromIntPtr(exception);
///     object thrown = handle.Target;
///     handle.Free();
///     ExceptionDispatchInfo.Throw((Exception)thrown);
/// }
/// ```
///
/// An ordinary managed method, not `[UnmanagedCallersOnly]`: what it throws
/// unwinds into whichever managed frame's return address it was entered
/// with, as from any other managed callee.
pub(super) fn add_rethrow_helper(
    module: &mut Module,
    loader: &Entry<TypeDef>,
    imports: &HelperImports,
) -> hao::error::Result<()> {
    let throw = module.import_well_known_method(ExceptionDispatchInfoMethod::Throw)?;
    loader.add_method(
        Method::public_static(
            RETHROW,
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::NATIVE_INT]),
        )
        .with_body(Emitter::build(|e| {
            let handle = e.declare_local(imports.gchandle.clone());
            let thrown = e.declare_local(TypeSig::OBJECT);
            e.ldarg(0)
                .call(imports.handle_from_int_ptr.clone())
                .stloc(handle);
            e.ldloca(handle)
                .call(imports.handle_target.clone())
                .stloc(thrown);
            e.ldloca(handle).call(imports.handle_free.clone());
            e.ldloc(thrown)
                .castclass(imports.exception.clone())
                .call(throw.clone())
                .ret();
        })),
    );
    Ok(())
}
