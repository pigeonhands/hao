//! A high level view of an Il2Cpp game: types, fields and methods by name,
//! with their types already resolved.
//!
//! [`Game`] owns the parsed metadata and binary; [`TypeView`], [`FieldView`],
//! [`MethodView`] and [`ParameterView`] are cheap borrowed views into it.
//!
//! ```no_run
//! use hao_il2cpp::Game;
//!
//! fn main() -> Result<(), hao_il2cpp::Error> {
//!     let game = Game::open("path/to/game")?;
//!     let player = game.find_type("PlayerController").expect("no such type");
//!     println!("{} : {:?}", player.full_name(), player.base_type_name());
//!     for field in player.fields() {
//!         println!("    {field}"); // `float speed`, `static int count = 3`
//!     }
//!     if let Some(update) = player.find_method("Update") {
//!         println!("Update is at {:#x?}", update.code_address());
//!     }
//!     Ok(())
//! }
//! ```

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use hao::dotnet::{
    entries::{ConstantValue, FieldSpecialName},
    md::streams::tables_stream::{FieldFlags, MethodFlags},
    signature::ElementType,
};

use crate::{
    binary::{Binary, Il2CppType},
    error::{Error, Result},
    generate::{generate, GeneratedAssembly},
    image_bytes::ImageBytes,
    image_index::ImageIndex,
    metadata::{
        FieldDefinition, Metadata, MethodDefinition, ParameterDefinition, PropertyDefinition,
        TypeDefinition, TypeDefinitionIndex,
    },
};

/// A Unity Il2Cpp game: its metadata and the type table from its binary.
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Game {
    metadata: Metadata,
    binary: Binary,
    image_bytes: ImageBytes,
    by_name: HashMap<String, TypeDefinitionIndex>,
    image_index: ImageIndex,
}

impl Game {
    /// Opens a game folder: the one holding `GameAssembly.so` (or
    /// `GameAssembly.dll`) and `<Game>_Data`.
    ///
    /// Fails with [`Error::NotFound`] if either file isn't there.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        let metadata = std::fs::read_dir(dir)?
            .filter_map(|e| {
                e.ok()
                    .map(|e| e.path().join("il2cpp_data/Metadata/global-metadata.dat"))
            })
            .find(|p| p.exists())
            .ok_or_else(|| {
                Error::NotFound(format!(
                    "*_Data/il2cpp_data/Metadata/global-metadata.dat in {}",
                    dir.display()
                ))
            })?;
        let binary = ["GameAssembly.so", "GameAssembly.dll"]
            .iter()
            .map(|name| dir.join(name))
            .find(|p| p.exists())
            .ok_or_else(|| Error::NotFound(format!("GameAssembly in {}", dir.display())))?;
        Self::from_files(metadata, binary)
    }

    /// Opens a `global-metadata.dat` and its `GameAssembly` binary.
    pub fn from_files(metadata: impl AsRef<Path>, binary: impl AsRef<Path>) -> Result<Self> {
        Self::from_bytes(std::fs::read(metadata)?, &std::fs::read(binary)?)
    }

    /// Reads a game from the contents of its `global-metadata.dat` and `GameAssembly`,
    /// e.g. files uploaded to a web page.
    pub fn from_bytes(metadata: Vec<u8>, binary_bytes: &[u8]) -> Result<Self> {
        let metadata = Metadata::parse(metadata)?;
        // pewter detects ELF (`GameAssembly.so`) or PE (`GameAssembly.dll`).
        let image = pewter::image::AnyImage::load(binary_bytes)
            .map_err(|e| Error::Binary(format!("{:?}", e)))?;
        let binary = Binary::read(&image, &metadata)?;
        let image_bytes = ImageBytes::from_image(image, binary_bytes);
        Ok(Self::from_parts(metadata, binary, image_bytes))
    }

    /// Builds a game from metadata and a binary you've already read.
    ///
    /// Without the binary's bytes, [`bytes_at`](Self::bytes_at) returns `None`;
    /// use [`new_with_image`](Self::new_with_image) to keep them.
    pub fn new(metadata: Metadata, binary: Binary) -> Self {
        Self::new_with_image(metadata, binary, Vec::new())
    }

    /// Like [`new`](Self::new), also keeping the binary's file contents for
    /// [`bytes_at`](Self::bytes_at).
    pub fn new_with_image(metadata: Metadata, binary: Binary, image_bytes: Vec<u8>) -> Self {
        Self::from_parts(metadata, binary, ImageBytes::parse(image_bytes))
    }

    fn from_parts(metadata: Metadata, binary: Binary, image_bytes: ImageBytes) -> Self {
        let by_name = (0..metadata.type_definitions.len() as TypeDefinitionIndex)
            .map(|i| (metadata.type_full_name(i), i))
            .collect();
        let image_index = ImageIndex::of_game(&metadata, &binary);
        Self {
            metadata,
            binary,
            image_bytes,
            by_name,
            image_index,
        }
    }

    /// The parsed `global-metadata.dat`, for what the views don't cover.
    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    /// The decoded type and code tables of `GameAssembly`.
    pub fn binary(&self) -> &Binary {
        &self.binary
    }

    /// Every type definition in the game.
    pub fn types(&self) -> impl Iterator<Item = TypeView<'_>> {
        (0..self.metadata.type_definitions.len() as TypeDefinitionIndex)
            .map(|index| TypeView { game: self, index })
    }

    /// Finds a type by its full name (`Namespace.Name`, `Outer/Nested`, `List`1`).
    pub fn find_type(&self, full_name: &str) -> Option<TypeView<'_>> {
        self.by_name.get(full_name).map(|index| TypeView {
            game: self,
            index: *index,
        })
    }

    /// The assembly names in the game, e.g. `Assembly-CSharp.dll`.
    pub fn image_names(&self) -> impl Iterator<Item = &str> {
        self.metadata
            .images
            .iter()
            .map(|i| self.metadata.image_name(i))
    }

    /// Builds a declaration assembly for every image.
    pub fn generate(&self) -> Result<Vec<GeneratedAssembly>> {
        generate(&self.metadata, &self.binary)
    }

    /// Generates the declaration assemblies and writes them to `dir`, returning their paths.
    pub fn write_assemblies(&self, dir: impl AsRef<Path>) -> Result<Vec<PathBuf>> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;
        self.generate()?
            .into_iter()
            .map(|assembly| {
                let path = dir.join(&assembly.file_name);
                assembly.module.write_to_path(&path)?;
                Ok(path)
            })
            .collect()
    }

    fn type_name(&self, index: i32) -> String {
        self.binary
            .type_at(index)
            .map(|t| t.name(&self.metadata))
            .unwrap_or_else(|| format!("<type {}>", index))
    }

    /// Reads raw bytes from the game binary at a virtual address, or `None` if
    /// it's unmapped or the game was built without the binary's bytes.
    pub fn bytes_at(&self, vaddr: u64, len: usize) -> Option<Vec<u8>> {
        self.image_bytes.read(vaddr, len).map(<[u8]>::to_vec)
    }

    /// Looks up the native code address of a method definition, or `None` if
    /// it has no code (abstract, generic or stripped) or `CodeRegistration`
    /// wasn't found.
    pub fn method_pointer(&self, method: &MethodDefinition) -> Option<u64> {
        let image = self.image_index.image_of_type(method.declaring_type)?;
        let module = self.image_index.module_of_image(image)?;
        self.binary.method_pointer_in_module(module, method.token)
    }
}

/// A type definition in a [`Game`], from [`Game::types`] or [`Game::find_type`].
#[derive(Clone, Copy)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct TypeView<'g> {
    game: &'g Game,
    index: TypeDefinitionIndex,
}

impl<'g> TypeView<'g> {
    /// The type's index into [`Metadata::type_definitions`].
    pub fn index(&self) -> TypeDefinitionIndex {
        self.index
    }

    /// The raw metadata record behind this view.
    pub fn definition(&self) -> &'g TypeDefinition {
        &self.game.metadata.type_definitions[self.index as usize]
    }

    /// The type's own name, e.g. `List`1`; see [`full_name`](Self::full_name)
    /// for the qualified one.
    pub fn name(&self) -> &'g str {
        self.game.metadata.string(self.definition().name_index)
    }

    /// The type's namespace; empty for nested types and the global namespace.
    pub fn namespace(&self) -> &'g str {
        self.game.metadata.string(self.definition().namespace_index)
    }

    /// `Namespace.Name`, with `/` separating nested types.
    pub fn full_name(&self) -> String {
        self.game.metadata.type_full_name(self.index)
    }

    /// The assembly the type is in, e.g. `Assembly-CSharp.dll`.
    pub fn image_name(&self) -> &'g str {
        let metadata = &self.game.metadata;
        self.game
            .image_index
            .image_of_type(self.index)
            .map_or("", |image| metadata.image_name(&metadata.images[image]))
    }

    /// `TypeAttributes` flags.
    pub fn flags(&self) -> u32 {
        self.definition().flags
    }

    /// The base type, e.g. `UnityEngine.MonoBehaviour`.
    pub fn base_type_name(&self) -> Option<String> {
        let parent = self.definition().parent_index;
        (parent >= 0).then(|| self.game.type_name(parent))
    }

    /// The type this one is nested in, if any.
    pub fn declaring_type(&self) -> Option<TypeView<'g>> {
        self.game
            .metadata
            .declaring_type_definition(self.index)
            .map(|index| TypeView {
                game: self.game,
                index,
            })
    }

    /// The types nested directly in this one. Entries of the nested type list
    /// that are out of range or settled under another declaring type (see
    /// [`declaring_type`](Self::declaring_type)) are skipped.
    pub fn nested_types(&self) -> impl Iterator<Item = TypeView<'g>> + 'g {
        let def = self.definition();
        let start = def.nested_types_start.max(0) as usize;
        let game = self.game;
        let parent = self.index;
        game.metadata
            .nested_types
            .get(start..start + def.nested_type_count as usize)
            .unwrap_or(&[])
            .iter()
            .filter(move |index| game.metadata.declaring_type_definition(**index) == Some(parent))
            .map(move |index| TypeView {
                game,
                index: *index,
            })
    }

    /// The fields the type declares, static and instance, in declaration order.
    pub fn fields(&self) -> impl Iterator<Item = FieldView<'g>> + 'g {
        let game = self.game;
        let start = self.definition().field_start;
        game.metadata
            .type_fields(self.definition())
            .iter()
            .enumerate()
            .map(move |(i, field)| FieldView {
                game,
                index: start + i as i32,
                field,
            })
    }

    /// For an enum type, each member's `(name, value)`; empty otherwise. The
    /// synthetic `value__` field is skipped.
    pub fn enum_values(&self) -> Vec<(&'g str, i64)> {
        self.fields()
            .filter(|f| f.special_name() != Some(FieldSpecialName::Value))
            .filter_map(|f| Some((f.name(), f.constant()?.as_i64()?)))
            .collect()
    }

    /// The methods the type declares, including constructors (`.ctor`,
    /// `.cctor`) and accessors.
    pub fn methods(&self) -> impl Iterator<Item = MethodView<'g>> + 'g {
        let game = self.game;
        game.metadata
            .type_methods(self.definition())
            .iter()
            .map(move |method| MethodView { game, method })
    }

    /// The properties the type declares, in declaration order.
    ///
    /// ```no_run
    /// fn main() -> Result<(), hao_il2cpp::Error> {
    ///     let game = hao_il2cpp::Game::open("path/to/Game")?;
    ///     let player = game.find_type("Player").unwrap();
    ///     for property in player.properties() {
    ///         let getter = property.getter().map(|m| m.name());
    ///         println!("{} (get: {getter:?})", property.name());
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn properties(&self) -> impl Iterator<Item = PropertyView<'g>> + 'g {
        let game = self.game;
        let owner = self.definition();
        game.metadata
            .type_properties(owner)
            .iter()
            .map(move |property| PropertyView {
                game,
                owner,
                property,
            })
    }

    /// The interfaces the type implements directly, as C#-like names
    /// (`IEnumerable<int>`), in declaration order. Interfaces inherited from a
    /// base type or another interface aren't listed.
    pub fn interface_names(&self) -> Vec<String> {
        self.game
            .metadata
            .type_interfaces(self.definition())
            .iter()
            .map(|&index| self.game.type_name(index))
            .collect()
    }

    /// The field called `name`, if the type declares one.
    pub fn find_field(&self, name: &str) -> Option<FieldView<'g>> {
        self.fields().find(|f| f.name() == name)
    }

    /// The first method called `name`. Use [`TypeView::methods`] to see all overloads.
    pub fn find_method(&self, name: &str) -> Option<MethodView<'g>> {
        self.methods().find(|m| m.name() == name)
    }
}

impl std::fmt::Debug for TypeView<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TypeView({})", self.full_name())
    }
}

/// A field of a [`TypeView`]. Its `Display` is C#-like: `static int count = 3`.
#[derive(Clone, Copy)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct FieldView<'g> {
    game: &'g Game,
    /// The field's global index, matched against the constant-value table.
    index: i32,
    field: &'g FieldDefinition,
}

impl<'g> FieldView<'g> {
    /// The field's name.
    pub fn name(&self) -> &'g str {
        self.game.metadata.string(self.field.name_index)
    }

    /// The runtime-special meaning of this field's name, if any (`value__`).
    pub fn special_name(&self) -> Option<FieldSpecialName> {
        self.name().parse().ok()
    }

    /// The field's type from the binary's type table, or `None` if its index
    /// is out of range.
    pub fn ty(&self) -> Option<&'g Il2CppType> {
        self.game.binary.type_at(self.field.type_index)
    }

    /// A C#-like type name, e.g. `List<int>`.
    pub fn type_name(&self) -> String {
        self.game.type_name(self.field.type_index)
    }

    /// Whether the field is `static` (from its type's `FieldAttributes`).
    pub fn is_static(&self) -> bool {
        self.ty()
            .is_some_and(|t| FieldFlags::from_bits_retain(t.attrs).contains(FieldFlags::Static))
    }

    /// The field's compile-time constant, if it has one (enum members and
    /// `const` fields). The common case is an enum member's integer value.
    pub fn constant(&self) -> Option<ConstantValue> {
        let value = self.game.metadata.field_default_value(self.index)?;
        let code = match &self.game.binary.type_at(value.type_index)?.kind {
            crate::binary::TypeKind::Primitive(code) => *code,
            _ => return None,
        };
        decode_constant(
            code as u8,
            self.game.metadata.default_value_data(value.data_index),
        )
    }
}

/// Decodes an il2cpp default-value blob (ECMA element type `code`) into a typed
/// [`ConstantValue`]. The blob is il2cpp's own wire layout: little-endian scalars
/// and a length-prefixed UTF-8 string (unlike hao's UTF-16 `Constant` blob).
fn decode_constant(code: u8, bytes: &[u8]) -> Option<ConstantValue> {
    fn le<const N: usize>(bytes: &[u8]) -> Option<[u8; N]> {
        bytes.get(..N)?.try_into().ok()
    }
    Some(match ElementType::from_repr(code)? {
        ElementType::Boolean => ConstantValue::Bool(*bytes.first()? != 0),
        ElementType::Char => ConstantValue::Char(u16::from_le_bytes(le(bytes)?)),
        ElementType::I1 => ConstantValue::I1(*bytes.first()? as i8),
        ElementType::U1 => ConstantValue::U1(*bytes.first()?),
        ElementType::I2 => ConstantValue::I2(i16::from_le_bytes(le(bytes)?)),
        ElementType::U2 => ConstantValue::U2(u16::from_le_bytes(le(bytes)?)),
        ElementType::I4 => ConstantValue::I4(i32::from_le_bytes(le(bytes)?)),
        ElementType::U4 => ConstantValue::U4(u32::from_le_bytes(le(bytes)?)),
        ElementType::I8 => ConstantValue::I8(i64::from_le_bytes(le(bytes)?)),
        ElementType::U8 => ConstantValue::U8(u64::from_le_bytes(le(bytes)?)),
        ElementType::R4 => ConstantValue::R4(f32::from_le_bytes(le(bytes)?)),
        ElementType::R8 => ConstantValue::R8(f64::from_le_bytes(le(bytes)?)),
        ElementType::String => {
            let len = usize::try_from(i32::from_le_bytes(le(bytes)?)).ok()?;
            ConstantValue::String(String::from_utf8_lossy(bytes.get(4..4 + len)?).into_owned())
        }
        _ => return None,
    })
}

impl std::fmt::Display for FieldView<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_static() {
            write!(f, "static ")?;
        }
        write!(f, "{} {}", self.type_name(), self.name())?;
        if let Some(constant) = self.constant() {
            write!(f, " = {constant}")?;
        }
        Ok(())
    }
}

/// A method of a [`TypeView`]. Its `Display` is a C#-like signature:
/// `static string Concat(string str0, string str1)`.
#[derive(Clone, Copy)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MethodView<'g> {
    game: &'g Game,
    method: &'g MethodDefinition,
}

/// A property of a [`TypeView`]: its name and accessor methods.
#[derive(Clone, Copy)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct PropertyView<'g> {
    game: &'g Game,
    /// The declaring type, whose method range the accessor indices are relative to.
    owner: &'g TypeDefinition,
    property: &'g PropertyDefinition,
}

impl<'g> PropertyView<'g> {
    /// The raw metadata record behind this view, e.g. for its token or attributes.
    pub fn definition(&self) -> &'g PropertyDefinition {
        self.property
    }

    /// The property's name.
    pub fn name(&self) -> &'g str {
        self.game.metadata.string(self.property.name_index)
    }

    /// The `get` accessor, if it has one.
    pub fn getter(&self) -> Option<MethodView<'g>> {
        self.accessor(self.property.get)
    }

    /// The `set` accessor, if it has one.
    pub fn setter(&self) -> Option<MethodView<'g>> {
        self.accessor(self.property.set)
    }

    /// An accessor by its index into the declaring type's methods (-1 for none).
    fn accessor(&self, index: i32) -> Option<MethodView<'g>> {
        let index = usize::try_from(index).ok()?;
        let method = self.game.metadata.type_methods(self.owner).get(index)?;
        Some(MethodView {
            game: self.game,
            method,
        })
    }
}

impl std::fmt::Debug for PropertyView<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PropertyView({})", self.name())
    }
}

/// A parameter of a [`MethodView`].
#[derive(Clone, Copy)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ParameterView<'g> {
    game: &'g Game,
    parameter: &'g ParameterDefinition,
}

impl<'g> ParameterView<'g> {
    /// The parameter's name.
    pub fn name(&self) -> &'g str {
        self.game.metadata.string(self.parameter.name_index)
    }

    /// The parameter's type from the binary's type table; `byref` is set for
    /// `ref` / `out` parameters.
    pub fn ty(&self) -> Option<&'g Il2CppType> {
        self.game.binary.type_at(self.parameter.type_index)
    }

    /// A C#-like type name, e.g. `ref int`.
    pub fn type_name(&self) -> String {
        self.game.type_name(self.parameter.type_index)
    }
}

impl<'g> MethodView<'g> {
    /// The raw metadata record behind this view, e.g. for its token or flags.
    pub fn definition(&self) -> &'g MethodDefinition {
        self.method
    }

    /// The method's name, e.g. `Update` or `.ctor`.
    pub fn name(&self) -> &'g str {
        self.game.metadata.string(self.method.name_index)
    }

    /// Whether the method is `static` (takes no `this`).
    pub fn is_static(&self) -> bool {
        MethodFlags::from_bits_retain(self.method.flags).contains(MethodFlags::Static)
    }

    /// The return type from the binary's type table.
    pub fn return_type(&self) -> Option<&'g Il2CppType> {
        self.game.binary.type_at(self.method.return_type)
    }

    /// A C#-like return type name, e.g. `void` or `List<int>`.
    pub fn return_type_name(&self) -> String {
        self.game.type_name(self.method.return_type)
    }

    /// The parameters in order, not counting `this`.
    pub fn parameters(&self) -> impl Iterator<Item = ParameterView<'g>> + 'g {
        let game = self.game;
        game.metadata
            .method_parameters(self.method)
            .iter()
            .map(move |parameter| ParameterView { game, parameter })
    }

    /// The types of the parameters, e.g. `["string", "string"]`.
    pub fn parameter_type_names(&self) -> Vec<String> {
        self.parameters().map(|p| p.type_name()).collect()
    }

    /// The native code address of this method in the game binary, if known.
    pub fn code_address(&self) -> Option<u64> {
        self.game.method_pointer(self.method)
    }
}

impl std::fmt::Display for MethodView<'_> {
    /// `static string Concat(string str0, string str1)`
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_static() {
            write!(f, "static ")?;
        }
        let params: Vec<String> = self
            .parameters()
            .map(|p| format!("{} {}", p.type_name(), p.name()))
            .collect();
        write!(
            f,
            "{} {}({})",
            self.return_type_name(),
            self.name(),
            params.join(", ")
        )
    }
}
