//! The common imports for building and inspecting a [`Module`]:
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
        // The `well_known` module is re-exported so its namespace sub-enums are
        // reachable as `well_known::SystemType`; `WellKnown`, `WellKnownMethod`
        // and `WellKnownModule` are also lifted to the top level for convenience.
        entries::{
            well_known,
            well_known::{WellKnown, WellKnownMethod, WellKnownModule},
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
        MetadataLoadOptions,
    },
    Module,
};
