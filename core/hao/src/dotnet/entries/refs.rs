use super::{
    well_known::{SystemType, TypeName, WellKnown, WellKnownModule},
    AssemblyRef, CustomAttribute, Entry, EntryName, Method, ModuleDef, TypeDef,
};
use crate::{
    dotnet::signature::{MemberRefSig, TypeSig},
    sync::Shared,
    Module,
};

/// A type token: a type defined here, one referenced from elsewhere, or a
/// constructed one. Used for base types, interfaces and attribute/IL operands.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum TypeDefOrRef {
    /// A type defined in this module.
    TypeDef(Entry<TypeDef>),
    /// A type from another assembly or module.
    TypeRef(Entry<TypeRef>),
    /// A constructed type (generic instance, array, pointer).
    TypeSpec(Entry<TypeSpec>),
}

impl TypeDefOrRef {
    /// `Namespace.Name` (or the signature for type specs).
    pub fn full_name(&self) -> String {
        match self {
            Self::TypeDef(t) => t.get().full_name(),
            Self::TypeRef(t) => t.get().full_name(),
            Self::TypeSpec(t) => format!("{:?}", t.get().signature),
        }
    }

    /// The type's name without namespace (the signature for type specs).
    pub fn name(&self) -> String {
        match self {
            Self::TypeDef(t) => t.get().name.clone(),
            Self::TypeRef(t) => t.get().name.clone(),
            Self::TypeSpec(_) => self.full_name(),
        }
    }

    /// The type's namespace; empty for type specs and nested types.
    pub fn namespace(&self) -> String {
        match self {
            Self::TypeDef(t) => t.get().namespace.clone(),
            Self::TypeRef(t) => t.get().namespace.clone(),
            Self::TypeSpec(_) => String::new(),
        }
    }

    /// Whether this is the type `ty`, by namespace and name. Always `false` for type specs.
    pub fn full_name_is(&self, ty: impl TypeName) -> bool {
        match self {
            Self::TypeDef(t) => t.get().full_name_is(ty),
            Self::TypeRef(t) => t.get().full_name_is(ty),
            Self::TypeSpec(_) => false,
        }
    }

    /// Whether this is `System.<system_type>`, e.g. `SystemType::Object`.
    pub fn is_system_type(&self, system_type: SystemType) -> bool {
        self.full_name_is(WellKnown::System(system_type))
    }

    /// The type definition, looking through resolved assembly references.
    pub fn resolve(&self) -> Option<Entry<TypeDef>> {
        match self {
            Self::TypeDef(t) => Some(t.clone()),
            Self::TypeRef(t) => t.get().resolve(),
            Self::TypeSpec(_) => None,
        }
    }

    /// The type definition behind this type, as [`resolve`](Self::resolve)
    /// finds it, looking also through a generic instance (`Base<int>`) to its
    /// generic type (`Base<T>`): what a walk up base types needs, where a
    /// base is often a generic instance.
    ///
    /// ```
    /// use hao::dotnet::entries::{TypeDefOrRef, TypeSpec};
    /// use hao::dotnet::signature::TypeSig;
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Bases", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let base = module.add_static_class("Bases", "Base`1").unwrap();
    /// let instance = TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
    ///     signature: TypeSig::GenericInst {
    ///         generic: Box::new(TypeSig::Class(TypeDefOrRef::TypeDef(base.clone()))),
    ///         args: vec![TypeSig::INT32],
    ///     },
    ///     custom_attributes: Vec::new(),
    /// }));
    /// assert_eq!(instance.resolve(), None);
    /// assert_eq!(instance.resolve_definition(), Some(base));
    /// ```
    pub fn resolve_definition(&self) -> Option<Entry<TypeDef>> {
        match self {
            Self::TypeSpec(spec) => spec.get().signature.type_def_or_ref()?.resolve(),
            other => other.resolve(),
        }
    }

    /// The matching [`WellKnown`] type, if hao knows it — resolving a constructed
    /// type (a `TypeSpec`, e.g. `IEnumerable<int>`) to its open generic type, so a
    /// member of an instantiated generic recognizes like one of the open type.
    pub fn well_known(&self) -> Option<WellKnown> {
        self.registry_type::<WellKnown>()
    }

    /// The type of registry `T` this names, if it's one of `T`'s (see
    /// [`TypeRegistry::from_type`](crate::dotnet::entries::well_known::TypeRegistry::from_type)).
    pub fn registry_type<T: crate::dotnet::entries::well_known::TypeRegistry>(&self) -> Option<T> {
        T::from_type(self)
    }
}

/// Where a [`TypeRef`] is defined.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum ResolutionScope {
    /// In this module.
    Module(Entry<ModuleDef>),
    /// In another module of this assembly.
    ModuleRef(Entry<ModuleRef>),
    /// In another assembly.
    AssemblyRef(Entry<AssemblyRef>),
    /// Nested inside another referenced type.
    TypeRef(Entry<TypeRef>),
}

/// A reference to a type defined in another assembly or module (II.22.38).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct TypeRef {
    /// `None` means the type is found through the `ExportedType` table.
    pub scope: Option<ResolutionScope>,
    /// Type name, e.g. ``List`1``.
    pub name: String,
    /// Namespace; empty for nested types.
    pub namespace: String,
    /// Attributes applied to this reference.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl TypeRef {
    /// A reference to `namespace.name` in `scope`.
    pub fn new(
        scope: ResolutionScope,
        namespace: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            scope: Some(scope),
            name: name.into(),
            namespace: namespace.into(),
            custom_attributes: Vec::new(),
        }
    }

    /// `Namespace.Name`, or `Outer/Inner` for nested types.
    pub fn full_name(&self) -> String {
        match &self.scope {
            Some(ResolutionScope::TypeRef(parent)) => {
                format!("{}/{}", parent.get().full_name(), self.name)
            }
            _ if self.namespace.is_empty() => self.name.clone(),
            _ => format!("{}.{}", self.namespace, self.name),
        }
    }

    /// Whether this references `ty`, by namespace and name.
    pub fn full_name_is(&self, ty: impl TypeName) -> bool {
        let (namespace, name) = ty.type_name();
        self.namespace.as_str() == &*namespace && self.name.as_str() == &*name
    }

    /// Whether the type comes from the core library (see [`AssemblyRef::is_corlib`]).
    pub fn is_corlib(&self) -> bool {
        matches!(&self.scope, Some(ResolutionScope::AssemblyRef(r)) if r.get().is_corlib())
    }

    /// Whether this type's assembly scope is one of the catalog's well-known
    /// .NET assemblies (a [`WellKnownModule`]) — including the satellite BCL
    /// assemblies (`System.Console`, `System.IO.Compression`, …), not just the
    /// core library.
    fn scope_is_well_known_module(&self) -> bool {
        matches!(
            &self.scope,
            Some(ResolutionScope::AssemblyRef(r))
                if WellKnownModule::from_assembly_name(&r.get().name).is_some()
        )
    }

    /// The matching [`WellKnown`] type, if this is a type from a well-known .NET
    /// assembly that hao knows about — including a nested one, resolved by
    /// walking the enclosing-type scope chain (the chain's root must live in a
    /// well-known module: the core library or a satellite BCL assembly such as
    /// `System.IO.Compression`).
    pub fn well_known(&self) -> Option<WellKnown> {
        match &self.scope {
            // Nested: resolve the enclosing type's `WellKnown` (recursing up the
            // scope chain), then the nested name within it.
            Some(ResolutionScope::TypeRef(parent)) => {
                WellKnown::from_nested(parent.get().well_known()?, &self.name)
            }
            // Top-level type from a well-known assembly (corlib or satellite BCL).
            _ if self.is_corlib() || self.scope_is_well_known_module() => {
                WellKnown::from_full_name(&self.namespace, &self.name)
            }
            _ => None,
        }
    }

    /// Finds the matching [`TypeDef`] in the referenced module, if it was loaded.
    pub fn resolve(&self) -> Option<Entry<TypeDef>> {
        let module: Shared<Module> = match &self.scope {
            Some(ResolutionScope::AssemblyRef(asm)) => asm.get().resolved.clone()?,
            Some(ResolutionScope::TypeRef(parent)) => {
                let parent = parent.get().resolve()?;
                let parent = parent.get();
                return parent
                    .nested_types
                    .iter()
                    .find(|t| t.get().name == self.name)
                    .cloned();
            }
            _ => return None,
        };
        module.resolve_type(&self.namespace, &self.name)
    }
}

impl EntryName for TypeRef {
    fn entry_name(&self) -> String {
        self.full_name()
    }
}

/// A constructed type used as a token, e.g. `List<int>` or `int[]` (II.22.39).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct TypeSpec {
    /// The type's signature.
    pub signature: TypeSig,
    /// Attributes applied to the type spec.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl EntryName for TypeSpec {
    fn entry_name(&self) -> String {
        format!("{:?}", self.signature)
    }
}

/// The type (or module, or method) a [`MemberRef`] belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum MemberRefParent {
    /// A type defined in this module.
    TypeDef(Entry<TypeDef>),
    /// A type from another assembly or module.
    TypeRef(Entry<TypeRef>),
    /// A global member of another module.
    ModuleRef(Entry<ModuleRef>),
    /// A vararg call site of a method defined here.
    Method(Entry<Method>),
    /// A constructed type, e.g. a member of `List<int>`.
    TypeSpec(Entry<TypeSpec>),
}

impl MemberRefParent {
    /// The parent as a type token; `None` for module and method parents.
    pub fn as_type(&self) -> Option<TypeDefOrRef> {
        match self {
            Self::TypeDef(t) => Some(TypeDefOrRef::TypeDef(t.clone())),
            Self::TypeRef(t) => Some(TypeDefOrRef::TypeRef(t.clone())),
            Self::TypeSpec(t) => Some(TypeDefOrRef::TypeSpec(t.clone())),
            _ => None,
        }
    }
}

impl Default for MemberRefParent {
    fn default() -> Self {
        Self::TypeRef(Entry::new(TypeRef::default()))
    }
}

/// A reference to a field or method, usually in another assembly.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MemberRef {
    /// The type declaring the member.
    pub parent: MemberRefParent,
    /// Member name, e.g. `WriteLine` or `.ctor`.
    pub name: String,
    /// Method or field signature, which picks the overload.
    pub signature: MemberRefSig,
    /// Attributes applied to this reference.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl EntryName for MemberRef {
    fn entry_name(&self) -> String {
        let parent = self
            .parent
            .as_type()
            .map(|t| t.full_name())
            .unwrap_or_default();
        format!("{}::{}", parent, self.name)
    }
}

/// A method token: one defined here or one referenced from elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum MethodDefOrRef {
    /// A method defined in this module.
    Method(Entry<Method>),
    /// A method of another type, by reference.
    MemberRef(Entry<MemberRef>),
}

impl MethodDefOrRef {
    /// The method's name.
    pub fn name(&self) -> String {
        match self {
            Self::Method(m) => m.get().name.clone(),
            Self::MemberRef(m) => m.get().name.clone(),
        }
    }
}

impl Default for MethodDefOrRef {
    fn default() -> Self {
        Self::MemberRef(Entry::new(MemberRef::default()))
    }
}

/// An instantiation of a generic method.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MethodSpec {
    /// The generic method being instantiated.
    pub method: MethodDefOrRef,
    /// The type arguments, in order.
    pub instantiation: Vec<TypeSig>,
    /// Attributes applied to the method spec.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl EntryName for MethodSpec {
    fn entry_name(&self) -> String {
        self.method.name()
    }
}

/// A reference to another module by name (II.22.31): a native library used by
/// P/Invoke, or another module of this assembly.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ModuleRef {
    /// File name, e.g. `kernel32.dll` or `user32`.
    pub name: String,
    /// Attributes applied to this reference.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl EntryName for ModuleRef {
    fn entry_name(&self) -> String {
        self.name.clone()
    }
}
