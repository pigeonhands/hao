//! Methods taking structs of every layout, to compare what a runtime says of
//! their signatures with what hao reads from their metadata.
#![allow(dead_code, reason = "each test binary uses the part of this it needs")]

use hao::{
    dotnet::{
        entries::{
            well_known::SystemType, ClassLayout, Entry, Field, GenericParam, Method, TypeDef,
            TypeDefOrRef,
        },
        il::Emitter,
        md::streams::tables_stream::{FieldFlags, MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use native::{DataModel, Signature, Type};

/// The namespace and the class with the methods: `<assembly>.Methods`.
pub const CLASS: &str = "Methods";

/// The methods declared here, to be called `static`ally: `Take<name>(S, int)`
/// and `Return<name>(object)` for each struct.
pub struct DeclaredStructs {
    pub module: Module,
    pub methods: Vec<Entry<Method>>,
}

const SEQUENTIAL: TypeAttributes = TypeAttributes::SequentialLayout;
const EXPLICIT: TypeAttributes = TypeAttributes::ExplicitLayout;
const AUTO: TypeAttributes = TypeAttributes::AutoLayout;

pub fn by_value(ty: &Entry<TypeDef>) -> TypeSig {
    TypeSig::ValueType(TypeDefOrRef::TypeDef(ty.clone()))
}

/// A struct of `fields`, each at its offset if it has one, with a `Pack` and
/// a `Size` (0 for none).
pub fn declare_struct(
    module: &mut Module,
    name: &str,
    layout: TypeAttributes,
    (pack, size): (u16, u32),
    fields: &[(TypeSig, Option<u32>)],
) -> Entry<TypeDef> {
    let base = module.corlib_type(SystemType::ValueType).unwrap();
    let namespace = module.name().trim_end_matches(".dll").to_owned();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | layout,
        namespace,
        name,
        Some(base),
    ));
    for (index, (field, offset)) in fields.iter().enumerate() {
        let mut declared = Field::new(
            FieldFlags::Public,
            format!("f{index}"),
            FieldSig::new(field.clone()),
        );
        declared.offset = *offset;
        ty.add_field(declared);
    }
    // A static field, which is in no struct.
    ty.add_field(Field::public_static(
        "shared",
        FieldSig::new(TypeSig::INT64),
    ));
    if (pack, size) != (0, 0) {
        ty.get_mut().class_layout = Some(ClassLayout {
            packing_size: pack,
            class_size: size,
        });
    }
    ty
}

/// Adds `static returns name(params)`, which is never run.
pub fn add_method(
    ty: &Entry<TypeDef>,
    name: &str,
    returns: TypeSig,
    params: Vec<TypeSig>,
) -> Entry<Method> {
    let mut method = Method::public_static(name, MethodSig::new_static(returns, params)).with_body(
        Emitter::build(|e| {
            e.ldnull().throw();
        }),
    );
    method.impl_flags |= MethodImplFlags::NoInlining;
    ty.add_method(method)
}

fn in_order<const N: usize>(fields: [TypeSig; N]) -> Vec<(TypeSig, Option<u32>)> {
    fields.into_iter().map(|field| (field, None)).collect()
}

fn at<const N: usize>(fields: [(TypeSig, u32); N]) -> Vec<(TypeSig, Option<u32>)> {
    fields
        .into_iter()
        .map(|(field, offset)| (field, Some(offset)))
        .collect()
}

/// Structs whose layout hao reads from metadata, of the kinds its docs list.
/// Those `holding_references` have an object in them.
pub fn declared_structs(
    assembly: &str,
    target: TargetRuntime,
    holding_references: bool,
) -> DeclaredStructs {
    use TypeSig as T;
    let mut module = Module::new(assembly, ModuleKind::Dll, target);
    let mut structs: Vec<(String, TypeSig)> = Vec::new();
    let mut add = |module: &mut Module, name: &str, layout, pack_and_size, fields: Vec<_>| {
        let ty = declare_struct(module, name, layout, pack_and_size, &fields);
        structs.push((name.to_owned(), by_value(&ty)));
        by_value(&ty)
    };
    let floats = add(
        &mut module,
        "Floats",
        SEQUENTIAL,
        (0, 0),
        in_order([T::FLOAT32, T::FLOAT32, T::FLOAT32]),
    );
    let mixed = add(
        &mut module,
        "Mixed",
        SEQUENTIAL,
        (0, 0),
        in_order([T::BYTE, T::INT32, T::FLOAT64]),
    );
    add(
        &mut module,
        "Small",
        SEQUENTIAL,
        (0, 0),
        in_order([T::BOOL, T::CHAR, T::SBYTE]),
    );
    add(
        &mut module,
        "One",
        SEQUENTIAL,
        (0, 0),
        in_order([T::UINT32]),
    );
    add(
        &mut module,
        "Large",
        SEQUENTIAL,
        (0, 0),
        in_order([T::INT64, T::INT64, T::INT64]),
    );
    add(
        &mut module,
        "Pointers",
        SEQUENTIAL,
        (0, 0),
        in_order([T::NATIVE_INT, T::Ptr(Box::new(T::INT32))]),
    );
    let nested = add(
        &mut module,
        "Nested",
        SEQUENTIAL,
        (0, 0),
        in_order([T::BYTE, floats.clone(), T::INT16]),
    );
    add(
        &mut module,
        "NestedTwice",
        SEQUENTIAL,
        (0, 0),
        in_order([nested, T::INT64]),
    );
    for pack in [1, 2, 4, 8, 16] {
        let packed = add(
            &mut module,
            &format!("Pack{pack}"),
            SEQUENTIAL,
            (pack, 0),
            in_order([T::BYTE, T::INT32, T::FLOAT64]),
        );
        add(
            &mut module,
            &format!("AroundPack{pack}"),
            SEQUENTIAL,
            (0, 0),
            in_order([T::BYTE, packed, T::INT16]),
        );
    }
    add(
        &mut module,
        "SizeItHasAnyway",
        SEQUENTIAL,
        (0, 16),
        in_order([T::BYTE, T::INT32, T::FLOAT64]),
    );
    add(
        &mut module,
        "Union",
        EXPLICIT,
        (0, 0),
        at([(T::INT64, 0), (T::FLOAT64, 0), (T::INT32, 4)]),
    );
    add(
        &mut module,
        "UnionOfFloatAndInt",
        EXPLICIT,
        (0, 0),
        at([(T::FLOAT32, 0), (T::INT32, 0)]),
    );
    add(
        &mut module,
        "Sparse",
        EXPLICIT,
        (0, 0),
        at([(T::INT32, 0), (T::FLOAT64, 16)]),
    );
    add(
        &mut module,
        "Odd",
        EXPLICIT,
        (0, 0),
        at([(T::INT32, 1), (T::INT16, 6)]),
    );
    add(
        &mut module,
        "Reversed",
        EXPLICIT,
        (0, 0),
        at([(T::INT32, 8), (T::INT64, 0)]),
    );
    add(
        &mut module,
        "TailPack1",
        EXPLICIT,
        (1, 0),
        at([(T::INT64, 0), (T::BYTE, 9)]),
    );
    add(
        &mut module,
        "TailPack2",
        EXPLICIT,
        (2, 0),
        at([(T::INT64, 0), (T::BYTE, 9)]),
    );
    if holding_references {
        add(
            &mut module,
            "LongAndObject",
            SEQUENTIAL,
            (0, 0),
            in_order([T::INT64, T::OBJECT]),
        );
        add(
            &mut module,
            "Scattered",
            SEQUENTIAL,
            (0, 0),
            in_order([T::FLOAT32, T::STRING, T::BYTE, T::INT32, T::INT16]),
        );
        add(
            &mut module,
            "AroundStruct",
            SEQUENTIAL,
            (0, 0),
            in_order([T::BYTE, mixed, T::OBJECT, T::INT64]),
        );
        add(
            &mut module,
            "PackIgnored",
            SEQUENTIAL,
            (1, 0),
            in_order([T::BYTE, T::OBJECT]),
        );
        add(
            &mut module,
            "ExplicitObject",
            EXPLICIT,
            (0, 0),
            at([(T::OBJECT, 8), (T::INT32, 0)]),
        );
        add(
            &mut module,
            "ExplicitObjectPack1",
            EXPLICIT,
            (1, 0),
            at([(T::OBJECT, 0), (T::BYTE, 8)]),
        );
    }
    // struct Optional<T> { bool has; T value; }
    let optional = declare_struct(
        &mut module,
        "Optional`1",
        SEQUENTIAL,
        (0, 0),
        &in_order([T::BOOL, T::Var(0)]),
    );
    optional.add_generic_param(GenericParam::new(0, "T"));
    for (name, argument) in [
        ("Byte", T::BYTE),
        ("Double", T::FLOAT64),
        ("Floats", floats),
    ] {
        let instantiated = T::GenericInst {
            generic: Box::new(by_value(&optional)),
            args: vec![argument],
        };
        structs.push((format!("Optional{name}"), instantiated));
    }
    let class = module.add_static_class(assembly, CLASS).unwrap();
    let mut methods = Vec::new();
    for (name, ty) in structs {
        methods.push(add_method(
            &class,
            &format!("Take{name}"),
            T::VOID,
            vec![ty.clone(), T::INT32],
        ));
        methods.push(add_method(
            &class,
            &format!("Return{name}"),
            ty,
            vec![T::INT32],
        ));
    }
    let primitives = vec![
        T::BOOL,
        T::CHAR,
        T::SBYTE,
        T::BYTE,
        T::INT16,
        T::UINT16,
        T::INT32,
        T::UINT32,
        T::INT64,
        T::UINT64,
        T::FLOAT32,
        T::FLOAT64,
        T::NATIVE_INT,
        T::NATIVE_UINT,
        T::STRING,
        T::OBJECT,
        T::SzArray(Box::new(T::INT32)),
        T::ByRef(Box::new(T::INT64)),
        T::Ptr(Box::new(T::BYTE)),
    ];
    methods.push(add_method(
        &class,
        "Primitives",
        T::ByRef(Box::new(T::INT16)),
        primitives,
    ));
    DeclaredStructs { module, methods }
}

/// Whether both describe a value of the same size, with the same things at
/// the same offsets.
pub fn is_same_layout(one: &Type, other: &Type) -> bool {
    match (one, other) {
        (Type::Struct(one), Type::Struct(other)) => {
            let (a, b) = (
                one.layout(DataModel::host()),
                other.layout(DataModel::host()),
            );
            (a.size, &a.offsets) == (b.size, &b.offsets)
                && one.fields().len() == other.fields().len()
                && one
                    .fields()
                    .iter()
                    .zip(other.fields())
                    .all(|(one, other)| is_same_layout(one, other))
        }
        _ => one == other,
    }
}

/// Fails unless both signatures pass everything the same way.
pub fn assert_same_signature(name: &str, one: &Signature, other: &Signature) {
    let same = one.conv() == other.conv()
        && one.this_before_hidden_return() == other.this_before_hidden_return()
        && one.args().len() == other.args().len()
        && is_same_layout(one.ret(), other.ret())
        && one
            .args()
            .iter()
            .zip(other.args())
            .all(|(one, other)| is_same_layout(one, other));
    assert!(same, "{name}:\n{one:?}\n{other:?}");
}
