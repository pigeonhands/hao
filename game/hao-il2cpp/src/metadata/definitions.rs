//! The records of each table, as the file stores them.

#[cfg(doc)]
use super::Metadata;

/// An index into the binary's `Il2CppType` table.
pub type TypeIndex = i32;
/// An index into [`Metadata::type_definitions`].
pub type TypeDefinitionIndex = i32;

/// `Il2CppImageDefinition`: one image (module) of the game, e.g.
/// `Assembly-CSharp.dll`, and the range of type definitions it owns.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ImageDefinition {
    /// The image's file name, e.g. `Assembly-CSharp.dll`. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// Index into [`Metadata::assemblies`] of the assembly this image belongs to.
    pub assembly_index: i32,
    /// Index into [`Metadata::type_definitions`] of this image's first type.
    ///
    /// v39 doesn't store it; it's computed as a running total, since types are laid out in image order.
    pub type_start: i32,
    /// How many type definitions the image owns, from `type_start` on.
    pub type_count: u32,
    /// Index into the `exported_type_definitions` section of this image's first exported type.
    pub exported_type_start: i32,
    /// How many exported types (e.g. type forwarders) the image has.
    pub exported_type_count: u32,
    /// Index into [`Metadata::methods`] of the entry point (`Main`), or -1.
    pub entry_point_index: i32,
    /// The image's module metadata token.
    pub token: u32,
    /// Index into the `attribute_data_range` section of this image's first attribute range.
    pub custom_attribute_start: i32,
    /// How many attribute ranges the image has. Always 0 for v39, which doesn't store it.
    pub custom_attribute_count: u32,
}

/// `Il2CppAssemblyDefinition`: an assembly's identity and the image that holds it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct AssemblyDefinition {
    /// Index into [`Metadata::images`] of this assembly's image.
    pub image_index: i32,
    /// The assembly's metadata token.
    pub token: u32,
    /// Index into the `referenced_assemblies` section of the first assembly this one references.
    pub referenced_assembly_start: i32,
    /// How many assemblies this one references.
    pub referenced_assembly_count: i32,
    /// The assembly's simple name, e.g. `Assembly-CSharp`. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The assembly's culture, empty for neutral. Index into the string pool; read it with [`Metadata::string`].
    pub culture_index: u32,
    /// The assembly's public key, as an escaped string. Index into the string pool; read it with [`Metadata::string`].
    pub public_key_index: u32,
    /// The hash algorithm id (`AssemblyHashAlgorithm`).
    pub hash_alg: u32,
    /// The length of the assembly hash.
    pub hash_len: i32,
    /// `AssemblyFlags`, e.g. whether the public key is full or a token.
    pub flags: u32,
    /// `[major, minor, build, revision]`.
    pub version: [i32; 4],
    /// The last 8 bytes of the public key's hash; all zero for an unsigned assembly.
    pub public_key_token: [u8; 8],
}

/// `Il2CppTypeDefinition`: one type's name, flags, base type and the ranges
/// of its members in the other tables.
///
/// Each `*_start` indexes the matching [`Metadata`] table and pairs with its
/// `*_count`; [`Metadata::type_methods`] and [`Metadata::type_fields`] slice
/// them for you.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct TypeDefinition {
    /// The type's name, with the `` `N `` arity suffix for generics. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The type's namespace, empty for nested types and the global namespace. Index into the string pool; read it with [`Metadata::string`].
    pub namespace_index: u32,
    /// This type itself in the binary's `Il2CppType` table (see [`Binary::type_at`](crate::Binary::type_at)).
    pub byval_type_index: TypeIndex,
    /// The enclosing type, as a [`TypeIndex`], or -1 for a top-level type.
    pub declaring_type_index: TypeIndex,
    /// The base type, as a [`TypeIndex`], or -1 (`System.Object`, interfaces).
    pub parent_index: TypeIndex,
    /// For an enum, its underlying type as a [`TypeIndex`]; otherwise -1.
    ///
    /// v39 doesn't store it, so it's always -1 there.
    pub element_type_index: TypeIndex,
    /// Index into [`Metadata::generic_containers`] if the type is generic, or -1.
    pub generic_container_index: i32,
    /// `TypeAttributes`: visibility, layout, class semantics (class or interface), etc.
    pub flags: u32,
    /// Index into [`Metadata::fields`] of the first field.
    pub field_start: i32,
    /// Index into [`Metadata::methods`] of the first method.
    pub method_start: i32,
    /// Index into [`Metadata::events`] of the first event.
    pub event_start: i32,
    /// Index into [`Metadata::properties`] of the first property.
    pub property_start: i32,
    /// Index into [`Metadata::nested_types`] of the first nested type.
    pub nested_types_start: i32,
    /// Index into [`Metadata::interfaces`] of the first implemented interface.
    pub interfaces_start: i32,
    /// Index into the `vtable_methods` section of the first vtable slot.
    pub vtable_start: i32,
    /// Index into the `interface_offsets` section of the first interface's vtable offset.
    pub interface_offsets_start: i32,
    /// How many methods the type declares.
    pub method_count: u16,
    /// How many properties the type declares.
    pub property_count: u16,
    /// How many fields the type declares.
    pub field_count: u16,
    /// How many events the type declares.
    pub event_count: u16,
    /// How many types are nested directly in this one.
    pub nested_type_count: u16,
    /// How many vtable slots the type has.
    pub vtable_count: u16,
    /// How many interfaces the type implements directly.
    pub interfaces_count: u16,
    /// How many interface vtable offsets the type has.
    pub interface_offsets_count: u16,
    /// Packed flags (IL2CPP's `bitfield`): value type, enum, has finalizer, has cctor, blittable, and the packing size.
    pub bitfield: u32,
    /// The type's `TypeDef` metadata token in its image.
    pub token: u32,
}

/// `Il2CppMethodDefinition`: one method's name, signature and flags.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MethodDefinition {
    /// The method's name, e.g. `.ctor` or `Update`. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The type that declares the method.
    pub declaring_type: TypeDefinitionIndex,
    /// The return type, as a [`TypeIndex`].
    pub return_type: TypeIndex,
    /// Index into [`Metadata::parameters`] of the first parameter; see [`Metadata::method_parameters`].
    pub parameter_start: i32,
    /// Index into [`Metadata::generic_containers`] if the method is generic, or -1.
    pub generic_container_index: i32,
    /// The method's `MethodDef` metadata token in its image; its RID indexes the image's method pointers in [`CodeGenModule`](crate::binary::CodeGenModule).
    pub token: u32,
    /// `MethodAttributes`: visibility, `static`, `virtual`, `abstract`, etc.
    pub flags: u16,
    /// `MethodImplAttributes`: e.g. `InternalCall`, `Synchronized`.
    pub iflags: u16,
    /// The method's vtable slot, or `0xFFFF` if it has none.
    pub slot: u16,
    /// How many parameters the method takes, not counting `this`.
    pub parameter_count: u16,
}

/// `Il2CppFieldDefinition`: one field's name and type.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct FieldDefinition {
    /// The field's name. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The field's type, as a [`TypeIndex`]. Its `attrs` carry the field's `FieldAttributes` (e.g. `static`).
    pub type_index: TypeIndex,
    /// The field's `Field` metadata token in its image.
    pub token: u32,
}

/// `Il2CppParameterDefinition`: one method parameter's name and type.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ParameterDefinition {
    /// The parameter's name. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The parameter's `Param` metadata token in its image.
    pub token: u32,
    /// The parameter's type, as a [`TypeIndex`]. Its `attrs` carry the `ParamAttributes` (e.g. `out`).
    pub type_index: TypeIndex,
}

/// `Il2CppPropertyDefinition`: a property and its accessors.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct PropertyDefinition {
    /// The property's name. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// Method index relative to the declaring type's `method_start`, or -1.
    pub get: i32,
    /// The setter, as for `get`.
    pub set: i32,
    /// `PropertyAttributes`.
    pub attrs: u32,
    /// The property's `Property` metadata token in its image.
    pub token: u32,
}

/// `Il2CppEventDefinition`: an event and its accessors.
///
/// Each accessor is a method index relative to the declaring type's
/// `method_start`, or -1 if it has none.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct EventDefinition {
    /// The event's name. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The event's delegate type, as a [`TypeIndex`].
    pub type_index: TypeIndex,
    /// The `add` accessor.
    pub add: i32,
    /// The `remove` accessor.
    pub remove: i32,
    /// The `raise` accessor; C# never emits one, so usually -1.
    pub raise: i32,
    /// The event's `Event` metadata token in its image.
    pub token: u32,
}

/// `Il2CppGenericContainer`: the generic parameter list of a generic type or method.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct GenericContainer {
    /// A type definition index, or a method index when `is_method`.
    pub owner_index: i32,
    /// How many generic parameters it has.
    pub type_argc: i32,
    /// Whether the owner is a method rather than a type.
    pub is_method: bool,
    /// Index into [`Metadata::generic_parameters`] of the first parameter; see [`Metadata::generic_container_parameters`].
    pub generic_parameter_start: i32,
}

/// `Il2CppGenericParameter`: one generic parameter, e.g. the `T` of `List<T>`.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct GenericParameter {
    /// Index into [`Metadata::generic_containers`] of the container it belongs to.
    pub owner_index: i32,
    /// The parameter's name, e.g. `T`. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// Index into [`Metadata::generic_parameter_constraints`] of its first constraint.
    pub constraints_start: i16,
    /// How many type constraints it has.
    pub constraints_count: i16,
    /// Its position in the owner's parameter list, from 0.
    pub num: u16,
    /// `GenericParameterAttributes`: variance and `class` / `struct` / `new()` constraints.
    pub flags: u16,
}

/// `Il2CppFieldDefaultValue`: a constant value for a field, stored in the
/// default value data section.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct FieldDefaultValue {
    /// Index into [`Metadata::fields`] of the field it belongs to.
    pub field_index: i32,
    /// The constant's type, as a [`TypeIndex`], which says how to decode the data.
    pub type_index: TypeIndex,
    /// Where the value starts in the default value data; read it with [`Metadata::default_value_data`].
    pub data_index: i32,
}
