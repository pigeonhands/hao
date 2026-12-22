//! Runs against a real game's metadata. Set `HAO_IL2CPP_METADATA` to a v29
//! `global-metadata.dat`, or `HAO_IL2CPP_GAME` to the game's folder. Skipped otherwise.

use hao_il2cpp::Metadata;

fn metadata() -> Option<Metadata> {
    let path = std::env::var_os("HAO_IL2CPP_METADATA")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let game = std::env::var_os("HAO_IL2CPP_GAME")?;
            std::fs::read_dir(game)
                .ok()?
                .filter_map(|e| {
                    e.ok()
                        .map(|e| e.path().join("il2cpp_data/Metadata/global-metadata.dat"))
                })
                .find(|p| p.exists())
        });
    let Some(path) = path else {
        eprintln!("skipping: set HAO_IL2CPP_METADATA or HAO_IL2CPP_GAME to test against a game");
        return None;
    };
    Some(Metadata::from_path(path).unwrap())
}

#[test]
fn reads_images_and_types() {
    let Some(metadata) = metadata() else { return };
    let names: Vec<&str> = metadata
        .images
        .iter()
        .map(|i| metadata.image_name(i))
        .collect();
    assert!(names.contains(&"mscorlib.dll"));
    assert!(names.contains(&"Assembly-CSharp.dll"));
    // v29 partitions the type definitions across images contiguously; v39
    // (Unity 6) groups them differently, so only check the invariant on v29.
    if metadata.version < 39 {
        let total: u32 = metadata.images.iter().map(|i| i.type_count).sum();
        assert_eq!(total as usize, metadata.type_definitions.len());
    }
}

#[test]
fn reads_members_of_system_string() {
    let Some(metadata) = metadata() else { return };
    let string = (0..metadata.type_definitions.len() as i32)
        .find(|i| metadata.type_full_name(*i) == "System.String")
        .unwrap();
    let t = &metadata.type_definitions[string as usize];
    let fields: Vec<&str> = metadata
        .type_fields(t)
        .iter()
        .map(|f| metadata.string(f.name_index))
        .collect();
    assert!(fields.contains(&"_stringLength") && fields.contains(&"_firstChar"));

    let concat = metadata
        .type_methods(t)
        .iter()
        .find(|m| metadata.string(m.name_index) == "Concat" && m.parameter_count == 2)
        .unwrap();
    let params: Vec<&str> = metadata
        .method_parameters(concat)
        .iter()
        .map(|p| metadata.string(p.name_index))
        .collect();
    assert_eq!(params.len(), 2);
}

#[test]
fn nested_type_names() {
    let Some(metadata) = metadata() else { return };
    assert!((0..metadata.type_definitions.len() as i32).any(
        |i| metadata.type_full_name(i) == "System.Collections.Generic.Dictionary`2/Enumerator"
    ));
}

/// Find a type definition by its full name.
fn find(metadata: &Metadata, full: &str) -> Option<i32> {
    (0..metadata.type_definitions.len() as i32).find(|i| metadata.type_full_name(*i) == full)
}

#[test]
fn nested_types_reverse_map_to_their_declaring_type() {
    let Some(metadata) = metadata() else { return };
    // Any type that actually declares nested types exercises the accessor.
    let parent = (0..metadata.type_definitions.len() as i32)
        .find(|i| {
            !metadata
                .type_nested_types(&metadata.type_definitions[*i as usize])
                .is_empty()
        })
        .expect("some type declares a nested type");
    for &nested in metadata.type_nested_types(&metadata.type_definitions[parent as usize]) {
        assert_eq!(
            metadata.declaring_type_definition(nested),
            Some(parent),
            "nested type {} should name its enclosing type back",
            metadata.type_full_name(nested)
        );
    }
}

#[test]
fn string_has_a_length_property() {
    let Some(metadata) = metadata() else { return };
    let string = find(&metadata, "System.String").expect("System.String");
    let names: Vec<&str> = metadata
        .type_properties(&metadata.type_definitions[string as usize])
        .iter()
        .map(|p| metadata.string(p.name_index))
        .collect();
    assert!(
        names.contains(&"Length"),
        "System.String declares a Length property, got {names:?}"
    );
}

#[test]
fn base_type_and_interfaces() {
    let Some(metadata) = metadata() else { return };
    // String derives from Object and implements interfaces.
    let string = find(&metadata, "System.String").expect("System.String");
    let s = &metadata.type_definitions[string as usize];
    assert!(
        metadata.type_parent(s).is_some(),
        "System.String has a base type"
    );
    assert!(
        !metadata.type_interfaces(s).is_empty(),
        "System.String implements interfaces (IComparable, IEnumerable, ...)"
    );
    // Object has no base type (parent_index -1).
    let object = find(&metadata, "System.Object").expect("System.Object");
    assert_eq!(
        metadata.type_parent(&metadata.type_definitions[object as usize]),
        None,
        "System.Object has no base type"
    );
}
