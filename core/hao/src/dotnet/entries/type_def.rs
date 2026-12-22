use super::{
    well_known::{SystemType, TypeName, WellKnown},
    CustomAttribute, DeclSecurity, Entry, EntryName, Event, Field, GenericParam, Method,
    MethodDefOrRef, Property, TypeDefOrRef, WeakEntry,
};
use crate::dotnet::{
    md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes},
    signature::{MethodSig, SignatureFlags, TypeSig},
};
use strum::IntoStaticStr;

/// The broad kind of a [`TypeDef`], named with its C# keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(u8))]
pub enum TypeKind {
    /// A reference type: `class`.
    #[strum(serialize = "class")]
    Class,
    /// A value type: `struct`.
    #[strum(serialize = "struct")]
    ValueType,
    /// An `interface`.
    #[strum(serialize = "interface")]
    Interface,
    /// An `enum`.
    #[strum(serialize = "enum")]
    Enum,
    /// A `delegate`, i.e. a class extending `System.MulticastDelegate`.
    #[strum(serialize = "delegate")]
    Delegate,
}

impl TypeKind {
    /// The C# keyword, e.g. `class`, `struct`, `interface`, `enum`, `delegate`.
    pub fn keyword(self) -> &'static str {
        self.into()
    }
}

/// Explicit size and packing of a type (II.22.8), as set by `[StructLayout]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ClassLayout {
    /// Field alignment in bytes (`Pack`); 0 means the default.
    pub packing_size: u16,
    /// Total size in bytes (`Size`); 0 means computed from the fields.
    pub class_size: u32,
}

/// An interface a type implements (II.22.23).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct InterfaceImpl {
    /// The implemented interface.
    pub interface: TypeDefOrRef,
    /// Attributes applied to the implementation.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl InterfaceImpl {
    /// Implements `interface`, with no attributes.
    pub fn new(interface: TypeDefOrRef) -> Self {
        Self {
            interface,
            custom_attributes: Vec::new(),
        }
    }
}

/// An explicit interface method implementation (II.22.27).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MethodImpl {
    /// The method providing the implementation.
    pub body: MethodDefOrRef,
    /// The interface (or base class) method it implements.
    pub declaration: MethodDefOrRef,
}

/// A type defined in this module (II.22.37), with its members and nested types.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct TypeDef {
    /// Visibility, layout, `abstract`/`sealed`, class or interface, ...
    pub flags: TypeAttributes,
    /// Type name, e.g. ``List`1`` (generic types carry their arity).
    pub name: String,
    /// Namespace; empty for nested and global types.
    pub namespace: String,
    /// The base type; `None` for interfaces and `System.Object`.
    pub extends: Option<TypeDefOrRef>,
    /// Fields declared by this type.
    pub fields: Vec<Entry<Field>>,
    /// Methods declared by this type, including constructors and accessors.
    pub methods: Vec<Entry<Method>>,
    /// Properties declared by this type.
    pub properties: Vec<Entry<Property>>,
    /// Events declared by this type.
    pub events: Vec<Entry<Event>>,
    /// Types declared inside this one.
    pub nested_types: Vec<Entry<TypeDef>>,
    /// The type's generic parameters, in order.
    pub generic_params: Vec<Entry<GenericParam>>,
    /// Interfaces this type implements directly.
    pub interfaces: Vec<InterfaceImpl>,
    /// Explicit interface implementations and overrides.
    pub method_impls: Vec<MethodImpl>,
    /// Explicit size and packing, if set.
    pub class_layout: Option<ClassLayout>,
    /// Declarative security on the type.
    pub security: Vec<DeclSecurity>,
    /// Attributes applied to the type.
    pub custom_attributes: Vec<CustomAttribute>,
    /// The enclosing type, for nested types; set by [`Entry::add_nested_type`].
    /// Writing takes nesting from the `nested_types` lists instead, so a type
    /// is written nested inside the type whose list holds it.
    pub declaring_type: WeakEntry<TypeDef>,
}

impl TypeDef {
    /// A type with no members. Pass `object` (or another base) as `extends` for a class.
    pub fn new(
        flags: TypeAttributes,
        namespace: impl Into<String>,
        name: impl Into<String>,
        extends: Option<TypeDefOrRef>,
    ) -> Self {
        Self {
            flags,
            name: name.into(),
            namespace: namespace.into(),
            extends,
            ..Default::default()
        }
    }

    /// `public static class`: abstract and sealed, extending `object`.
    pub fn new_static_class(
        namespace: impl Into<String>,
        name: impl Into<String>,
        object: TypeDefOrRef,
    ) -> Self {
        Self::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            namespace,
            name,
            Some(object),
        )
    }

    /// A `public sealed` delegate type extending `multicast_delegate`
    /// (`System.MulticastDelegate`), with the two members every delegate has, both
    /// runtime-implemented and bodiless:
    ///
    /// - `.ctor(object, native int)` — binds a target object and a method pointer;
    /// - `virtual newslot Invoke(<invoke>)` — the call signature, taken from
    ///   `invoke` (forced to an instance signature).
    ///
    /// The methods are pushed without their `declaring_type` back-reference, which
    /// isn't known until the type is an [`Entry`]; [`Module::add_delegate`] wires
    /// it up. For a stand-alone `TypeDef` the back-reference only affects
    /// diagnostics, not the written metadata.
    ///
    /// [`Module::add_delegate`]: crate::Module::add_delegate
    pub fn new_delegate(
        namespace: impl Into<String>,
        name: impl Into<String>,
        multicast_delegate: TypeDefOrRef,
        invoke: MethodSig,
    ) -> Self {
        let mut ty = Self::new(
            TypeAttributes::Public | TypeAttributes::Sealed,
            namespace,
            name,
            Some(multicast_delegate),
        );
        let ctor = Method::new_ctor(vec![TypeSig::OBJECT, TypeSig::NATIVE_INT]).with_runtime_impl();
        let mut invoke_sig = invoke;
        invoke_sig.flags |= SignatureFlags::HAS_THIS;
        let invoke = Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::Virtual
                | MethodFlags::NewSlot,
            "Invoke",
            invoke_sig,
        )
        .with_runtime_impl();
        ty.methods.push(Entry::new(ctor));
        ty.methods.push(Entry::new(invoke));
        ty
    }

    /// Whether code outside the assembly can name this type: a public type,
    /// or a nested type that is `public`, `protected` (`NestedFamily`) or
    /// `protected internal` (`NestedFamORAssem`) inside a type that is itself
    /// visible. A protected nested type counts because another assembly's
    /// subclass of the enclosing type can use it, so renaming or hiding it
    /// would break that assembly just as for a public one. `private`,
    /// `internal` and `private protected` nested types are not visible.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let outer = Entry::new(TypeDef::new(TypeAttributes::Public, "Demo", "Outer", None));
    /// let nested = |flags| outer.add_nested_type(TypeDef::new(flags, "", "Inner", None));
    /// assert!(nested(TypeAttributes::NestedPublic).get().is_visible());
    /// assert!(nested(TypeAttributes::NestedFamily).get().is_visible());
    /// assert!(nested(TypeAttributes::NestedFamORAssem).get().is_visible());
    /// assert!(!nested(TypeAttributes::NestedAssembly).get().is_visible());
    /// assert!(!nested(TypeAttributes::NestedFamANDAssem).get().is_visible());
    /// assert!(!nested(TypeAttributes::NestedPrivate).get().is_visible());
    /// ```
    pub fn is_visible(&self) -> bool {
        let visibility = self.flags & TypeAttributes::VisibilityMask;
        let nested = self.declaring_type.upgrade();
        // `Public` and `NestedPublic` are both taken as public wherever they
        // appear, as malformed metadata mixes them up.
        let externally_visible = visibility == TypeAttributes::Public
            || visibility == TypeAttributes::NestedPublic
            || (nested.is_some()
                && (visibility == TypeAttributes::NestedFamily
                    || visibility == TypeAttributes::NestedFamORAssem));
        externally_visible && nested.is_none_or(|parent| parent.get().is_visible())
    }

    /// The namespace of the outermost declaring type, as nested types have none.
    pub fn top_level_namespace(&self) -> String {
        match self.declaring_type.upgrade() {
            Some(parent) => parent.get().top_level_namespace(),
            None => self.namespace.clone(),
        }
    }

    /// `Namespace.Name`, or `Namespace.Outer/Inner` for nested types.
    pub fn full_name(&self) -> String {
        if let Some(parent) = self.declaring_type.upgrade() {
            format!("{}/{}", parent.get().full_name(), self.name)
        } else if self.namespace.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.namespace, self.name)
        }
    }

    /// Whether this is the type `ty`, by namespace and name (any [`TypeName`]: a
    /// [`WellKnown`] type or a `(namespace, name)` pair).
    pub fn full_name_is(&self, ty: impl TypeName) -> bool {
        let (namespace, name) = ty.type_name();
        self.namespace.as_str() == &*namespace && self.name.as_str() == &*name
    }

    /// Whether this type's base type is `ty`.
    pub fn extends_type(&self, ty: impl TypeName) -> bool {
        self.extends.as_ref().is_some_and(|e| e.full_name_is(ty))
    }

    /// Whether this type's base type is `System.<system_type>`.
    pub fn extends_system_type(&self, system_type: SystemType) -> bool {
        self.extends_type(WellKnown::System(system_type))
    }

    /// The broad kind of this type (its C# keyword via [`TypeKind::keyword`]).
    pub fn kind(&self) -> TypeKind {
        if self.is_enum() {
            TypeKind::Enum
        } else if self.is_interface() {
            TypeKind::Interface
        } else if self.is_delegate() {
            TypeKind::Delegate
        } else if self.is_value_type() {
            TypeKind::ValueType
        } else {
            TypeKind::Class
        }
    }

    /// Whether this is an interface.
    pub fn is_interface(&self) -> bool {
        self.flags & TypeAttributes::ClassSemanticsMask == TypeAttributes::Interface
    }

    /// Whether this is an enum (extends `System.Enum`).
    pub fn is_enum(&self) -> bool {
        self.extends_system_type(SystemType::Enum)
    }

    /// Whether this is a value type: a struct or an enum.
    pub fn is_value_type(&self) -> bool {
        self.is_enum()
            || (self.extends_system_type(SystemType::ValueType)
                && !self.full_name_is(SystemType::Enum))
    }

    /// Whether this is a delegate (extends `System.MulticastDelegate`).
    pub fn is_delegate(&self) -> bool {
        self.extends_system_type(SystemType::MulticastDelegate)
    }

    /// Whether this is a C# `static class` (abstract and sealed).
    pub fn is_static(&self) -> bool {
        !self.is_interface()
            && self
                .flags
                .contains(TypeAttributes::Abstract | TypeAttributes::Sealed)
    }

    /// Whether this type is declared inside another.
    pub fn is_nested(&self) -> bool {
        self.declaring_type.upgrade().is_some()
    }

    /// The underlying type of an enum (the `value__` field).
    pub fn enum_underlying_field(&self) -> Option<Entry<Field>> {
        self.fields
            .iter()
            .find(|f| {
                let f = f.get();
                !f.flags.contains(FieldFlags::Static) && f.flags.contains(FieldFlags::RTSpecialName)
            })
            .cloned()
    }

    /// The first method named `name`; overloads aren't distinguished.
    pub fn find_method(&self, name: &str) -> Option<Entry<Method>> {
        self.methods.iter().find(|m| m.get().name == name).cloned()
    }

    /// The field named `name`.
    pub fn find_field(&self, name: &str) -> Option<Entry<Field>> {
        self.fields.iter().find(|f| f.get().name == name).cloned()
    }

    /// Same as [`Entry::add_field`], for `TypeDef::add_field(&ty, field)` call style.
    pub fn add_field(this: &Entry<TypeDef>, field: Field) -> Entry<Field> {
        this.add_field(field)
    }

    /// Same as [`Entry::add_method`], for `TypeDef::add_method(&ty, method)` call style.
    pub fn add_method(this: &Entry<TypeDef>, method: Method) -> Entry<Method> {
        this.add_method(method)
    }

    /// Same as [`Entry::add_property`], for `TypeDef::add_property(&ty, prop)` call style.
    pub fn add_property(this: &Entry<TypeDef>, property: Property) -> Entry<Property> {
        this.add_property(property)
    }

    /// Same as [`Entry::add_event`], for `TypeDef::add_event(&ty, event)` call style.
    pub fn add_event(this: &Entry<TypeDef>, event: Event) -> Entry<Event> {
        this.add_event(event)
    }

    /// Same as [`Entry::add_nested_type`].
    pub fn add_nested_type(this: &Entry<TypeDef>, ty: TypeDef) -> Entry<TypeDef> {
        this.add_nested_type(ty)
    }

    /// Same as [`Entry::remove_field`], for `TypeDef::remove_field(&ty, f)` call style.
    pub fn remove_field(this: &Entry<TypeDef>, field: &Entry<Field>) -> bool {
        this.remove_field(field)
    }

    /// Same as [`Entry::remove_method`], for `TypeDef::remove_method(&ty, m)` call style.
    pub fn remove_method(this: &Entry<TypeDef>, method: &Entry<Method>) -> bool {
        this.remove_method(method)
    }

    /// Same as [`Entry::remove_nested_type`].
    pub fn remove_nested_type(this: &Entry<TypeDef>, ty: &Entry<TypeDef>) -> bool {
        this.remove_nested_type(ty)
    }

    /// This type and all nested types, depth first.
    pub fn with_nested(this: &Entry<TypeDef>) -> Vec<Entry<TypeDef>> {
        this.with_nested()
    }
}

/// Builder methods that need the shared handle (to set each child's
/// `declaring_type` back-reference to its parent), so they live on
/// `Entry<TypeDef>` rather than `TypeDef`.
impl Entry<TypeDef> {
    /// Adds `field` to this type and returns its handle.
    pub fn add_field(&self, mut field: Field) -> Entry<Field> {
        field.declaring_type = self.downgrade();
        let field = Entry::new(field);
        self.get_mut().fields.push(field.clone());
        field
    }

    /// Adds `method` to this type and returns its handle.
    pub fn add_method(&self, mut method: Method) -> Entry<Method> {
        method.declaring_type = self.downgrade();
        let method = Entry::new(method);
        self.get_mut().methods.push(method.clone());
        method
    }

    /// Adds `property` to this type and returns its handle. Unlike fields and
    /// methods, a [`Property`] holds no back-reference to its declaring type, so
    /// this only pushes the row; wire its `getter`/`setter` to accessor methods
    /// already added with [`add_method`](Self::add_method).
    pub fn add_property(&self, property: Property) -> Entry<Property> {
        let property = Entry::new(property);
        self.get_mut().properties.push(property.clone());
        property
    }

    /// Adds `event` to this type and returns its handle. Like a [`Property`], an
    /// [`Event`] holds no back-reference to its declaring type, so this only
    /// pushes the row; wire its `add`/`remove` accessors to methods already added
    /// with [`add_method`](Self::add_method).
    pub fn add_event(&self, event: Event) -> Entry<Event> {
        let event = Entry::new(event);
        self.get_mut().events.push(event.clone());
        event
    }

    /// Nests `ty` inside this type and returns its handle. The fields, methods
    /// and nested types `ty` lists get it as their declaring type.
    ///
    /// To nest a copy of an existing type, pass its
    /// [`deep_clone`](TypeDef::deep_clone): a plain clone shares its member
    /// entries with the original.
    pub fn add_nested_type(&self, mut ty: TypeDef) -> Entry<TypeDef> {
        ty.declaring_type = self.downgrade();
        let ty = Entry::new(ty);
        ty.adopt_members();
        self.get_mut().nested_types.push(ty.clone());
        ty
    }

    /// This type and all nested types, depth first.
    ///
    /// Each type is listed once, so a nested-type list edited into a cycle
    /// still yields a finite result.
    pub fn with_nested(&self) -> Vec<Entry<TypeDef>> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        let mut stack = vec![self.clone()];
        while let Some(ty) = stack.pop() {
            if !seen.insert(ty.key()) {
                continue;
            }
            stack.extend(ty.get().nested_types.iter().rev().cloned());
            out.push(ty);
        }
        out
    }

    /// Removes `field` from this type (the inverse of [`add_field`](Self::add_field)),
    /// returning whether it was present. Compared by identity. The field's
    /// `declaring_type` is cleared if it pointed here (and isn't borrowed).
    pub fn remove_field(&self, field: &Entry<Field>) -> bool {
        let removed = {
            let mut this = self.get_mut();
            let before = this.fields.len();
            this.fields.retain(|f| !f.ptr_eq(field));
            this.fields.len() != before
        };
        // Skipped if the caller is borrowing it right now (e.g. it read the
        // declaring type through it to call this).
        if let Some(mut field) = removed.then(|| field.try_get_mut()).flatten() {
            if field
                .declaring_type
                .upgrade()
                .is_some_and(|t| t.ptr_eq(self))
            {
                field.declaring_type = WeakEntry::new();
            }
        }
        removed
    }

    /// Removes `method` from this type (the inverse of [`add_method`](Self::add_method)),
    /// returning whether it was present. Compared by identity. The method's
    /// `declaring_type` is cleared if it pointed here (and isn't borrowed).
    pub fn remove_method(&self, method: &Entry<Method>) -> bool {
        let removed = {
            let mut this = self.get_mut();
            let before = this.methods.len();
            this.methods.retain(|m| !m.ptr_eq(method));
            this.methods.len() != before
        };
        // Skipped if the caller is borrowing it right now (e.g. it read the
        // declaring type through it to call this).
        if let Some(mut method) = removed.then(|| method.try_get_mut()).flatten() {
            if method
                .declaring_type
                .upgrade()
                .is_some_and(|t| t.ptr_eq(self))
            {
                method.declaring_type = WeakEntry::new();
            }
        }
        removed
    }

    /// Removes nested type `ty` (the inverse of [`add_nested_type`](Self::add_nested_type)),
    /// returning whether it was present. Compared by identity. The type's
    /// `declaring_type` is cleared if it pointed here (and isn't borrowed).
    pub fn remove_nested_type(&self, ty: &Entry<TypeDef>) -> bool {
        let removed = {
            let mut this = self.get_mut();
            let before = this.nested_types.len();
            this.nested_types.retain(|t| !t.ptr_eq(ty));
            this.nested_types.len() != before
        };
        // Skipped if it is borrowed right now (by the caller, or as `self` when
        // a type was nested in itself).
        if let Some(mut ty) = removed.then(|| ty.try_get_mut()).flatten() {
            if ty.declaring_type.upgrade().is_some_and(|t| t.ptr_eq(self)) {
                ty.declaring_type = WeakEntry::new();
            }
        }
        removed
    }
}

/// How many declaring types a diagnostic name walks up before stopping, so a
/// nesting cycle edited in by hand still prints.
const MAX_LENIENT_NAME_DEPTH: usize = 64;

impl TypeDef {
    /// [`full_name`](Self::full_name) for diagnostics: a declaring type that is
    /// mutably borrowed right now shows as `<borrowed>` instead of panicking.
    pub(crate) fn lenient_full_name(&self) -> String {
        self.lenient_full_name_at_depth(0)
    }

    fn lenient_full_name_at_depth(&self, depth: usize) -> String {
        match self.declaring_type.upgrade() {
            Some(parent) if depth < MAX_LENIENT_NAME_DEPTH => match parent.try_get() {
                Some(parent) => format!(
                    "{}/{}",
                    parent.lenient_full_name_at_depth(depth + 1),
                    self.name
                ),
                None => format!("<borrowed>/{}", self.name),
            },
            Some(_) => self.name.clone(),
            None if self.namespace.is_empty() => self.name.clone(),
            None => format!("{}.{}", self.namespace, self.name),
        }
    }
}

impl EntryName for TypeDef {
    fn entry_name(&self) -> String {
        self.lenient_full_name()
    }
}

/// Adds generic parameters to a type or method — both own a
/// `generic_params: Vec<Entry<GenericParam>>`.
impl Entry<TypeDef> {
    /// Appends a generic parameter and returns its handle. The caller sets its
    /// [`number`](GenericParam::number) via [`GenericParam::new`] to match the
    /// insertion order.
    pub fn add_generic_param(&self, param: GenericParam) -> Entry<GenericParam> {
        let param = Entry::new(param);
        self.get_mut().generic_params.push(param.clone());
        param
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::{FieldSpecialName, MethodSpecialName};
    use crate::dotnet::md::streams::tables_stream::{GenericParamFlags, MethodImplFlags};
    use crate::dotnet::signature::FieldSig;

    #[test]
    fn author_generic_method_round_trips() {
        use crate::dotnet::entries::well_known::SystemType;
        use crate::dotnet::il::Emitter;
        use crate::dotnet::module::{ModuleKind, TargetRuntime};
        use crate::Module;

        let mut module = Module::new("Gen", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let holder = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "Gen",
            "Holder",
            Some(object),
        ));

        // `public static T Identity<T>(T value) => value;`
        let mut sig = MethodSig::new_static(TypeSig::MVar(0), vec![TypeSig::MVar(0)]);
        sig.generic_param_count = 1;
        let identity = holder.add_method(Method::public_static("Identity", sig).with_body(
            Emitter::build(|e| {
                e.ldarg(0).ret();
            }),
        ));
        let t = identity.add_generic_param(GenericParam::new(0, "T"));

        assert_eq!(identity.get().generic_params.len(), 1);
        assert_eq!(t.get().number, 0);
        assert_eq!(t.get().name, "T");

        // It survives a write + reload.
        let reloaded = Module::from_bytes(&module.write().unwrap()).unwrap();
        let method = reloaded.find_method("Gen.Holder", "Identity").unwrap();
        let method = method.get();
        assert_eq!(method.generic_params.len(), 1);
        assert_eq!(method.generic_params[0].get().name, "T");
        assert_eq!(method.signature.generic_param_count, 1);
    }

    #[test]
    fn add_event_pushes_the_row() {
        let ty = Entry::new(TypeDef::new(TypeAttributes::Public, "Ns", "Button", None));
        let event = ty.add_event(Event {
            name: "Click".into(),
            ..Default::default()
        });
        assert_eq!(ty.get().events.len(), 1);
        assert!(ty.get().events[0].ptr_eq(&event));
        assert_eq!(ty.get().events[0].get().name, "Click");
        // The static-call form resolves to the same helper.
        let e2 = TypeDef::add_event(
            &ty,
            Event {
                name: "DoubleClick".into(),
                ..Default::default()
            },
        );
        assert_eq!(ty.get().events.len(), 2);
        assert_eq!(e2.get().name, "DoubleClick");
    }

    #[test]
    fn add_generic_param_with_constraint_on_a_type() {
        let p = GenericParam::new(0, "T").with_flags(GenericParamFlags::ReferenceTypeConstraint);
        assert_eq!(p.number, 0);
        assert!(p.constraints.is_empty());
        assert!(p.flags.contains(GenericParamFlags::ReferenceTypeConstraint));
    }

    #[test]
    fn new_ctor_is_a_recognized_instance_constructor() {
        let ctor = Method::new_ctor(vec![TypeSig::INT32]);
        assert!(ctor.is_ctor());
        assert!(!ctor.is_cctor());
        assert!(!ctor.is_static());
        assert_eq!(ctor.name, ".ctor");
        // Instance, void-returning, with the given parameters.
        assert!(ctor.signature.has_this());
        assert_eq!(ctor.signature.ret, TypeSig::VOID);
        assert_eq!(ctor.signature.params, vec![TypeSig::INT32]);
        assert!(ctor.flags.contains(
            MethodFlags::SpecialName | MethodFlags::RTSpecialName | MethodFlags::HideBySig
        ));
    }

    #[test]
    fn new_cctor_is_a_recognized_static_constructor() {
        let cctor = Method::new_cctor();
        assert!(cctor.is_cctor());
        assert!(!cctor.is_ctor());
        assert!(cctor.is_static());
        assert_eq!(cctor.name, ".cctor");
        // Static (no `this`), void, parameterless.
        assert!(!cctor.signature.has_this());
        assert_eq!(cctor.signature.ret, TypeSig::VOID);
        assert!(cctor.signature.params.is_empty());
    }

    #[test]
    fn new_delegate_has_runtime_ctor_and_virtual_invoke() {
        use crate::dotnet::entries::{Entry, TypeRef};
        let multicast_delegate = TypeDefOrRef::TypeRef(Entry::new(TypeRef {
            namespace: "System".into(),
            name: "MulticastDelegate".into(),
            ..Default::default()
        }));
        // void Invoke(int)
        let invoke = MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::INT32]);
        let ty = TypeDef::new_delegate("Proxies", "Handler", multicast_delegate, invoke);

        assert!(ty.is_delegate());
        assert_eq!(ty.kind(), TypeKind::Delegate);
        assert!(ty
            .flags
            .contains(TypeAttributes::Public | TypeAttributes::Sealed));

        // The runtime-implemented .ctor(object, native int).
        let ctor = ty.find_method(".ctor").unwrap();
        let ctor = ctor.get();
        assert!(ctor.is_ctor());
        assert_eq!(ctor.impl_flags, MethodImplFlags::Runtime);
        assert!(ctor.body.is_none());
        assert_eq!(
            ctor.signature.params,
            vec![TypeSig::OBJECT, TypeSig::NATIVE_INT]
        );

        // The virtual newslot runtime-implemented Invoke, carrying the given sig.
        let inv = ty.find_method("Invoke").unwrap();
        let inv = inv.get();
        assert_eq!(inv.impl_flags, MethodImplFlags::Runtime);
        assert!(inv.flags.contains(
            MethodFlags::Public
                | MethodFlags::Virtual
                | MethodFlags::NewSlot
                | MethodFlags::HideBySig
        ));
        assert!(inv.signature.has_this());
        assert_eq!(inv.signature.ret, TypeSig::VOID);
        assert_eq!(inv.signature.params, vec![TypeSig::INT32]);
        assert!(inv.body.is_none());
    }

    #[test]
    fn with_runtime_impl_sets_runtime_code_type() {
        let m = Method::new_ctor(vec![TypeSig::OBJECT, TypeSig::NATIVE_INT]).with_runtime_impl();
        assert_eq!(m.impl_flags, MethodImplFlags::Runtime);
        assert!(m.body.is_none());
        // Default (IL) when not marked.
        assert_eq!(
            Method::new_ctor(vec![]).impl_flags,
            MethodImplFlags::default()
        );
    }

    #[test]
    fn static_field_constructors() {
        let public = Field::public_static("Shared", FieldSig::new(TypeSig::INT32));
        assert!(public.is_static());
        assert_eq!(public.flags & FieldFlags::Static, FieldFlags::Static);
        assert_eq!(
            public.flags & FieldFlags::FieldAccessMask,
            FieldFlags::Public
        );
        assert_eq!(public.signature.ty, TypeSig::INT32);

        let private = Field::private_static("_cache", FieldSig::new(TypeSig::OBJECT));
        assert!(private.is_static());
        assert_eq!(
            private.flags & FieldFlags::FieldAccessMask,
            FieldFlags::Private
        );
    }

    #[test]
    fn special_names_round_trip_and_classify() {
        // The enum string is the single source of truth for both directions.
        assert_eq!(MethodSpecialName::Ctor.as_str(), ".ctor");
        assert_eq!(MethodSpecialName::Cctor.as_str(), ".cctor");
        assert_eq!(".ctor".parse().ok(), Some(MethodSpecialName::Ctor));
        assert_eq!(FieldSpecialName::Value.as_str(), "value__");
        assert_eq!("value__".parse().ok(), Some(FieldSpecialName::Value));

        // The `special_name()` lens classifies a member by its name.
        assert_eq!(
            Method::new_ctor(vec![]).special_name(),
            Some(MethodSpecialName::Ctor)
        );
        assert_eq!(
            Method::new_cctor().special_name(),
            Some(MethodSpecialName::Cctor)
        );
        assert_eq!(
            Method::public_static("Run", MethodSig::new_static(TypeSig::VOID, vec![]))
                .special_name(),
            None
        );
        assert_eq!(
            Field::new(
                FieldFlags::Public,
                "value__",
                FieldSig { ty: TypeSig::INT32 }
            )
            .special_name(),
            Some(FieldSpecialName::Value)
        );
    }
}
