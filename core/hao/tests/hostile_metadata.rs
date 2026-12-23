//! Loading forged metadata must terminate: scope cycles, nesting cycles,
//! self-typed enums and deeply nested attribute blobs are all hostile input the
//! entry graph has to tolerate. Every fixture is written by hao itself with a
//! `WriterHook` that corrupts the tables after the module is laid out.

use hao::dotnet::{
    entries::ClassLayout, signature::StandAloneSig, CodedToken, HasCustomAttributeToken,
    ManifestResourceFlags, MetadataEdit, MetadataTable, NestedClassTableRow, ResolutionScopeToken,
    TypeDefTableOffset, WriterHook, WriterOptions,
};
use hao::prelude::{well_known::SystemType, *};

fn write_with<F>(module: &Module, edit: F) -> Vec<u8>
where
    F: FnMut(&mut MetadataEdit) -> hao::error::Result<()>,
{
    struct Hook<F>(F);
    impl<F: FnMut(&mut MetadataEdit) -> hao::error::Result<()>> WriterHook for Hook<F> {
        fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
            (self.0)(md)
        }
    }
    let mut hook = Hook(edit);
    module
        .write_with_options(WriterOptions::default().with_hook(&mut hook))
        .unwrap()
}

/// The nul-terminated `#Strings` entry at `offset`.
fn string_at(md: &MetadataEdit, offset: u32) -> String {
    let bytes = &md.strings_bytes()[offset as usize..];
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// 1-based TypeRef row named `name`.
fn type_ref_rid(md: &MetadataEdit, name: &str) -> u32 {
    md.type_ref_rows()
        .iter()
        .position(|r| string_at(md, r.name.0) == name)
        .expect("type ref row") as u32
        + 1
}

/// 1-based TypeDef row named `name`.
fn type_def_rid(md: &MetadataEdit, name: &str) -> u32 {
    md.type_def_rows()
        .iter()
        .position(|r| string_at(md, r.name.0) == name)
        .expect("type def row") as u32
        + 1
}

#[test]
fn self_and_mutually_scoped_type_refs_terminate() {
    let mut module = Module::new("Scopes", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let looped = module.corlib_type(("Evil", "Loop")).unwrap();
    let ping = module.corlib_type(("Evil", "Ping")).unwrap();
    let pong = module.corlib_type(("Evil", "Pong")).unwrap();
    // Reference them from a signature so they are written.
    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Evil",
        "Holder",
        Some(object),
    ));
    for (name, ty) in [("a", looped), ("b", ping), ("c", pong)] {
        holder.add_field(Field::new(
            FieldFlags::Public,
            name,
            FieldSig {
                ty: TypeSig::Class(ty),
            },
        ));
    }

    let bytes = write_with(&module, |md| {
        let looped = type_ref_rid(md, "Loop");
        let ping = type_ref_rid(md, "Ping");
        let pong = type_ref_rid(md, "Pong");
        let rows = md.type_ref_rows_mut();
        rows[looped as usize - 1].resolution_scope =
            CodedToken::new(ResolutionScopeToken::TypeRef, looped);
        rows[ping as usize - 1].resolution_scope =
            CodedToken::new(ResolutionScopeToken::TypeRef, pong);
        rows[pong as usize - 1].resolution_scope =
            CodedToken::new(ResolutionScopeToken::TypeRef, ping);
        Ok(())
    });

    let loaded = Module::from_bytes(&bytes).unwrap();
    for type_ref in &loaded.type_refs {
        let r = type_ref.get();
        let _ = r.full_name();
        let _ = r.well_known();
        let _ = r.resolve();
        let _ = format!("{type_ref:?}");
    }
}

#[test]
fn nested_class_cycles_are_broken_on_load() {
    let mut module = Module::new("Nest", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    for name in ["A", "B", "C"] {
        module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "NS",
            name,
            Some(object.clone()),
        ));
    }

    let bytes = write_with(&module, |md| {
        let a = type_def_rid(md, "A");
        let b = type_def_rid(md, "B");
        let c = type_def_rid(md, "C");
        let row = |nested, enclosing| NestedClassTableRow {
            nested_class: TypeDefTableOffset::new(nested),
            enclosing_class: TypeDefTableOffset::new(enclosing),
        };
        md.nested_class_rows_mut()
            .extend([row(a, b), row(b, a), row(c, c)]);
        md.sort_table(MetadataTable::NestedClass);
        Ok(())
    });

    let loaded = Module::from_bytes(&bytes).unwrap();
    let all = loaded.all_types();
    // Every type stays reachable from the top level, exactly once.
    for name in ["A", "B", "C"] {
        let count = all.iter().filter(|t| t.get().name == name).count();
        assert_eq!(count, 1, "{name} reachable once");
    }
    for ty in &all {
        let t = ty.get();
        let _ = t.full_name();
        let _ = t.is_visible();
        let _ = t.top_level_namespace();
        drop(t);
        assert!(ty.with_nested().len() < 10);
        let _ = format!("{ty:?}");
    }
}

#[test]
fn self_typed_enum_value_field_terminates() {
    let mut module = Module::new("Enums", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let enum_base = module.corlib_type(SystemType::Enum).unwrap();
    let evil = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "NS",
        "Evil",
        Some(enum_base),
    ));
    let evil_sig = TypeSig::ValueType(TypeDefOrRef::TypeDef(evil.clone()));
    evil.add_field(Field::new(
        FieldFlags::Public | FieldFlags::SpecialName | FieldFlags::RTSpecialName,
        "value__",
        FieldSig {
            ty: evil_sig.clone(),
        },
    ));
    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Holder",
        Some(object),
    ));
    let mut data = Field::new(
        FieldFlags::Assembly | FieldFlags::Static | FieldFlags::HasFieldRVA,
        "data",
        FieldSig { ty: evil_sig },
    );
    data.initial_value = Some(vec![1, 2, 3, 4]);
    holder.add_field(data);

    let bytes = module.write().unwrap();
    // Loading sizes the FieldRVA initializer through the enum's underlying
    // type, which here names the enum itself.
    let _ = Module::from_bytes(&bytes);
}

#[test]
fn deeply_nested_attribute_types_fail_instead_of_overflowing() {
    let mut module = Module::new("Attrs", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let attribute_base = module.corlib_type(SystemType::Attribute).unwrap();
    let attr = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "DeepAttribute",
        Some(attribute_base),
    ));
    let no_args = attr.add_method(Method::new_ctor(vec![]));
    let object_arg = attr.add_method(Method::new_ctor(vec![TypeSig::OBJECT]));

    const DEPTH: usize = 200_000;

    // A named argument whose type is SZARRAY of SZARRAY of ... .
    let mut value = vec![0x01, 0x00, 0x01, 0x00, 0x53];
    value.extend(std::iter::repeat_n(0x1D, DEPTH));
    let mut nested_arrays =
        CustomAttribute::without_arguments(CustomAttributeCtor::Method(no_args));
    nested_arrays.value = value;
    assert!(nested_arrays.decode(&module).is_err());

    // An `object` argument boxed in a boxed `object` in a ... .
    let mut value = vec![0x01, 0x00];
    value.extend(std::iter::repeat_n(0x51, DEPTH));
    let mut nested_boxes =
        CustomAttribute::without_arguments(CustomAttributeCtor::Method(object_arg));
    nested_boxes.value = value;
    assert!(nested_boxes.decode(&module).is_err());
}

#[test]
fn generic_params_are_ordered_by_number_whatever_the_row_order() {
    let mut module = Module::new("Generics", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let pair = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Pair`2",
        Some(object),
    ));
    pair.add_generic_param(GenericParam::new(0, "TFirst"));
    pair.add_generic_param(GenericParam::new(1, "TSecond"));

    let bytes = write_with(&module, |md| {
        md.generic_param_rows_mut().reverse();
        md.set_sorted(MetadataTable::GenericParam, false);
        Ok(())
    });

    let loaded = Module::from_bytes(&bytes).unwrap();
    let pair = loaded.find_type(("NS", "Pair`2")).unwrap();
    let names: Vec<String> = pair
        .get()
        .generic_params
        .iter()
        .map(|p| p.get().name.clone())
        .collect();
    assert_eq!(names, ["TFirst", "TSecond"]);
}

#[test]
fn reloading_a_body_after_adding_entries_keeps_its_original_tokens() {
    let mut module = Module::new("Reload", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Calls",
        Some(object.clone()),
    ));
    let void = MethodSig::new_static(TypeSig::VOID, vec![]);
    let target = ty.add_method(Method::public_static("Target", void.clone()).with_body(
        Emitter::build(|e| {
            e.ret();
        }),
    ));
    ty.add_method(
        Method::public_static("Caller", void.clone()).with_body(Emitter::build(|e| {
            e.call(target.clone()).ret();
        })),
    );

    let mut loaded = Module::from_bytes(&module.write().unwrap()).unwrap();
    let calls = loaded.find_type(("NS", "Calls")).unwrap();
    let target = calls.get().find_method("Target").unwrap();
    let caller = calls.get().find_method("Caller").unwrap();
    assert_eq!(target.rid(), 1);

    // Entries added after loading have no row yet.
    let object = loaded.corlib_type(SystemType::Object).unwrap();
    let added = loaded.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Added",
        Some(object),
    ));
    added.add_method(Method::public_static("New", void));
    loaded.corlib_type(("System", "Uri")).unwrap();

    assert!(loaded.load_body(&caller).unwrap());
    let body = caller.get().body.clone().unwrap();
    match &body.instructions[0].operand {
        Operand::Token(MemberToken::Method(m)) => {
            assert!(m.ptr_eq(&target), "resolved to {:?}", m)
        }
        other => panic!("unexpected operand {other:?}"),
    }
}

/// An RVA no section of a written module reaches.
const UNMAPPED_RVA: u32 = 0x7FFF_0000;

#[test]
fn an_unreadable_field_rva_is_skipped_unless_strict() {
    let mut module = Module::new("Rva", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Holder",
        Some(object),
    ));
    let mut data = Field::new(
        FieldFlags::Assembly | FieldFlags::Static | FieldFlags::HasFieldRVA,
        "data",
        FieldSig { ty: TypeSig::INT32 },
    );
    data.initial_value = Some(vec![1, 2, 3, 4]);
    holder.add_field(data);
    let bytes = write_with(&module, |md| {
        md.field_rva_rows_mut()[0].rva = UNMAPPED_RVA;
        Ok(())
    });

    let loaded = Module::from_bytes(&bytes).unwrap();
    let field = loaded.find_field("NS.Holder", "data").unwrap();
    assert!(field.get().initial_value.is_none());

    let strict = ModuleLoadOptions::default().with_strict_field_rva(true);
    assert!(Module::from_bytes_with_options(&bytes, strict).is_err());
}

/// A module whose `NS.Holder` has `field_count` static fields of a value type
/// `type_size` bytes long, each initialized with `initializer`.
fn module_with_initializers(field_count: usize, type_size: u32, initializer: &[u8]) -> Module {
    let mut module = Module::new("Initializers", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let mut data_type = TypeDef::new(
        TypeAttributes::Public | TypeAttributes::ExplicitLayout | TypeAttributes::Sealed,
        "NS",
        "Data",
        Some(value_type),
    );
    data_type.class_layout = Some(ClassLayout {
        packing_size: 1,
        class_size: type_size,
    });
    let data_type = module.add_type(data_type);
    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Holder",
        Some(object),
    ));
    for index in 0..field_count {
        let mut field = Field::new(
            FieldFlags::Assembly | FieldFlags::Static | FieldFlags::HasFieldRVA,
            format!("data{index}"),
            FieldSig {
                ty: TypeSig::value_type(TypeDefOrRef::TypeDef(data_type.clone())),
            },
        );
        field.initial_value = Some(initializer.to_vec());
        holder.add_field(field);
    }
    module
}

/// The sizes of the initializers `NS.Holder`'s fields loaded with.
fn loaded_initializer_sizes(module: &Module) -> Vec<Option<usize>> {
    let holder = module.find_type(("NS", "Holder")).unwrap();
    let holder = holder.get();
    holder
        .fields
        .iter()
        .map(|field| field.get().initial_value.as_ref().map(Vec::len))
        .collect()
}

/// A module with one initializer of `claimed_size` bytes, of which the file has
/// the first four and its section's zero-filled end the rest.
fn module_claiming(claimed_size: u32) -> Vec<u8> {
    let module = module_with_initializers(1, claimed_size, &[1, 2, 3, 4]);
    let mut bytes = module.write().unwrap();
    // The section claims the memory too; only the file doesn't have it.
    let header = bytes
        .windows(8)
        .position(|name| name == b".text\0\0\0")
        .unwrap();
    bytes[header + 8..header + 12].copy_from_slice(&(2 * claimed_size).to_le_bytes());
    bytes
}

#[test]
fn an_initializer_far_larger_than_the_file_is_skipped_unless_strict() {
    let bytes = module_claiming(64 << 20);
    let loaded = Module::from_bytes(&bytes).unwrap();
    assert_eq!(loaded_initializer_sizes(&loaded), [None]);
    let strict = ModuleLoadOptions::default().with_strict_field_rva(true);
    assert!(Module::from_bytes_with_options(&bytes, strict).is_err());
}

#[test]
fn a_large_zero_filled_initializer_of_a_small_file_is_read() {
    const SIZE: u32 = 8 << 20;
    let loaded = Module::from_bytes(&module_claiming(SIZE)).unwrap();
    assert_eq!(loaded_initializer_sizes(&loaded), [Some(SIZE as usize)]);
}

#[test]
fn initializers_sharing_one_address_are_bounded_by_the_file() {
    const DATA: [u8; 0x4000] = [0xAB; 0x4000];
    let share_first_address = |md: &mut MetadataEdit| {
        let first = md.field_rva_rows_mut()[0].rva;
        for row in md.field_rva_rows_mut() {
            row.rva = first;
        }
        Ok(())
    };

    // Two fields over the same data are fine.
    let module = module_with_initializers(2, DATA.len() as u32, &DATA);
    let loaded = Module::from_bytes(&write_with(&module, share_first_address)).unwrap();
    assert_eq!(loaded_initializer_sizes(&loaded), [Some(DATA.len()); 2]);

    // Thousands of rows don't multiply the file's bytes without end.
    let module = module_with_initializers(1, DATA.len() as u32, &DATA);
    let holder = module.find_type(("NS", "Holder")).unwrap();
    let field = holder.get().fields[0].get().clone();
    for index in 0..2000 {
        let mut copy = Field::new(field.flags, format!("copy{index}"), field.signature.clone());
        copy.initial_value = Some(vec![0; 4]);
        holder.add_field(copy);
    }
    let bytes = write_with(&module, share_first_address);
    let loaded = Module::from_bytes(&bytes).unwrap();
    let total: usize = loaded_initializer_sizes(&loaded).iter().flatten().sum();
    assert!(total <= 16 << 20, "{total} of {}", bytes.len());
}

#[test]
fn an_unreadable_embedded_resource_is_left_empty_unless_strict() {
    let mut module = Module::new("Res", ModuleKind::Dll, TargetRuntime::NetCore(9));
    module.add_embedded_resource("first", ManifestResourceFlags::Public, b"one".to_vec());
    module.add_embedded_resource("second", ManifestResourceFlags::Public, b"two".to_vec());
    let bytes = write_with(&module, |md| {
        md.manifest_resource_rows_mut()[0].offset = UNMAPPED_RVA;
        Ok(())
    });

    let loaded = Module::from_bytes(&bytes).unwrap();
    assert_eq!(loaded.embedded_resource("first").as_deref(), Some(&[][..]));
    assert_eq!(
        loaded.embedded_resource("second").as_deref(),
        Some(&b"two"[..])
    );

    let strict = ModuleLoadOptions::default().with_strict_resources(true);
    assert!(Module::from_bytes_with_options(&bytes, strict).is_err());
}

#[test]
fn attributes_on_a_stand_alone_signature_survive_a_round_trip() {
    let mut module = Module::new("Sigs", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let obsolete = module
        .corlib_attribute(("System", "ObsoleteAttribute"))
        .unwrap();
    let ty = module.add_type(
        TypeDef::new(TypeAttributes::Public, "NS", "Locals", Some(object)).with_attribute(obsolete),
    );
    ty.add_method(
        Method::public_static("M", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                let local = e.declare_local(TypeSig::INT32);
                e.ldc_i4(7).stloc(local).ldloc(local).ret();
            }),
        ),
    );
    // Point a copy of the type's attribute row at the locals signature.
    let bytes = write_with(&module, |md| {
        assert_eq!(md.stand_alone_sig_rows().len(), 1);
        let mut row = md.custom_attribute_rows()[0].clone();
        row.parent = CodedToken::new(HasCustomAttributeToken::StandAloneSig, 1);
        md.custom_attribute_rows_mut().push(row);
        md.sort_table(MetadataTable::CustomAttribute);
        Ok(())
    });

    let attributes_of = |module: &Module| {
        assert_eq!(module.stand_alone_sig_attributes.len(), 1);
        let attributes = &module.stand_alone_sig_attributes[0];
        assert_eq!(
            attributes.signature,
            StandAloneSig::Locals(vec![TypeSig::INT32])
        );
        attributes.custom_attributes.len()
    };
    let loaded = Module::from_bytes(&bytes).unwrap();
    assert_eq!(attributes_of(&loaded), 1);
    let rewritten = Module::from_bytes(&loaded.write().unwrap()).unwrap();
    assert_eq!(attributes_of(&rewritten), 1);
}

#[test]
fn an_edit_and_continue_delta_is_rejected_by_name() {
    let module = Module::new("Delta", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let bytes = write_with(&module, |md| {
        md.append_stream("#JTD", Vec::new());
        Ok(())
    });
    let error = Module::from_bytes(&bytes).unwrap_err().to_string();
    assert!(error.contains("#JTD"), "{error}");
}
