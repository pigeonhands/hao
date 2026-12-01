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
        entries::*,
        il::*,
        md::streams::tables_stream::{
            EventFlags, FieldFlags, GenericParamFlags, MethodFlags, MethodImplFlags,
            PInvokeMapFlags, ParamFlags, PropertyFlags, TypeAttributes,
        },
        module::{ModuleKind, ModuleLoadOptions, TargetRuntime},
        signature::*,
    },
    Module,
};
