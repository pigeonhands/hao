//! Resolving a member token to the definition it names, by name *and* full
//! signature: `Add(int)` and `Add(long)` are different overloads, and a field
//! is matched by its type as well as its name (IL allows two fields of one
//! name).
//!
//! A reference to a member of a generic type (`Box<int>::Get`) carries the
//! definition's own signature, written in terms of the type's parameters
//! (`!0 Get()`), so the signatures compare structurally with a
//! [`SigComparer`]: named types by name and scope, generic parameters by
//! position.

use super::MemberToken;
use crate::dotnet::entries::{
    Entry, Field, MemberRef, MemberRefParent, Method, MethodDefOrRef, ResolutionScope, TypeDef,
    TypeDefOrRef, TypeRef,
};
use crate::dotnet::signature::{MemberRefSig, SigComparer};
use crate::Module;

/// How long a chain of enclosing type references is followed; malformed
/// metadata can make one cyclic.
const MAX_NESTING: usize = 64;

/// The type of `module` a type reference names: one scoped to the module
/// itself, to nothing (found through the module's own types), or to the
/// module's own assembly by name, and types nested in those. A reference into
/// any other assembly isn't one, even when that assembly is loaded.
fn module_type_of_reference(
    module: &Module,
    reference: &TypeRef,
    depth: usize,
) -> Option<Entry<TypeDef>> {
    match &reference.scope {
        Some(ResolutionScope::Module(_)) | None => {
            module.find_type((reference.namespace.as_str(), reference.name.as_str()))
        }
        Some(ResolutionScope::AssemblyRef(assembly))
            if assembly
                .get()
                .name
                .eq_ignore_ascii_case(&module.assembly_name()) =>
        {
            module.find_type((reference.namespace.as_str(), reference.name.as_str()))
        }
        Some(ResolutionScope::TypeRef(parent)) if depth < MAX_NESTING => {
            let parent = module_type_of_reference(module, &parent.get(), depth + 1)?;
            let parent = parent.get();
            parent
                .nested_types
                .iter()
                .find(|nested| nested.get().name == reference.name)
                .cloned()
        }
        Some(
            ResolutionScope::AssemblyRef(_)
            | ResolutionScope::ModuleRef(_)
            | ResolutionScope::TypeRef(_),
        ) => None,
    }
}

/// The type definition declaring the member a reference's parent names: the
/// type itself, or the generic definition an instantiation (`Box`1<int>`)
/// names. Type references resolve only with a `module` to look them up in.
fn owner_of(parent: &MemberRefParent, module: Option<&Module>) -> Option<Entry<TypeDef>> {
    let named = |ty: &TypeDefOrRef| match ty {
        TypeDefOrRef::TypeDef(def) => Some(def.clone()),
        TypeDefOrRef::TypeRef(reference) => module_type_of_reference(module?, &reference.get(), 0),
        TypeDefOrRef::TypeSpec(_) => None,
    };
    match parent {
        MemberRefParent::TypeDef(def) => Some(def.clone()),
        MemberRefParent::TypeRef(reference) => named(&TypeDefOrRef::TypeRef(reference.clone())),
        MemberRefParent::TypeSpec(spec) => named(spec.get().signature.type_def_or_ref()?),
        // A global member of another module, or a vararg call site (whose
        // method is handled by the caller).
        MemberRefParent::ModuleRef(_) | MemberRefParent::Method(_) => None,
    }
}

fn resolve_method_ref(reference: &MemberRef, module: Option<&Module>) -> Option<Entry<Method>> {
    let MemberRefSig::Method(signature) = &reference.signature else {
        return None;
    };
    if let MemberRefParent::Method(method) = &reference.parent {
        return Some(method.clone());
    }
    let owner = owner_of(&reference.parent, module)?;
    let owner = owner.get();
    let comparer = SigComparer::default();
    owner
        .methods
        .iter()
        .find(|method| {
            let method = method.get();
            method.name == reference.name && comparer.eq_method_sig(&method.signature, signature)
        })
        .cloned()
}

fn resolve_field_ref(reference: &MemberRef, module: Option<&Module>) -> Option<Entry<Field>> {
    let MemberRefSig::Field(signature) = &reference.signature else {
        return None;
    };
    let owner = owner_of(&reference.parent, module)?;
    let owner = owner.get();
    let comparer = SigComparer::default();
    owner
        .fields
        .iter()
        .find(|field| {
            let field = field.get();
            field.name == reference.name && comparer.eq_field_sig(&field.signature, signature)
        })
        .cloned()
}

/// The type definition, in a loaded dependency, declaring the member a
/// reference's parent names: the type a reference into another assembly
/// resolves to, or the generic definition an instantiation of one names.
fn external_owner_of(parent: &MemberRefParent) -> Option<Entry<TypeDef>> {
    let reference = match parent {
        MemberRefParent::TypeRef(reference) => reference.clone(),
        MemberRefParent::TypeSpec(spec) => match spec.get().signature.type_def_or_ref()? {
            TypeDefOrRef::TypeRef(reference) => reference.clone(),
            TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeSpec(_) => return None,
        },
        // A member of the module's own type, a global member of another
        // module, or a vararg call site: not a reference into a dependency.
        MemberRefParent::TypeDef(_)
        | MemberRefParent::ModuleRef(_)
        | MemberRefParent::Method(_) => return None,
    };
    let resolved = reference.get().resolve();
    resolved
}

/// Compares a reference's signature with a definition's in another assembly.
/// The declaring type is already the one the reference resolved to, so the
/// types in the signature compare by name alone: the reference may name a
/// type through an assembly that only forwards it.
const EXTERNAL_SIGNATURES: SigComparer = SigComparer {
    ignore_assembly: true,
    ignore_modifiers: false,
    compare_vararg_arguments: false,
};

fn resolve_external_method_ref(reference: &MemberRef) -> Option<Entry<Method>> {
    let MemberRefSig::Method(signature) = &reference.signature else {
        return None;
    };
    let owner = external_owner_of(&reference.parent)?;
    let owner = owner.get();
    owner
        .methods
        .iter()
        .find(|method| {
            let method = method.get();
            method.name == reference.name
                && EXTERNAL_SIGNATURES.eq_method_sig(&method.signature, signature)
        })
        .cloned()
}

fn resolve_external_field_ref(reference: &MemberRef) -> Option<Entry<Field>> {
    let MemberRefSig::Field(signature) = &reference.signature else {
        return None;
    };
    let owner = external_owner_of(&reference.parent)?;
    let owner = owner.get();
    owner
        .fields
        .iter()
        .find(|field| {
            let field = field.get();
            field.name == reference.name
                && EXTERNAL_SIGNATURES.eq_field_sig(&field.signature, signature)
        })
        .cloned()
}

impl MemberRef {
    /// The method definition this reference names, when it can be found from
    /// the reference alone: a method of a type defined in the same module
    /// (directly, or through an instantiation of it such as `Box<int>`) with
    /// the reference's name and signature, or the method a vararg call site
    /// calls. A reference through a type reference needs the module to look
    /// the type up in: see [`MemberToken::resolve_method`].
    pub fn resolve_method(&self) -> Option<Entry<Method>> {
        resolve_method_ref(self, None)
    }

    /// The field definition this reference names, when it can be found from
    /// the reference alone: a field of a type defined in the same module
    /// (directly, or through an instantiation of it) with the reference's name
    /// and type. See [`MemberToken::resolve_field`] for one that also follows
    /// type references.
    pub fn resolve_field(&self) -> Option<Entry<Field>> {
        resolve_field_ref(self, None)
    }
}

impl MemberToken {
    /// The method definition of `module` this token names: the method itself,
    /// the method a reference names by its declaring type, name and full
    /// signature, or the generic method a `MethodSpec` instantiates.
    ///
    /// A reference's declaring type may be a type of `module` (by definition
    /// or by a type reference into the module's own assembly), or an
    /// instantiation of one. Members of other assemblies don't resolve, even
    /// when those are loaded.
    ///
    /// ```
    /// use hao::dotnet::entries::{MemberRef, MemberRefParent};
    /// use hao::dotnet::signature::MemberRefSig;
    /// use hao::prelude::*;
    ///
    /// fn main() -> Result<(), hao::error::HaoError> {
    ///     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    ///     let math = module.add_static_class("Demo", "Math")?;
    ///     let add = |ty: TypeSig| Method::public_static("Add", MethodSig::new_static(ty.clone(), vec![ty]));
    ///     let add_int = math.add_method(add(TypeSig::INT32));
    ///     let add_long = math.add_method(add(TypeSig::INT64));
    ///
    ///     // A reference to `long Math.Add(long)`, as a body reaching its own type
    ///     // through a member reference would carry.
    ///     let reference = MemberToken::MemberRef(Entry::new(MemberRef {
    ///         parent: MemberRefParent::TypeDef(math.clone()),
    ///         name: "Add".into(),
    ///         signature: MemberRefSig::Method(MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64])),
    ///         custom_attributes: Vec::new(),
    ///     }));
    ///     assert_eq!(reference.resolve_method(&module), Some(add_long));
    ///     assert_eq!(MemberToken::Method(add_int.clone()).resolve_method(&module), Some(add_int));
    ///     Ok(())
    /// }
    /// ```
    pub fn resolve_method(&self, module: &Module) -> Option<Entry<Method>> {
        match self {
            Self::Method(method) => Some(method.clone()),
            Self::MemberRef(reference) => resolve_method_ref(&reference.get(), Some(module)),
            Self::MethodSpec(spec) => match &spec.get().method {
                MethodDefOrRef::Method(method) => Some(method.clone()),
                MethodDefOrRef::MemberRef(reference) => {
                    resolve_method_ref(&reference.get(), Some(module))
                }
            },
            Self::TypeDef(_) | Self::TypeRef(_) | Self::TypeSpec(_) | Self::Field(_) => None,
        }
    }

    /// The method definition this token names in another assembly, when that
    /// assembly is loaded (see
    /// [`Module::load_dependencies`](crate::Module::load_dependencies)): the
    /// method of the referenced type with the reference's name and signature,
    /// or the generic method a `MethodSpec` instantiates. Type forwarders are
    /// followed. `None` for a member of the token's own module (see
    /// [`resolve_method`](Self::resolve_method)) and when the assembly isn't
    /// loaded.
    ///
    /// The dependency's method bodies are there only if it was loaded with
    /// them (see
    /// [`PathAssemblyResolver::load_options`](crate::dotnet::module::resolver::PathAssemblyResolver::load_options)).
    pub fn resolve_external_method(&self) -> Option<Entry<Method>> {
        match self {
            Self::MemberRef(reference) => resolve_external_method_ref(&reference.get()),
            Self::MethodSpec(spec) => match &spec.get().method {
                MethodDefOrRef::MemberRef(reference) => {
                    resolve_external_method_ref(&reference.get())
                }
                MethodDefOrRef::Method(_) => None,
            },
            Self::Method(_)
            | Self::Field(_)
            | Self::TypeDef(_)
            | Self::TypeRef(_)
            | Self::TypeSpec(_) => None,
        }
    }

    /// The field definition this token names in another loaded assembly, as
    /// [`resolve_external_method`](Self::resolve_external_method) finds a
    /// method.
    pub fn resolve_external_field(&self) -> Option<Entry<Field>> {
        match self {
            Self::MemberRef(reference) => resolve_external_field_ref(&reference.get()),
            Self::Field(_)
            | Self::Method(_)
            | Self::MethodSpec(_)
            | Self::TypeDef(_)
            | Self::TypeRef(_)
            | Self::TypeSpec(_) => None,
        }
    }

    /// The field definition of `module` this token names: the field itself,
    /// or the field a reference names by its declaring type, name and type.
    /// Declaring types resolve as for [`resolve_method`](Self::resolve_method).
    pub fn resolve_field(&self, module: &Module) -> Option<Entry<Field>> {
        match self {
            Self::Field(field) => Some(field.clone()),
            Self::MemberRef(reference) => resolve_field_ref(&reference.get(), Some(module)),
            Self::TypeDef(_)
            | Self::TypeRef(_)
            | Self::TypeSpec(_)
            | Self::Method(_)
            | Self::MethodSpec(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::{AssemblyRef, MethodSpec, TypeSpec};
    use crate::dotnet::signature::{FieldSig, MethodSig, TypeSig};
    use crate::prelude::*;

    fn method_ref(parent: MemberRefParent, name: &str, sig: MethodSig) -> Entry<MemberRef> {
        Entry::new(MemberRef {
            parent,
            name: name.into(),
            signature: MemberRefSig::Method(sig),
            custom_attributes: Vec::new(),
        })
    }

    fn field_ref(parent: MemberRefParent, name: &str, ty: TypeSig) -> Entry<MemberRef> {
        Entry::new(MemberRef {
            parent,
            name: name.into(),
            signature: MemberRefSig::Field(FieldSig { ty }),
            custom_attributes: Vec::new(),
        })
    }

    #[test]
    fn overloads_resolve_by_signature_and_fields_by_type() {
        let mut module = Module::new("Res", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Res", "Holder").unwrap();
        let add_int = holder.add_method(Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        ));
        let add_long = holder.add_method(Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64]),
        ));
        let parent = || MemberRefParent::TypeDef(holder.clone());
        let by_sig = |sig| MemberToken::MemberRef(method_ref(parent(), "Add", sig));
        let long_sig = MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64]);
        let int_sig = MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
        let void_sig = MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]);
        assert_eq!(by_sig(long_sig).resolve_method(&module), Some(add_long));
        assert_eq!(
            by_sig(int_sig.clone()).resolve_method(&module),
            Some(add_int.clone())
        );
        assert_eq!(by_sig(void_sig).resolve_method(&module), None);
        // Without the module too, as the parent is a definition.
        assert_eq!(
            method_ref(parent(), "Add", int_sig).get().resolve_method(),
            Some(add_int)
        );

        let field = |ty: TypeSig| {
            Field::new(
                FieldFlags::Public | FieldFlags::Static,
                "F",
                FieldSig { ty },
            )
        };
        let int_field = holder.add_field(field(TypeSig::INT32));
        let string_field = holder.add_field(field(TypeSig::STRING));
        let by_type = |ty| MemberToken::MemberRef(field_ref(parent(), "F", ty));
        assert_eq!(
            by_type(TypeSig::STRING).resolve_field(&module),
            Some(string_field)
        );
        assert_eq!(
            by_type(TypeSig::INT32).resolve_field(&module),
            Some(int_field.clone())
        );
        assert_eq!(
            MemberToken::Field(int_field.clone()).resolve_field(&module),
            Some(int_field)
        );
        assert_eq!(by_type(TypeSig::INT64).resolve_field(&module), None);
    }

    #[test]
    fn members_of_generic_instantiations_resolve_to_the_open_definition() {
        let mut module = Module::new("Gen", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(well_known::SystemType::Object).unwrap();
        let boxed = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Gen",
            "Box`1",
            Some(object),
        ));
        // `!0 Get()` and a generic `void Put<T>(!0, !!0)`.
        let get = boxed.add_method(Method::new(
            MethodFlags::Public,
            "Get",
            MethodSig::new_instance(TypeSig::Var(0), vec![]),
        ));
        let mut put_sig =
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::Var(0), TypeSig::MVar(0)]);
        put_sig.flags |= crate::dotnet::signature::SignatureFlags::GENERIC;
        put_sig.generic_param_count = 1;
        let put = boxed.add_method(Method::new(MethodFlags::Public, "Put", put_sig.clone()));

        let instance = Entry::new(TypeSpec {
            signature: TypeSig::generic_class(
                TypeDefOrRef::TypeDef(boxed.clone()),
                vec![TypeSig::INT32],
            ),
            custom_attributes: Vec::new(),
        });
        let parent = || MemberRefParent::TypeSpec(instance.clone());
        let get_ref = method_ref(
            parent(),
            "Get",
            MethodSig::new_instance(TypeSig::Var(0), vec![]),
        );
        assert_eq!(
            MemberToken::MemberRef(get_ref).resolve_method(&module),
            Some(get)
        );
        // `!0` in the reference is the type's parameter, not `int`.
        let closed = method_ref(
            parent(),
            "Get",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        );
        assert_eq!(MemberToken::MemberRef(closed).resolve_method(&module), None);

        let spec = Entry::new(MethodSpec {
            method: MethodDefOrRef::MemberRef(method_ref(parent(), "Put", put_sig)),
            instantiation: vec![TypeSig::STRING],
            custom_attributes: Vec::new(),
        });
        assert_eq!(
            MemberToken::MethodSpec(spec).resolve_method(&module),
            Some(put)
        );
    }

    #[test]
    fn type_references_resolve_only_into_the_module() {
        let mut module = Module::new("Self", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let outer = module.add_static_class("Self", "Outer").unwrap();
        let inner = outer.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "Inner",
            None,
        ));
        let run = inner.add_method(Method::public_static(
            "Run",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        ));
        let assembly = |name: &str| {
            ResolutionScope::AssemblyRef(Entry::new(AssemblyRef {
                name: name.into(),
                ..Default::default()
            }))
        };
        let run_through = |scope: ResolutionScope| {
            let outer_ref = Entry::new(TypeRef::new(scope, "Self", "Outer"));
            let inner_ref = Entry::new(TypeRef::new(
                ResolutionScope::TypeRef(outer_ref),
                "",
                "Inner",
            ));
            let reference = method_ref(
                MemberRefParent::TypeRef(inner_ref),
                "Run",
                MethodSig::new_static(TypeSig::VOID, vec![]),
            );
            let without_module = reference.get().resolve_method();
            (
                MemberToken::MemberRef(reference).resolve_method(&module),
                without_module,
            )
        };
        // The module's own assembly, by name: resolves with the module only.
        assert_eq!(run_through(assembly("Self")), (Some(run), None));
        // Another assembly with a type of the same name doesn't.
        assert_eq!(run_through(assembly("Other")), (None, None));
    }
}
