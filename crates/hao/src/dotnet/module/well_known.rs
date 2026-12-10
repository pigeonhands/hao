//! Importing a well-known method ([`WellKnownMethod`], static metadata) into a
//! module: references for its declaring type, the types in its signature, and
//! the member itself.

use super::Module;
use crate::dotnet::entries::well_known::{AssemblyName, RegistryImport, TypeName, WellKnown};
use crate::dotnet::entries::{
    ResolutionScope, TypeDefOrRef, WellKnownMethod, WellKnownModule, WellKnownSigType,
};
use crate::dotnet::il::{ManagedMethod, MemberToken};
use crate::dotnet::signature::{MethodSig, PrimitiveType, TypeSig};
use crate::error::{HaoError, Result};

impl Module {
    /// Imports a [`WellKnownMethod`] — a common BCL member whose signature is
    /// baked in — in one call, e.g.
    /// `WellKnownMethod::Console(ConsoleMethod::WriteLineStr)`. Adds the
    /// assembly, type and member references it needs, reusing any already in
    /// the module.
    pub fn import_well_known_method(
        &mut self,
        method: impl Into<WellKnownMethod>,
    ) -> Result<MemberToken> {
        let method = method.into();
        let ty = self.import_declaring_type(method)?;
        let signature = self.well_known_method_sig(method)?;
        self.import_method_on(&ty, method.method_name(), signature)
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
        let generic_type = self.import_declaring_type(method)?;
        let declaring = if type_args.is_empty() {
            generic_type
        } else {
            self.import_generic_instance(generic_type, type_args.to_vec())
        };
        let signature = self.well_known_method_sig(method)?;
        let member = self.import_method_on(&declaring, method.method_name(), signature)?;
        if method_args.is_empty() {
            Ok(member)
        } else {
            self.import_method_spec(member, method_args.to_vec())
        }
    }

    /// Builds a well-known method's signature (return + parameter types, and its
    /// generic arity). The `GENERIC` flag is derived from `generic_param_count`.
    fn well_known_method_sig(&mut self, method: WellKnownMethod) -> Result<MethodSig> {
        let ret = self.import_sig_type(method.ret())?;
        let params = method
            .params()
            .iter()
            .map(|&p| self.import_sig_type(p))
            .collect::<Result<Vec<_>>>()?;
        let mut signature = if method.is_instance() {
            MethodSig::new_instance(ret, params)
        } else {
            MethodSig::new_static(ret, params)
        };
        signature.generic_param_count = method.generic_param_count();
        Ok(signature)
    }

    /// Imports a well-known method's declaring type. An existing definition or
    /// reference, or one from a loaded dependency, is used when there is one.
    /// Otherwise, for a module targeting .NET (Core), the type is referenced
    /// from the assembly it lives in ([`WellKnown::module`]; `System.Console`
    /// for `Console`, which neither `System.Runtime` nor
    /// `System.Private.CoreLib` has); types in `System.Runtime`, and every type
    /// on .NET Framework, come from corlib.
    fn import_declaring_type(&mut self, method: WellKnownMethod) -> Result<TypeDefOrRef> {
        self.import_type_or_corlib(method.declaring())
    }

    /// A signature type, importing the type it names (an existing reference
    /// or loaded dependency first, otherwise from corlib).
    fn import_sig_type(&mut self, ty: WellKnownSigType) -> Result<TypeSig> {
        Ok(match ty {
            WellKnownSigType::Void => TypeSig::VOID,
            WellKnownSigType::Bool => TypeSig::BOOL,
            WellKnownSigType::Char => TypeSig::CHAR,
            WellKnownSigType::I1 => TypeSig::Primitive(PrimitiveType::I1),
            WellKnownSigType::I2 => TypeSig::Primitive(PrimitiveType::I2),
            WellKnownSigType::I32 => TypeSig::INT32,
            WellKnownSigType::I64 => TypeSig::INT64,
            WellKnownSigType::F64 => TypeSig::FLOAT64,
            WellKnownSigType::F32 => TypeSig::Primitive(PrimitiveType::R4),
            WellKnownSigType::U1 => TypeSig::Primitive(PrimitiveType::U1),
            WellKnownSigType::U2 => TypeSig::Primitive(PrimitiveType::U2),
            WellKnownSigType::U4 => TypeSig::Primitive(PrimitiveType::U4),
            WellKnownSigType::U8 => TypeSig::Primitive(PrimitiveType::U8),
            WellKnownSigType::NInt => TypeSig::NATIVE_INT,
            WellKnownSigType::String => TypeSig::STRING,
            WellKnownSigType::Object => TypeSig::OBJECT,
            WellKnownSigType::Class(wk) => TypeSig::Class(self.import_type_or_corlib(wk)?),
            WellKnownSigType::ValueType(wk) => TypeSig::value_type(self.import_type_or_corlib(wk)?),
            WellKnownSigType::Array(inner) => TypeSig::sz_array(self.import_sig_type(*inner)?),
            WellKnownSigType::MethodGeneric(n) => TypeSig::MVar(n),
            WellKnownSigType::TypeGeneric(n) => TypeSig::Var(n),
            WellKnownSigType::GenericInst { generic, args } => TypeSig::GenericInst {
                generic: Box::new(self.import_sig_type(*generic)?),
                args: args
                    .iter()
                    .map(|a| self.import_sig_type(*a))
                    .collect::<Result<Vec<_>>>()?,
            },
        })
    }

    /// Imports a well-known type: an already-referenced type if present, else
    /// from the assembly it lives in ([`WellKnown::module`]) for a .NET (Core)
    /// module, else from corlib (every type on .NET Framework, and anything in
    /// `System.Runtime`).
    fn import_type_or_corlib(&mut self, ty: WellKnown) -> Result<TypeDefOrRef> {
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
    /// reference (or one from a loaded dependency) if present; otherwise, for a
    /// .NET (Core) module, from `assembly` (the type's own assembly — anything but
    /// `System.Runtime`, which corlib provides); otherwise from corlib (every type
    /// on .NET Framework, and `System.Runtime` types). This is the non-nested core
    /// of [`import_type_or_corlib`](Self::import_type_or_corlib), generalized to any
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
        let net_core = self.corlib().is_some_and(|corlib| {
            matches!(
                WellKnownModule::from_assembly_name(&corlib.get().name),
                Some(WellKnownModule::SystemRuntime | WellKnownModule::SystemPrivateCoreLib)
            )
        });
        // On .NET (Core), a type from any assembly other than corlib's
        // `System.Runtime` (a BCL assembly OR a custom DLL) is referenced from that
        // assembly; corlib provides the rest (and everything on .NET Framework).
        if net_core && assembly.assembly_ref().name != "System.Runtime" {
            self.add_assembly_ref(assembly);
            self.import_type_from(assembly, ty)
        } else {
            self.corlib_type(ty)
        }
    }
}
