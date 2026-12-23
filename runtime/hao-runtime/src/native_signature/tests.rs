//! Native structs from the offsets and sizes a runtime gives.

use super::*;

fn offsets_and_size(described: &Struct) -> (Vec<usize>, usize) {
    let layout = described.layout(DataModel::host());
    (layout.offsets.to_vec(), layout.size)
}

#[test]
fn fields_where_c_puts_them_make_a_plain_struct() {
    let fields = [(0, Type::U8), (4, Type::I32), (8, Type::F64)];
    assert_eq!(
        struct_of("S", StructSize::Exactly(16), &fields).unwrap(),
        Struct::builder()
            .fields([Type::U8, Type::I32, Type::F64])
            .build()
    );
}

#[test]
fn fields_out_of_order_packed_and_overlapping_keep_their_offsets() {
    for (fields, size) in [
        (vec![(8, Type::I64), (0, Type::Pointer)], 16),
        (vec![(0, Type::U8), (1, Type::I32)], 5),
        (vec![(0, Type::U8), (2, Type::I64)], 10),
        (vec![(0, Type::F32), (0, Type::U32)], 4),
        (vec![(4, Type::I32)], 8),
        (vec![(0, Type::U8), (5, Type::I32)], 9),
    ] {
        let described = struct_of("S", StructSize::Exactly(size), &fields).unwrap();
        let expected: Vec<usize> = fields.iter().map(|(offset, _)| *offset).collect();
        assert_eq!(offsets_and_size(&described), (expected, size), "{fields:?}");
    }
}

#[test]
fn a_size_the_fields_do_not_have_is_refused() {
    for size in [StructSize::Exactly(12), StructSize::RoundedUpTo8(16)] {
        let why = struct_of("Game.Wide", size, &[(0, Type::I32)])
            .unwrap_err()
            .to_string();
        assert!(why.contains("`Game.Wide` has no native type"), "{why}");
    }
    assert!(struct_of("S", StructSize::Exactly(2), &[]).is_err());
}

#[test]
fn a_rounded_size_and_an_empty_struct_are_accepted() {
    let four = struct_of("S", StructSize::RoundedUpTo8(8), &[(0, Type::I32)]).unwrap();
    assert_eq!(offsets_and_size(&four), (vec![0], 4));
    for size in [StructSize::Exactly(1), StructSize::RoundedUpTo8(8)] {
        let empty = struct_of("S", size, &[]).unwrap();
        assert_eq!(offsets_and_size(&empty), (vec![0], 1));
    }
}
