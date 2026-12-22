//! Comparing signatures by the types they name rather than by entry identity.
//!
//! `==` on a [`TypeSig`] compares its [`TypeDefOrRef`] handles by identity, so
//! two references to `System.String` made by different modules (or two
//! duplicate `TypeRef` rows of one module) are different, and a `TypeRef` is
//! never equal to the `TypeDef` it resolves to. [`SigComparer`] compares the
//! types themselves: by namespace and name, the enclosing types of a nested
//! type, and the assembly a reference is scoped to.
//!
//! ```
//! use hao::dotnet::entries::{ResolutionScope, TypeDefOrRef, TypeRef};
//! use hao::dotnet::signature::{MethodSig, SigComparer, TypeSig};
//! use hao::prelude::{well_known::SystemType, *};
//!
//! fn main() -> Result<(), hao::error::HaoError> {
//!     let mut first = Module::new("First", ModuleKind::Dll, TargetRuntime::NetCore(9));
//!     let mut second = Module::new("Second", ModuleKind::Dll, TargetRuntime::NetCore(9));
//!     let uri_in_first = TypeSig::class(first.corlib_type(SystemType::Uri)?);
//!     let uri_in_second = TypeSig::class(second.corlib_type(SystemType::Uri)?);
//!
//!     // Different entries, so `==` says no; the comparer sees the same type.
//!     assert_ne!(uri_in_first, uri_in_second);
//!     let comparer = SigComparer::default();
//!     assert!(comparer.eq_type(&uri_in_first, &uri_in_second));
//!     assert_eq!(comparer.hash_type(&uri_in_first), comparer.hash_type(&uri_in_second));
//!
//!     let parse = |uri: TypeSig| MethodSig::new_static(uri, vec![TypeSig::STRING]);
//!     assert!(comparer.eq_method_sig(&parse(uri_in_first), &parse(uri_in_second)));
//!     Ok(())
//! }
//! ```

use std::hash::{DefaultHasher, Hash, Hasher};

use super::{FieldSig, MethodSig, PrimitiveType, SignatureFlags, TypeSig};
use crate::dotnet::entries::{
    well_known::WellKnownModule, Entry, ResolutionScope, TypeDef, TypeDefOrRef, TypeRef,
};

/// How deep a signature (through type specs) or a chain of enclosing types is
/// followed before two types are taken to differ. Malformed metadata can make
/// either cyclic.
const MAX_DEPTH: usize = 64;

/// Compares signatures by the types they name, across modules.
///
/// Two named types are the same when they have the same namespace and name,
/// their enclosing types (for nested types) are the same, and their scopes
/// agree: two references into different assemblies name different types,
/// except that every assembly of the base class library counts as one scope,
/// since its types are forwarded between `System.Runtime`, `mscorlib`,
/// `System.Private.CoreLib` and the other facades. A [`TypeDef`] does not
/// know which assembly it belongs to, so its scope agrees with any reference's.
/// When both types resolve to definitions (a `TypeRef` into a loaded
/// assembly), they are the same exactly when the definitions are.
///
/// A class or value type naming a `System` primitive (`System.Int32`) is the
/// primitive itself (`int`), as signatures normally encode it.
///
/// The default compares everything else as written: custom modifiers count,
/// and of a call site's signature only the method's own parameters do, not
/// the extra arguments after the vararg sentinel. The fields change that.
///
/// [`hash_type`](Self::hash_type) and [`hash_method_sig`](Self::hash_method_sig)
/// agree with the comparison: equal signatures hash the same, so a
/// `HashMap<u64, _>` keyed by them can bucket signatures before comparing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct SigComparer {
    /// Don't compare the scopes of named types: a type of one name is the
    /// same type whichever assembly it is referenced from.
    pub ignore_assembly: bool,
    /// Look through custom modifiers (`modreq`/`modopt`), so
    /// `modreq(IsVolatile) int` is the same as `int`.
    pub ignore_modifiers: bool,
    /// Also compare the arguments a vararg call site passes after the sentinel
    /// ([`MethodSig::varargs`]), which aren't part of the called method's
    /// signature.
    pub compare_vararg_arguments: bool,
}

/// The scope a named type is compared by.
#[derive(Debug, PartialEq, Eq)]
enum Scope {
    /// Not known from the type alone: a definition, or a reference scoped to
    /// its own module, another module, or nothing. Agrees with any scope.
    Unknown,
    /// An assembly of the base class library.
    BaseClassLibrary,
    /// Another assembly, by name.
    Assembly(String),
}

impl Scope {
    fn agrees_with(&self, other: &Scope) -> bool {
        match (self, other) {
            (Scope::Unknown, _) | (_, Scope::Unknown) => true,
            (Scope::BaseClassLibrary, Scope::BaseClassLibrary) => true,
            (Scope::Assembly(a), Scope::Assembly(b)) => a.eq_ignore_ascii_case(b),
            (Scope::BaseClassLibrary, Scope::Assembly(_))
            | (Scope::Assembly(_), Scope::BaseClassLibrary) => false,
        }
    }
}

/// The assembly a type reference's outermost enclosing reference is scoped to.
fn reference_scope(reference: &TypeRef, depth: usize) -> Scope {
    match &reference.scope {
        Some(ResolutionScope::TypeRef(parent)) if depth < MAX_DEPTH => {
            reference_scope(&parent.get(), depth + 1)
        }
        Some(ResolutionScope::AssemblyRef(assembly)) => {
            let assembly = assembly.get();
            if assembly.is_corlib() || WellKnownModule::from_assembly_name(&assembly.name).is_some()
            {
                Scope::BaseClassLibrary
            } else {
                Scope::Assembly(assembly.name.clone())
            }
        }
        Some(
            ResolutionScope::TypeRef(_)
            | ResolutionScope::Module(_)
            | ResolutionScope::ModuleRef(_),
        )
        | None => Scope::Unknown,
    }
}

/// A named type, as compared: its namespace and name, and its enclosing type.
enum Named {
    Def(Entry<TypeDef>),
    Ref(Entry<TypeRef>),
}

impl Named {
    fn of(ty: &TypeDefOrRef) -> Option<Named> {
        match ty {
            TypeDefOrRef::TypeDef(def) => Some(Named::Def(def.clone())),
            TypeDefOrRef::TypeRef(reference) => Some(Named::Ref(reference.clone())),
            TypeDefOrRef::TypeSpec(_) => None,
        }
    }

    /// `(namespace, name)` and the enclosing type, if nested.
    fn parts(&self) -> (String, String, Option<Named>) {
        match self {
            Named::Def(def) => {
                let def = def.get();
                let enclosing = def.declaring_type.upgrade().map(Named::Def);
                (def.namespace.clone(), def.name.clone(), enclosing)
            }
            Named::Ref(reference) => {
                let reference = reference.get();
                let enclosing = match &reference.scope {
                    Some(ResolutionScope::TypeRef(parent)) => Some(Named::Ref(parent.clone())),
                    Some(
                        ResolutionScope::Module(_)
                        | ResolutionScope::ModuleRef(_)
                        | ResolutionScope::AssemblyRef(_),
                    )
                    | None => None,
                };
                (
                    reference.namespace.clone(),
                    reference.name.clone(),
                    enclosing,
                )
            }
        }
    }

    fn scope(&self) -> Scope {
        match self {
            Named::Def(_) => Scope::Unknown,
            Named::Ref(reference) => reference_scope(&reference.get(), 0),
        }
    }
}

/// Whether the names (namespace, name and enclosing chain) of two types match.
fn same_names(a: &Named, b: &Named, depth: usize) -> bool {
    if depth >= MAX_DEPTH {
        return false;
    }
    let (namespace_a, name_a, enclosing_a) = a.parts();
    let (namespace_b, name_b, enclosing_b) = b.parts();
    if namespace_a != namespace_b || name_a != name_b {
        return false;
    }
    match (enclosing_a, enclosing_b) {
        (None, None) => true,
        (Some(a), Some(b)) => same_names(&a, &b, depth + 1),
        (Some(_), None) | (None, Some(_)) => false,
    }
}

fn hash_names(named: &Named, state: &mut DefaultHasher, depth: usize) {
    if depth >= MAX_DEPTH {
        return;
    }
    let (namespace, name, enclosing) = named.parts();
    namespace.hash(state);
    name.hash(state);
    if let Some(enclosing) = enclosing {
        hash_names(&enclosing, state, depth + 1);
    }
}

/// The primitive a `System` type name stands for: `Int32` is `int`, `Void` is
/// `void`.
fn primitive_named(namespace: &str, name: &str) -> Option<PrimitiveType> {
    if namespace != "System" {
        return None;
    }
    if name == "Void" {
        return Some(PrimitiveType::Void);
    }
    PrimitiveType::from_clr_name(name).filter(|primitive| primitive.clr_name() == Some(name))
}

/// The primitive a class or value type signature names, when it names one of
/// the base class library (or of a library whose scope isn't known).
fn as_primitive(ty: &TypeDefOrRef) -> Option<PrimitiveType> {
    let named = Named::of(ty)?;
    let (namespace, name, enclosing) = named.parts();
    if enclosing.is_some() || matches!(named.scope(), Scope::Assembly(_)) {
        return None;
    }
    primitive_named(&namespace, &name)
}

/// A type signature with a class or value type naming a primitive replaced
/// by the primitive, borrowing when nothing changes.
enum Normalized<'a> {
    Primitive(PrimitiveType),
    Sig(&'a TypeSig),
}

fn normalize(ty: &TypeSig) -> Normalized<'_> {
    match ty {
        TypeSig::Primitive(primitive) => Normalized::Primitive(*primitive),
        TypeSig::Class(named) | TypeSig::ValueType(named) => match as_primitive(named) {
            Some(primitive) => Normalized::Primitive(primitive),
            None => Normalized::Sig(ty),
        },
        other => Normalized::Sig(other),
    }
}

impl SigComparer {
    /// A comparer with the default options (see [`SigComparer`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// This comparer, also ignoring the scopes of named types.
    pub fn ignoring_assembly(self) -> Self {
        Self {
            ignore_assembly: true,
            ..self
        }
    }

    /// This comparer, also looking through custom modifiers.
    pub fn ignoring_modifiers(self) -> Self {
        Self {
            ignore_modifiers: true,
            ..self
        }
    }

    /// Whether two type signatures name the same type.
    pub fn eq_type(&self, a: &TypeSig, b: &TypeSig) -> bool {
        self.eq_type_at(a, b, 0)
    }

    /// Whether two method signatures are the same: calling convention,
    /// instance or static (and explicit `this`), generic arity, and return and
    /// parameter types.
    pub fn eq_method_sig(&self, a: &MethodSig, b: &MethodSig) -> bool {
        self.eq_method_sig_at(a, b, 0)
    }

    /// Whether two field signatures have the same type.
    pub fn eq_field_sig(&self, a: &FieldSig, b: &FieldSig) -> bool {
        self.eq_type(&a.ty, &b.ty)
    }

    /// Whether two type tokens name the same type. A type spec compares by its
    /// signature, so it equals a plain token only when it wraps that type.
    pub fn eq_type_def_or_ref(&self, a: &TypeDefOrRef, b: &TypeDefOrRef) -> bool {
        self.eq_type_def_or_ref_at(a, b, 0)
    }

    /// A hash of `ty` consistent with [`eq_type`](Self::eq_type).
    pub fn hash_type(&self, ty: &TypeSig) -> u64 {
        let mut state = DefaultHasher::new();
        self.hash_type_into(ty, &mut state, 0);
        state.finish()
    }

    /// A hash of `sig` consistent with [`eq_method_sig`](Self::eq_method_sig).
    pub fn hash_method_sig(&self, sig: &MethodSig) -> u64 {
        let mut state = DefaultHasher::new();
        self.hash_method_sig_into(sig, &mut state, 0);
        state.finish()
    }

    /// A hash of `ty` consistent with
    /// [`eq_type_def_or_ref`](Self::eq_type_def_or_ref).
    pub fn hash_type_def_or_ref(&self, ty: &TypeDefOrRef) -> u64 {
        let mut state = DefaultHasher::new();
        self.hash_type_def_or_ref_into(ty, &mut state, 0);
        state.finish()
    }

    fn strip<'a>(&self, ty: &'a TypeSig) -> &'a TypeSig {
        match ty {
            TypeSig::Modified { ty, .. } if self.ignore_modifiers => self.strip(ty),
            other => other,
        }
    }

    fn eq_type_at(&self, a: &TypeSig, b: &TypeSig, depth: usize) -> bool {
        use TypeSig as T;
        if depth >= MAX_DEPTH {
            return false;
        }
        let next = depth + 1;
        let (a, b) = (self.strip(a), self.strip(b));
        let (a, b) = match (normalize(a), normalize(b)) {
            (Normalized::Primitive(x), Normalized::Primitive(y)) => return x == y,
            (Normalized::Primitive(_), Normalized::Sig(_))
            | (Normalized::Sig(_), Normalized::Primitive(_)) => return false,
            (Normalized::Sig(a), Normalized::Sig(b)) => (a, b),
        };
        match (a, b) {
            (T::ValueType(x), T::ValueType(y)) | (T::Class(x), T::Class(y)) => {
                self.eq_type_def_or_ref_at(x, y, next)
            }
            (T::Ptr(x), T::Ptr(y))
            | (T::ByRef(x), T::ByRef(y))
            | (T::Pinned(x), T::Pinned(y))
            | (T::SzArray(x), T::SzArray(y)) => self.eq_type_at(x, y, next),
            (
                T::Array {
                    element: x,
                    shape: shape_x,
                },
                T::Array {
                    element: y,
                    shape: shape_y,
                },
            ) => shape_x == shape_y && self.eq_type_at(x, y, next),
            (
                T::GenericInst {
                    generic: generic_x,
                    args: args_x,
                },
                T::GenericInst {
                    generic: generic_y,
                    args: args_y,
                },
            ) => {
                args_x.len() == args_y.len()
                    && self.eq_type_at(generic_x, generic_y, next)
                    && args_x
                        .iter()
                        .zip(args_y)
                        .all(|(x, y)| self.eq_type_at(x, y, next))
            }
            (T::Var(x), T::Var(y)) | (T::MVar(x), T::MVar(y)) => x == y,
            (T::FnPtr(x), T::FnPtr(y)) => self.eq_method_sig_at(x, y, next),
            (
                T::Modified {
                    required: required_x,
                    modifier: modifier_x,
                    ty: ty_x,
                },
                T::Modified {
                    required: required_y,
                    modifier: modifier_y,
                    ty: ty_y,
                },
            ) => {
                required_x == required_y
                    && self.eq_type_def_or_ref_at(modifier_x, modifier_y, next)
                    && self.eq_type_at(ty_x, ty_y, next)
            }
            // Primitives were compared above; any other pairing is two
            // differently shaped signatures.
            (
                T::Primitive(_)
                | T::ValueType(_)
                | T::Class(_)
                | T::Ptr(_)
                | T::ByRef(_)
                | T::Pinned(_)
                | T::SzArray(_)
                | T::Array { .. }
                | T::GenericInst { .. }
                | T::Var(_)
                | T::MVar(_)
                | T::FnPtr(_)
                | T::Modified { .. },
                _,
            ) => false,
        }
    }

    fn eq_method_sig_at(&self, a: &MethodSig, b: &MethodSig, depth: usize) -> bool {
        let shape =
            SignatureFlags::HAS_THIS | SignatureFlags::EXPLICIT_THIS | SignatureFlags::GENERIC;
        let types_match = |x: &[TypeSig], y: &[TypeSig]| {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|(x, y)| self.eq_type_at(x, y, depth + 1))
        };
        a.calling_convention == b.calling_convention
            && (a.flags & shape) == (b.flags & shape)
            && a.generic_param_count == b.generic_param_count
            && self.eq_type_at(&a.ret, &b.ret, depth + 1)
            && types_match(&a.params, &b.params)
            && (!self.compare_vararg_arguments || types_match(&a.varargs, &b.varargs))
    }

    fn eq_type_def_or_ref_at(&self, a: &TypeDefOrRef, b: &TypeDefOrRef, depth: usize) -> bool {
        if depth >= MAX_DEPTH {
            return false;
        }
        match (a, b) {
            (TypeDefOrRef::TypeSpec(x), TypeDefOrRef::TypeSpec(y)) => {
                x.ptr_eq(y) || self.eq_type_at(&x.get().signature, &y.get().signature, depth + 1)
            }
            (TypeDefOrRef::TypeSpec(spec), named) | (named, TypeDefOrRef::TypeSpec(spec)) => {
                match spec.get().signature.unmodified() {
                    TypeSig::Class(inner) | TypeSig::ValueType(inner) => {
                        self.eq_type_def_or_ref_at(inner, named, depth + 1)
                    }
                    _ => false,
                }
            }
            (
                TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeRef(_),
                TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeRef(_),
            ) => {
                if a == b {
                    return true;
                }
                let (Some(named_a), Some(named_b)) = (Named::of(a), Named::of(b)) else {
                    return false;
                };
                if !same_names(&named_a, &named_b, 0) {
                    return false;
                }
                if self.ignore_assembly {
                    return true;
                }
                // Definitions say for certain; otherwise the scopes must agree.
                match (a.resolve(), b.resolve()) {
                    (Some(x), Some(y)) => x == y,
                    _ => named_a.scope().agrees_with(&named_b.scope()),
                }
            }
        }
    }

    fn hash_type_into(&self, ty: &TypeSig, state: &mut DefaultHasher, depth: usize) {
        use TypeSig as T;
        if depth >= MAX_DEPTH {
            return;
        }
        let next = depth + 1;
        let ty = self.strip(ty);
        let ty = match normalize(ty) {
            Normalized::Primitive(primitive) => {
                ("primitive", primitive).hash(state);
                return;
            }
            Normalized::Sig(ty) => ty,
        };
        std::mem::discriminant(ty).hash(state);
        match ty {
            T::ValueType(named) | T::Class(named) => {
                self.hash_type_def_or_ref_into(named, state, next)
            }
            T::Ptr(inner) | T::ByRef(inner) | T::Pinned(inner) | T::SzArray(inner) => {
                self.hash_type_into(inner, state, next)
            }
            T::Array { element, shape } => {
                shape.hash(state);
                self.hash_type_into(element, state, next);
            }
            T::GenericInst { generic, args } => {
                self.hash_type_into(generic, state, next);
                args.len().hash(state);
                for arg in args {
                    self.hash_type_into(arg, state, next);
                }
            }
            T::Var(index) | T::MVar(index) => index.hash(state),
            T::FnPtr(sig) => self.hash_method_sig_into(sig, state, next),
            T::Modified {
                required,
                modifier,
                ty,
            } => {
                required.hash(state);
                self.hash_type_def_or_ref_into(modifier, state, next);
                self.hash_type_into(ty, state, next);
            }
            // `normalize` turned every primitive into `Normalized::Primitive`.
            T::Primitive(primitive) => primitive.hash(state),
        }
    }

    fn hash_method_sig_into(&self, sig: &MethodSig, state: &mut DefaultHasher, depth: usize) {
        let shape =
            SignatureFlags::HAS_THIS | SignatureFlags::EXPLICIT_THIS | SignatureFlags::GENERIC;
        sig.calling_convention.hash(state);
        (sig.flags & shape).hash(state);
        sig.generic_param_count.hash(state);
        self.hash_type_into(&sig.ret, state, depth + 1);
        sig.params.len().hash(state);
        for param in &sig.params {
            self.hash_type_into(param, state, depth + 1);
        }
        if self.compare_vararg_arguments {
            sig.varargs.len().hash(state);
            for argument in &sig.varargs {
                self.hash_type_into(argument, state, depth + 1);
            }
        }
    }

    fn hash_type_def_or_ref_into(
        &self,
        ty: &TypeDefOrRef,
        state: &mut DefaultHasher,
        depth: usize,
    ) {
        if depth >= MAX_DEPTH {
            return;
        }
        match ty {
            TypeDefOrRef::TypeSpec(spec) => {
                let spec = spec.get();
                let signature = &spec.signature;
                match signature.unmodified() {
                    // Equal to the plain token it wraps, so hashed as it.
                    TypeSig::Class(inner) | TypeSig::ValueType(inner) => {
                        self.hash_type_def_or_ref_into(inner, state, depth + 1)
                    }
                    _ => self.hash_type_into(signature, state, depth + 1),
                }
            }
            TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeRef(_) => {
                if let Some(named) = Named::of(ty) {
                    hash_names(&named, state, 0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::AssemblyRef;
    use crate::dotnet::signature::CallingConvention;
    use crate::prelude::TypeAttributes;

    fn assembly(name: &str) -> ResolutionScope {
        ResolutionScope::AssemblyRef(Entry::new(AssemblyRef {
            name: name.into(),
            ..Default::default()
        }))
    }

    fn reference(scope: ResolutionScope, namespace: &str, name: &str) -> TypeDefOrRef {
        TypeDefOrRef::TypeRef(Entry::new(TypeRef::new(scope, namespace, name)))
    }

    fn nested_reference(parent: &TypeDefOrRef, name: &str) -> TypeDefOrRef {
        let TypeDefOrRef::TypeRef(parent) = parent else {
            panic!("a reference");
        };
        reference(ResolutionScope::TypeRef(parent.clone()), "", name)
    }

    fn assert_same(comparer: SigComparer, a: &TypeSig, b: &TypeSig) {
        assert!(comparer.eq_type(a, b), "{a:?} != {b:?}");
        assert!(comparer.eq_type(b, a), "{b:?} != {a:?}");
        assert_eq!(comparer.hash_type(a), comparer.hash_type(b));
    }

    fn assert_different(comparer: SigComparer, a: &TypeSig, b: &TypeSig) {
        assert!(!comparer.eq_type(a, b), "{a:?} == {b:?}");
        assert!(!comparer.eq_type(b, a), "{b:?} == {a:?}");
    }

    #[test]
    fn duplicate_references_and_definitions_name_one_type() {
        let comparer = SigComparer::default();
        let first = reference(assembly("Game"), "Game", "Player");
        let second = reference(assembly("Game"), "Game", "Player");
        assert_ne!(first, second);
        assert_same(
            comparer,
            &TypeSig::Class(first.clone()),
            &TypeSig::Class(second),
        );

        // A definition doesn't know its assembly, so it agrees with any scope.
        let definition = TypeDefOrRef::TypeDef(Entry::new(TypeDef::new(
            TypeAttributes::Public,
            "Game",
            "Player",
            None,
        )));
        assert_same(
            comparer,
            &TypeSig::Class(first.clone()),
            &TypeSig::Class(definition),
        );

        // Class and value type encodings of one name stay different.
        assert_different(
            comparer,
            &TypeSig::Class(first.clone()),
            &TypeSig::ValueType(first),
        );
    }

    #[test]
    fn scopes_separate_assemblies_but_not_the_base_class_library() {
        let comparer = SigComparer::default();
        let game = TypeSig::Class(reference(assembly("Game"), "Shared", "Item"));
        let mod_api = TypeSig::Class(reference(assembly("ModApi"), "Shared", "Item"));
        assert_different(comparer, &game, &mod_api);
        assert_same(comparer.ignoring_assembly(), &game, &mod_api);

        // Forwarded between facades: one scope.
        let in_runtime = TypeSig::Class(reference(assembly("System.Runtime"), "System", "Uri"));
        let in_mscorlib = TypeSig::Class(reference(assembly("mscorlib"), "System", "Uri"));
        assert_same(comparer, &in_runtime, &in_mscorlib);
        let in_game = TypeSig::Class(reference(assembly("Game"), "System", "Uri"));
        assert_different(comparer, &in_runtime, &in_game);
    }

    #[test]
    fn nested_types_compare_by_their_enclosing_chain() {
        let comparer = SigComparer::default();
        let outer = reference(assembly("Game"), "Game", "Outer");
        let other_outer = reference(assembly("Game"), "Game", "Other");
        let inner = TypeSig::Class(nested_reference(&outer, "Inner"));
        let other_inner = TypeSig::Class(nested_reference(&other_outer, "Inner"));
        assert_different(comparer, &inner, &other_inner);

        let outer_def = Entry::new(TypeDef::new(TypeAttributes::Public, "Game", "Outer", None));
        let inner_def = outer_def.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic,
            "",
            "Inner",
            None,
        ));
        assert_same(
            comparer,
            &inner,
            &TypeSig::Class(TypeDefOrRef::TypeDef(inner_def)),
        );
        // A top-level type of the nested type's name isn't it.
        let top_level = TypeSig::Class(reference(assembly("Game"), "", "Inner"));
        assert_different(comparer, &inner, &top_level);
    }

    #[test]
    fn named_primitives_are_the_primitive() {
        let comparer = SigComparer::default();
        let int32 = TypeSig::ValueType(reference(assembly("System.Runtime"), "System", "Int32"));
        assert_same(comparer, &int32, &TypeSig::INT32);
        let void = TypeSig::Class(reference(assembly("mscorlib"), "System", "Void"));
        assert_same(comparer, &void, &TypeSig::VOID);
        // Not when another library defines a type of that name.
        let impostor = TypeSig::ValueType(reference(assembly("Game"), "System", "Int32"));
        assert_different(comparer, &impostor, &TypeSig::INT32);
    }

    #[test]
    fn generics_arrays_and_modifiers() {
        let comparer = SigComparer::default();
        let list = |assembly_name: &str, arg: TypeSig| {
            TypeSig::generic_class(
                reference(
                    assembly(assembly_name),
                    "System.Collections.Generic",
                    "List`1",
                ),
                vec![arg],
            )
        };
        assert_same(
            comparer,
            &list("System.Collections", TypeSig::Var(0)),
            &list("System.Runtime", TypeSig::Var(0)),
        );
        assert_different(
            comparer,
            &list("System.Collections", TypeSig::Var(0)),
            &list("System.Collections", TypeSig::MVar(0)),
        );
        assert_different(
            comparer,
            &list("System.Collections", TypeSig::INT32),
            &list("System.Collections", TypeSig::INT64),
        );
        assert_same(
            comparer,
            &TypeSig::sz_array(TypeSig::sz_array(TypeSig::STRING)),
            &TypeSig::sz_array(TypeSig::sz_array(TypeSig::STRING)),
        );

        let volatile = |assembly_name: &str| TypeSig::Modified {
            required: true,
            modifier: reference(
                assembly(assembly_name),
                "System.Runtime.CompilerServices",
                "IsVolatile",
            ),
            ty: Box::new(TypeSig::INT32),
        };
        assert_same(comparer, &volatile("System.Runtime"), &volatile("mscorlib"));
        assert_different(comparer, &volatile("System.Runtime"), &TypeSig::INT32);
        assert_same(
            comparer.ignoring_modifiers(),
            &volatile("System.Runtime"),
            &TypeSig::INT32,
        );
    }

    #[test]
    fn method_signatures_compare_shape_and_types() {
        let comparer = SigComparer::default();
        let uri = |name: &str| TypeSig::Class(reference(assembly(name), "System", "Uri"));
        let instance = MethodSig::new_instance(uri("System.Runtime"), vec![TypeSig::STRING]);
        let same = MethodSig::new_instance(uri("netstandard"), vec![TypeSig::STRING]);
        assert!(comparer.eq_method_sig(&instance, &same));
        assert_eq!(
            comparer.hash_method_sig(&instance),
            comparer.hash_method_sig(&same)
        );

        let static_ = MethodSig::new_static(uri("System.Runtime"), vec![TypeSig::STRING]);
        assert!(!comparer.eq_method_sig(&instance, &static_));

        let mut explicit_this = instance.clone();
        explicit_this.flags |= SignatureFlags::EXPLICIT_THIS;
        assert!(!comparer.eq_method_sig(&instance, &explicit_this));

        let mut generic = static_.clone();
        generic.flags |= SignatureFlags::GENERIC;
        generic.generic_param_count = 1;
        assert!(!comparer.eq_method_sig(&static_, &generic));

        // A vararg call site's extra arguments aren't the method's.
        let mut declared = MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]);
        declared.calling_convention = CallingConvention::VarArg;
        let mut call_site = declared.clone();
        call_site.varargs = vec![TypeSig::INT32];
        assert!(comparer.eq_method_sig(&declared, &call_site));
        let strict = SigComparer {
            compare_vararg_arguments: true,
            ..SigComparer::default()
        };
        assert!(!strict.eq_method_sig(&declared, &call_site));
    }

    #[test]
    fn a_self_referencing_type_spec_terminates() {
        use crate::dotnet::entries::TypeSpec;
        let spec = Entry::new(TypeSpec::default());
        let looped = TypeSig::Class(TypeDefOrRef::TypeSpec(spec.clone()));
        spec.get_mut().signature = TypeSig::sz_array(looped.clone());
        // `other` is `other[]`, a second entry of the same shape: never
        // ptr-equal to `spec` at any depth, so only the depth limit ends the
        // comparison.
        let other = Entry::new(TypeSpec::default());
        let other_looped = TypeSig::Class(TypeDefOrRef::TypeSpec(other.clone()));
        other.get_mut().signature = TypeSig::sz_array(other_looped.clone());
        let comparer = SigComparer::default();
        assert!(!comparer.eq_type(&looped, &other_looped));
        let _ = comparer.hash_type(&looped);
    }
}
