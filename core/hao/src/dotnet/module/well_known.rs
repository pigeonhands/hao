//! Importing a well-known method ([`WellKnownMethod`], static metadata) into a
//! module: references for its declaring type, the types in its signature, and
//! the member itself.

use super::Module;
use crate::dotnet::entries::well_known::{AssemblyName, RegistryImport, TypeName, WellKnown};
use crate::dotnet::entries::{ResolutionScope, TypeDefOrRef, WellKnownMethod, WellKnownModule};
use crate::dotnet::il::{ManagedMethod, MemberToken};
use crate::dotnet::signature::TypeSig;
use crate::error::{HaoError, Result};

impl Module {
    /// Imports a [`WellKnownField`](crate::dotnet::entries::well_known::WellKnownField),
    /// e.g. `StringField::Empty`, returning its field token for `ldsfld`.
    pub fn import_well_known_field(
        &mut self,
        field: impl Into<crate::dotnet::entries::well_known::WellKnownField>,
    ) -> Result<MemberToken> {
        field.into().import_into(self)
    }

    /// Imports a [`WellKnownMethod`] — a common BCL member whose signature is
    /// baked in — in one call, e.g.
    /// `WellKnownMethod::Console(ConsoleMethod::WriteLineStr)`. Adds the
    /// assembly, type and member references it needs, reusing any already in
    /// the module.
    pub fn import_well_known_method(
        &mut self,
        method: impl Into<WellKnownMethod>,
    ) -> Result<MemberToken> {
        // The catalog is now ordinary `#[derive(MethodRegistry)]` sub-enums, so this
        // goes through the one registry import path (dropping the call-kind, which
        // the IL macros re-derive).
        self.import_registry_method(method.into())
    }

    /// Imports any *registry* method — a built-in [`WellKnownMethod`] (or its
    /// sub-enum) or a `#[derive(MethodRegistry)]` method from a custom DLL — in one
    /// call, returning its member token. The registry-general counterpart of
    /// [`import_well_known_method`](Self::import_well_known_method); it resolves the
    /// method through [`RegistryImport`] (so `import_registry_method(MyDll::Foo)`
    /// works) and drops the call-kind, which the IL macros derive themselves.
    pub fn import_registry_method<M>(&mut self, method: M) -> Result<MemberToken>
    where
        M: RegistryImport<Imported = ManagedMethod>,
    {
        Ok(method.import_into(self)?.token)
    }

    /// Imports a well-known method in its *instantiated* form — the reference real
    /// IL emits for a generic call. `type_args` instantiate the declaring type (so
    /// the member's parent is a `TypeSpec`, e.g. `IEnumerable<int>`); `method_args`
    /// instantiate the method itself (wrapping the result in a `MethodSpec`, e.g.
    /// `AppendFormatted<int>`). Either may be empty. By contrast,
    /// [`import_well_known_method`](Self::import_well_known_method) imports the open
    /// form (an open `TypeRef`, `!0`/`!!0` in the signature), which recognizes a
    /// call but isn't directly callable.
    pub fn import_well_known_method_generic(
        &mut self,
        method: impl Into<WellKnownMethod>,
        type_args: &[TypeSig],
        method_args: &[TypeSig],
    ) -> Result<MemberToken> {
        let method = method.into();
        let declaring_type = method.declaring();
        let generic_type = self.import_type_or_corlib(declaring_type)?;
        let declaring = if type_args.is_empty() {
            generic_type
        } else if declaring_type.is_value_type() {
            self.import_generic_value_type_instance(generic_type, type_args.to_vec())
        } else {
            self.import_generic_instance(generic_type, type_args.to_vec())
        };
        let signature = method.method_sig(self)?;
        let member = self.import_method_on(&declaring, method.method_name(), signature)?;
        if method_args.is_empty() {
            Ok(member)
        } else {
            self.import_method_spec(member, method_args.to_vec())
        }
    }

    /// Imports a well-known type: an already-referenced type if present, else
    /// from the assembly it lives in for this module's runtime (see
    /// [`import_type_in`](Self::import_type_in)).
    pub(crate) fn import_type_or_corlib(&mut self, ty: WellKnown) -> Result<TypeDefOrRef> {
        // A nested well-known type is referenced through its enclosing type: import
        // that type first, then a `TypeRef` scoped to it. Handled before the flat
        // path so a nested type never collapses to an assembly-scoped, empty-namespace
        // reference.
        if let Some(parent) = ty.enclosing() {
            let (_, name) = ty.metadata_full_name();
            let parent_ref = self.import_type_or_corlib(parent)?;
            return self.import_nested_type(parent_ref, name);
        }
        self.import_type_in(ty, ty.module())
    }

    /// Reference a nested type, given its already-imported enclosing type and its
    /// (unqualified) nested name: a `TypeRef` scoped to the enclosing reference with
    /// an empty namespace, as ECMA-335 requires for nested types. The enclosing type
    /// must import as a reference (not an in-module `TypeDef`). This is the shared
    /// nested-import step used both by the well-known catalog and by
    /// `#[derive(TypeRegistry)]` types marked `#[registry(nested_in = ..)]`.
    pub fn import_nested_type(
        &mut self,
        enclosing: TypeDefOrRef,
        nested_name: &str,
    ) -> Result<TypeDefOrRef> {
        let parent_ref = match enclosing {
            TypeDefOrRef::TypeRef(r) => r,
            other => {
                return Err(HaoError::Import(format!(
                    "nested type {nested_name}: enclosing type {} did not import as a reference",
                    other.full_name()
                )))
            }
        };
        Ok(TypeDefOrRef::TypeRef(self.find_or_add_type_ref(
            ResolutionScope::TypeRef(parent_ref),
            "",
            nested_name,
        )))
    }

    /// Resolve a registry type's reference, adding it if needed: an existing
    /// reference (or one from a loaded dependency) if present; otherwise from the
    /// assembly the type lives in for this module's runtime. A custom assembly is
    /// referenced as given. A BCL `assembly` ([`WellKnownModule`]) is the type's
    /// .NET reference assembly: on .NET that assembly is referenced (corlib for
    /// `System.Runtime`); on .NET Framework the type's Framework assembly is
    /// ([`WellKnown::framework_module`]: `mscorlib`, `System`, `System.Core`, …);
    /// with a `netstandard` (or unrecognized) corlib, corlib provides it. This is
    /// the non-nested core of well-known type imports, generalized to any
    /// [`TypeName`] so `#[derive(TypeRegistry)]` types — BCL or a custom DLL's —
    /// resolve the same way.
    pub fn import_type_in(
        &mut self,
        ty: impl TypeName + Copy,
        assembly: impl AssemblyName + Copy,
    ) -> Result<TypeDefOrRef> {
        if let Ok(existing) = self.import_type(ty) {
            return Ok(existing);
        }
        let Some(bcl_assembly) = WellKnownModule::from_assembly_name(&assembly.assembly_ref().name)
        else {
            self.add_assembly_ref(assembly);
            return self.import_type_from(assembly, ty);
        };
        let corlib = self
            .corlib()
            .and_then(|corlib| WellKnownModule::from_assembly_name(&corlib.get().name));
        let home = match corlib {
            Some(WellKnownModule::SystemRuntime | WellKnownModule::SystemPrivateCoreLib) => {
                bcl_assembly
            }
            Some(WellKnownModule::Mscorlib) => {
                let (namespace, name) = ty.type_name();
                WellKnown::from_full_name(&namespace, &name)
                    .map_or(WellKnownModule::Mscorlib, WellKnown::framework_module)
            }
            _ => return self.corlib_type(ty),
        };
        if matches!(
            home,
            WellKnownModule::SystemRuntime | WellKnownModule::Mscorlib
        ) {
            self.corlib_type(ty)
        } else {
            self.add_assembly_ref(home);
            self.import_type_from(home, ty)
        }
    }
}
