//! `System.Type` values, as `typeof`, `GetType()` and `Type.GetTypeFromHandle`
//! give them. The runtime keeps one object per type, so two [`RuntimeType`]s
//! of the same type are the same reference: equality is type identity.
//!
//! Names follow .NET 9's reflection: `Name` is the simple name (`Inner`,
//! ``Box`1``, `Int32[]`), `ToString()` the namespace-qualified one with `+`
//! between nested types and the arguments of a generic instance in brackets
//! (``Game.Box`1[System.Int32]``), and `FullName` the same without arguments,
//! because .NET writes a constructed generic's arguments with their assembly
//! versions, which the VM never guesses.

use std::fmt::Write as _;
use std::rc::Rc;

use hao::dotnet::entries::{
    Entry, MemberRef, MemberRefParent, Method, ResolutionScope, TypeDef, TypeDefOrRef, TypeRef,
    TypeSpec,
};
use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::MemberRefSig;
use hao::dotnet::signature::{PrimitiveType, TypeSig};
use hao::prelude::well_known::{SystemType, TypeName, WellKnown};
use hao::prelude::TypeAttributes;

/// How deep a chain of nested types or type arguments is followed.
const MAX_DEPTH: usize = 32;

/// A type's [`RuntimeType::base_type`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseType {
    /// It has none: `object`, or an interface.
    None,
    /// This one.
    Type(RuntimeType),
    /// It isn't known: another assembly's type.
    Unknown,
}

/// A `System.Type`: the type a signature names, closed (no generic
/// parameters left) or a generic type's definition (``Box`1`` itself).
#[derive(Debug, Clone)]
pub struct RuntimeType(Rc<Inner>);

#[derive(Debug)]
struct Inner {
    sig: TypeSig,
    /// Whether the signature's class or value-type tag is reliable. A bare
    /// reference to a type of another assembly (`ldtoken`) doesn't say which
    /// it is unless the catalog knows the type.
    kind_known: bool,
}

impl RuntimeType {
    /// The type `sig` names; `None` while it mentions a generic parameter.
    pub fn of(sig: TypeSig) -> Option<RuntimeType> {
        let sig = strip(sig);
        (!sig.is_open() && nameable(&sig, 0)).then(|| Self::new(sig, true))
    }

    /// The type a type token names, as `ldtoken` pushes it: an in-module
    /// type by its definition, a reference to another assembly's type, or a
    /// constructed type spec.
    pub fn of_token(ty: &TypeDefOrRef) -> Option<RuntimeType> {
        match ty {
            TypeDefOrRef::TypeDef(def) => Some(Self::new(definition_sig(def), true)),
            TypeDefOrRef::TypeRef(reference) => {
                let known = reference.get().well_known();
                let sig = match known {
                    Some(known) if known.is_value_type() => TypeSig::ValueType(ty.clone()),
                    _ => TypeSig::Class(ty.clone()),
                };
                Some(Self::new(sig, known.is_some()))
            }
            TypeDefOrRef::TypeSpec(spec) => Self::of(spec.get().signature.clone()),
        }
    }

    /// The catalog type `ty`, which has no token in the running module.
    pub fn of_well_known(ty: WellKnown) -> RuntimeType {
        let (namespace, name) = ty.metadata_full_name();
        let reference = TypeDefOrRef::TypeRef(Entry::new(TypeRef {
            scope: None,
            name: name.into(),
            namespace: namespace.into(),
            custom_attributes: Vec::new(),
        }));
        let sig = if ty.is_value_type() {
            TypeSig::ValueType(reference)
        } else {
            TypeSig::Class(reference)
        };
        Self::new(sig, true)
    }

    /// The `System` type `ty`.
    pub fn of_system(ty: SystemType) -> RuntimeType {
        Self::of_well_known(WellKnown::System(ty))
    }

    fn new(sig: TypeSig, kind_known: bool) -> RuntimeType {
        RuntimeType(Rc::new(Inner { sig, kind_known }))
    }

    /// The signature of the type.
    pub fn sig(&self) -> &TypeSig {
        &self.0.sig
    }

    /// A token for the type, as `castclass`/`isinst` take one.
    pub(crate) fn token(&self) -> TypeDefOrRef {
        crate::interp::type_token(self.sig().clone())
    }

    /// The in-module definition of the type, or of the generic type it is an
    /// instance of.
    pub fn definition(&self) -> Option<Entry<TypeDef>> {
        match self.sig() {
            TypeSig::GenericInst { generic, .. } => {
                RuntimeType::of((**generic).clone())?.definition()
            }
            TypeSig::Class(ty) | TypeSig::ValueType(ty) => ty.resolve_definition(),
            _ => None,
        }
    }

    /// The arguments of a generic instance; empty for any other type.
    pub fn type_args(&self) -> &[TypeSig] {
        match self.sig() {
            TypeSig::GenericInst { args, .. } => args,
            _ => &[],
        }
    }

    /// `Name`: the simple name, with the element type's for an array.
    pub fn name(&self) -> Option<String> {
        name(self.sig(), 0)
    }

    /// `Namespace`: of the outermost declaring type, for a nested type.
    pub fn namespace(&self) -> Option<String> {
        namespace(self.sig(), 0)
    }

    /// `FullName`, or `None` where .NET writes assembly names into it (a
    /// constructed generic type, or an array of one).
    pub fn full_name(&self) -> Option<String> {
        full_name(self.sig(), 0)
    }

    /// `ToString()`: ``Game.Box`1[System.Int32]``, ``Game.Box`1[T]`` for a
    /// definition (`None` when its parameters' names aren't in this module).
    pub fn to_text(&self) -> Option<String> {
        let mut text = String::new();
        write_text(self.sig(), &mut text, 0)?;
        Some(text)
    }

    /// Whether this is a generic type's definition (``Box`1``, not
    /// ``Box`1[int]``).
    pub fn is_generic_definition(&self) -> bool {
        match self.sig() {
            TypeSig::Class(ty) | TypeSig::ValueType(ty) => generic_arity(ty) > 0,
            _ => false,
        }
    }

    /// `IsGenericType`.
    pub fn is_generic(&self) -> bool {
        matches!(self.sig(), TypeSig::GenericInst { .. }) || self.is_generic_definition()
    }

    /// How many generic parameters a definition takes.
    pub fn generic_arity(&self) -> usize {
        match self.sig() {
            TypeSig::Class(ty) | TypeSig::ValueType(ty) => generic_arity(ty),
            _ => 0,
        }
    }

    /// `IsArray`.
    pub fn is_array(&self) -> bool {
        matches!(self.sig(), TypeSig::SzArray(_) | TypeSig::Array { .. })
    }

    /// The element type of an array, pointer or by-ref type.
    pub fn element(&self) -> Option<RuntimeType> {
        match self.sig() {
            TypeSig::SzArray(element) | TypeSig::Ptr(element) | TypeSig::ByRef(element) => {
                RuntimeType::of((**element).clone())
            }
            TypeSig::Array { element, .. } => RuntimeType::of((**element).clone()),
            _ => None,
        }
    }

    /// `IsValueType`; `None` for another assembly's type the catalog doesn't
    /// know, named only by a bare reference.
    pub fn is_value_type(&self) -> Option<bool> {
        match self.sig() {
            TypeSig::Primitive(p) => {
                Some(!matches!(p, PrimitiveType::String | PrimitiveType::Object))
            }
            TypeSig::GenericInst { generic, .. } => {
                RuntimeType::of((**generic).clone())?.is_value_type()
            }
            TypeSig::ValueType(_) => Some(true),
            TypeSig::Class(TypeDefOrRef::TypeDef(def)) => Some(defines_value_type(&def.get())),
            TypeSig::Class(_) if self.0.kind_known => Some(false),
            TypeSig::Class(_) => None,
            _ => Some(false),
        }
    }

    /// `IsEnum`.
    pub fn is_enum(&self) -> Option<bool> {
        match self.with_definition(|def| extends(def, SystemType::Enum)) {
            Some(is_enum) => Some(is_enum),
            None if self.is_value_type() == Some(false) || self.is_primitive() => Some(false),
            None => None,
        }
    }

    /// `IsInterface`.
    pub fn is_interface(&self) -> Option<bool> {
        match self.with_definition(|def| def.flags.contains(TypeAttributes::Interface)) {
            Some(is_interface) => Some(is_interface),
            None if self.is_array()
                || self.is_primitive()
                || self.is_value_type() == Some(true) =>
            {
                Some(false)
            }
            None => None,
        }
    }

    /// `IsClass`: neither a value type nor an interface.
    pub fn is_class(&self) -> Option<bool> {
        Some(!self.is_value_type()? && !self.is_interface()?)
    }

    /// `IsAbstract` (interfaces are).
    pub fn is_abstract(&self) -> Option<bool> {
        match self.with_definition(|def| def.flags.contains(TypeAttributes::Abstract)) {
            Some(is_abstract) => Some(is_abstract),
            None if self.is_array() || self.is_primitive() => Some(false),
            None => None,
        }
    }

    /// `IsSealed` (arrays and value types are).
    pub fn is_sealed(&self) -> Option<bool> {
        match self.with_definition(|def| def.flags.contains(TypeAttributes::Sealed)) {
            Some(is_sealed) => Some(is_sealed),
            None if self.is_array() => Some(true),
            None if matches!(self.sig(), TypeSig::Primitive(PrimitiveType::Object)) => Some(false),
            None if self.is_primitive() => Some(true),
            None => None,
        }
    }

    /// `BaseType`: [`BaseType::None`] for `object` and interfaces,
    /// [`BaseType::Unknown`] for another assembly's type, whose metadata
    /// isn't loaded.
    pub fn base_type(&self) -> BaseType {
        if self.is_array() {
            return BaseType::Type(RuntimeType::of_system(SystemType::Array));
        }
        match self.sig() {
            TypeSig::Primitive(PrimitiveType::Object) => return BaseType::None,
            TypeSig::Primitive(PrimitiveType::String) => {
                return BaseType::Type(RuntimeType::of_system(SystemType::Object));
            }
            TypeSig::Primitive(_) => {
                return BaseType::Type(RuntimeType::of_system(SystemType::ValueType));
            }
            _ => {}
        }
        let Some(def) = self.definition() else {
            return match self.sig() {
                TypeSig::Class(ty) if ty.is_system_type(SystemType::Object) => BaseType::None,
                _ => BaseType::Unknown,
            };
        };
        let def = def.get();
        let Some(base) = &def.extends else {
            return BaseType::None;
        };
        let base = match base {
            TypeDefOrRef::TypeSpec(spec) => {
                let sig = spec.get().signature.instantiate(self.type_args(), &[]);
                RuntimeType::of(sig)
            }
            TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeRef(_) => RuntimeType::of_token(base),
        };
        base.map_or(BaseType::Unknown, BaseType::Type)
    }

    fn is_primitive(&self) -> bool {
        matches!(self.sig(), TypeSig::Primitive(_))
    }

    /// A token for `method`, one of this in-module type's own: the method
    /// itself, or a reference to it on this generic instance.
    pub(crate) fn method_token(&self, method: Entry<Method>) -> MemberToken {
        if self.type_args().is_empty() {
            return MemberToken::Method(method);
        }
        let (name, signature) = {
            let method = method.get();
            (method.name.clone(), method.signature.clone())
        };
        MemberToken::MemberRef(Entry::new(MemberRef {
            parent: MemberRefParent::TypeSpec(Entry::new(TypeSpec {
                signature: self.sig().clone(),
                custom_attributes: Vec::new(),
            })),
            name,
            signature: MemberRefSig::Method(signature),
            custom_attributes: Vec::new(),
        }))
    }

    /// `read` of the in-module definition, for a named in-module type or an
    /// instance of one.
    fn with_definition<R>(&self, read: impl FnOnce(&TypeDef) -> R) -> Option<R> {
        let def = self.definition()?;
        let def = def.get();
        Some(read(&def))
    }

    /// The identity two equal types share: the text of their `ToString`,
    /// with definitions told apart from instances.
    fn identity(&self) -> String {
        let mut text = String::new();
        write_identity(self.sig(), &mut text, 0);
        text
    }
}

impl PartialEq for RuntimeType {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || self.identity() == other.identity()
    }
}

impl Eq for RuntimeType {}

/// `sig` without the modifiers and `pinned` that don't change the type.
fn strip(sig: TypeSig) -> TypeSig {
    match sig {
        TypeSig::Modified { ty: inner, .. } | TypeSig::Pinned(inner) => strip(*inner),
        other => other,
    }
}

/// Whether every part of `sig` has a name reflection can give.
fn nameable(sig: &TypeSig, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    match sig {
        TypeSig::Primitive(p) => p.clr_name().is_some(),
        TypeSig::Class(_) | TypeSig::ValueType(_) => true,
        TypeSig::SzArray(e) | TypeSig::Ptr(e) | TypeSig::ByRef(e) => nameable(e, depth + 1),
        TypeSig::Array { element, .. } => nameable(element, depth + 1),
        TypeSig::GenericInst { generic, args } => {
            nameable(generic, depth + 1) && args.iter().all(|a| nameable(a, depth + 1))
        }
        TypeSig::Modified { ty: inner, .. } | TypeSig::Pinned(inner) => nameable(inner, depth + 1),
        TypeSig::Var(_) | TypeSig::MVar(_) | TypeSig::FnPtr(_) => false,
    }
}

/// The signature of an in-module type named by its definition.
fn definition_sig(def: &Entry<TypeDef>) -> TypeSig {
    let ty = TypeDefOrRef::TypeDef(def.clone());
    if defines_value_type(&def.get()) {
        TypeSig::ValueType(ty)
    } else {
        TypeSig::Class(ty)
    }
}

fn extends(def: &TypeDef, base: SystemType) -> bool {
    def.extends.as_ref().is_some_and(|b| b.is_system_type(base))
}

/// Whether an in-module type is a struct or an enum.
fn defines_value_type(def: &TypeDef) -> bool {
    extends(def, SystemType::ValueType) || extends(def, SystemType::Enum)
}

/// How many generic parameters a named type's definition declares, counting
/// its declaring types'.
fn generic_arity(ty: &TypeDefOrRef) -> usize {
    match ty {
        TypeDefOrRef::TypeDef(def) => def.get().generic_params.len(),
        TypeDefOrRef::TypeRef(reference) => arity_suffix(&reference.get().name),
        TypeDefOrRef::TypeSpec(_) => 0,
    }
}

/// The arity in a name's `` `N `` suffix.
fn arity_suffix(name: &str) -> usize {
    name.rsplit_once('`')
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(0)
}

/// A named type's namespace and its names from the outermost declaring type
/// in.
fn path(ty: &TypeDefOrRef) -> Option<(String, Vec<String>)> {
    match ty {
        TypeDefOrRef::TypeDef(def) => {
            let mut names = Vec::new();
            let mut current = Some(def.clone());
            let mut namespace = String::new();
            while let Some(def) = current {
                if names.len() > MAX_DEPTH {
                    return None;
                }
                let def = def.get();
                names.push(def.name.clone());
                namespace = def.namespace.clone();
                current = def.declaring_type.upgrade();
            }
            names.reverse();
            Some((namespace, names))
        }
        TypeDefOrRef::TypeRef(reference) => {
            let mut names = Vec::new();
            let mut current = reference.clone();
            loop {
                if names.len() > MAX_DEPTH {
                    return None;
                }
                let next = {
                    let r = current.get();
                    names.push(r.name.clone());
                    match &r.scope {
                        Some(ResolutionScope::TypeRef(parent)) => parent.clone(),
                        _ => {
                            let namespace = r.namespace.clone();
                            names.reverse();
                            return Some((namespace, names));
                        }
                    }
                };
                current = next;
            }
        }
        TypeDefOrRef::TypeSpec(_) => None,
    }
}

fn qualified(namespace: &str, names: &[String]) -> String {
    let nested = names.join("+");
    if namespace.is_empty() {
        nested
    } else {
        format!("{namespace}.{nested}")
    }
}

/// The suffix an array, pointer or by-ref adds to its element's name.
fn suffix(sig: &TypeSig) -> Option<(&TypeSig, String)> {
    Some(match sig {
        TypeSig::SzArray(e) => (e, "[]".into()),
        TypeSig::Array { element, shape } => (
            element,
            if shape.rank <= 1 {
                "[*]".into()
            } else {
                format!("[{}]", ",".repeat(shape.rank as usize - 1))
            },
        ),
        TypeSig::Ptr(e) => (e, "*".into()),
        TypeSig::ByRef(e) => (e, "&".into()),
        _ => return None,
    })
}

fn name(sig: &TypeSig, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    if let Some((element, suffix)) = suffix(sig) {
        return Some(name(element, depth + 1)? + &suffix);
    }
    match sig {
        TypeSig::Primitive(p) => p.clr_name().map(str::to_owned),
        TypeSig::Class(ty) | TypeSig::ValueType(ty) => path(ty)?.1.pop(),
        TypeSig::GenericInst { generic, .. } => name(generic, depth + 1),
        _ => None,
    }
}

fn namespace(sig: &TypeSig, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    if let Some((element, _)) = suffix(sig) {
        return namespace(element, depth + 1);
    }
    match sig {
        TypeSig::Primitive(_) => Some("System".into()),
        TypeSig::Class(ty) | TypeSig::ValueType(ty) => Some(path(ty)?.0),
        TypeSig::GenericInst { generic, .. } => namespace(generic, depth + 1),
        _ => None,
    }
}

fn full_name(sig: &TypeSig, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    if let Some((element, suffix)) = suffix(sig) {
        return Some(full_name(element, depth + 1)? + &suffix);
    }
    match sig {
        TypeSig::Primitive(p) => Some(format!("System.{}", p.clr_name()?)),
        TypeSig::Class(ty) | TypeSig::ValueType(ty) => {
            let (namespace, names) = path(ty)?;
            Some(qualified(&namespace, &names))
        }
        // Written with each argument's assembly and version.
        TypeSig::GenericInst { .. } => None,
        _ => None,
    }
}

/// `ToString()`'s text of `sig` into `out`.
fn write_text(sig: &TypeSig, out: &mut String, depth: usize) -> Option<()> {
    if depth > MAX_DEPTH {
        return None;
    }
    if let Some((element, suffix)) = suffix(sig) {
        write_text(element, out, depth + 1)?;
        out.push_str(&suffix);
        return Some(());
    }
    match sig {
        TypeSig::Primitive(p) => {
            let _ = write!(out, "System.{}", p.clr_name()?);
        }
        TypeSig::Class(ty) | TypeSig::ValueType(ty) => {
            let (namespace, names) = path(ty)?;
            out.push_str(&qualified(&namespace, &names));
            // A definition shows its parameters by name.
            if generic_arity(ty) > 0 {
                let TypeDefOrRef::TypeDef(def) = ty else {
                    return None;
                };
                let params: Vec<String> = def
                    .get()
                    .generic_params
                    .iter()
                    .map(|p| p.get().name.clone())
                    .collect();
                let _ = write!(out, "[{}]", params.join(","));
            }
        }
        TypeSig::GenericInst { generic, args } => {
            let (TypeSig::Class(ty) | TypeSig::ValueType(ty)) = &**generic else {
                return None;
            };
            let (namespace, names) = path(ty)?;
            out.push_str(&qualified(&namespace, &names));
            out.push('[');
            for (index, arg) in args.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_text(arg, out, depth + 1)?;
            }
            out.push(']');
        }
        _ => return None,
    }
    Some(())
}

/// A text that two signatures share exactly when they name the same type.
fn write_identity(sig: &TypeSig, out: &mut String, depth: usize) {
    if depth > MAX_DEPTH {
        out.push('?');
        return;
    }
    if let Some((element, suffix)) = suffix(sig) {
        write_identity(element, out, depth + 1);
        out.push_str(&suffix);
        return;
    }
    match sig {
        TypeSig::Primitive(p) => {
            let _ = write!(out, "System.{}", p.clr_name().unwrap_or("Void"));
        }
        TypeSig::Class(ty) | TypeSig::ValueType(ty) => match path(ty) {
            Some((namespace, names)) => {
                out.push_str(&qualified(&namespace, &names));
                if generic_arity(ty) > 0 {
                    out.push_str("<definition>");
                }
            }
            None => out.push('?'),
        },
        TypeSig::GenericInst { generic, args } => {
            match &**generic {
                TypeSig::Class(ty) | TypeSig::ValueType(ty) => match path(ty) {
                    Some((namespace, names)) => out.push_str(&qualified(&namespace, &names)),
                    None => out.push('?'),
                },
                other => write_identity(other, out, depth + 1),
            }
            out.push('[');
            for arg in args {
                write_identity(arg, out, depth + 1);
                out.push(',');
            }
            out.push(']');
        }
        other => {
            let _ = write!(out, "{other:?}");
        }
    }
}
