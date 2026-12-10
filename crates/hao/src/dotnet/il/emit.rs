//! Emit IL for a *registry* item directly against an [`Emitter`], outside the
//! `managed_body!`/`dotnet_class!` body macros.
//!
//! The body macros are the ergonomic way to author a whole method; these extension
//! traits are for the other case — hand-building an `Emitter` and wanting a registry
//! method/type to import + emit in one call. They are blanket-implemented over
//! [`RegistryImport`], so they work for hao's built-in catalog (`WellKnownMethod`
//! sub-enums, `SystemType`, …) and for a user's `#[derive(MethodRegistry)]` /
//! `#[derive(TypeRegistry)]` alike. (Field registries emit via their own inherent
//! `emit_load`/`emit_store`, since the load/store opcode depends on the field's
//! `static`-ness.)

use crate::dotnet::entries::well_known::RegistryImport;
use crate::dotnet::entries::TypeDefOrRef;
use crate::dotnet::il::{Emitter, ManagedMethod};
use crate::dotnet::signature::TypeSig;
use crate::error::{HaoError, Result};
use crate::Module;

/// A registry method that imports and emits its own call.
pub trait EmitCall: RegistryImport<Imported = ManagedMethod> + Sized {
    /// Import the method into `module` and emit the matching call against `e`
    /// (`call` for a static/instance method, `callvirt` for a virtual one, `newobj`
    /// for a constructor). Arguments (and the receiver, for an instance call) must
    /// already be on the stack.
    fn emit_call(self, module: &mut Module, e: &mut Emitter) -> Result<()> {
        self.import_into(module)?.emit_call(e);
        Ok(())
    }
}

impl<M: RegistryImport<Imported = ManagedMethod>> EmitCall for M {}

/// A registry type that imports and emits type operations.
pub trait EmitType: RegistryImport<Imported = TypeSig> + Sized {
    /// Import the type and return its reference, ready as a `newarr`/`newobj`/
    /// `castclass`/`ldtoken` operand.
    fn import_ref(self, module: &mut Module) -> Result<TypeDefOrRef> {
        let sig = self.import_into(module)?;
        sig.type_def_or_ref().cloned().ok_or_else(|| {
            HaoError::Import("registry type did not import as a type reference".to_owned())
        })
    }

    /// Import the type and emit `newarr` for an sz-array of it (pops the length).
    fn emit_newarr(self, module: &mut Module, e: &mut Emitter) -> Result<()> {
        let t = self.import_ref(module)?;
        e.newarr(t);
        Ok(())
    }

    /// Import the type and emit `castclass` to it.
    fn emit_castclass(self, module: &mut Module, e: &mut Emitter) -> Result<()> {
        let t = self.import_ref(module)?;
        e.castclass(t);
        Ok(())
    }

    /// Import the type and emit `ldtoken` for it (pushes its `RuntimeTypeHandle`).
    fn emit_ldtoken(self, module: &mut Module, e: &mut Emitter) -> Result<()> {
        let t = self.import_ref(module)?;
        e.ldtoken(t);
        Ok(())
    }
}

impl<T: RegistryImport<Imported = TypeSig>> EmitType for T {}
