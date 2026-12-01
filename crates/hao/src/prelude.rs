//! The common imports for building and inspecting a [`Module`](crate::Module):
//!
//! ```
//! use hao::prelude::*;
//!
//! let module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
//! let sig = MethodSig::new_static(TypeSig::VOID, vec![]);
//! let _ = (sig, PrimitiveType::Object, ElementType::Class, TypeAttributes::Public);
//! ```

pub use crate::{
    dotnet::{
        // `entries::*` also brings the `well_known` module (so `well_known::SystemType`
        // and the other namespace sub-enums are reachable); `WellKnown` and
        // `WellKnownMethod` are lifted to the top level for convenience.
        entries::{
            well_known::{WellKnown, WellKnownMethod},
            *,
        },
        il::*,
        md::streams::tables_stream::{
            AssemblyFlags, EventFlags, FieldFlags, FileFlags, GenericParamFlags,
            ManifestResourceFlags, MethodFlags, MethodImplFlags, PInvokeMapFlags, ParamFlags,
            PropertyFlags, TypeAttributes,
        },
        module::{ModuleKind, ModuleLoadOptions, TargetRuntime},
        signature::*,
    },
    Module,
};
