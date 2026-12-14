use super::{
    well_known::{SystemType, TypeName, WellKnown},
    Constant, CustomAttribute, CustomAttributeCtor, DeclSecurity, Entry, EntryName, ImplMap,
    MethodDefOrRef, ModuleRef, TypeDefOrRef, WeakEntry,
};
use crate::dotnet::{
    il::MethodBody,
    md::streams::tables_stream::{
        EventFlags, FieldFlags, GenericParamFlags, MethodFlags, MethodImplFlags, PInvokeMapFlags,
        ParamFlags, PropertyFlags, TypeAttributes,
    },
    signature::{FieldSig, MethodSig, PropertySig, SignatureFlags, TypeSig},
};
use strum::{EnumString, IntoStaticStr};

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

    /// Public, and if nested, only inside other visible types.
    pub fn is_visible(&self) -> bool {
        let visibility = self.flags & TypeAttributes::VisibilityMask;
        (visibility == TypeAttributes::Public || visibility == TypeAttributes::NestedPublic)
            && self
                .declaring_type
                .upgrade()
                .is_none_or(|parent| parent.get().is_visible())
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

    /// Nests `ty` inside this type and returns its handle.
    pub fn add_nested_type(&self, mut ty: TypeDef) -> Entry<TypeDef> {
        ty.declaring_type = self.downgrade();
        let ty = Entry::new(ty);
        self.get_mut().nested_types.push(ty.clone());
        ty
    }

    /// This type and all nested types, depth first.
    pub fn with_nested(&self) -> Vec<Entry<TypeDef>> {
        let mut out = vec![self.clone()];
        for nested in &self.get().nested_types {
            out.extend(nested.with_nested());
        }
        out
    }

    /// Removes `field` from this type (the inverse of [`add_field`](Self::add_field)),
    /// returning whether it was present. Compared by identity.
    pub fn remove_field(&self, field: &Entry<Field>) -> bool {
        let mut this = self.get_mut();
        let before = this.fields.len();
        this.fields.retain(|f| !f.ptr_eq(field));
        this.fields.len() != before
    }

    /// Removes `method` from this type (the inverse of [`add_method`](Self::add_method)),
    /// returning whether it was present. Compared by identity.
    pub fn remove_method(&self, method: &Entry<Method>) -> bool {
        let mut this = self.get_mut();
        let before = this.methods.len();
        this.methods.retain(|m| !m.ptr_eq(method));
        this.methods.len() != before
    }

    /// Removes nested type `ty` (the inverse of [`add_nested_type`](Self::add_nested_type)),
    /// returning whether it was present. Compared by identity.
    pub fn remove_nested_type(&self, ty: &Entry<TypeDef>) -> bool {
        let mut this = self.get_mut();
        let before = this.nested_types.len();
        this.nested_types.retain(|t| !t.ptr_eq(ty));
        this.nested_types.len() != before
    }
}

impl EntryName for TypeDef {
    fn entry_name(&self) -> String {
        self.full_name()
    }
}

/// A method name the runtime treats specially (ECMA-335 §II.10.5.1): the
/// constructors. A method's `name` is an arbitrary string; this is the typed
/// interpretation of it, via [`Method::special_name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, EnumString)]
pub enum MethodSpecialName {
    /// Instance constructor (`.ctor`).
    #[strum(serialize = ".ctor")]
    Ctor,
    /// Static (type) constructor (`.cctor`).
    #[strum(serialize = ".cctor")]
    Cctor,
}

impl MethodSpecialName {
    /// The on-metadata name (`.ctor` / `.cctor`).
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// A field name the runtime treats specially. A field's `name` is an arbitrary
/// string; this is the typed interpretation of it, via [`Field::special_name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, EnumString)]
pub enum FieldSpecialName {
    /// An enum's underlying-value backing field (`value__`).
    #[strum(serialize = "value__")]
    Value,
}

impl FieldSpecialName {
    /// The on-metadata name (`value__`).
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// A field defined in this module (II.22.15).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Field {
    /// Visibility, `static`, `readonly` (`InitOnly`), `const` (`Literal`), ...
    pub flags: FieldFlags,
    /// Field name.
    pub name: String,
    /// The field's type.
    pub signature: FieldSig,
    /// The value of a `const` field or enum member.
    pub constant: Option<Constant>,
    /// Explicit offset from `FieldLayout`.
    pub offset: Option<u32>,
    /// Encoded `[MarshalAs]` descriptor, for interop.
    pub marshal: Option<Vec<u8>>,
    /// Initial data from `FieldRVA`.
    pub initial_value: Option<Vec<u8>>,
    /// P/Invoke import, for a field imported from a native library.
    pub impl_map: Option<ImplMap>,
    /// Attributes applied to the field.
    pub custom_attributes: Vec<CustomAttribute>,
    /// The type declaring this field; set by [`Entry::add_field`].
    pub declaring_type: WeakEntry<TypeDef>,
}

impl Field {
    /// A field with no constant, layout or attributes.
    pub fn new(flags: FieldFlags, name: impl Into<String>, signature: FieldSig) -> Self {
        Self {
            flags,
            name: name.into(),
            signature,
            ..Default::default()
        }
    }

    /// A `public static` field.
    pub fn public_static(name: impl Into<String>, signature: FieldSig) -> Self {
        Self::new(FieldFlags::Public | FieldFlags::Static, name, signature)
    }

    /// A `private static` field.
    pub fn private_static(name: impl Into<String>, signature: FieldSig) -> Self {
        Self::new(FieldFlags::Private | FieldFlags::Static, name, signature)
    }

    /// Whether this is a static field.
    pub fn is_static(&self) -> bool {
        self.flags.contains(FieldFlags::Static)
    }

    /// The runtime-special meaning of this field's name, if any (`value__`).
    pub fn special_name(&self) -> Option<FieldSpecialName> {
        self.name.parse().ok()
    }
}

impl EntryName for Field {
    fn entry_name(&self) -> String {
        self.name.clone()
    }
}

/// A method defined in this module (II.22.26), with its body if it has one.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Method {
    /// Visibility, `static`, `virtual`, `abstract`, special name, ...
    pub flags: MethodFlags,
    /// How the method is implemented: IL or native, `[MethodImpl]` options.
    pub impl_flags: MethodImplFlags,
    /// Method name; `.ctor` and `.cctor` for constructors.
    pub name: String,
    /// Return type, parameter types and calling convention.
    pub signature: MethodSig,
    /// Parameter names and attributes; may skip parameters that have neither.
    /// Use [`param`](Self::param) to look one up.
    pub params: Vec<Entry<Param>>,
    /// The IL body; `None` for abstract, extern and runtime methods.
    pub body: Option<MethodBody>,
    /// The method's generic parameters, in order.
    pub generic_params: Vec<Entry<GenericParam>>,
    /// P/Invoke import, for an `extern` method.
    pub impl_map: Option<ImplMap>,
    /// Declarative security on the method.
    pub security: Vec<DeclSecurity>,
    /// Attributes applied to the method.
    pub custom_attributes: Vec<CustomAttribute>,
    /// The type declaring this method; set by [`Entry::add_method`].
    pub declaring_type: WeakEntry<TypeDef>,
}

impl Method {
    /// A method with no body or parameter names.
    pub fn new(flags: MethodFlags, name: impl Into<String>, signature: MethodSig) -> Self {
        Self {
            flags,
            name: name.into(),
            signature,
            ..Default::default()
        }
    }

    /// A `public static` method.
    pub fn public_static(name: impl Into<String>, signature: MethodSig) -> Self {
        Self::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            name,
            signature,
        )
    }

    /// An instance constructor: `public instance void .ctor(<params>)`. A
    /// constructor's return is always `void` and it always has a `this`, so only
    /// the parameter types are given. Chain [`with_body`](Self::with_body) to add
    /// its body, which typically opens with a base-constructor call.
    pub fn new_ctor(params: Vec<TypeSig>) -> Self {
        Self::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            MethodSpecialName::Ctor.as_str(),
            MethodSig::new_instance(TypeSig::VOID, params),
        )
    }

    /// A static constructor: `static void .cctor()`. Chain
    /// [`with_body`](Self::with_body) to add its initialization body.
    pub fn new_cctor() -> Self {
        Self::new(
            MethodFlags::Static
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            MethodSpecialName::Cctor.as_str(),
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
    }

    /// A `public static extern` P/Invoke method bound to a native entry point —
    /// `extern "C" fn` in C# terms, declared with `[DllImport]`. It has no IL
    /// body; the runtime forwards calls to `import_name` in the native library
    /// `scope` (create one with
    /// [`Module::add_module_ref`](crate::Module::add_module_ref)). `map_flags`
    /// carries the character set, calling convention and `SetLastError` options.
    ///
    /// The method is flagged [`PinvokeImpl`](MethodFlags::PinvokeImpl) and
    /// [`PreserveSig`](MethodImplFlags::PreserveSig), so the declared return
    /// value is used verbatim rather than being transformed into an HRESULT.
    pub fn new_pinvoke(
        name: impl Into<String>,
        signature: MethodSig,
        scope: Entry<ModuleRef>,
        import_name: impl Into<String>,
        map_flags: PInvokeMapFlags,
    ) -> Self {
        let mut method = Self::new(
            MethodFlags::Public
                | MethodFlags::Static
                | MethodFlags::HideBySig
                | MethodFlags::PinvokeImpl,
            name,
            signature,
        );
        method.impl_flags = MethodImplFlags::PreserveSig;
        method.impl_map = Some(ImplMap {
            flags: map_flags,
            import_name: import_name.into(),
            scope,
        });
        method
    }

    /// Sets the IL body.
    pub fn with_body(mut self, body: MethodBody) -> Self {
        self.body = Some(body);
        self
    }

    /// Marks the method as runtime-implemented ([`MethodImplFlags::Runtime`]): the
    /// runtime, not IL, supplies the body — as for a delegate's `.ctor` and
    /// `Invoke`. Such a method has no [`body`](Self::body).
    pub fn with_runtime_impl(mut self) -> Self {
        self.impl_flags = MethodImplFlags::Runtime;
        self
    }

    /// Adds an attribute applied with its parameterless constructor.
    pub fn with_attribute(mut self, constructor: CustomAttributeCtor) -> Self {
        self.custom_attributes
            .push(CustomAttribute::without_arguments(constructor));
        self
    }

    /// Whether the method is `public`.
    pub fn is_public(&self) -> bool {
        self.flags & MethodFlags::MemberAccessMask == MethodFlags::Public
    }

    /// Whether the method is `static`.
    pub fn is_static(&self) -> bool {
        self.flags.contains(MethodFlags::Static)
    }

    /// Whether this is an instance constructor (`.ctor`).
    pub fn is_ctor(&self) -> bool {
        self.flags.contains(MethodFlags::RTSpecialName)
            && self.special_name() == Some(MethodSpecialName::Ctor)
    }

    /// Whether this is a static constructor (`.cctor`).
    pub fn is_cctor(&self) -> bool {
        self.flags.contains(MethodFlags::RTSpecialName)
            && self.special_name() == Some(MethodSpecialName::Cctor)
    }

    /// The runtime-special meaning of this method's name, if any
    /// (`.ctor` / `.cctor`).
    pub fn special_name(&self) -> Option<MethodSpecialName> {
        self.name.parse().ok()
    }

    /// The `Param` row at `sequence` (0 is the return value, 1 the first parameter).
    pub fn param(&self, sequence: u16) -> Option<Entry<Param>> {
        self.params
            .iter()
            .find(|p| p.get().sequence == sequence)
            .cloned()
    }

    /// Name of parameter `index` (zero based, excluding `this`).
    pub fn param_name(&self, index: usize) -> String {
        self.param(index as u16 + 1)
            .map(|p| p.get().name.clone())
            .unwrap_or_else(|| format!("arg{}", index))
    }
}

impl EntryName for Method {
    fn entry_name(&self) -> String {
        match self.declaring_type.upgrade() {
            Some(t) => format!("{}::{}", t.get().full_name(), self.name),
            None => self.name.clone(),
        }
    }
}

/// A method parameter's name and attributes (II.22.33). Types live in the method's signature.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Param {
    /// `in`, `out`, optional, has default.
    pub flags: ParamFlags,
    /// Position: 0 is the return value, 1 the first parameter.
    pub sequence: u16,
    /// Parameter name.
    pub name: String,
    /// Default value of an optional parameter.
    pub constant: Option<Constant>,
    /// Encoded `[MarshalAs]` descriptor, for interop.
    pub marshal: Option<Vec<u8>>,
    /// Attributes applied to the parameter.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl Param {
    /// A parameter row with no flags; `sequence` 1 is the first parameter.
    pub fn new(sequence: u16, name: impl Into<String>) -> Self {
        Self {
            sequence,
            name: name.into(),
            ..Default::default()
        }
    }
}

impl EntryName for Param {
    fn entry_name(&self) -> String {
        self.name.clone()
    }
}

/// A property (II.22.34): a name tying together getter and setter methods.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Property {
    /// Special name and has-default flags.
    pub flags: PropertyFlags,
    /// Property name.
    pub name: String,
    /// The property type, plus index parameters for an indexer.
    pub signature: PropertySig,
    /// Default value; rarely set.
    pub constant: Option<Constant>,
    /// The `get` accessor.
    pub getter: Option<Entry<Method>>,
    /// The `set` accessor.
    pub setter: Option<Entry<Method>>,
    /// Any other associated methods.
    pub other_methods: Vec<Entry<Method>>,
    /// Attributes applied to the property.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl EntryName for Property {
    fn entry_name(&self) -> String {
        self.name.clone()
    }
}

/// An event (II.22.13): a name tying together add and remove methods.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Event {
    /// Special name flags.
    pub flags: EventFlags,
    /// Event name.
    pub name: String,
    /// The delegate type of the event's handlers.
    pub event_type: Option<TypeDefOrRef>,
    /// The `add` accessor.
    pub add: Option<Entry<Method>>,
    /// The `remove` accessor.
    pub remove: Option<Entry<Method>>,
    /// The `raise` method, which C# never emits.
    pub fire: Option<Entry<Method>>,
    /// Any other associated methods.
    pub other_methods: Vec<Entry<Method>>,
    /// Attributes applied to the event.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl EntryName for Event {
    fn entry_name(&self) -> String {
        self.name.clone()
    }
}

/// A constraint on a generic parameter, like `where T : IComparable` (II.22.21).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct GenericParamConstraint {
    /// The type `T` must derive from or implement.
    pub constraint: TypeDefOrRef,
    /// Attributes applied to the constraint.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl GenericParamConstraint {
    /// A constraint on `constraint`, with no attributes.
    pub fn new(constraint: TypeDefOrRef) -> Self {
        Self {
            constraint,
            custom_attributes: Vec::new(),
        }
    }
}

/// A generic parameter of a type or method (II.22.20).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct GenericParam {
    /// Index in the owner's parameter list, from 0.
    pub number: u16,
    /// Variance (`in`/`out`) and special constraints (`class`, `struct`, `new()`).
    pub flags: GenericParamFlags,
    /// Parameter name, e.g. `T`.
    pub name: String,
    /// Type constraints.
    pub constraints: Vec<GenericParamConstraint>,
    /// Attributes applied to the parameter.
    pub custom_attributes: Vec<CustomAttribute>,
}

impl GenericParam {
    /// A generic parameter `name` at position `number` (0 for the first), with no
    /// variance, constraints or attributes. `number` must match its position in
    /// its owner's parameter list.
    pub fn new(number: u16, name: impl Into<String>) -> Self {
        Self {
            number,
            name: name.into(),
            ..Default::default()
        }
    }

    /// Adds a base-class or interface constraint (`where T : constraint`).
    pub fn with_constraint(mut self, constraint: TypeDefOrRef) -> Self {
        self.constraints
            .push(GenericParamConstraint::new(constraint));
        self
    }

    /// Sets the variance and special constraint flags (`class`, `struct`, `new()`).
    pub fn with_flags(mut self, flags: GenericParamFlags) -> Self {
        self.flags = flags;
        self
    }
}

impl EntryName for GenericParam {
    fn entry_name(&self) -> String {
        self.name.clone()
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

impl Entry<Method> {
    /// Appends a generic parameter and returns its handle. Remember to set the
    /// method signature's `generic_param_count` to match.
    pub fn add_generic_param(&self, param: GenericParam) -> Entry<GenericParam> {
        let param = Entry::new(param);
        self.get_mut().generic_params.push(param.clone());
        param
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
