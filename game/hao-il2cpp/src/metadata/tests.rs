use super::{reader::MAX_NESTING_DEPTH, *};

/// Build a minimal valid `global-metadata.dat` for `version` whose only
/// non-empty section is `methods`, carrying the raw bytes `method`.
fn metadata_with_method(version: u32, method: &[u8]) -> Vec<u8> {
    let names = section_names(version).unwrap();
    let header_end = 8 + names.len() * header_entry_size(version);
    let methods_index = names.iter().position(|n| *n == "methods").unwrap();

    let mut buf = Vec::new();
    buf.extend_from_slice(&SANITY.to_le_bytes());
    buf.extend_from_slice(&version.to_le_bytes());
    for (i, _) in names.iter().enumerate() {
        if i == methods_index {
            buf.extend_from_slice(&(header_end as u32).to_le_bytes());
            buf.extend_from_slice(&(method.len() as u32).to_le_bytes());
        } else {
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
        }
    }
    assert_eq!(buf.len(), header_end);
    buf.extend_from_slice(method);
    buf
}

/// v31 dispatch: the method record is 36 bytes with a `returnParameterToken`
/// inserted after `return_type` that must be skipped, not surfaced as any
/// later field. (Reference layout; no real v31 game to validate against.)
#[test]
fn finds_a_fields_default_value_by_field_index() {
    // (field, type, data) records; not in field order, field 7 listed twice.
    let records = words(&[7, 1, 10, 3, 2, 20, 7, 3, 30]);
    let metadata = Metadata::parse(metadata_bytes(
        29,
        &[Section::new("field_default_values", records, 3)],
    ))
    .unwrap();
    let data_index = |field| metadata.field_default_value(field).map(|d| d.data_index);
    assert_eq!(data_index(3), Some(20));
    assert_eq!(data_index(7), Some(10));
    assert_eq!(data_index(4), None);
    assert_eq!(data_index(-1), None);
}

#[test]
fn v31_method_record_skips_return_parameter_token() {
    let mut m = Vec::new();
    for v in [11u32, 22, 33, 0xDEAD_BEEF, 44, 55, 66] {
        m.extend_from_slice(&v.to_le_bytes());
    }
    for v in [7u16, 8, 9, 10] {
        m.extend_from_slice(&v.to_le_bytes());
    }
    assert_eq!(m.len(), 36);

    let md = Metadata::parse(metadata_with_method(31, &m)).unwrap();
    assert_eq!(md.version, 31);
    assert_eq!(md.methods.len(), 1);
    let method = &md.methods[0];
    assert_eq!(method.name_index, 11);
    assert_eq!(method.declaring_type, 22);
    assert_eq!(method.return_type, 33);
    // 0xDEADBEEF was the returnParameterToken and must be discarded.
    assert_eq!(method.parameter_start, 44);
    assert_eq!(method.generic_container_index, 55);
    assert_eq!(method.token, 66);
    assert_eq!(method.flags, 7);
    assert_eq!(method.parameter_count, 10);
}

/// v29 stays a 32-byte record with no `returnParameterToken`.
#[test]
fn v29_method_record_is_unchanged() {
    let mut m = Vec::new();
    for v in [11u32, 22, 33, 44, 55, 66] {
        m.extend_from_slice(&v.to_le_bytes());
    }
    for v in [7u16, 8, 9, 10] {
        m.extend_from_slice(&v.to_le_bytes());
    }
    assert_eq!(m.len(), 32);

    let md = Metadata::parse(metadata_with_method(29, &m)).unwrap();
    assert_eq!(md.methods.len(), 1);
    let method = &md.methods[0];
    assert_eq!(method.return_type, 33);
    assert_eq!(method.parameter_start, 44);
    assert_eq!(method.generic_container_index, 55);
}

use crate::test_support::{metadata_bytes, v29_type_definition, words, Section};

fn is_bad_section(result: Result<Metadata>, section: &str) -> bool {
    matches!(result, Err(Error::BadSection(name)) if name == section)
}

#[test]
fn v39_parameters_without_a_record_count_are_rejected() {
    let bytes = metadata_bytes(39, &[Section::new("parameters", vec![0; 12], 0)]);
    assert!(is_bad_section(Metadata::parse(bytes), "parameters"));
}

#[test]
fn v39_type_index_width_must_be_an_index_width() {
    // Strides of 8, 11 and 16 bytes give type index widths of 0, 3 and 8.
    for stride in [8usize, 11, 16] {
        let bytes = metadata_bytes(39, &[Section::new("parameters", vec![0; stride * 2], 2)]);
        assert!(
            is_bad_section(Metadata::parse(bytes), "parameters"),
            "stride {stride}"
        );
    }
    // A size that isn't a whole number of records.
    let bytes = metadata_bytes(39, &[Section::new("parameters", vec![0; 25], 2)]);
    assert!(is_bad_section(Metadata::parse(bytes), "parameters"));
}

#[test]
fn v39_table_size_must_match_its_record_count() {
    let parameters = Section::new("parameters", vec![0; 12], 1);
    // A field is `name(u32) typeIndex(4) token(u32)` here: 12 bytes, so 2 records.
    let fields = Section::new("fields", vec![0; 24], 5);
    let bytes = metadata_bytes(39, &[parameters, fields]);
    assert!(is_bad_section(Metadata::parse(bytes), "fields"));

    let parameters = Section::new("parameters", vec![0; 12], 1);
    let fields = Section::new("fields", vec![0; 24], 2);
    let metadata = Metadata::parse(metadata_bytes(39, &[parameters, fields])).unwrap();
    assert_eq!(metadata.fields.len(), 2);
}

/// v29 metadata with one type definition per `nested_lists` entry, each
/// listing the given nested type indices.
fn v29_with_nesting(nested_lists: &[&[i32]]) -> Vec<u8> {
    let mut types = Vec::new();
    let mut nested = Vec::new();
    for list in nested_lists {
        types.extend(v29_type_definition(
            1,
            (nested.len() / 4) as i32,
            list.len() as u16,
        ));
        for index in *list {
            nested.extend_from_slice(&index.to_le_bytes());
        }
    }
    metadata_bytes(
        29,
        &[
            Section::new("string", b"\0T\0".to_vec(), 0),
            Section::new("type_definitions", types, 0),
            Section::new("nested_types", nested, 0),
        ],
    )
}

#[test]
fn nesting_cycles_are_rejected() {
    let two_cycle = v29_with_nesting(&[&[1], &[0]]);
    assert!(is_bad_section(Metadata::parse(two_cycle), "nested_types"));
    let self_nested = v29_with_nesting(&[&[0]]);
    assert!(is_bad_section(Metadata::parse(self_nested), "nested_types"));
}

#[test]
fn nesting_deeper_than_the_limit_is_rejected() {
    let chain = |length: usize| -> Vec<Vec<i32>> {
        (0..length)
            .map(|i| {
                if i + 1 < length {
                    vec![i as i32 + 1]
                } else {
                    vec![]
                }
            })
            .collect()
    };
    let lists = chain(MAX_NESTING_DEPTH + 1);
    let refs: Vec<&[i32]> = lists.iter().map(Vec::as_slice).collect();
    let metadata = Metadata::parse(v29_with_nesting(&refs)).unwrap();
    let innermost = MAX_NESTING_DEPTH as TypeDefinitionIndex;
    let expected = vec!["T"; MAX_NESTING_DEPTH + 1].join("/");
    assert_eq!(metadata.type_full_name(innermost), expected);

    let lists = chain(MAX_NESTING_DEPTH + 2);
    let refs: Vec<&[i32]> = lists.iter().map(Vec::as_slice).collect();
    assert!(is_bad_section(
        Metadata::parse(v29_with_nesting(&refs)),
        "nested_types"
    ));
}

#[test]
fn unknown_version_is_rejected() {
    let mut buf = Vec::new();
    buf.extend_from_slice(&SANITY.to_le_bytes());
    buf.extend_from_slice(&30u32.to_le_bytes());
    assert!(matches!(
        Metadata::parse(buf),
        Err(Error::UnsupportedVersion(30))
    ));
}
