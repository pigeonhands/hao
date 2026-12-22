//! Generic code runs under its instantiation: `!0`/`!!0` stand for the type
//! arguments of the call, so `default(T)`, `box T`, `sizeof T` and a generic
//! type's fields act on the real types.

use hao::dotnet::entries::{MemberRef, MemberRefParent, MethodDefOrRef, MethodSpec, TypeSpec};
use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::dotnet::signature::MemberRefSig;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Generics", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `method<type_args…>` as a call token.
fn instantiate(method: &Entry<Method>, type_args: Vec<TypeSig>) -> MemberToken {
    MemberToken::MethodSpec(Entry::new(MethodSpec {
        method: MethodDefOrRef::Method(method.clone()),
        instantiation: type_args,
        custom_attributes: Vec::new(),
    }))
}

/// A type token for `sig`.
fn type_spec(sig: TypeSig) -> MemberToken {
    MemberToken::TypeSpec(Entry::new(TypeSpec {
        signature: sig,
        custom_attributes: Vec::new(),
    }))
}

/// A static generic method `name<T>` on `holder`.
fn generic_method(
    holder: &Entry<TypeDef>,
    name: &str,
    ret: TypeSig,
    params: Vec<TypeSig>,
    body: MethodBody,
) -> Entry<Method> {
    let mut sig = MethodSig::new_static(ret, params);
    sig.generic_param_count = 1;
    let method = holder.add_method(Method::public_static(name, sig).with_body(body));
    method.add_generic_param(GenericParam::new(0, "T"));
    method
}

/// `static T Default<T>() { T t = default; return t; }`, called as
/// `Default<arg>()`. The module comes back too, to keep its types alive.
fn default_of(arg: impl FnOnce(&mut Module) -> TypeSig) -> (Option<Value>, Module) {
    let mut module = module();
    let arg = arg(&mut module);
    let holder = module.add_static_class("Generics", "Holder").unwrap();
    let default = generic_method(
        &holder,
        "Default",
        TypeSig::MVar(0),
        vec![],
        Emitter::build(|e| {
            let t = e.declare_local(TypeSig::MVar(0));
            e.ldloca(t).initobj(type_spec(TypeSig::MVar(0)));
            e.ldloc(t).ret();
        }),
    );
    let ret = arg.clone();
    let entry = holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(ret, vec![])).with_body(
            Emitter::build(|e| {
                e.call(instantiate(&default, vec![arg])).ret();
            }),
        ),
    );
    (run_method(&entry, &[]), module)
}

#[test]
fn default_of_a_type_parameter_is_the_argument_s_zero() {
    assert_eq!(default_of(|_| TypeSig::INT32).0, Some(Value::I32(0)));
    assert_eq!(default_of(|_| TypeSig::INT64).0, Some(Value::I64(0)));
    assert_eq!(default_of(|_| TypeSig::STRING).0, Some(Value::Null));
}

#[test]
fn default_of_an_in_module_struct_is_a_fresh_struct() {
    let (value, _module) = default_of(|module| {
        let value_type = module.corlib_type(SystemType::ValueType).unwrap();
        let point = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Sealed,
            "Generics",
            "Point",
            Some(value_type),
        ));
        point.add_field(Field::new(
            FieldFlags::Public,
            "X",
            FieldSig { ty: TypeSig::INT32 },
        ));
        TypeSig::value_type(TypeDefOrRef::TypeDef(point))
    });
    let Some(Value::Object(point)) = value else {
        panic!("expected a struct, got {value:?}");
    };
    assert_eq!(point.borrow().ty.get().name, "Point");
}

/// `static bool IsInt<T>(T x) => x is int;` and `static int Size<T>() => sizeof(T);`
#[test]
fn box_and_sizeof_see_the_argument() {
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let holder = module.add_static_class("Generics", "Holder").unwrap();
    let is_int = generic_method(
        &holder,
        "IsInt",
        TypeSig::BOOL,
        vec![TypeSig::MVar(0)],
        Emitter::build(|e| {
            e.ldarg(0).box_(type_spec(TypeSig::MVar(0))).isinst(int);
            e.op(OpCode::Ldnull).op(OpCode::Cgt_Un).ret();
        }),
    );
    let size = generic_method(
        &holder,
        "Size",
        TypeSig::INT32,
        vec![],
        Emitter::build(|e| {
            e.emit(hao::dotnet::il::Instruction::new(
                OpCode::Sizeof,
                hao::dotnet::il::Operand::Token(type_spec(TypeSig::MVar(0))),
            ));
            e.ret();
        }),
    );
    let entry = |name: &str, body: MethodBody| {
        holder.add_method(
            Method::public_static(name, MethodSig::new_static(TypeSig::INT32, vec![]))
                .with_body(body),
        )
    };
    let int_is_int = entry(
        "IntIsInt",
        Emitter::build(|e| {
            e.ldc_i4(5)
                .call(instantiate(&is_int, vec![TypeSig::INT32]))
                .ret();
        }),
    );
    let string_is_int = entry(
        "StringIsInt",
        Emitter::build(|e| {
            e.ldstr("five")
                .call(instantiate(&is_int, vec![TypeSig::STRING]))
                .ret();
        }),
    );
    let size_of_long = entry(
        "SizeOfLong",
        Emitter::build(|e| {
            e.call(instantiate(&size, vec![TypeSig::INT64])).ret();
        }),
    );
    // Size<int>() * 100 + Size<long>(): one body, two instantiations in one run.
    let both = entry(
        "Both",
        Emitter::build(|e| {
            e.call(instantiate(&size, vec![TypeSig::INT32]));
            e.ldc_i4(100).op(OpCode::Mul);
            e.call(instantiate(&size, vec![TypeSig::INT64]));
            e.op(OpCode::Add).ret();
        }),
    );
    assert_eq!(run_method(&int_is_int, &[]), Some(Value::I32(1)));
    assert_eq!(run_method(&string_is_int, &[]), Some(Value::I32(0)));
    assert_eq!(run_method(&size_of_long, &[]), Some(Value::I32(8)));
    assert_eq!(run_method(&both, &[]), Some(Value::I32(408)));
}

/// `class Box<T> { public T Value; public T Get() => Value; }`
struct BoxType {
    module: Module,
    class: Entry<TypeDef>,
}

fn box_type() -> BoxType {
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let class = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Generics",
        "Box`1",
        Some(object),
    ));
    class.add_generic_param(GenericParam::new(0, "T"));
    class.add_field(Field::new(
        FieldFlags::Public,
        "Value",
        FieldSig {
            ty: TypeSig::Var(0),
        },
    ));
    class.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ret();
        })),
    );
    let value = member_of(&class, vec![TypeSig::Var(0)], "Value", field_sig());
    class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::Var(0), vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldfld(value).ret();
        })),
    );
    BoxType { module, class }
}

fn field_sig() -> MemberRefSig {
    MemberRefSig::Field(FieldSig {
        ty: TypeSig::Var(0),
    })
}

/// `name` on `class<type_args…>`, with its signature as the open type declares it.
fn member_of(
    class: &Entry<TypeDef>,
    type_args: Vec<TypeSig>,
    name: &str,
    signature: MemberRefSig,
) -> MemberToken {
    let parent = Entry::new(TypeSpec {
        signature: TypeSig::generic_class(TypeDefOrRef::TypeDef(class.clone()), type_args),
        custom_attributes: Vec::new(),
    });
    MemberToken::MemberRef(Entry::new(MemberRef {
        parent: MemberRefParent::TypeSpec(parent),
        name: name.into(),
        signature,
        custom_attributes: Vec::new(),
    }))
}

/// `new Box<arg>().Get()`: an unset field of type `T` is `default(arg)`.
fn fresh_box_get(arg: TypeSig) -> Option<Value> {
    let BoxType { mut module, class } = box_type();
    let holder = module.add_static_class("Generics", "Holder").unwrap();
    let ctor = member_of(
        &class,
        vec![arg.clone()],
        ".ctor",
        MemberRefSig::Method(MethodSig::new_instance(TypeSig::VOID, vec![])),
    );
    let get = member_of(
        &class,
        vec![arg.clone()],
        "Get",
        MemberRefSig::Method(MethodSig::new_instance(TypeSig::Var(0), vec![])),
    );
    let entry = holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(arg, vec![])).with_body(
            Emitter::build(|e| {
                e.newobj(ctor).callvirt(get).ret();
            }),
        ),
    );
    run_method(&entry, &[])
}

#[test]
fn a_generic_object_s_fields_default_to_its_argument_s_zero() {
    assert_eq!(fresh_box_get(TypeSig::INT32), Some(Value::I32(0)));
    assert_eq!(fresh_box_get(TypeSig::STRING), Some(Value::Null));
}

/// `static T Unwrap<T>(Box<T> b) => b.Get();` called as `Unwrap<long>(new Box<long>())`:
/// the caller's `!!0` reaches the box's `Get` as its `!0`.
#[test]
fn a_type_argument_passes_through_a_generic_caller() {
    let BoxType { mut module, class } = box_type();
    let holder = module.add_static_class("Generics", "Holder").unwrap();
    let get = member_of(
        &class,
        vec![TypeSig::MVar(0)],
        "Get",
        MemberRefSig::Method(MethodSig::new_instance(TypeSig::Var(0), vec![])),
    );
    let box_of_t =
        TypeSig::generic_class(TypeDefOrRef::TypeDef(class.clone()), vec![TypeSig::MVar(0)]);
    let unwrap = generic_method(
        &holder,
        "Unwrap",
        TypeSig::MVar(0),
        vec![box_of_t],
        Emitter::build(|e| {
            e.ldarg(0).callvirt(get).ret();
        }),
    );
    let ctor = member_of(
        &class,
        vec![TypeSig::INT64],
        ".ctor",
        MemberRefSig::Method(MethodSig::new_instance(TypeSig::VOID, vec![])),
    );
    let entry = holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(TypeSig::INT64, vec![])).with_body(
            Emitter::build(|e| {
                e.newobj(ctor)
                    .call(instantiate(&unwrap, vec![TypeSig::INT64]))
                    .ret();
            }),
        ),
    );
    assert_eq!(run_method(&entry, &[]), Some(Value::I64(0)));
}

/// `static string Show<T>(T x) => x.ToString();` compiles to
/// `ldarga x; constrained. !!0; callvirt Object::ToString`.
#[test]
fn constrained_on_a_type_parameter_uses_the_argument() {
    use hao::dotnet::il::{Instruction, Operand};
    use hao::prelude::well_known::ObjectMethod;
    let mut module = module();
    let to_string = module
        .import_well_known_method(ObjectMethod::ToString)
        .unwrap();
    let holder = module.add_static_class("Generics", "Holder").unwrap();
    let show = generic_method(
        &holder,
        "Show",
        TypeSig::STRING,
        vec![TypeSig::MVar(0)],
        Emitter::build(|e| {
            e.ldarga(0);
            e.emit(Instruction::new(
                OpCode::Constrained,
                Operand::Token(type_spec(TypeSig::MVar(0))),
            ));
            e.callvirt(to_string).ret();
        }),
    );
    let entry = |name: &str, body: MethodBody| {
        holder.add_method(
            Method::public_static(name, MethodSig::new_static(TypeSig::STRING, vec![]))
                .with_body(body),
        )
    };
    let show_int = entry(
        "ShowInt",
        Emitter::build(|e| {
            e.ldc_i4(42)
                .call(instantiate(&show, vec![TypeSig::INT32]))
                .ret();
        }),
    );
    let show_string = entry(
        "ShowString",
        Emitter::build(|e| {
            e.ldstr("text")
                .call(instantiate(&show, vec![TypeSig::STRING]))
                .ret();
        }),
    );
    assert_eq!(run_method(&show_int, &[]), Some(Value::Str("42".into())));
    assert_eq!(
        run_method(&show_string, &[]),
        Some(Value::Str("text".into()))
    );
}

/// ```csharp
/// static class Holder { public static int Inits; }
/// class Guard<T> {
///     public static int K;
///     public static int Size;
///     static Guard() { Holder.Inits++; Size = sizeof(T); }
/// }
/// ```
struct Guard {
    module: Module,
    holder: Entry<TypeDef>,
    guard: Entry<TypeDef>,
    inits: Entry<Field>,
}

fn guard() -> Guard {
    use hao::dotnet::il::{Instruction, Operand};
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let holder = module.add_static_class("Generics", "Holder").unwrap();
    let inits = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Inits",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let guard = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Generics",
        "Guard`1",
        Some(object),
    ));
    guard.add_generic_param(GenericParam::new(0, "T"));
    for name in ["K", "Size"] {
        guard.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig { ty: TypeSig::INT32 },
        ));
    }
    let size = static_of(&guard, vec![TypeSig::Var(0)], "Size");
    let inits_field = inits.clone();
    guard.add_method(
        Method::new(
            MethodFlags::Private
                | MethodFlags::Static
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".cctor",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldsfld(inits_field.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(inits_field);
            e.emit(Instruction::new(
                OpCode::Sizeof,
                Operand::Token(type_spec(TypeSig::Var(0))),
            ));
            e.stsfld(size).ret();
        })),
    );
    Guard {
        module,
        holder,
        guard,
        inits,
    }
}

/// Static field `name` of `class<type_args…>`.
fn static_of(class: &Entry<TypeDef>, type_args: Vec<TypeSig>, name: &str) -> MemberToken {
    member_of(
        class,
        type_args,
        name,
        MemberRefSig::Field(FieldSig { ty: TypeSig::INT32 }),
    )
}

#[test]
fn each_instantiation_has_its_own_statics() {
    let Guard {
        module: _module,
        holder,
        guard,
        inits,
    } = guard();
    let k_of = |arg: TypeSig| static_of(&guard, vec![arg], "K");
    let size_of = |arg: TypeSig| static_of(&guard, vec![arg], "Size");
    // Guard<int>.K = 1; Guard<string>.K = 2; Guard<int>.K = Guard<int>.K * 10 + Guard<string>.K;
    let entry = holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i4(1).stsfld(k_of(TypeSig::INT32));
                e.ldc_i4(2).stsfld(k_of(TypeSig::STRING));
                e.ldsfld(k_of(TypeSig::INT32))
                    .ldc_i4(10)
                    .op(OpCode::Mul)
                    .ldsfld(k_of(TypeSig::STRING))
                    .op(OpCode::Add)
                    .ret();
            }),
        ),
    );
    let mut statics = hao_vm::StaticStore::new();
    let opts = hao_vm::VmOptions {
        init_types: true,
        ..Default::default()
    };
    let result = hao_vm::Run::method(&entry)
        .statics(&mut statics)
        .options(opts)
        .value();
    assert_eq!(result, Some(Value::I32(12)));
    // Each instantiation's constructor ran once.
    assert_eq!(statics.get(&inits), Value::I32(2));

    // The constructor runs under its instantiation: Size = sizeof(T).
    let sizes = holder.add_method(
        Method::public_static("Sizes", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldsfld(size_of(TypeSig::INT64))
                    .ldc_i4(100)
                    .op(OpCode::Mul)
                    .ldsfld(size_of(TypeSig::INT32))
                    .op(OpCode::Add)
                    .ret();
            }),
        ),
    );
    let result = hao_vm::Run::method(&sizes)
        .statics(&mut statics)
        .options(opts)
        .value();
    assert_eq!(result, Some(Value::I32(804)));
    assert_eq!(statics.get(&inits), Value::I32(3));
    let field = guard.get().fields[0].clone();
    assert_eq!(statics.get_in(&field, &[TypeSig::STRING]), Value::I32(2));
    assert_eq!(statics.get_in(&field, &[TypeSig::INT64]), Value::I32(0));
}

/// `Box<T>.Get` run directly on a `Box<long>`'s instance, and
/// `Default<T>` run directly as `Default<int>`.
#[test]
fn a_generic_method_runs_under_a_given_instantiation() {
    use hao_vm::{run_method_instantiated, Instantiation, StaticStore, VmOptions};
    let (_, module) = default_of(|_| TypeSig::INT32);
    let holder = module
        .types
        .iter()
        .find(|t| t.get().name == "Holder")
        .unwrap();
    let default = holder
        .get()
        .methods
        .iter()
        .find(|m| m.get().name == "Default")
        .unwrap()
        .clone();
    let run = |method_args: Vec<TypeSig>| {
        run_method_instantiated(
            &default,
            &Instantiation::new(vec![], method_args),
            &[],
            &mut StaticStore::new(),
            VmOptions::default(),
        )
    };
    assert_eq!(run(vec![TypeSig::INT32]), Some(Value::I32(0)));
    assert_eq!(
        run(vec![TypeSig::FLOAT64]),
        Some(Value::F64(0.0, hao_vm::value::FloatWidth::R8))
    );
    // Uninstantiated, `default(T)` is unknown.
    assert_eq!(run(vec![]), None);
}

/// `static T Second<T>(T a, T b) { var l = new List<T>(); l.Add(a); l.Add(b); return l[1]; }`:
/// the calls name `List<!!0>`, which runs as the list of the method's argument.
#[test]
fn a_bcl_generic_inside_a_generic_method() {
    use hao::prelude::well_known::ListTMethod;
    let mut module = module();
    let list_of_t = [TypeSig::MVar(0)];
    let mut import = |method| {
        module
            .import_well_known_method_generic(method, &list_of_t, &[])
            .unwrap()
    };
    let new = import(ListTMethod::New);
    let add = import(ListTMethod::Add);
    let get = import(ListTMethod::GetItem);
    let holder = module.add_static_class("Generics", "Holder").unwrap();
    let second = generic_method(
        &holder,
        "Second",
        TypeSig::MVar(0),
        vec![TypeSig::MVar(0), TypeSig::MVar(0)],
        Emitter::build(|e| {
            e.newobj(new);
            e.op(OpCode::Dup).ldarg(0).callvirt(add.clone());
            e.op(OpCode::Dup).ldarg(1).callvirt(add);
            e.ldc_i4(1).callvirt(get).ret();
        }),
    );
    let entry = |name: &str, ret: TypeSig, body: MethodBody| {
        holder.add_method(
            Method::public_static(name, MethodSig::new_static(ret, vec![])).with_body(body),
        )
    };
    let strings = entry(
        "Strings",
        TypeSig::STRING,
        Emitter::build(|e| {
            e.ldstr("x")
                .ldstr("y")
                .call(instantiate(&second, vec![TypeSig::STRING]))
                .ret();
        }),
    );
    let longs = entry(
        "Longs",
        TypeSig::INT64,
        Emitter::build(|e| {
            e.ldc_i8(4)
                .ldc_i8(5)
                .call(instantiate(&second, vec![TypeSig::INT64]))
                .ret();
        }),
    );
    assert_eq!(run_method(&strings, &[]), Some(Value::Str("y".into())));
    assert_eq!(run_method(&longs, &[]), Some(Value::I64(5)));
}
