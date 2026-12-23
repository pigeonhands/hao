//! The member rows of a type: fields, methods, parameters, properties, events
//! and generic parameters, with their runtime special-name enums and builders.
//! [`TypeDef`] itself stays in the sibling `type_def` module.

use super::{
    Constant, CustomAttribute, CustomAttributeCtor, DeclSecurity, Entry, EntryName, ImplMap,
    ModuleRef, TypeDef, TypeDefOrRef, WeakEntry,
};
use crate::dotnet::{
    il::MethodBody,
    md::streams::tables_stream::{
        EventFlags, FieldFlags, GenericParamFlags, MethodFlags, MethodImplFlags, PInvokeMapFlags,
        ParamFlags, PropertyFlags,
    },
    signature::{FieldSig, MethodSig, PropertySig, TypeSig},
};
use strum::{EnumString, IntoStaticStr};

/// A method name the runtime treats specially (ECMA-335 §II.10.5.1): the
/// constructors. A method's `name` is an arbitrary string; this is the typed
/// interpretation of it, via [`Method::special_name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, EnumString)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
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
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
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
            Some(t) => match t.try_get() {
                Some(t) => format!("{}::{}", t.lenient_full_name(), self.name),
                None => format!("<borrowed>::{}", self.name),
            },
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

impl Property {
    /// A property `name` of the type `signature` gives, with no accessors yet:
    /// set [`getter`](Self::getter) and [`setter`](Self::setter) to methods of
    /// the declaring type.
    ///
    /// ```
    /// use hao::dotnet::entries::Property;
    /// use hao::dotnet::signature::PropertySig;
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let ty = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Counter", None));
    /// let getter = ty.add_method(Method::public_static(
    ///     "get_Count",
    ///     MethodSig::new_static(TypeSig::INT32, vec![]),
    /// ));
    ///
    /// let signature = PropertySig { has_this: false, ty: TypeSig::INT32, params: Vec::new() };
    /// let mut count = Property::new(PropertyFlags::empty(), "Count", signature);
    /// count.getter = Some(getter);
    /// ty.add_property(count);
    /// ```
    pub fn new(flags: PropertyFlags, name: impl Into<String>, signature: PropertySig) -> Self {
        Self {
            flags,
            name: name.into(),
            signature,
            ..Default::default()
        }
    }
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

impl Event {
    /// An event `name` whose handlers are `event_type` delegates, with no
    /// accessors yet: set [`add`](Self::add) and [`remove`](Self::remove) to
    /// methods of the declaring type.
    ///
    /// ```
    /// use hao::dotnet::entries::Event;
    /// use hao::prelude::{well_known::SystemType, *};
    ///
    /// fn main() -> Result<(), hao::error::HaoError> {
    ///     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    ///     let handler = module.corlib_type(SystemType::EventHandler)?;
    ///     let ty = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Button", None));
    ///
    ///     let clicked = ty.add_event(Event::new(EventFlags::empty(), "Clicked", handler));
    ///     assert_eq!(clicked.get().name, "Clicked");
    ///     Ok(())
    /// }
    /// ```
    pub fn new(flags: EventFlags, name: impl Into<String>, event_type: TypeDefOrRef) -> Self {
        Self {
            flags,
            name: name.into(),
            event_type: Some(event_type),
            ..Default::default()
        }
    }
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

impl Entry<Method> {
    /// Appends a generic parameter and returns its handle. Remember to set the
    /// method signature's `generic_param_count` to match.
    pub fn add_generic_param(&self, param: GenericParam) -> Entry<GenericParam> {
        let param = Entry::new(param);
        self.get_mut().generic_params.push(param.clone());
        param
    }
}
