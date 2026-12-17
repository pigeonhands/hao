//! A boxed in-module enum renders as `Enum.ToString()` does, and an in-module
//! object without a `ToString` override renders as its type's name.

use hao::dotnet::entries::{Constant, CustomAttributeCtor};
use hao::dotnet::il::Emitter;
use hao::dotnet::signature::ElementType;
use hao::prelude::well_known::{ConvertMethod, StringMethod, SystemType};
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Enums", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `enum name { members }` of `int`, `[Flags]` when `flags`.
fn add_enum(
    module: &mut Module,
    name: &str,
    flags: bool,
    members: &[(&str, i32)],
) -> Entry<TypeDef> {
    let enum_type = module.corlib_type(SystemType::Enum).unwrap();
    let mut def = TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Enums",
        name,
        Some(enum_type),
    );
    if flags {
        let attribute = module.corlib_type(SystemType::FlagsAttribute).unwrap();
        let ctor = module
            .import_method_on(
                &attribute,
                ".ctor",
                MethodSig::new_instance(TypeSig::VOID, vec![]),
            )
            .unwrap();
        def = def.with_attribute(CustomAttributeCtor::try_from(ctor).unwrap());
    }
    let def = module.add_type(def);
    def.add_field(Field::new(
        FieldFlags::Public | FieldFlags::SpecialName | FieldFlags::RTSpecialName,
        "value__",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let own = TypeSig::value_type(TypeDefOrRef::TypeDef(def.clone()));
    for (member, value) in members {
        let mut field = Field::new(
            FieldFlags::Public | FieldFlags::Static | FieldFlags::Literal,
            *member,
            FieldSig { ty: own.clone() },
        );
        field.constant = Some(Constant {
            element_type: ElementType::I4,
            value: value.to_le_bytes().to_vec(),
        });
        def.add_field(field);
    }
    def
}

/// `string.Concat((object)(ty)value)`, run.
fn concat(module: &mut Module, ty: &Entry<TypeDef>, value: i32) -> Option<Value> {
    let concat = module
        .import_well_known_method(StringMethod::ConcatObj)
        .unwrap();
    let ty = TypeDefOrRef::TypeDef(ty.clone());
    let holder = module
        .add_static_class("Enums", &format!("Text{value}"))
        .unwrap();
    let m = holder.add_method(
        Method::public_static("Text", MethodSig::new_static(TypeSig::STRING, vec![])).with_body(
            Emitter::build(move |e| {
                e.ldc_i4(value).box_(ty).call(concat).ret();
            }),
        ),
    );
    run_method(&m, &[])
}

fn text(s: &str) -> Option<Value> {
    Some(Value::Str(s.into()))
}

#[test]
fn an_enum_renders_its_members_name_or_its_number() {
    let mut module = module();
    let color = add_enum(
        &mut module,
        "Color",
        false,
        &[("Red", 0), ("Green", 1), ("Blue", 2)],
    );
    assert_eq!(concat(&mut module, &color, 1), text("Green"));
    assert_eq!(concat(&mut module, &color, 42), text("42"));
    assert_eq!(concat(&mut module, &color, -3), text("-3"));
}

#[test]
fn a_flags_enum_renders_the_members_that_make_it_up() {
    let mut module = module();
    let access = add_enum(
        &mut module,
        "Access",
        true,
        &[("None", 0), ("A", 1), ("B", 2), ("C", 4), ("AB", 3)],
    );
    // An exact member, members largest first (AB covers 1|2), the zero member,
    // and bits no member covers.
    assert_eq!(concat(&mut module, &access, 2), text("B"));
    assert_eq!(concat(&mut module, &access, 5), text("A, C"));
    assert_eq!(concat(&mut module, &access, 7), text("AB, C"));
    assert_eq!(concat(&mut module, &access, 0), text("None"));
    assert_eq!(concat(&mut module, &access, 9), text("9"));
}

#[test]
fn members_sharing_a_value_stop_the_run() {
    // Which of the two names the runtime gives is unspecified.
    let mut module = module();
    let twins = add_enum(&mut module, "Twins", false, &[("One", 1), ("Uno", 1)]);
    assert_eq!(concat(&mut module, &twins, 1), None);
}

#[test]
fn convert_reads_a_boxed_enum_as_its_underlying_type() {
    let mut module = module();
    let color = add_enum(&mut module, "Color", false, &[("Red", 0), ("Green", 1)]);
    let to_int64 = module
        .import_well_known_method(ConvertMethod::ToInt64Obj)
        .unwrap();
    let ty = TypeDefOrRef::TypeDef(color);
    let holder = module.add_static_class("Enums", "Convert").unwrap();
    let m = holder.add_method(
        Method::public_static("Convert", MethodSig::new_static(TypeSig::INT64, vec![])).with_body(
            Emitter::build(move |e| {
                e.ldc_i4(1).box_(ty).call(to_int64).ret();
            }),
        ),
    );
    assert_eq!(run_method(&m, &[]), Some(Value::I64(1)));
}

#[test]
fn an_object_without_a_to_string_override_renders_its_type_name() {
    // class Plain {}   class Custom { public override string ToString() => "x"; }
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let class = |module: &mut Module, name: &str| {
        let def = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Enums",
            name,
            Some(object.clone()),
        ));
        def.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
            e.ret();
        })))
    };
    let plain = class(&mut module, "Plain");
    let custom = class(&mut module, "Custom");
    custom.get().declaring_type.upgrade().unwrap().add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Virtual | MethodFlags::HideBySig,
            "ToString",
            MethodSig::new_instance(TypeSig::STRING, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldstr("x").ret();
        })),
    );
    let concat = module
        .import_well_known_method(StringMethod::ConcatObj)
        .unwrap();
    let render = |module: &mut Module, ctor: Entry<Method>, name: &str| {
        let concat = concat.clone();
        let holder = module.add_static_class("Enums", name).unwrap();
        let m = holder.add_method(
            Method::public_static("Text", MethodSig::new_static(TypeSig::STRING, vec![]))
                .with_body(Emitter::build(move |e| {
                    e.newobj(ctor).call(concat).ret();
                })),
        );
        run_method(&m, &[])
    };
    assert_eq!(
        render(&mut module, plain, "RenderPlain"),
        text("Enums.Plain")
    );
    // An override would have to run, which the intrinsics can't do.
    assert_eq!(render(&mut module, custom, "RenderCustom"), None);
}
