//! A class whose base is a generic instance (`class Leaf : Mid<int>`) still
//! has every type above it: virtual and interface calls, casts and
//! `ToString` reach members declared above the generic base.
//!
//! ```csharp
//! interface IParent { int Parent { get; } }
//! class Root : IParent { public int Parent => 7; }
//! class Mid<T> : Root { public enum Flags { None } public Flags flags; public override string ToString() => "mid"; }
//! class Leaf : Mid<int> { }
//! ```

use hao::dotnet::entries::{InterfaceImpl, TypeSpec};
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{StringMethod, SystemType};
use hao::prelude::*;
use hao_vm::{run_method, Value};

struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    root: Entry<TypeDef>,
    leaf_ctor: Entry<Method>,
    get_parent: Entry<Method>,
    flags: Entry<Field>,
}

fn method(flags: MethodFlags, name: &str, ret: TypeSig) -> Method {
    Method::new(flags, name, MethodSig::new_instance(ret, vec![]))
}

fn fixture() -> Fixture {
    let mut module = Module::new("Bases", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let enum_base = module.corlib_type(SystemType::Enum).unwrap();
    let holder = module.add_static_class("Bases", "Holder").unwrap();

    let parent = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Interface | TypeAttributes::Abstract,
        "Bases",
        "IParent",
        None,
    ));
    let get_parent = parent.add_method(method(
        MethodFlags::Public
            | MethodFlags::HideBySig
            | MethodFlags::NewSlot
            | MethodFlags::Abstract
            | MethodFlags::Virtual
            | MethodFlags::SpecialName,
        "get_Parent",
        TypeSig::INT32,
    ));

    let root = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Bases",
        "Root",
        Some(object),
    ));
    root.get_mut().interfaces.push(InterfaceImpl {
        interface: TypeDefOrRef::TypeDef(parent),
        custom_attributes: Vec::new(),
    });
    root.add_method(
        method(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::NewSlot
                | MethodFlags::Virtual
                | MethodFlags::Final
                | MethodFlags::SpecialName,
            "get_Parent",
            TypeSig::INT32,
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(7).ret();
        })),
    );

    let mid = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Bases",
        "Mid`1",
        Some(TypeDefOrRef::TypeDef(root.clone())),
    ));
    mid.add_generic_param(GenericParam::new(0, "T"));
    mid.add_method(
        method(
            MethodFlags::Public | MethodFlags::HideBySig | MethodFlags::Virtual,
            "ToString",
            TypeSig::STRING,
        )
        .with_body(Emitter::build(|e| {
            e.ldstr("mid").ret();
        })),
    );
    // An enum nested in a generic type is generic itself.
    let flags_enum = mid.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic | TypeAttributes::Sealed,
        "",
        "Flags",
        Some(enum_base),
    ));
    flags_enum.add_generic_param(GenericParam::new(0, "T"));
    flags_enum.add_field(Field::new(
        FieldFlags::Public | FieldFlags::SpecialName | FieldFlags::RTSpecialName,
        "value__",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let flags = mid.add_field(Field::new(
        FieldFlags::Public,
        "flags",
        FieldSig {
            ty: TypeSig::GenericInst {
                generic: Box::new(TypeSig::ValueType(TypeDefOrRef::TypeDef(flags_enum))),
                args: vec![TypeSig::Var(0)],
            },
        },
    ));

    let mid_of_int = TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
        signature: TypeSig::generic_class(TypeDefOrRef::TypeDef(mid), vec![TypeSig::INT32]),
        custom_attributes: Vec::new(),
    }));
    let leaf = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Bases",
        "Leaf",
        Some(mid_of_int),
    ));
    let leaf_ctor = leaf.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ret();
    })));
    Fixture {
        module,
        holder,
        root,
        leaf_ctor,
        get_parent,
        flags,
    }
}

impl Fixture {
    /// `static <ret> Entry() { <body on new Leaf()> }`, run.
    fn run(&self, ret: TypeSig, body: impl FnOnce(&mut Emitter)) -> Option<Value> {
        let mut emit = Emitter::new();
        emit.newobj(self.leaf_ctor.clone());
        body(&mut emit);
        emit.ret();
        let entry = self.holder.add_method(
            Method::public_static("Entry", MethodSig::new_static(ret, vec![]))
                .with_body(emit.finish()),
        );
        run_method(&entry, &[])
    }
}

#[test]
fn an_interface_call_reaches_the_implementation_above_a_generic_base() {
    let f = fixture();
    let get_parent = f.get_parent.clone();
    let value = f.run(TypeSig::INT32, |e| {
        e.callvirt(get_parent);
    });
    assert_eq!(value, Some(Value::I32(7)));
}

#[test]
fn a_cast_sees_the_types_above_a_generic_base() {
    let f = fixture();
    let root = TypeDefOrRef::TypeDef(f.root.clone());
    let value = f.run(TypeSig::BOOL, |e| {
        e.isinst(root).op(OpCode::Ldnull).op(OpCode::Cgt_Un);
    });
    assert_eq!(value, Some(Value::I32(1)));
}

#[test]
fn to_string_declared_on_a_generic_base_renders() {
    let mut f = fixture();
    let concat = f
        .module
        .import_well_known_method(StringMethod::ConcatObj)
        .unwrap();
    let value = f.run(TypeSig::STRING, |e| {
        e.call(concat);
    });
    assert_eq!(value, Some(Value::Str("mid".into())));
}

#[test]
fn a_generic_enum_field_defaults_to_zero() {
    let f = fixture();
    let flags = f.flags.clone();
    let value = f.run(TypeSig::INT32, |e| {
        e.ldfld(flags);
    });
    assert_eq!(value, Some(Value::I32(0)));
}
