use std::ffi::c_void;

use native::abi::{CallPlan, Flavor, Loc, RetPlan};
use native::{CallConv, DataModel, Signature, Struct, Type};

use crate::dotnet::entries::well_known::SystemType;
use crate::dotnet::entries::{ClassLayout, Field, Method, TypeDef, TypeDefOrRef};
use crate::dotnet::md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes};
use crate::dotnet::signature::{CallingConvention, FieldSig, MethodSig, SignatureFlags, TypeSig};
use crate::error::HaoError;
use crate::prelude::*;

fn module() -> Module {
    Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// A value type named `name` with instance fields of `fields`' types, and
/// `flags` (its layout).
fn value_type(
    module: &mut Module,
    name: &str,
    flags: TypeAttributes,
    fields: &[TypeSig],
) -> Entry<TypeDef> {
    value_type_in(module, "Game", name, flags, fields)
}

/// [`value_type`] in `namespace`.
fn value_type_in(
    module: &mut Module,
    namespace: &str,
    name: &str,
    flags: TypeAttributes,
    fields: &[TypeSig],
) -> Entry<TypeDef> {
    let base = module.corlib_type(SystemType::ValueType).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | flags,
        namespace,
        name,
        Some(base),
    ));
    for (i, field) in fields.iter().enumerate() {
        TypeDef::add_field(
            &ty,
            Field::new(
                FieldFlags::Public,
                format!("f{i}"),
                FieldSig::new(field.clone()),
            ),
        );
    }
    ty
}

fn sequential(module: &mut Module, name: &str, fields: &[TypeSig]) -> Entry<TypeDef> {
    value_type(module, name, TypeAttributes::SequentialLayout, fields)
}

fn by_value(ty: &Entry<TypeDef>) -> TypeSig {
    TypeSig::ValueType(TypeDefOrRef::TypeDef(ty.clone()))
}

fn static_method(ret: TypeSig, params: Vec<TypeSig>) -> Method {
    Method::new(
        MethodFlags::Static,
        "Method",
        MethodSig::new_static(ret, params),
    )
}

fn instance_method(ret: TypeSig, params: Vec<TypeSig>) -> Method {
    let mut signature = MethodSig::new_static(ret, params);
    signature.flags |= SignatureFlags::HAS_THIS;
    Method::new(MethodFlags::Public, "Method", signature)
}

fn floats(count: usize) -> Type {
    Struct::builder()
        .fields(std::iter::repeat_n(Type::F32, count))
        .build()
        .into()
}

/// The reason `result` failed with, which must be [`HaoError::NotNative`].
fn refusal(result: crate::error::Result<impl std::fmt::Debug>) -> String {
    match result {
        Err(HaoError::NotNative { type_name, reason }) => format!("{type_name}: {reason}"),
        other => panic!("expected NotNative, got {other:?}"),
    }
}

#[test]
fn primitives_references_and_this() {
    let method = instance_method(
        TypeSig::Primitive(crate::dotnet::signature::PrimitiveType::Char),
        vec![
            TypeSig::BOOL,
            TypeSig::Primitive(crate::dotnet::signature::PrimitiveType::I),
            TypeSig::STRING,
            TypeSig::SzArray(Box::new(TypeSig::INT32)),
            TypeSig::ByRef(Box::new(TypeSig::FLOAT64)),
            TypeSig::FLOAT64,
        ],
    );
    let signature = method.native_signature().unwrap();
    assert_eq!(
        signature.args(),
        [
            Type::Pointer,
            Type::U8,
            Type::isize(),
            Type::Pointer,
            Type::Pointer,
            Type::Pointer,
            Type::F64,
        ]
    );
    assert_eq!(signature.ret(), &Type::U16);
}

#[test]
fn an_enum_is_its_underlying_integer() {
    let mut module = module();
    let base = module.corlib_type(SystemType::Enum).unwrap();
    let flags = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Game",
        "Flags",
        Some(base),
    ));
    TypeDef::add_field(
        &flags,
        Field::new(
            FieldFlags::Public | FieldFlags::SpecialName | FieldFlags::RTSpecialName,
            "value__",
            FieldSig::new(TypeSig::Primitive(
                crate::dotnet::signature::PrimitiveType::U2,
            )),
        ),
    );
    let signature = static_method(TypeSig::VOID, vec![by_value(&flags)])
        .native_signature()
        .unwrap();
    assert_eq!(signature.args(), [Type::U16]);
}

#[test]
fn structs_nest_and_take_their_type_arguments() {
    let mut module = module();
    // struct Pair<T> { T first; T second; }, and struct Line { Pair<float> ends; int width; }
    let pair = sequential(&mut module, "Pair`1", &[TypeSig::Var(0), TypeSig::Var(0)]);
    let pair_of_floats = TypeSig::GenericInst {
        generic: Box::new(by_value(&pair)),
        args: vec![TypeSig::FLOAT32],
    };
    let line = sequential(
        &mut module,
        "Line",
        &[pair_of_floats.clone(), TypeSig::INT32],
    );
    let signature = static_method(by_value(&line), vec![pair_of_floats])
        .native_signature()
        .unwrap();
    assert_eq!(signature.args(), [floats(2)]);
    assert_eq!(
        signature.ret(),
        &Type::from(Struct::builder().field(floats(2)).field(Type::I32).build())
    );
}

#[test]
fn pack_one_is_a_packed_struct() {
    let mut module = module();
    let packed = sequential(&mut module, "Packed", &[TypeSig::BOOL, TypeSig::INT32]);
    packed.get_mut().class_layout = Some(ClassLayout {
        packing_size: 1,
        class_size: 0,
    });
    let signature = static_method(TypeSig::VOID, vec![by_value(&packed)])
        .native_signature()
        .unwrap();
    let expected = Struct::builder()
        .fields([Type::U8, Type::I32])
        .packed()
        .build();
    assert_eq!(signature.args(), [Type::from(expected)]);
}

/// A value type declared with a `StructLayout`: its layout kind, `Pack` and
/// `Size` (0 for none), and each field's type and `FieldOffset`.
fn declared(
    module: &mut Module,
    name: &str,
    layout: TypeAttributes,
    pack: u16,
    size: u32,
    fields: &[(TypeSig, Option<u32>)],
) -> Entry<TypeDef> {
    let types: Vec<TypeSig> = fields.iter().map(|(ty, _)| ty.clone()).collect();
    let ty = value_type(module, name, layout, &types);
    for (field, (_, offset)) in ty.get().fields.iter().zip(fields) {
        field.get_mut().offset = *offset;
    }
    if pack != 0 || size != 0 {
        ty.get_mut().class_layout = Some(ClassLayout {
            packing_size: pack,
            class_size: size,
        });
    }
    ty
}

/// `ty`'s native size, alignment and field offsets in this process.
fn size_align_offsets(ty: &Entry<TypeDef>) -> (usize, usize, Vec<usize>) {
    match by_value(ty).native_type().unwrap() {
        Type::Struct(native_struct) => {
            let layout = native_struct.layout(DataModel::host());
            (layout.size, layout.align, layout.offsets)
        }
        other => panic!("expected a struct, got {other:?}"),
    }
}

fn at_offsets<const N: usize>(fields: [(TypeSig, u32); N]) -> Vec<(TypeSig, Option<u32>)> {
    fields
        .into_iter()
        .map(|(ty, offset)| (ty, Some(offset)))
        .collect()
}

fn in_order<const N: usize>(fields: [TypeSig; N]) -> Vec<(TypeSig, Option<u32>)> {
    fields.into_iter().map(|ty| (ty, None)).collect()
}

// The expected sizes, alignments and offsets below are the ones the 64-bit
// runtime gives the same declarations (`Unsafe.SizeOf<T>()` and each field's
// offset).

#[test]
#[cfg(target_pointer_width = "64")]
fn every_pack_caps_field_alignment() {
    let mut module = module();
    // [StructLayout(LayoutKind.Sequential, Pack = N)]
    // struct Packed { byte a; int b; double c; }
    let fields = in_order([TypeSig::BYTE, TypeSig::INT32, TypeSig::FLOAT64]);
    let sequential = TypeAttributes::SequentialLayout;
    for (pack, expected) in [
        (0, (16, 8, vec![0, 4, 8])),
        (1, (13, 1, vec![0, 1, 5])),
        (2, (14, 2, vec![0, 2, 6])),
        (4, (16, 4, vec![0, 4, 8])),
        (8, (16, 8, vec![0, 4, 8])),
        (16, (16, 8, vec![0, 4, 8])),
        (32, (16, 8, vec![0, 4, 8])),
        (64, (16, 8, vec![0, 4, 8])),
        (128, (16, 8, vec![0, 4, 8])),
    ] {
        let name = format!("Pack{pack}");
        let packed = declared(&mut module, &name, sequential, pack, 0, &fields);
        assert_eq!(size_align_offsets(&packed), expected, "Pack = {pack}");
    }

    // A pack that caps nothing describes the same struct as none.
    let plain = declared(&mut module, "Plain", sequential, 0, 0, &fields);
    let pack_8 = declared(&mut module, "PlainPack8", sequential, 8, 0, &fields);
    assert_eq!(
        by_value(&plain).native_type().unwrap(),
        by_value(&pack_8).native_type().unwrap()
    );
}

#[test]
#[cfg(target_pointer_width = "64")]
fn a_packed_struct_nests_at_its_own_alignment() {
    let mut module = module();
    let sequential = TypeAttributes::SequentialLayout;
    let fields = in_order([TypeSig::BYTE, TypeSig::INT32, TypeSig::FLOAT64]);
    let pack_4 = declared(&mut module, "Pack4", sequential, 4, 0, &fields);
    let pack_2 = declared(&mut module, "Pack2", sequential, 2, 0, &fields);

    // [StructLayout(LayoutKind.Sequential, Pack = 2)]
    // struct Outer { byte tag; Pack4 inner; short tail; }
    let nested = in_order([TypeSig::BYTE, by_value(&pack_4), TypeSig::INT16]);
    let outer = declared(&mut module, "OuterPack2", sequential, 2, 0, &nested);
    assert_eq!(size_align_offsets(&outer), (20, 2, vec![0, 2, 18]));

    // struct Outer { byte tag; Pack2 inner; short tail; }
    let nested = in_order([TypeSig::BYTE, by_value(&pack_2), TypeSig::INT16]);
    let outer = declared(&mut module, "Outer", sequential, 0, 0, &nested);
    assert_eq!(size_align_offsets(&outer), (18, 2, vec![0, 2, 16]));
}

#[test]
#[cfg(target_pointer_width = "64")]
fn explicit_offsets_are_the_fields_places() {
    let mut module = module();
    let explicit = TypeAttributes::ExplicitLayout;
    let mut layout = |name: &str, pack: u16, fields: Vec<(TypeSig, Option<u32>)>| {
        let ty = declared(&mut module, name, explicit, pack, 0, &fields);
        size_align_offsets(&ty)
    };

    // A union: fields that overlap.
    let union = at_offsets([
        (TypeSig::INT64, 0),
        (TypeSig::FLOAT64, 0),
        (TypeSig::INT32, 4),
    ]);
    assert_eq!(layout("Union", 0, union), (8, 8, vec![0, 0, 4]));
    // Bytes between fields that no field describes.
    let sparse = at_offsets([(TypeSig::INT32, 0), (TypeSig::FLOAT64, 16)]);
    assert_eq!(layout("Sparse", 0, sparse), (24, 8, vec![0, 16]));
    // Fields at offsets their alignment wouldn't choose.
    let odd = at_offsets([(TypeSig::INT32, 1), (TypeSig::INT16, 6)]);
    assert_eq!(layout("Odd", 0, odd), (8, 4, vec![1, 6]));
    // Fields declared out of their order in memory.
    let reversed = at_offsets([(TypeSig::INT32, 8), (TypeSig::INT64, 0)]);
    assert_eq!(layout("Reversed", 0, reversed), (16, 8, vec![8, 0]));

    // The size is rounded up to the alignment, which `Pack` caps.
    let tail = || at_offsets([(TypeSig::INT64, 0), (TypeSig::BYTE, 9)]);
    assert_eq!(layout("Tail", 0, tail()), (16, 8, vec![0, 9]));
    assert_eq!(layout("TailPack1", 1, tail()), (10, 1, vec![0, 9]));
    assert_eq!(layout("TailPack2", 2, tail()), (10, 2, vec![0, 9]));
}

#[test]
fn an_explicit_layout_at_the_c_offsets_is_a_plain_struct() {
    let mut module = module();
    let fields = at_offsets([(TypeSig::INT32, 0), (TypeSig::FLOAT32, 4)]);
    let explicit = TypeAttributes::ExplicitLayout;
    let explicit = declared(&mut module, "Explicit", explicit, 0, 0, &fields);
    let signature = static_method(TypeSig::VOID, vec![by_value(&explicit)])
        .native_signature()
        .unwrap();
    let expected = Struct::builder().fields([Type::I32, Type::F32]).build();
    assert_eq!(signature.args(), [Type::from(expected)]);
}

#[test]
#[cfg(target_pointer_width = "64")]
fn an_explicit_layout_keeps_its_offsets_around_a_reference() {
    let mut module = module();
    let explicit = TypeAttributes::ExplicitLayout;
    let mut layout = |name: &str, pack: u16, fields: Vec<(TypeSig, Option<u32>)>| {
        let ty = declared(&mut module, name, explicit, pack, 0, &fields);
        size_align_offsets(&ty)
    };

    let fields = at_offsets([
        (TypeSig::INT32, 0),
        (TypeSig::STRING, 8),
        (TypeSig::BYTE, 16),
    ]);
    assert_eq!(layout("Named", 0, fields), (24, 8, vec![0, 8, 16]));
    let fields = at_offsets([
        (TypeSig::INT32, 8),
        (TypeSig::STRING, 0),
        (TypeSig::BYTE, 12),
    ]);
    assert_eq!(layout("NamedFirst", 0, fields), (16, 8, vec![8, 0, 12]));
    // A struct holding a reference stays pointer-aligned whatever its pack.
    let fields = at_offsets([(TypeSig::STRING, 0), (TypeSig::BYTE, 8)]);
    assert_eq!(layout("NamedPack1", 1, fields), (16, 8, vec![0, 8]));
}

#[test]
#[cfg(target_pointer_width = "64")]
fn a_sequential_struct_of_references_ignores_pack_and_size() {
    let mut module = module();
    let sequential = TypeAttributes::SequentialLayout;
    let fields = in_order([TypeSig::STRING, TypeSig::INT64]);
    let packed = declared(&mut module, "HandlePack1", sequential, 1, 0, &fields);
    assert_eq!(size_align_offsets(&packed), (16, 8, vec![0, 8]));
    let sized = declared(&mut module, "HandleSize32", sequential, 0, 32, &fields);
    assert_eq!(size_align_offsets(&sized), (16, 8, vec![0, 8]));
}

#[test]
#[cfg(target_pointer_width = "64")]
fn a_size_its_fields_already_have_changes_nothing() {
    let mut module = module();
    let sequential = TypeAttributes::SequentialLayout;
    let mut layout = |name: &str, size: u32, fields: Vec<(TypeSig, Option<u32>)>| {
        let ty = declared(&mut module, name, sequential, 0, size, &fields);
        size_align_offsets(&ty)
    };
    // A size smaller than the fields is ignored.
    let one_int = || in_order([TypeSig::INT32]);
    assert_eq!(layout("Size2", 2, one_int()), (4, 4, vec![0]));
    assert_eq!(layout("Size4", 4, one_int()), (4, 4, vec![0]));
    let int_and_byte = in_order([TypeSig::INT32, TypeSig::BYTE]);
    assert_eq!(layout("Size8", 8, int_and_byte), (8, 4, vec![0, 4]));
}

#[test]
fn layouts_a_native_struct_cant_express_are_refused() {
    let mut module = module();
    let sequential = TypeAttributes::SequentialLayout;
    let mut refused = |name: &str,
                       layout: TypeAttributes,
                       pack: u16,
                       size: u32,
                       fields: Vec<(TypeSig, Option<u32>)>| {
        let ty = declared(&mut module, name, layout, pack, size, &fields);
        refusal(static_method(TypeSig::VOID, vec![by_value(&ty)]).native_signature())
    };

    let fields = in_order([TypeSig::INT32, TypeSig::INT64]);
    let why = refused("Auto", TypeAttributes::AutoLayout, 0, 0, fields);
    assert!(why.contains("auto-layout"), "{why}");

    // The runtime makes each of these exactly `Size` bytes: larger than its
    // fields, or short of a multiple of its alignment.
    let one_int = || in_order([TypeSig::INT32]);
    let why = refused("Size16", sequential, 0, 16, one_int());
    assert!(why.starts_with("Game.Size16: `Size = 16`"), "{why}");
    let why = refused("Size5", sequential, 0, 5, one_int());
    assert!(why.contains("`Size = 5`"), "{why}");
    let int_and_byte = in_order([TypeSig::INT32, TypeSig::BYTE]);
    let why = refused("Size6", sequential, 0, 6, int_and_byte);
    assert!(why.contains("`Size = 6`"), "{why}");
    let why = refused("Size32", TypeAttributes::ExplicitLayout, 0, 32, {
        at_offsets([(TypeSig::INT32, 0)])
    });
    assert!(why.contains("`Size = 32`"), "{why}");
    let why = refused("EmptySize8", sequential, 0, 8, Vec::new());
    assert!(why.contains("`Size = 8`"), "{why}");

    let why = refused("Pack3", sequential, 3, 0, one_int());
    assert!(why.contains("`Pack = 3`"), "{why}");

    let fields = vec![(TypeSig::INT32, Some(0)), (TypeSig::INT32, None)];
    let why = refused("Unplaced", TypeAttributes::ExplicitLayout, 0, 0, fields);
    assert!(why.contains("no offset"), "{why}");
}

// The offsets below are the ones the 64-bit runtime gives the same
// declarations: object references first, then the other fields from the
// largest to the smallest, then the fields that are structs.

#[test]
#[cfg(target_pointer_width = "64")]
fn a_struct_holding_a_reference_has_the_runtimes_field_order() {
    let mut module = module();
    let by_ref = || TypeSig::ByRef(Box::new(TypeSig::INT32));
    let mut layout = |name: &str, fields: &[TypeSig]| {
        let ty = sequential(&mut module, name, fields);
        size_align_offsets(&ty)
    };

    // struct { long a; object o; }
    let fields = [TypeSig::INT64, TypeSig::OBJECT];
    assert_eq!(layout("LongObject", &fields), (16, 8, vec![8, 0]));
    // struct { string s; float f; }
    let fields = [TypeSig::STRING, TypeSig::FLOAT32];
    assert_eq!(layout("Named", &fields), (16, 8, vec![0, 8]));
    // struct { double d; string s; long l; object o; }
    let fields = [
        TypeSig::FLOAT64,
        TypeSig::STRING,
        TypeSig::INT64,
        TypeSig::OBJECT,
    ];
    assert_eq!(layout("TwoOfEach", &fields), (32, 8, vec![16, 0, 24, 8]));
    // struct { float f; string s; byte b; int i; short sh; }
    let fields = [
        TypeSig::FLOAT32,
        TypeSig::STRING,
        TypeSig::BYTE,
        TypeSig::INT32,
        TypeSig::INT16,
    ];
    assert_eq!(layout("Mixed", &fields), (24, 8, vec![8, 0, 18, 12, 16]));
    // struct { float f; object o; double d; object o2; short sh; long l; byte b; int i; }
    let fields = [
        TypeSig::FLOAT32,
        TypeSig::OBJECT,
        TypeSig::FLOAT64,
        TypeSig::OBJECT,
        TypeSig::INT16,
        TypeSig::INT64,
        TypeSig::BYTE,
        TypeSig::INT32,
    ];
    assert_eq!(
        layout("EverySize", &fields),
        (48, 8, vec![32, 0, 16, 8, 40, 24, 42, 36])
    );
    // struct { int* p; object o; nint n; byte b; delegate*<void> f; }
    let fields = [
        TypeSig::Ptr(Box::new(TypeSig::INT32)),
        TypeSig::OBJECT,
        TypeSig::NATIVE_INT,
        TypeSig::BYTE,
        TypeSig::FnPtr(Box::new(MethodSig::new_static(TypeSig::VOID, vec![]))),
    ];
    assert_eq!(layout("Pointers", &fields), (40, 8, vec![8, 0, 16, 32, 24]));
    // ref struct { long a; ref int r; object o; int i; }: a `ref` field is
    // placed as a pointer, not as an object reference.
    let fields = [TypeSig::INT64, by_ref(), TypeSig::OBJECT, TypeSig::INT32];
    assert_eq!(layout("RefAndObject", &fields), (32, 8, vec![8, 16, 0, 24]));
}

#[test]
#[cfg(target_pointer_width = "64")]
fn struct_fields_follow_the_others_around_a_reference() {
    let mut module = module();
    let ints = sequential(&mut module, "Ints", &[TypeSig::INT32, TypeSig::INT32]);
    let bytes = sequential(
        &mut module,
        "Bytes3",
        &[TypeSig::BYTE, TypeSig::BYTE, TypeSig::BYTE],
    );
    let holder = sequential(&mut module, "Holder", &[TypeSig::INT64, TypeSig::OBJECT]);
    let pair = sequential(&mut module, "Pair`1", &[TypeSig::Var(0), TypeSig::INT64]);
    let pair_of = |argument: TypeSig| TypeSig::GenericInst {
        generic: Box::new(by_value(&pair)),
        args: vec![argument],
    };
    let mut layout = |name: &str, fields: &[TypeSig]| {
        let ty = sequential(&mut module, name, fields);
        size_align_offsets(&ty)
    };

    // struct { byte b; Ints inner; object o; long l; }
    let fields = [
        TypeSig::BYTE,
        by_value(&ints),
        TypeSig::OBJECT,
        TypeSig::INT64,
    ];
    assert_eq!(layout("IntsLast", &fields), (32, 8, vec![16, 20, 0, 8]));
    // struct { Bytes3 t; object o; short s; byte x; }
    let fields = [
        by_value(&bytes),
        TypeSig::OBJECT,
        TypeSig::INT16,
        TypeSig::BYTE,
    ];
    assert_eq!(layout("BytesLast", &fields), (16, 8, vec![11, 0, 8, 10]));
    // A reference in a nested struct counts.
    // struct { Holder h; long z; }
    let fields = [by_value(&holder), TypeSig::INT64];
    assert_eq!(layout("HolderLast", &fields), (24, 8, vec![8, 0]));
    // struct { byte b; Holder h; byte c; }
    let fields = [TypeSig::BYTE, by_value(&holder), TypeSig::BYTE];
    assert_eq!(layout("BytesThenHolder", &fields), (24, 8, vec![0, 8, 1]));
    // struct { Holder h; long z; object o; int i; }
    let fields = [
        by_value(&holder),
        TypeSig::INT64,
        TypeSig::OBJECT,
        TypeSig::INT32,
    ];
    assert_eq!(
        layout("HolderAndObject", &fields),
        (40, 8, vec![24, 8, 0, 16])
    );
    // struct { Pair<object> p; int i; Pair<int> q; }
    let fields = [
        pair_of(TypeSig::OBJECT),
        TypeSig::INT32,
        pair_of(TypeSig::INT32),
    ];
    assert_eq!(layout("Pairs", &fields), (40, 8, vec![8, 0, 24]));
}

#[test]
#[cfg(target_pointer_width = "64")]
fn a_ref_field_alone_leaves_a_struct_sequential() {
    let mut module = module();
    let by_ref = || TypeSig::ByRef(Box::new(TypeSig::INT32));
    // ref struct { int x; ref int r; long l; }
    let fields = [TypeSig::INT32, by_ref(), TypeSig::INT64];
    let plain = sequential(&mut module, "RefInOrder", &fields);
    assert_eq!(size_align_offsets(&plain), (24, 8, vec![0, 8, 16]));
    // [StructLayout(LayoutKind.Sequential, Pack = 1)] ref struct { byte b; ref int r; int i; }
    let fields = in_order([TypeSig::BYTE, by_ref(), TypeSig::INT32]);
    let layout = TypeAttributes::SequentialLayout;
    let packed = declared(&mut module, "RefPack1", layout, 1, 0, &fields);
    assert_eq!(size_align_offsets(&packed), (13, 1, vec![0, 1, 9]));
}

#[test]
#[cfg(target_arch = "x86_64")]
fn a_struct_holding_a_reference_is_passed_by_its_runtime_layout() {
    let mut module = module();
    // struct { double d; object o; }: the reference is the first 8 bytes.
    let fields = [TypeSig::FLOAT64, TypeSig::OBJECT];
    let double_object = sequential(&mut module, "DoubleObject", &fields);
    let signature = static_method(TypeSig::VOID, vec![by_value(&double_object)])
        .signature
        .native_signature_for(CallConv::SysV64, Flavor::Unix)
        .unwrap();
    let plan = CallPlan::new(&signature, Flavor::Unix);
    let pieces: Vec<(u32, Loc)> = plan.args[0]
        .pieces()
        .iter()
        .map(|piece| (piece.offset, piece.loc))
        .collect();
    assert_eq!(pieces, [(0, Loc::Gpr(0)), (8, Loc::Sse(0))]);
}

/// `System.Int128`, as a reference to the core library's.
fn int128(module: &mut Module) -> TypeSig {
    TypeSig::ValueType(module.corlib_type("System.Int128").unwrap())
}

// As the 64-bit runtime of .NET 8 and later has them: `Unsafe.SizeOf<T>()`,
// and the offset of a field after a `byte`.
#[test]
#[cfg(target_pointer_width = "64")]
fn a_128_bit_integer_is_aligned_to_16_bytes() {
    let mut module = module();
    for name in ["System.Int128", "System.UInt128"] {
        // No definition is loaded: the layout is the runtime's own.
        let ty = TypeSig::ValueType(module.corlib_type(name).unwrap());
        let Type::Struct(native_struct) = ty.native_type().unwrap() else {
            panic!("{name} is a struct");
        };
        let layout = native_struct.layout(DataModel::host());
        assert_eq!((layout.size, layout.align), (16, 16), "{name}");
        assert_eq!(native_struct.fields(), [Type::U64, Type::U64], "{name}");
    }
    let int128 = int128(&mut module);
    // struct { byte b; Int128 v; }
    let after_a_byte = sequential(&mut module, "ByteInt128", &[TypeSig::BYTE, int128.clone()]);
    assert_eq!(size_align_offsets(&after_a_byte), (32, 16, vec![0, 16]));
    // struct { long a; Int128 v; }
    let after_a_long = sequential(&mut module, "LongInt128", &[TypeSig::INT64, int128.clone()]);
    assert_eq!(size_align_offsets(&after_a_long), (32, 16, vec![0, 16]));
    // struct { Int128 v; object o; byte b; }
    let fields = [int128, TypeSig::OBJECT, TypeSig::BYTE];
    let with_object = sequential(&mut module, "Int128Object", &fields);
    assert_eq!(size_align_offsets(&with_object), (32, 16, vec![16, 0, 8]));
}

#[test]
#[cfg(target_arch = "x86_64")]
fn a_128_bit_integer_is_passed_in_two_registers_or_refused_on_the_stack() {
    let mut module = module();
    let int128 = int128(&mut module);
    let sysv = |ret: TypeSig, params: Vec<TypeSig>| {
        static_method(ret, params)
            .signature
            .native_signature_for(CallConv::SysV64, Flavor::Unix)
    };

    // (long, Int128): the second and third registers; returned in two.
    let signature = sysv(int128.clone(), vec![TypeSig::INT64, int128.clone()]).unwrap();
    let plan = CallPlan::new(&signature, Flavor::Unix);
    let locations: Vec<Loc> = plan.args[1]
        .pieces()
        .iter()
        .map(|piece| piece.loc)
        .collect();
    assert_eq!(locations, [Loc::Gpr(1), Loc::Gpr(2)]);
    assert!(matches!(plan.ret, RetPlan::Regs(_)), "{:?}", plan.ret);

    // With one register left it goes on the stack whole, where the first
    // stack argument is aligned either way.
    let mut params = vec![TypeSig::INT64; 5];
    params.extend([int128.clone(), TypeSig::INT64]);
    let signature = sysv(TypeSig::VOID, params).unwrap();
    let plan = CallPlan::new(&signature, Flavor::Unix);
    assert_eq!(first_location(&plan, 5), Loc::Stack(0));
    assert_eq!(first_location(&plan, 6), Loc::Gpr(5));

    // After a stack argument the runtime puts it at the next 8 bytes, where
    // a native signature would skip to a multiple of 16.
    let mut params = vec![TypeSig::INT64; 7];
    params.push(int128.clone());
    let why = refusal(sysv(TypeSig::VOID, params));
    assert!(why.starts_with("System.Int128: "), "{why}");
    assert!(why.contains("stack"), "{why}");
}

#[test]
fn hardware_vectors_are_refused() {
    let mut module = module();
    let vector = |module: &mut Module, namespace: &str, name: &str| {
        // Declared as the core library declares them: 64-bit integer fields.
        let fields = [TypeSig::UINT64, TypeSig::UINT64];
        let layout = TypeAttributes::SequentialLayout;
        let ty = value_type_in(module, namespace, name, layout, &fields);
        TypeSig::GenericInst {
            generic: Box::new(by_value(&ty)),
            args: vec![TypeSig::FLOAT32],
        }
    };
    for name in ["Vector64`1", "Vector128`1", "Vector256`1", "Vector512`1"] {
        let vector = vector(&mut module, "System.Runtime.Intrinsics", name);
        let why = refusal(static_method(TypeSig::VOID, vec![vector.clone()]).native_signature());
        assert!(why.contains("hardware vector"), "{why}");
        let why = refusal(static_method(vector.clone(), vec![]).native_signature());
        assert!(why.contains("hardware vector"), "{why}");
        // As a field too.
        let holder = sequential(&mut module, &format!("Holds{name}"), &[vector]);
        let why = refusal(static_method(TypeSig::VOID, vec![by_value(&holder)]).native_signature());
        assert!(why.contains("hardware vector"), "{why}");
    }
    let sized_by_the_processor = vector(&mut module, "System.Numerics", "Vector`1");
    let why =
        refusal(static_method(TypeSig::VOID, vec![sized_by_the_processor]).native_signature());
    assert!(why.contains("processor"), "{why}");
}

// `System.Numerics`' fixed-size vectors are structs of floats to the runtime
// too: it passes `Vector2` in one SSE register, `Vector3`, `Vector4` and
// `Quaternion` in two, and returns them the same way.
#[test]
#[cfg(target_arch = "x86_64")]
fn the_fixed_size_numerics_vectors_are_structs_of_floats() {
    let mut module = module();
    for (name, count, registers) in [("Vector2", 2, 1), ("Vector3", 3, 2), ("Vector4", 4, 2)] {
        let fields = vec![TypeSig::FLOAT32; count];
        let layout = TypeAttributes::SequentialLayout;
        let ty = value_type_in(&mut module, "System.Numerics", name, layout, &fields);
        let signature = static_method(by_value(&ty), vec![by_value(&ty)])
            .signature
            .native_signature_for(CallConv::SysV64, Flavor::Unix)
            .unwrap();
        assert_eq!(signature.args(), [floats(count)]);
        let plan = CallPlan::new(&signature, Flavor::Unix);
        let locations: Vec<Loc> = plan.args[0]
            .pieces()
            .iter()
            .map(|piece| piece.loc)
            .collect();
        let expected: Vec<Loc> = (0..registers).map(Loc::Sse).collect();
        assert_eq!(locations, expected, "{name}");
        assert!(
            matches!(plan.ret, RetPlan::Regs(_)),
            "{name}: {:?}",
            plan.ret
        );
    }
}

#[test]
fn a_managed_method_on_32_bit_x86_is_refused() {
    let managed = [
        static_method(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        instance_method(TypeSig::VOID, vec![]),
    ];
    for method in managed {
        for flavor in [Flavor::Msvc, Flavor::Windows, Flavor::Unix] {
            let why = refusal(
                method
                    .signature
                    .native_signature_for(CallConv::Cdecl, flavor),
            );
            assert!(why.contains("32-bit x86"), "{why}");
        }
    }
    // An unmanaged signature names a convention a native signature has.
    let mut unmanaged = MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    for (named, expected) in [
        (CallingConvention::C, CallConv::Cdecl),
        (CallingConvention::StdCall, CallConv::Stdcall),
        (CallingConvention::FastCall, CallConv::Fastcall),
    ] {
        unmanaged.calling_convention = named;
        let signature = unmanaged
            .native_signature_for(CallConv::Cdecl, Flavor::Msvc)
            .unwrap();
        assert_eq!(signature.conv(), expected);
    }
}

#[test]
fn shared_generic_code_is_refused() {
    let why = refusal(static_method(TypeSig::VOID, vec![TypeSig::MVar(0)]).native_signature());
    assert!(why.contains("method type parameter"), "{why}");

    let why = refusal(static_method(TypeSig::Var(0), vec![]).native_signature());
    assert!(why.contains("type parameter"), "{why}");

    let mut generic = static_method(TypeSig::VOID, vec![]);
    generic.signature.flags |= SignatureFlags::GENERIC;
    generic.signature.generic_param_count = 1;
    let why = refusal(generic.native_signature());
    assert!(why.starts_with("Method: a generic method"), "{why}");
}

/// `struct Big { long a, b, c; }`: returned through a hidden pointer under
/// every convention.
fn big(module: &mut Module) -> Entry<TypeDef> {
    sequential(
        module,
        "Big",
        &[TypeSig::INT64, TypeSig::INT64, TypeSig::INT64],
    )
}

/// A function pointer's signature with the unmanaged `thiscall` convention:
/// `this` is its first parameter.
fn unmanaged_thiscall(ret: TypeSig, params: Vec<TypeSig>) -> MethodSig {
    let mut signature = MethodSig::new_static(ret, params);
    signature.calling_convention = CallingConvention::ThisCall;
    signature
}

fn first_location(plan: &CallPlan, argument: usize) -> Loc {
    plan.args[argument].pieces()[0].loc
}

#[test]
fn a_static_method_takes_the_hidden_return_pointer_first() {
    let mut module = module();
    let big = big(&mut module);
    let signature: Signature = static_method(by_value(&big), vec![TypeSig::INT32])
        .native_signature()
        .unwrap();
    assert_eq!(signature.args(), [Type::I32]);
    assert!(!signature.this_before_hidden_return());
}

#[test]
#[cfg(target_arch = "x86_64")]
fn an_instance_method_takes_this_before_the_hidden_return_pointer() {
    let mut module = module();
    let big = big(&mut module);
    let signature = instance_method(by_value(&big), vec![TypeSig::INT32])
        .native_signature()
        .unwrap();
    assert_eq!(signature.args(), [Type::Pointer, Type::I32]);
    assert!(signature.this_before_hidden_return());

    // `this`, the pointer, then the argument: the first three integer
    // registers of either 64-bit convention.
    let plan = CallPlan::new(&signature, Flavor::host());
    assert_eq!(first_location(&plan, 0), Loc::Gpr(0));
    assert_eq!(plan.ret, RetPlan::Indirect { loc: Loc::Gpr(1) });
    assert_eq!(first_location(&plan, 1), Loc::Gpr(2));

    // A value that comes back in a register is placed as it is without `this`.
    let small = sequential(&mut module, "Small", &[TypeSig::INT32, TypeSig::INT32]);
    let signature = instance_method(by_value(&small), vec![TypeSig::INT32])
        .native_signature()
        .unwrap();
    let plan = CallPlan::new(&signature, Flavor::host());
    assert!(matches!(plan.ret, RetPlan::Regs(_)), "{:?}", plan.ret);
    assert_eq!(first_location(&plan, 1), Loc::Gpr(1));
}

#[test]
fn an_explicit_this_goes_before_the_hidden_return_pointer() {
    let mut module = module();
    let big = big(&mut module);
    let mut signature = MethodSig::new_static(by_value(&big), vec![TypeSig::OBJECT]);
    signature.flags |= SignatureFlags::HAS_THIS | SignatureFlags::EXPLICIT_THIS;
    let signature = signature.native_signature().unwrap();
    assert_eq!(signature.args(), [Type::Pointer]);
    assert!(signature.this_before_hidden_return());
}

#[repr(C)]
#[derive(Debug, Default, PartialEq)]
struct BigValue {
    a: i64,
    b: i64,
    c: i64,
}

/// What a compiler makes of an instance method `Big Scale(long factor)` on
/// an object holding one `long`: `this`, the pointer the result is written
/// through, then the argument.
#[cfg(target_arch = "x86_64")]
extern "C" fn scale(this: *const i64, result: *mut BigValue, factor: i64) -> *mut BigValue {
    let held = unsafe { *this };
    unsafe {
        result.write(BigValue {
            a: held,
            b: held * factor,
            c: factor,
        })
    };
    result
}

#[test]
#[cfg(target_arch = "x86_64")]
fn an_instance_method_returning_a_struct_through_memory_is_called() {
    let mut module = module();
    let big = big(&mut module);
    let signature = instance_method(by_value(&big), vec![TypeSig::INT64])
        .native_signature()
        .unwrap();
    let function = unsafe { native::Function::builder_at(scale as *const c_void) }
        .signature(signature)
        .build()
        .unwrap();

    let held = 7i64;
    let (this, factor) = (&raw const held, 6i64);
    let mut result = BigValue::default();
    let arguments = [(&raw const this).cast(), (&raw const factor).cast()];
    unsafe { function.call_raw(&arguments, (&raw mut result).cast()) }.unwrap();
    assert_eq!(result, BigValue { a: 7, b: 42, c: 6 });
}

#[test]
fn an_unmanaged_thiscall_is_a_member_function_on_windows() {
    let mut module = module();
    let big = big(&mut module);
    let small = sequential(&mut module, "Small", &[TypeSig::INT32, TypeSig::INT32]);
    let this = TypeSig::Ptr(Box::new(TypeSig::VOID));
    let returning = |ret: &Entry<TypeDef>| {
        unmanaged_thiscall(by_value(ret), vec![this.clone(), TypeSig::INT32])
    };

    // Win64: `this` in rcx, the pointer in rdx.
    let signature = returning(&big)
        .native_signature_for(CallConv::Win64, Flavor::Msvc)
        .unwrap();
    assert!(signature.this_before_hidden_return());
    let plan = CallPlan::new(&signature, Flavor::Msvc);
    assert_eq!(first_location(&plan, 0), Loc::Gpr(0));
    assert_eq!(plan.ret, RetPlan::Indirect { loc: Loc::Gpr(1) });
    assert_eq!(first_location(&plan, 1), Loc::Gpr(2));

    // 32-bit `thiscall`: `this` in ecx, the pointer the first stack argument.
    let signature = returning(&big)
        .native_signature_for(CallConv::Cdecl, Flavor::Msvc)
        .unwrap();
    assert_eq!(signature.conv(), CallConv::Thiscall);
    let plan = CallPlan::new(&signature, Flavor::Msvc);
    assert_eq!(first_location(&plan, 0), Loc::Gpr(0));
    assert_eq!(plan.ret, RetPlan::Indirect { loc: Loc::Stack(0) });
    assert_eq!(first_location(&plan, 1), Loc::Stack(4));

    // A member function returns even a small struct through the pointer,
    // where a native signature returns it in a register.
    for flavor in [Flavor::Msvc, Flavor::Windows] {
        let why = refusal(returning(&small).native_signature_for(CallConv::Win64, flavor));
        assert!(
            why.contains("member function returns every struct"),
            "{why}"
        );
    }
    let scalar = unmanaged_thiscall(TypeSig::INT32, vec![this.clone()]);
    assert!(scalar
        .native_signature_for(CallConv::Win64, Flavor::Msvc)
        .is_ok());
}

#[test]
fn an_unmanaged_thiscall_is_a_c_function_elsewhere() {
    let mut module = module();
    let big = big(&mut module);
    let small = sequential(&mut module, "Small", &[TypeSig::INT32, TypeSig::INT32]);
    let this = TypeSig::Ptr(Box::new(TypeSig::VOID));

    let signature = unmanaged_thiscall(by_value(&big), vec![this.clone()])
        .native_signature_for(CallConv::SysV64, Flavor::Unix)
        .unwrap();
    assert!(!signature.this_before_hidden_return());
    let plan = CallPlan::new(&signature, Flavor::Unix);
    assert_eq!(plan.ret, RetPlan::Indirect { loc: Loc::Gpr(0) });
    assert_eq!(first_location(&plan, 0), Loc::Gpr(1));

    let signature = unmanaged_thiscall(by_value(&small), vec![this])
        .native_signature_for(CallConv::SysV64, Flavor::Unix)
        .unwrap();
    let plan = CallPlan::new(&signature, Flavor::Unix);
    assert!(matches!(plan.ret, RetPlan::Regs(_)), "{:?}", plan.ret);
}
