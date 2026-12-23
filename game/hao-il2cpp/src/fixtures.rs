//! A small Il2Cpp game built in code, for tests: [`GameFixture`] makes the
//! contents of a `global-metadata.dat` and a `GameAssembly.so` that
//! [`Game::from_bytes`] (or [`Game::open`], from a folder) reads like a real
//! game's. Behind the `test-fixtures` feature.
//!
//! ```
//! use hao::dotnet::{
//!     md::streams::tables_stream::{FieldFlags, MethodFlags},
//!     signature::PrimitiveType,
//! };
//! use hao_il2cpp::fixtures::{FixtureType, GameFixture};
//!
//! fn main() -> Result<(), hao_il2cpp::Error> {
//!     let mut fixture = GameFixture::new("Game.dll");
//!     let player = fixture.add_class("Game", "Player");
//!     fixture.add_field(
//!         player,
//!         "health",
//!         FieldFlags::Private,
//!         FixtureType::Primitive(PrimitiveType::I4),
//!     );
//!     fixture.add_method(
//!         player,
//!         "Heal",
//!         MethodFlags::Public,
//!         FixtureType::Primitive(PrimitiveType::Void),
//!         &[("amount", FixtureType::Primitive(PrimitiveType::I4))],
//!     );
//!
//!     let game = fixture.game()?;
//!     let player = game.find_type("Game.Player").unwrap();
//!     assert_eq!(player.find_field("health").unwrap().to_string(), "int health");
//!     let heal = player.find_method("Heal").unwrap();
//!     assert_eq!(heal.to_string(), "void Heal(int amount)");
//!     // Its code is one `ret`.
//!     let code = heal.code_address().unwrap();
//!     assert_eq!(game.bytes_at(code, 1), Some(vec![0xC3]));
//!     Ok(())
//! }
//! ```
//!
//! The metadata is version 29 and the binary a 64-bit little-endian ELF: a
//! data segment with the `Il2CppType` table, the metadata registration and
//! the code registration, and a code segment with one `ret` per method that
//! has code. There is one image, and no generics, properties, events,
//! interfaces or default values.

use std::path::Path;

use hao::dotnet::{
    md::streams::tables_stream::{FieldFlags, MethodFlags},
    signature::{ElementType, PrimitiveType},
};

use crate::{
    error::{Error, Result},
    metadata::TypeDefinitionIndex,
    test_support::{metadata_bytes, words, Section},
    Game,
};

/// The type of a field, parameter or return value in a [`GameFixture`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixtureType {
    /// `void`, `int`, `string`, `object` and the other built in types.
    Primitive(PrimitiveType),
    /// A class of the fixture, as [`GameFixture::add_class`] returned it.
    Class(TypeDefinitionIndex),
    /// A value type of the fixture, as [`GameFixture::add_value_type`]
    /// returned it.
    ValueType(TypeDefinitionIndex),
    /// A single-dimension array of the type (`T[]`).
    SzArray(Box<FixtureType>),
    /// The type passed by reference (`ref T`).
    ByReference(Box<FixtureType>),
}

struct FixtureField {
    name: u32,
    flags: FieldFlags,
    field_type: FixtureType,
}

struct FixtureMethod {
    name: u32,
    flags: MethodFlags,
    return_type: FixtureType,
    parameters: Vec<(u32, FixtureType)>,
}

struct FixtureTypeDefinition {
    name: u32,
    namespace: u32,
    is_value_type: bool,
    parent: Option<TypeDefinitionIndex>,
    fields: Vec<FixtureField>,
    methods: Vec<FixtureMethod>,
}

/// An Il2Cpp game described in code. Add types, fields and methods, then
/// take the game ([`game`](Self::game)), the two files' contents
/// ([`metadata_bytes`](Self::metadata_bytes),
/// [`binary_bytes`](Self::binary_bytes)) or a game folder
/// ([`write_to`](Self::write_to)).
pub struct GameFixture {
    /// The string heap; index 0 is the empty string.
    strings: Vec<u8>,
    image_name: String,
    /// The image's and the assembly's names, in the string heap.
    image_name_index: u32,
    assembly_name_index: u32,
    types: Vec<FixtureTypeDefinition>,
}

/// Where the data segment is loaded. Above 4 GiB, so that no count or index
/// in it reads as an address in it.
const DATA_ADDRESS: u64 = 0x1_0000_0000;
/// Where the code segment is loaded.
const CODE_ADDRESS: u64 = 0x2_0000_0000;
/// Bytes between one method's code and the next.
const CODE_STRIDE: u64 = 16;

impl GameFixture {
    /// A game with one image named `image_name` (e.g. `Game.dll`) and no
    /// types yet. A game needs at least one type to be read.
    pub fn new(image_name: &str) -> Self {
        let mut fixture = Self {
            strings: vec![0],
            image_name: image_name.to_owned(),
            image_name_index: 0,
            assembly_name_index: 0,
            types: Vec::new(),
        };
        fixture.image_name_index = fixture.string(image_name);
        fixture.assembly_name_index = fixture.string(
            image_name
                .rsplit_once('.')
                .map_or(image_name, |(stem, _)| stem),
        );
        fixture
    }

    /// Adds `value` to the string heap and returns its index.
    fn string(&mut self, value: &str) -> u32 {
        let index = self.strings.len() as u32;
        self.strings.extend_from_slice(value.as_bytes());
        self.strings.push(0);
        index
    }

    fn add_type(
        &mut self,
        namespace: &str,
        name: &str,
        is_value_type: bool,
    ) -> TypeDefinitionIndex {
        let definition = FixtureTypeDefinition {
            name: self.string(name),
            namespace: self.string(namespace),
            is_value_type,
            parent: None,
            fields: Vec::new(),
            methods: Vec::new(),
        };
        self.types.push(definition);
        (self.types.len() - 1) as TypeDefinitionIndex
    }

    /// Adds a class `namespace.name` with no base class, and returns its
    /// index among the game's type definitions.
    pub fn add_class(&mut self, namespace: &str, name: &str) -> TypeDefinitionIndex {
        self.add_type(namespace, name, false)
    }

    /// Adds a value type `namespace.name`, and returns its index among the
    /// game's type definitions.
    pub fn add_value_type(&mut self, namespace: &str, name: &str) -> TypeDefinitionIndex {
        self.add_type(namespace, name, true)
    }

    /// The definition at `index`, which must be one this fixture returned.
    fn definition(&mut self, index: TypeDefinitionIndex) -> &mut FixtureTypeDefinition {
        let count = self.types.len();
        usize::try_from(index)
            .ok()
            .and_then(|index| self.types.get_mut(index))
            .unwrap_or_else(|| panic!("type {index} is not one of this fixture's {count}"))
    }

    /// Makes `base_class` the base class of `derived`.
    ///
    /// # Panics
    /// If either is not a type of this fixture.
    pub fn set_base_class(
        &mut self,
        derived: TypeDefinitionIndex,
        base_class: TypeDefinitionIndex,
    ) {
        self.definition(base_class);
        self.definition(derived).parent = Some(base_class);
    }

    /// Adds a field to `declaring_type`. `flags` are the field's attributes;
    /// [`FieldFlags::Static`] makes it static.
    ///
    /// # Panics
    /// If `declaring_type` is not a type of this fixture.
    pub fn add_field(
        &mut self,
        declaring_type: TypeDefinitionIndex,
        name: &str,
        flags: FieldFlags,
        field_type: FixtureType,
    ) {
        let name = self.string(name);
        self.definition(declaring_type).fields.push(FixtureField {
            name,
            flags,
            field_type,
        });
    }

    /// Adds a method to `declaring_type`, with `parameters` as name and type
    /// each, and returns its metadata token. `flags` are the method's
    /// attributes: [`MethodFlags::Static`] makes it static, and
    /// [`MethodFlags::Abstract`] leaves it without code. Any other method's
    /// code is a single `ret`.
    ///
    /// # Panics
    /// If `declaring_type` is not a type of this fixture.
    pub fn add_method(
        &mut self,
        declaring_type: TypeDefinitionIndex,
        name: &str,
        flags: MethodFlags,
        return_type: FixtureType,
        parameters: &[(&str, FixtureType)],
    ) -> u32 {
        let name = self.string(name);
        let parameters = parameters
            .iter()
            .map(|(name, parameter_type)| (self.string(name), parameter_type.clone()))
            .collect();
        // Methods are numbered type by type, in the order the types were
        // added: one added to an earlier type moves the later ones up.
        self.definition(declaring_type).methods.push(FixtureMethod {
            name,
            flags,
            return_type,
            parameters,
        });
        let before: usize = self.types[..declaring_type as usize]
            .iter()
            .map(|definition| definition.methods.len())
            .sum();
        METHOD_TOKEN + (before + self.types[declaring_type as usize].methods.len()) as u32
    }

    /// The contents of the game's `global-metadata.dat` (version 29).
    pub fn metadata_bytes(&self) -> Vec<u8> {
        self.build().metadata
    }

    /// The contents of the game's `GameAssembly.so` (an x86-64 ELF).
    pub fn binary_bytes(&self) -> Vec<u8> {
        self.build().binary
    }

    /// The game, read from the two files' contents by [`Game::from_bytes`].
    /// A fixture with no types is an [`Error::Binary`]: a real game's
    /// registration is found by its type count.
    pub fn game(&self) -> Result<Game> {
        if self.types.is_empty() {
            return Err(Error::Binary(
                "a game fixture needs at least one type".into(),
            ));
        }
        let built = self.build();
        Game::from_bytes(built.metadata, &built.binary)
    }

    /// Writes the game as a folder [`Game::open`] reads: `GameAssembly.so`
    /// and `Game_Data/il2cpp_data/Metadata/global-metadata.dat` under `dir`,
    /// which is created if it is not there.
    pub fn write_to(&self, dir: impl AsRef<Path>) -> std::io::Result<()> {
        let dir = dir.as_ref();
        let built = self.build();
        let metadata_dir = dir.join("Game_Data/il2cpp_data/Metadata");
        std::fs::create_dir_all(&metadata_dir)?;
        std::fs::write(metadata_dir.join("global-metadata.dat"), built.metadata)?;
        std::fs::write(dir.join("GameAssembly.so"), built.binary)
    }

    fn build(&self) -> BuiltGame {
        let mut binary_types = TypeTable::default();
        // A type definition's own type has the definition's index.
        for (index, definition) in self.types.iter().enumerate() {
            let own = if definition.is_value_type {
                FixtureType::ValueType(index as TypeDefinitionIndex)
            } else {
                FixtureType::Class(index as TypeDefinitionIndex)
            };
            binary_types.add(&own, 0);
        }

        let (mut type_definitions, mut fields, mut methods, mut parameters) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut field_count, mut method_count, mut parameter_count) = (0u32, 0u32, 0u32);
        let mut has_code = Vec::new();
        for (index, definition) in self.types.iter().enumerate() {
            let (field_start, method_start) = (field_count, method_count);
            for field in &definition.fields {
                field_count += 1;
                let type_index = binary_types.add(&field.field_type, field.flags.bits());
                fields.extend(words(&[field.name, type_index, FIELD_TOKEN + field_count]));
            }
            for method in &definition.methods {
                method_count += 1;
                let parameter_start = parameter_count;
                for (name, parameter_type) in &method.parameters {
                    parameter_count += 1;
                    let type_index = binary_types.add(parameter_type, 0);
                    parameters.extend(words(&[
                        *name,
                        PARAMETER_TOKEN + parameter_count,
                        type_index,
                    ]));
                }
                methods.extend(words(&[
                    method.name,
                    index as u32,
                    binary_types.add(&method.return_type, 0),
                    parameter_start,
                    u32::MAX, // no generic container
                    METHOD_TOKEN + method_count,
                ]));
                // flags, implementation flags, vtable slot, parameter count
                for value in [
                    method.flags.bits(),
                    0,
                    u16::MAX,
                    method.parameters.len() as u16,
                ] {
                    methods.extend_from_slice(&value.to_le_bytes());
                }
                has_code.push(!method.flags.contains(MethodFlags::Abstract));
            }
            let parent = match definition.parent {
                Some(parent) => parent as u32,
                None => u32::MAX,
            };
            type_definitions.extend(words(&[
                definition.name,
                definition.namespace,
                index as u32, // its own type
                u32::MAX,     // no declaring type
                parent,
                u32::MAX, // no element type
                u32::MAX, // no generic container
                0,        // flags
                field_start,
                method_start,
                0, // events
                0, // properties
                0, // nested types
                0, // interfaces
                0, // vtable
                0, // interface offsets
            ]));
            // method, property, field, event, nested type, vtable,
            // interfaces, interface offsets counts
            for count in [
                definition.methods.len() as u16,
                0,
                definition.fields.len() as u16,
                0,
                0,
                0,
                0,
                0,
            ] {
                type_definitions.extend_from_slice(&count.to_le_bytes());
            }
            let value_type_bit = u32::from(definition.is_value_type);
            type_definitions.extend(words(&[value_type_bit, TYPE_TOKEN + index as u32 + 1]));
        }

        let type_count = self.types.len() as u32;
        let image = words(&[
            self.image_name_index,
            0, // its assembly
            0, // first type
            type_count,
            0,        // exported types
            0,        // exported type count
            u32::MAX, // no entry point
            0,        // token
            0,        // custom attributes
            0,        // custom attribute count
        ]);
        let mut assembly = words(&[0, 0, 0, 0, self.assembly_name_index, 0, 0, 0, 0, 0]);
        assembly.extend(words(&[1, 0, 0, 0])); // version
        assembly.extend_from_slice(&[0; 8]); // public key token
        let metadata = metadata_bytes(
            29,
            &[
                Section::new("string", self.strings.clone(), 0),
                Section::new("methods", methods, 0),
                Section::new("parameters", parameters, 0),
                Section::new("fields", fields, 0),
                Section::new("type_definitions", type_definitions, 0),
                Section::new("images", image, 0),
                Section::new("assemblies", assembly, 0),
            ],
        );

        let binary = elf_binary(&binary_types, self.types.len(), &self.image_name, &has_code);
        BuiltGame { metadata, binary }
    }
}

const TYPE_TOKEN: u32 = 0x0200_0000;
const FIELD_TOKEN: u32 = 0x0400_0000;
const METHOD_TOKEN: u32 = 0x0600_0000;
const PARAMETER_TOKEN: u32 = 0x0800_0000;

struct BuiltGame {
    metadata: Vec<u8>,
    binary: Vec<u8>,
}

/// The binary's `Il2CppType` table: the types metadata refers to by index,
/// and the element types those are made of.
#[derive(Default)]
struct TypeTable {
    /// The types in the pointer table, in index order.
    indexed: Vec<TypeRecord>,
    /// Element types, which only other types point to.
    elements: Vec<TypeRecord>,
}

/// One `Il2CppType`: its data word, or the element type it points to, and
/// its attribute, element type and by-reference bits.
struct TypeRecord {
    data: TypeData,
    bits: u32,
}

enum TypeData {
    Word(u64),
    /// An index into [`TypeTable::elements`].
    Element(usize),
}

impl TypeTable {
    /// Adds `fixture_type` with the attributes `attrs` to the pointer table
    /// and returns its index there.
    fn add(&mut self, fixture_type: &FixtureType, attrs: u16) -> u32 {
        let record = self.record(fixture_type, attrs, false);
        self.indexed.push(record);
        (self.indexed.len() - 1) as u32
    }

    fn record(&mut self, fixture_type: &FixtureType, attrs: u16, by_reference: bool) -> TypeRecord {
        let bits = |element: u8| {
            u32::from(attrs) | u32::from(element) << 16 | u32::from(by_reference) << 29
        };
        match fixture_type {
            FixtureType::Primitive(primitive) => TypeRecord {
                data: TypeData::Word(0),
                bits: bits(*primitive as u8),
            },
            FixtureType::Class(index) => TypeRecord {
                data: TypeData::Word(*index as u64),
                bits: bits(ElementType::Class as u8),
            },
            FixtureType::ValueType(index) => TypeRecord {
                data: TypeData::Word(*index as u64),
                bits: bits(ElementType::ValueType as u8),
            },
            FixtureType::SzArray(element) => {
                let element = self.record(element, 0, false);
                self.elements.push(element);
                TypeRecord {
                    data: TypeData::Element(self.elements.len() - 1),
                    bits: bits(ElementType::SzArray as u8),
                }
            }
            FixtureType::ByReference(referenced) => self.record(referenced, attrs, true),
        }
    }
}

/// Bytes at an address, appended to in address order.
struct Segment {
    address: u64,
    bytes: Vec<u8>,
}

impl Segment {
    /// The address the next bytes will be at, once aligned to eight.
    fn here(&mut self) -> u64 {
        self.bytes.resize(self.bytes.len().next_multiple_of(8), 0);
        self.address + self.bytes.len() as u64
    }

    fn words(&mut self, values: &[u64]) -> u64 {
        let address = self.here();
        for value in values {
            self.bytes.extend_from_slice(&value.to_le_bytes());
        }
        address
    }
}

/// An x86-64 ELF with the registrations a game binary has for `types`,
/// `type_definition_count` type definitions and one image whose methods, in
/// token order, have code or not as `has_code` says.
fn elf_binary(
    types: &TypeTable,
    type_definition_count: usize,
    image_name: &str,
    has_code: &[bool],
) -> Vec<u8> {
    let mut data = Segment {
        address: DATA_ADDRESS,
        // The registration is looked for past the start of a segment.
        bytes: vec![0; 16 * 8],
    };

    // `Il2CppType`s, 16 bytes each: the elements first, at known addresses.
    let elements_address = data.here();
    let element_address = |index: usize| elements_address + 16 * index as u64;
    let record_words = |record: &TypeRecord| {
        let data_word = match record.data {
            TypeData::Word(word) => word,
            TypeData::Element(index) => element_address(index),
        };
        [data_word, u64::from(record.bits)]
    };
    for record in &types.elements {
        data.words(&record_words(record));
    }
    let indexed: Vec<u64> = types
        .indexed
        .iter()
        .map(|record| data.words(&record_words(record)))
        .collect();
    let type_pointers = data.words(&indexed);

    // Per type definition: no field offsets, and one shared record of sizes.
    let sizes = data.words(&[0, 0]);
    let field_offsets = data.words(&vec![0; type_definition_count]);
    let type_definition_sizes = data.words(&vec![sizes; type_definition_count]);
    // `Il2CppMetadataRegistration`: seven tables as count and address.
    let count = type_definition_count as u64;
    data.words(&[
        0,
        0, // generic classes
        0,
        0, // generic instances
        0,
        0, // generic method table
        indexed.len() as u64,
        type_pointers,
        0,
        0, // method specs
        count,
        field_offsets,
        count,
        type_definition_sizes,
    ]);

    // One `Il2CppCodeGenModule`: its name, and a code address per method.
    let name_address = data.here();
    data.bytes.extend_from_slice(image_name.as_bytes());
    data.bytes.push(0);
    let mut code = Vec::new();
    let method_pointers: Vec<u64> = has_code
        .iter()
        .map(|has_code| {
            if !has_code {
                return 0;
            }
            let address = CODE_ADDRESS + code.len() as u64;
            code.push(0xC3); // ret
            code.resize(code.len().next_multiple_of(CODE_STRIDE as usize), 0xCC);
            address
        })
        .collect();
    let method_pointers_address = data.words(&method_pointers);
    let module = data.words(&[
        name_address,
        method_pointers.len() as u64,
        method_pointers_address,
    ]);
    let modules = data.words(&[module]);
    // What `Il2CppCodeRegistration` ends with: the modules' count and array.
    data.words(&[1, modules]);
    data.here();

    // The ELF header, two program headers, then the segments' contents.
    const HEADER_SIZE: u64 = 64;
    const PROGRAM_HEADER_SIZE: u64 = 56;
    const LOAD: u32 = 1;
    const EXECUTE: u32 = 1;
    const WRITE: u32 = 2;
    const READ: u32 = 4;
    let data_offset = HEADER_SIZE + 2 * PROGRAM_HEADER_SIZE;
    let code_offset = data_offset + data.bytes.len() as u64;
    let mut file = b"\x7fELF\x02\x01\x01".to_vec();
    file.resize(16, 0);
    file.extend(3u16.to_le_bytes()); // a shared object
    file.extend(62u16.to_le_bytes()); // x86-64
    file.extend(1u32.to_le_bytes());
    // entry, program header offset, section header offset
    file.extend([0u64, HEADER_SIZE, 0].map(u64::to_le_bytes).concat());
    file.extend(0u32.to_le_bytes());
    // header sizes and counts: ELF, program (two), section (none)
    file.extend([64u16, 56, 2, 64, 0, 0].map(u16::to_le_bytes).concat());
    for (flags, offset, address, size) in [
        (
            READ | WRITE,
            data_offset,
            DATA_ADDRESS,
            data.bytes.len() as u64,
        ),
        (READ | EXECUTE, code_offset, CODE_ADDRESS, code.len() as u64),
    ] {
        file.extend([LOAD, flags].map(u32::to_le_bytes).concat());
        file.extend(
            [offset, address, address, size, size, 0x1000]
                .map(u64::to_le_bytes)
                .concat(),
        );
    }
    debug_assert_eq!(file.len() as u64, data_offset);
    file.extend_from_slice(&data.bytes);
    file.extend_from_slice(&code);
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixture_is_read_as_a_game() {
        let mut fixture = GameFixture::new("Game.dll");
        let item = fixture.add_value_type("Game", "Item");
        let bag = fixture.add_class("Game", "Bag");
        fixture.add_field(
            bag,
            "items",
            FieldFlags::Private,
            FixtureType::SzArray(Box::new(FixtureType::ValueType(item))),
        );
        let count = fixture.add_method(
            bag,
            "Count",
            MethodFlags::Public,
            FixtureType::Primitive(PrimitiveType::I4),
            &[],
        );
        let game = fixture.game().unwrap();
        let bag = game.find_type("Game.Bag").unwrap();
        assert_eq!(
            bag.find_field("items").unwrap().to_string(),
            "Game.Item[] items"
        );
        let method = bag.find_method("Count").unwrap();
        assert_eq!(method.definition().token, count);
        assert_eq!(method.to_string(), "int Count()");
        assert_eq!(method.code_address(), Some(CODE_ADDRESS));
        assert_eq!(game.bytes_at(CODE_ADDRESS, 2), Some(vec![0xC3, 0xCC]));
    }

    #[test]
    fn a_registration_is_found_whatever_the_counts() {
        // Counts and indices in the tables must not read as a second
        // registration, for any number of types and members.
        for type_count in 1..12usize {
            let mut fixture = GameFixture::new("Game.dll");
            for index in 0..type_count {
                let ty = fixture.add_class("Game", &format!("Type{index}"));
                for member in 0..index % 4 {
                    fixture.add_field(
                        ty,
                        &format!("field{member}"),
                        FieldFlags::Public,
                        FixtureType::Class(ty),
                    );
                    fixture.add_method(
                        ty,
                        &format!("Method{member}"),
                        MethodFlags::Public,
                        FixtureType::Primitive(PrimitiveType::Void),
                        &[],
                    );
                }
            }
            let game = fixture.game().unwrap();
            assert_eq!(game.types().count(), type_count);
            assert!(game.binary().code_registration.is_some());
        }
    }
}
