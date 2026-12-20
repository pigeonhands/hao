//! Generates declaration assemblies ("dummy DLLs") from Il2Cpp metadata: every
//! type, field, method signature, property and event, with stub method bodies.
//!
//! [`Game::write_assemblies`](crate::Game::write_assemblies) does this and
//! writes the files; call [`generate()`] yourself to change the modules first.
//!
//! ```no_run
//! use hao_il2cpp::{generate, Game};
//!
//! let game = Game::open("path/to/game")?;
//! for assembly in generate(game.metadata(), game.binary())? {
//!     println!("{}: {} types", assembly.file_name, assembly.module.types.len());
//!     assembly.module.write_to_path(format!("out/{}", assembly.file_name))?;
//! }
//! # Ok::<(), hao_il2cpp::Error>(())
//! ```

use std::collections::HashMap;

use hao::prelude::well_known::{SystemReflectionType, SystemType};
use hao::prelude::*;

use crate::{
    binary::{Binary, Il2CppType, TypeKind},
    error::{Error, Result},
    metadata::{Metadata, TypeDefinitionIndex},
};

mod custom_attributes;
mod signature;

/// One generated assembly per Il2Cpp image.
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct GeneratedAssembly {
    /// The image name, e.g. `Assembly-CSharp.dll`.
    pub file_name: String,
    /// The declaration assembly, ready to write with [`Module::write_to_path`].
    pub module: Module,
}

struct Generator<'a> {
    metadata: &'a Metadata,
    binary: &'a Binary,
    modules: Vec<Module>,
    types: Vec<Entry<TypeDef>>,
    type_image: Vec<usize>,
    type_refs: Vec<HashMap<TypeDefinitionIndex, Entry<TypeRef>>>,
    primitive_types: HashMap<PrimitiveType, TypeDefinitionIndex>,
    default_member: Option<TypeDefinitionIndex>,
    /// `attribute_data_range` entries `(token, start_offset)`, in global order.
    attribute_ranges: Vec<(u32, u32)>,
    /// Per image, a map from a metadata token to its index into `attribute_ranges`.
    /// Tokens are only unique within an image, so the lookup is scoped per image.
    attribute_tokens: Vec<HashMap<u32, usize>>,
}

/// A fixed constructor argument recovered from the attribute blob, or `Skip` when
/// the value was parsed (so the stream stays aligned) but can't be represented
/// faithfully — in which case the whole attribute is dropped rather than guessed.
enum Arg {
    Value(CAValue),
    Skip,
}

/// The il2cpp attribute blob tags that aren't plain ECMA element types.
const TAG_ENUM: u8 = 0x55;
const TAG_TYPE_INDEX: u8 = 0xFF;

fn read_compressed_u32(data: &[u8], position: &mut usize) -> Option<u32> {
    let mut next = || {
        let b = *data.get(*position)?;
        *position += 1;
        Some(b as u32)
    };
    let b = next()?;
    Some(if b & 0x80 == 0 {
        b
    } else if b & 0xC0 == 0x80 {
        ((b & 0x3F) << 8) | next()?
    } else if b & 0xE0 == 0xC0 {
        ((b & 0x1F) << 24) | (next()? << 16) | (next()? << 8) | next()?
    } else if b == 0xF0 {
        u32::from_le_bytes([next()? as u8, next()? as u8, next()? as u8, next()? as u8])
    } else if b == 0xFE {
        u32::MAX - 1
    } else if b == 0xFF {
        u32::MAX
    } else {
        return None;
    })
}

fn read_compressed_i32(data: &[u8], position: &mut usize) -> Option<i32> {
    let encoded = read_compressed_u32(data, position)?;
    if encoded == u32::MAX {
        return Some(i32::MIN);
    }
    let value = (encoded >> 1) as i32;
    Some(if encoded & 1 != 0 { -value - 1 } else { value })
}

fn read_u8(data: &[u8], position: &mut usize) -> Option<u8> {
    let b = *data.get(*position)?;
    *position += 1;
    Some(b)
}

fn read_fixed<const N: usize>(data: &[u8], position: &mut usize) -> Option<[u8; N]> {
    let bytes = data.get(*position..*position + N)?;
    *position += N;
    Some(bytes.try_into().unwrap())
}

/// A serialized string (II.23.3): a compressed length, or `-1` for `null`.
fn read_ser_string(data: &[u8], position: &mut usize) -> Option<Option<String>> {
    let len = read_compressed_i32(data, position)?;
    if len < 0 {
        return Some(None);
    }
    let len = len as usize;
    let bytes = data.get(*position..*position + len)?;
    *position += len;
    Some(Some(String::from_utf8_lossy(bytes).into_owned()))
}

/// Whether a constructor parameter would need ECMA boxing to serialize (an
/// `object` or `object[]` parameter). We don't emit boxed fixed arguments, so such
/// attributes are dropped rather than mis-encoded.
fn needs_boxing(sig: &TypeSig) -> bool {
    match sig.unmodified() {
        TypeSig::Primitive(PrimitiveType::Object) => true,
        TypeSig::Class(t) => t.full_name_is(SystemType::Object),
        TypeSig::SzArray(element) => needs_boxing(element),
        _ => false,
    }
}

/// Decodes a constant from the default value data (v29 compresses 32 bit values and string lengths).
fn constant(element_type: u8, data: &[u8]) -> Option<Constant> {
    let mut position = 0;
    let fixed = |n: usize| data.get(..n).map(<[u8]>::to_vec);
    let element_type = ElementType::from_repr(element_type)?;
    let value = match element_type {
        ElementType::Boolean | ElementType::I1 | ElementType::U1 => fixed(1)?,
        ElementType::Char | ElementType::I2 | ElementType::U2 => fixed(2)?,
        ElementType::I4 => read_compressed_i32(data, &mut position)?
            .to_le_bytes()
            .to_vec(),
        ElementType::U4 => read_compressed_u32(data, &mut position)?
            .to_le_bytes()
            .to_vec(),
        ElementType::I8 | ElementType::U8 | ElementType::R8 => fixed(8)?,
        ElementType::R4 => fixed(4)?,
        ElementType::String => {
            let length = read_compressed_i32(data, &mut position)?;
            if length < 0 {
                return None;
            }
            let bytes = data.get(position..position + length as usize)?;
            let text = std::str::from_utf8(bytes).ok()?;
            text.encode_utf16().flat_map(u16::to_le_bytes).collect()
        }
        _ => return None,
    };
    Some(Constant {
        element_type,
        value,
    })
}

impl<'a> Generator<'a> {
    fn new(metadata: &'a Metadata, binary: &'a Binary) -> Result<Self> {
        let mut type_image = vec![0; metadata.type_definitions.len()];
        let modules = metadata
            .images
            .iter()
            .enumerate()
            .map(|(i, image)| {
                for t in metadata.image_types(image) {
                    if let Some(slot) = type_image.get_mut(t as usize) {
                        *slot = i;
                    }
                }
                let assembly = usize::try_from(image.assembly_index)
                    .ok()
                    .and_then(|index| metadata.assemblies.get(index))
                    .ok_or(Error::BadIndex("assemblies", image.assembly_index as i64))?;
                let file_name = metadata.image_name(image);
                let name = metadata.string(assembly.name_index);
                let mut module = Module::new(name, ModuleKind::Dll, TargetRuntime::NetFramework);
                module.module.get_mut().name = file_name.to_owned();
                if let Some(manifest) = &module.assembly {
                    let mut manifest = manifest.get_mut();
                    manifest.version = version(assembly.version);
                }
                if name == "mscorlib" {
                    module.assembly_refs.clear();
                }
                module.types.clear();
                Ok(module)
            })
            .collect::<Result<Vec<_>>>()?;

        // A nested type lives in its declaring type's image.
        for (index, image) in type_image.iter().enumerate() {
            let parent = metadata.declaring_type_definition(index as TypeDefinitionIndex);
            if parent.is_some_and(|parent| type_image[parent as usize] != *image) {
                return Err(Error::BadSection("nested_types"));
            }
        }

        let mut primitive_types = HashMap::new();
        for (i, t) in metadata.type_definitions.iter().enumerate() {
            if metadata.string(t.namespace_index) == "System" && t.declaring_type_index < 0 {
                if let Some(p) = PrimitiveType::from_clr_name(metadata.string(t.name_index)) {
                    primitive_types.insert(p, i as TypeDefinitionIndex);
                }
            }
        }

        let default_member = metadata.find_type(WellKnown::SystemReflection(
            SystemReflectionType::DefaultMemberAttribute,
        ));

        // Custom attribute data (v29+): the global range table maps each entity's
        // metadata token to an offset into the `attribute_data` blob. The ranges are
        // partitioned per image; a token is only unique within its image.
        let attribute_ranges = metadata.attribute_data_ranges();
        let attribute_tokens = metadata
            .images
            .iter()
            .map(|image| {
                let start = image.custom_attribute_start.max(0) as usize;
                // v29 stores the count; v39 (Unity 6) leaves it zero, so no custom
                // attributes are recovered there until its image layout is confirmed.
                let end = start
                    .saturating_add(image.custom_attribute_count as usize)
                    .min(attribute_ranges.len());
                (start.min(end)..end)
                    .map(|i| (attribute_ranges[i].0, i))
                    .collect()
            })
            .collect();

        Ok(Self {
            default_member,
            type_refs: vec![HashMap::new(); modules.len()],
            modules,
            types: Vec::new(),
            type_image,
            primitive_types,
            attribute_ranges,
            attribute_tokens,
            metadata,
            binary,
        })
    }

    fn create_types(&mut self) {
        self.types = (0..self.metadata.type_definitions.len())
            .map(|i| {
                let def = &self.metadata.type_definitions[i];
                Entry::new(TypeDef {
                    flags: TypeAttributes::from_bits_retain(def.flags),
                    name: self.metadata.string(def.name_index).to_owned(),
                    namespace: self.metadata.string(def.namespace_index).to_owned(),
                    ..Default::default()
                })
            })
            .collect();

        for (i, def) in self.metadata.type_definitions.iter().enumerate() {
            let start = def.nested_types_start.max(0) as usize;
            let nested = self
                .metadata
                .nested_types
                .get(start..start + def.nested_type_count as usize)
                .unwrap_or(&[]);
            // Only the declaring type `Metadata` settled on adopts a child, so a
            // type listed under several parents (or itself) is nested once.
            for &n in nested {
                if self.metadata.declaring_type_definition(n) != Some(i as TypeDefinitionIndex) {
                    continue;
                }
                let child = &self.types[n as usize];
                child.get_mut().declaring_type = self.types[i].downgrade();
                child.get_mut().namespace.clear();
                self.types[i].get_mut().nested_types.push(child.clone());
            }
        }

        // `<Module>` first, as metadata requires.
        for (i, ty) in self.types.iter().enumerate() {
            if ty.get().declaring_type.upgrade().is_none() {
                let module = &mut self.modules[self.type_image[i]];
                if ty.get().name == "<Module>" {
                    module.types.insert(0, ty.clone());
                } else {
                    module.types.push(ty.clone());
                }
            }
        }
        for module in &mut self.modules {
            if module
                .types
                .first()
                .is_none_or(|t| t.get().name != "<Module>")
            {
                module.types.insert(
                    0,
                    Entry::new(TypeDef::new(TypeAttributes::empty(), "", "<Module>", None)),
                );
            }
        }
    }

    fn fill_type(&mut self, index: usize) {
        let module = self.type_image[index];
        let def = self.metadata.type_definitions[index].clone();
        let entry = self.types[index].clone();

        let is_interface = def.flags & TypeAttributes::ClassSemanticsMask.bits()
            == TypeAttributes::Interface.bits();
        let extends = if def.parent_index >= 0 && !is_interface {
            self.type_def_or_ref(module, def.parent_index)
        } else {
            None
        };
        let generic_params = self.generic_params(module, def.generic_container_index);
        let start = def.interfaces_start.max(0) as usize;
        let interfaces = self
            .metadata
            .interfaces
            .get(start..start + def.interfaces_count as usize)
            .unwrap_or(&[])
            .to_vec()
            .into_iter()
            .filter_map(|i| self.type_def_or_ref(module, i))
            .map(InterfaceImpl::new)
            .collect();
        {
            let mut t = entry.get_mut();
            t.extends = extends;
            t.generic_params = generic_params;
            t.interfaces = interfaces;
        }

        let field_start = def.field_start.max(0) as usize;
        for (offset, f) in self.metadata.type_fields(&def).to_vec().iter().enumerate() {
            let ty = self.binary.type_at(f.type_index).cloned();
            let attrs = ty.as_ref().map_or(0, |t| t.attrs);
            let mut flags = FieldFlags::from_bits_retain(attrs);
            flags.remove(
                FieldFlags::HasFieldRVA | FieldFlags::HasFieldMarshal | FieldFlags::HasDefault,
            );
            let signature = FieldSig {
                ty: ty.map(|t| self.sig(module, &t)).unwrap_or(TypeSig::OBJECT),
            };
            let mut field = Field::new(flags, self.metadata.string(f.name_index), signature);
            let field_index = (field_start + offset) as i32;
            if let Some(default) = self
                .metadata
                .field_default_values
                .iter()
                .find(|d| d.field_index == field_index)
            {
                let element = self
                    .binary
                    .type_at(default.type_index)
                    .and_then(|t| match t.kind {
                        TypeKind::Primitive(e) => Some(e),
                        _ => None,
                    });
                field.constant = element.and_then(|e| {
                    constant(
                        e as u8,
                        self.metadata.default_value_data(default.data_index),
                    )
                });
                if field.constant.is_some() {
                    field.flags.insert(FieldFlags::HasDefault);
                }
            }
            entry.add_field(field);
        }

        let mut methods = Vec::new();
        for m in self.metadata.type_methods(&def).to_vec() {
            let mut flags = MethodFlags::from_bits_retain(m.flags);
            let impl_flags = MethodImplFlags::from_bits_retain(m.iflags);
            let parameters = self.metadata.method_parameters(&m).to_vec();
            let params: Vec<TypeSig> = parameters
                .iter()
                .map(|p| self.sig_at(module, p.type_index))
                .collect();
            let generic_params = self.generic_params(module, m.generic_container_index);
            let signature = MethodSig {
                calling_convention: CallingConvention::Default,
                flags: if flags.contains(MethodFlags::Static) {
                    SignatureFlags::empty()
                } else {
                    SignatureFlags::HAS_THIS
                },
                generic_param_count: generic_params.len() as u32,
                ret: self.sig_at(module, m.return_type),
                params,
                varargs: Vec::new(),
            };
            flags.remove(MethodFlags::PinvokeImpl | MethodFlags::UnmanagedExport);
            let mut method = Method::new(flags, self.metadata.string(m.name_index), signature);
            method.impl_flags = impl_flags;
            method.generic_params = generic_params;
            method.params = parameters
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let attrs = self.binary.type_at(p.type_index).map_or(0, |t| t.attrs);
                    let mut flags = ParamFlags::from_bits_retain(attrs);
                    flags.remove(ParamFlags::HasDefault | ParamFlags::HasFieldMarshal);
                    Entry::new(Param {
                        flags,
                        ..Param::new(i as u16 + 1, self.metadata.string(p.name_index))
                    })
                })
                .collect();
            let code_type = impl_flags & MethodImplFlags::CodeTypeMask;
            let has_body = !flags.contains(MethodFlags::Abstract)
                && code_type != MethodImplFlags::Runtime
                && !impl_flags.contains(MethodImplFlags::InternalCall);
            if has_body {
                method.body = Some(MethodBody {
                    instructions: vec![
                        Instruction::simple(OpCode::Ldnull),
                        Instruction::simple(OpCode::Throw),
                    ],
                    ..Default::default()
                });
            }
            methods.push(entry.add_method(method));
        }

        let property_start = def.property_start.max(0) as usize;
        for p in self
            .metadata
            .properties
            .get(property_start..property_start + def.property_count as usize)
            .unwrap_or(&[])
            .to_vec()
        {
            let method = |i: i32| {
                usize::try_from(i)
                    .ok()
                    .and_then(|i| methods.get(i))
                    .cloned()
            };
            let (getter, setter) = (method(p.get), method(p.set));
            let (has_this, ty, params) = match (&getter, &setter) {
                (Some(g), _) => {
                    let g = g.get();
                    (
                        g.signature.has_this(),
                        g.signature.ret.clone(),
                        g.signature.params.clone(),
                    )
                }
                (None, Some(s)) => {
                    let s = s.get();
                    let mut params = s.signature.params.clone();
                    let ty = params.pop().unwrap_or(TypeSig::OBJECT);
                    (s.signature.has_this(), ty, params)
                }
                (None, None) => continue,
            };
            let property = Property {
                flags: PropertyFlags::from_bits_retain(p.attrs as u16),
                name: self.metadata.string(p.name_index).to_owned(),
                signature: PropertySig {
                    has_this,
                    ty,
                    params,
                },
                getter,
                setter,
                ..Default::default()
            };
            entry.get_mut().properties.push(Entry::new(property));
        }

        let event_start = def.event_start.max(0) as usize;
        for e in self
            .metadata
            .events
            .get(event_start..event_start + def.event_count as usize)
            .unwrap_or(&[])
            .to_vec()
        {
            let method = |i: i32| {
                usize::try_from(i)
                    .ok()
                    .and_then(|i| methods.get(i))
                    .cloned()
            };
            let event = Event {
                flags: EventFlags::empty(),
                name: self.metadata.string(e.name_index).to_owned(),
                event_type: self.type_def_or_ref(module, e.type_index),
                add: method(e.add),
                remove: method(e.remove),
                fire: method(e.raise),
                ..Default::default()
            };
            entry.get_mut().events.push(Entry::new(event));
        }
    }
}

fn version(v: [i32; 4]) -> Version {
    Version {
        major: v[0] as u16,
        minor: v[1] as u16,
        build: v[2] as u16,
        revision: v[3] as u16,
    }
}

/// Builds a declaration assembly for every image in the game. Method bodies are
/// stubs that throw.
pub fn generate(metadata: &Metadata, binary: &Binary) -> Result<Vec<GeneratedAssembly>> {
    let mut generator = Generator::new(metadata, binary)?;
    generator.create_types();
    for i in 0..metadata.type_definitions.len() {
        generator.fill_type(i);
    }
    // Attach the game's own custom attributes (recovered from the v29+ attribute
    // data) to every entity, by matching metadata tokens. Generated member lists
    // mirror the metadata order, so they zip one-to-one.
    for i in 0..metadata.type_definitions.len() {
        let module = generator.type_image[i];
        let def = metadata.type_definitions[i].clone();
        let entry = generator.types[i].clone();

        let attrs = generator.custom_attributes(module, def.token);
        entry.get_mut().custom_attributes.extend(attrs);

        let methods = entry.get().methods.clone();
        for (method, m_def) in methods.iter().zip(metadata.type_methods(&def)) {
            let attrs = generator.custom_attributes(module, m_def.token);
            method.get_mut().custom_attributes.extend(attrs);
            let params = method.get().params.clone();
            for (param, p_def) in params.iter().zip(metadata.method_parameters(m_def)) {
                let attrs = generator.custom_attributes(module, p_def.token);
                param.get_mut().custom_attributes.extend(attrs);
            }
        }

        let fields = entry.get().fields.clone();
        for (field, f_def) in fields.iter().zip(metadata.type_fields(&def)) {
            let attrs = generator.custom_attributes(module, f_def.token);
            field.get_mut().custom_attributes.extend(attrs);
        }

        let properties = entry.get().properties.clone();
        let prop_start = def.property_start.max(0) as usize;
        let prop_defs = metadata
            .properties
            .get(prop_start..prop_start + def.property_count as usize)
            .unwrap_or(&[]);
        for (property, pr_def) in properties.iter().zip(prop_defs) {
            let attrs = generator.custom_attributes(module, pr_def.token);
            property.get_mut().custom_attributes.extend(attrs);
        }

        let events = entry.get().events.clone();
        let event_start = def.event_start.max(0) as usize;
        let event_defs = metadata
            .events
            .get(event_start..event_start + def.event_count as usize)
            .unwrap_or(&[]);
        for (event, ev_def) in events.iter().zip(event_defs) {
            let attrs = generator.custom_attributes(module, ev_def.token);
            event.get_mut().custom_attributes.extend(attrs);
        }
    }
    for i in 0..metadata.type_definitions.len() {
        let entry = generator.types[i].clone();
        let has_indexer = entry
            .get()
            .properties
            .iter()
            .any(|p| !p.get().signature.params.is_empty());
        // Add the synthetic `[DefaultMember("Item")]` unless the game already
        // carries one (recovered above), so indexers compile in C#.
        let has_default_member = entry
            .get()
            .custom_attributes
            .iter()
            .any(|a| a.is_type(SystemReflectionType::DefaultMemberAttribute));
        if has_indexer && !has_default_member {
            if let Some(attribute) =
                generator.default_member_attribute(generator.type_image[i], "Item")
            {
                entry.get_mut().custom_attributes.push(attribute);
            }
        }
    }
    Ok(metadata
        .images
        .iter()
        .zip(generator.modules)
        .map(|(image, module)| GeneratedAssembly {
            file_name: metadata.image_name(image).to_owned(),
            module,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::MetadataRegistration;
    use crate::test_support::{
        metadata_bytes, v29_assembly, v29_image, v29_type_definition, Section,
    };

    fn empty_binary() -> Binary {
        Binary {
            metadata_registration: MetadataRegistration {
                address: 0,
                generic_classes: (0, 0),
                generic_insts: (0, 0),
                generic_method_table: (0, 0),
                types: (0, 0),
                method_specs: (0, 0),
                field_offsets: (0, 0),
                type_definition_sizes: (0, 0),
            },
            code_registration: None,
            types: Vec::new(),
        }
    }

    const STRINGS: &[u8] = b"\0A\0B\0C\0Game\0Game.dll\0";
    const NAME_A: u32 = 1;
    const NAME_B: u32 = 3;
    const NAME_C: u32 = 5;
    const NAME_GAME: u32 = 7;
    const NAME_GAME_DLL: u32 = 12;

    /// v29 metadata with types A, B and C (each listing the given nested type
    /// indices), split over `images` as `(assembly_index, type_start, type_count)`.
    fn three_types(nested_lists: [&[i32]; 3], images: &[(i32, i32, u32)]) -> Metadata {
        let mut types = Vec::new();
        let mut nested = Vec::new();
        for (name, list) in [NAME_A, NAME_B, NAME_C].into_iter().zip(nested_lists) {
            types.extend(v29_type_definition(
                name,
                (nested.len() / 4) as i32,
                list.len() as u16,
            ));
            for index in list {
                nested.extend_from_slice(&index.to_le_bytes());
            }
        }
        let image_bytes = images
            .iter()
            .flat_map(|(assembly, start, count)| {
                v29_image(NAME_GAME_DLL, *assembly, *start, *count)
            })
            .collect();
        let assemblies = (0..images.len())
            .flat_map(|i| v29_assembly(i as i32, NAME_GAME))
            .collect();
        Metadata::parse(metadata_bytes(
            29,
            &[
                Section::new("string", STRINGS.to_vec(), 0),
                Section::new("type_definitions", types, 0),
                Section::new("nested_types", nested, 0),
                Section::new("images", image_bytes, 0),
                Section::new("assemblies", assemblies, 0),
            ],
        ))
        .unwrap()
    }

    #[test]
    fn image_with_an_out_of_range_assembly_is_an_error() {
        let metadata = three_types([&[], &[], &[]], &[(5, 0, 3)]);
        assert!(matches!(
            generate(&metadata, &empty_binary()),
            Err(Error::BadIndex("assemblies", 5))
        ));
    }

    #[test]
    fn nested_type_in_another_image_is_an_error() {
        // B is nested in A but owned by the second image.
        let metadata = three_types([&[1], &[], &[]], &[(0, 0, 1), (1, 1, 2)]);
        assert!(matches!(
            generate(&metadata, &empty_binary()),
            Err(Error::BadSection("nested_types"))
        ));
    }

    #[test]
    fn type_listed_under_several_parents_is_nested_once() {
        // A and B both list C, and C lists A and an out-of-range index: C ends up
        // under B (the last listing), A under C, and nothing forms a cycle.
        let metadata = three_types([&[2], &[2], &[0, 99]], &[(0, 0, 3)]);
        let assemblies = generate(&metadata, &empty_binary()).unwrap();
        let module = &assemblies[0].module;
        let names = |ty: &Entry<TypeDef>| -> Vec<String> {
            ty.get()
                .nested_types
                .iter()
                .map(|n| n.get().name.clone())
                .collect()
        };
        let top_level: Vec<String> = module.types.iter().map(|t| t.get().name.clone()).collect();
        assert_eq!(top_level, ["<Module>", "B"]);
        let b = &module.types[1];
        assert_eq!(names(b), ["C"]);
        let c = b.get().nested_types[0].clone();
        assert_eq!(names(&c), ["A"]);
        assert!(names(&c.get().nested_types[0]).is_empty());
    }

    #[test]
    fn compressed_integers() {
        let decode = |bytes: &[u8]| read_compressed_i32(bytes, &mut 0).unwrap();
        assert_eq!(decode(&[0x00]), 0);
        assert_eq!(decode(&[0x02]), 1);
        assert_eq!(decode(&[0x01]), -1);
        assert_eq!(decode(&[0xFF]), i32::MIN);
        assert_eq!(
            read_compressed_u32(&[0xF0, 0x78, 0x56, 0x34, 0x12], &mut 0),
            Some(0x1234_5678)
        );
        assert_eq!(read_compressed_u32(&[0x81, 0x02], &mut 0), Some(0x102));
    }

    /// Runs against a real game. Set `HAO_IL2CPP_GAME` to an Il2Cpp game folder
    /// with a v29 `GameAssembly.so`. Skipped otherwise.
    #[test]
    fn recovers_custom_attributes() {
        let Some(dir) = std::env::var_os("HAO_IL2CPP_GAME") else {
            eprintln!("skipping: set HAO_IL2CPP_GAME to an Il2Cpp game folder");
            return;
        };
        let game = crate::game::Game::open(dir).unwrap();
        let assemblies = game.generate().unwrap();

        let mut type_attributes = std::collections::BTreeSet::new();
        let mut member_attributes = 0usize;
        let mut default_member_item = false;

        for assembly in &assemblies {
            for ty in assembly.module.all_types() {
                let t = ty.get();
                for attribute in &t.custom_attributes {
                    type_attributes.insert(attribute.type_name());
                    // The recovered DefaultMember still carries its string argument.
                    if attribute.is_type(SystemReflectionType::DefaultMemberAttribute) {
                        if let Ok(value) = attribute.decode(&assembly.module) {
                            default_member_item |=
                                value.fixed.iter().any(|v| v.as_str() == Some("Item"));
                        }
                    }
                }
                for method in &t.methods {
                    member_attributes += method.get().custom_attributes.len();
                    for param in &method.get().params {
                        member_attributes += param.get().custom_attributes.len();
                    }
                }
                member_attributes += t
                    .fields
                    .iter()
                    .map(|f| f.get().custom_attributes.len())
                    .sum::<usize>();
            }
        }

        // The game's own attributes now appear, not just the synthetic DefaultMember:
        // every enum carries [Flags]? no — but many do, and extension methods carry
        // [Extension]. These are cross-assembly, exercising the MemberRef path.
        assert!(
            type_attributes.contains("System.FlagsAttribute"),
            "expected recovered [Flags] attributes among {} distinct type attributes",
            type_attributes.len()
        );
        assert!(
            type_attributes.contains("System.Runtime.CompilerServices.ExtensionAttribute"),
            "expected recovered [Extension] attributes"
        );
        assert!(
            type_attributes.contains("System.Reflection.DefaultMemberAttribute"),
            "DefaultMember should still be present"
        );
        assert!(
            default_member_item,
            "DefaultMember(\"Item\") argument should round-trip"
        );
        assert!(
            member_attributes > 0,
            "expected recovered method/field/param attributes"
        );
    }
}
