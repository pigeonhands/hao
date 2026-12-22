//! `Purity::ArgumentsOnly`: a run whose value is a function of its arguments
//! alone, with no write that outlives it; and the store-less body run, which
//! gives no value once anything it reaches writes a static.

use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{Impurity, Purity, Run, StaticField, StaticStore, Value, VmError, VmOptions};

fn module() -> Module {
    Module::new("Pure", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn static_field(
    owner: &Entry<TypeDef>,
    name: &str,
    ty: TypeSig,
    flags: FieldFlags,
) -> Entry<Field> {
    owner.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static | flags,
        name,
        FieldSig { ty },
    ))
}

fn int_static(owner: &Entry<TypeDef>, name: &str) -> Entry<Field> {
    static_field(owner, name, TypeSig::INT32, FieldFlags::empty())
}

fn method(
    owner: &Entry<TypeDef>,
    name: &str,
    params: Vec<TypeSig>,
    build: impl FnOnce(&mut Emitter),
) -> Entry<Method> {
    owner.add_method(
        Method::public_static(name, MethodSig::new_static(TypeSig::INT32, params))
            .with_body(Emitter::build(build)),
    )
}

fn arguments_only<'a>() -> VmOptions<'a> {
    VmOptions {
        purity: Purity::ArgumentsOnly,
        ..VmOptions::default()
    }
}

fn impurity(result: Result<Value, VmError>) -> Impurity {
    match result {
        Err(VmError::Impure(impurity)) => impurity,
        other => panic!("expected an impure run, got {other:?}"),
    }
}

/// `static int Bump() { Count = 5; return 7; }` and a body that calls it.
fn callee_writing_a_static() -> (Module, Entry<Method>, Entry<Field>) {
    let mut module = module();
    let app = module.add_static_class("Pure", "App").unwrap();
    let count = int_static(&app, "Count");
    let written = count.clone();
    let bump = method(&app, "Bump", vec![], |e| {
        e.ldc_i4(5).stsfld(written).ldc_i4(7).ret();
    });
    (module, bump, count)
}

#[test]
fn a_store_less_body_run_gives_no_value_when_a_callee_writes_a_static() {
    let (_module, bump, _count) = callee_writing_a_static();
    // return Bump();
    let body = Emitter::build(|e| {
        e.emit(Instruction::call(bump));
        e.ret();
    });
    assert_eq!(Run::body(&body).value(), None);
    assert_eq!(
        impurity(Run::body(&body).explained()),
        Impurity::StaticWrite("Pure.App::Count".to_owned())
    );

    // Against a store the write is kept, so the value stands.
    let mut statics = StaticStore::new();
    let value = Run::body(&body).statics(&mut statics).value();
    assert_eq!(value, Some(Value::I32(7)));
}

#[test]
fn a_store_less_body_run_gives_no_value_when_a_constructor_writes_a_static() {
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let app = module.add_static_class("Pure", "App").unwrap();
    let count = int_static(&app, "Count");
    let thing = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Pure",
        "Thing",
        Some(object),
    ));
    // Thing() { App.Count = 1; }
    let ctor = thing.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldc_i4(1).stsfld(count).ret();
    })));
    // new Thing(); return 3;
    let body = Emitter::build(|e| {
        e.emit(Instruction::newobj(ctor));
        e.op(OpCode::Pop).ldc_i4(3).ret();
    });
    assert_eq!(Run::body(&body).value(), None);
    assert_eq!(
        impurity(Run::body(&body).explained()),
        Impurity::StaticWrite("Pure.App::Count".to_owned())
    );
}

#[test]
fn arguments_only_refuses_a_static_write_in_the_entry_and_in_a_callee() {
    let (_module, bump, count) = callee_writing_a_static();
    let mut statics = StaticStore::new();
    let run = Run::method(&bump)
        .statics(&mut statics)
        .options(arguments_only());
    assert_eq!(
        impurity(run.explained()),
        Impurity::StaticWrite("Pure.App::Count".to_owned())
    );
    // The store is left as it was.
    assert_eq!(statics.get(&count), Value::Unknown);

    let body = Emitter::build(|e| {
        e.emit(Instruction::call(bump));
        e.ret();
    });
    let run = Run::body(&body)
        .statics(&mut statics)
        .options(arguments_only());
    assert_eq!(
        impurity(run.explained()),
        Impurity::StaticWrite("Pure.App::Count".to_owned())
    );
}

#[test]
fn arguments_only_refuses_a_write_through_a_statics_address() {
    let mut module = module();
    let app = module.add_static_class("Pure", "App").unwrap();
    let count = int_static(&app, "Count");
    let address = count.clone();
    // ref int slot = ref Count; slot = 9; return 1;
    let poke = method(&app, "Poke", vec![], |e| {
        e.emit(Instruction::new(
            OpCode::Ldsflda,
            Operand::Token(address.into()),
        ));
        e.ldc_i4(9).op(OpCode::Stind_I4).ldc_i4(1).ret();
    });
    let mut statics = StaticStore::new();
    statics.set(&count, Value::I32(0));
    let invariant = |_: &StaticField| true;
    let options = VmOptions {
        invariant_statics: Some(&invariant),
        ..arguments_only()
    };
    let run = Run::method(&poke).statics(&mut statics).options(options);
    assert_eq!(
        impurity(run.explained()),
        Impurity::StaticWrite("Pure.App::Count".to_owned())
    );
    assert_eq!(statics.get(&count), Value::I32(0));
}

#[test]
fn arguments_only_refuses_writes_to_storage_passed_in() {
    let mut module = module();
    let app = module.add_static_class("Pure", "App").unwrap();
    let ints = TypeSig::sz_array(TypeSig::INT32);
    // static int Poke(int[] a) { a[0] = 9; return 1; }
    let poke = method(&app, "Poke", vec![ints.clone()], |e| {
        e.ldarg(0)
            .ldc_i4(0)
            .ldc_i4(9)
            .op(OpCode::Stelem_I4)
            .ldc_i4(1)
            .ret();
    });
    // static int PokeByAddress(int[] a) { ref int s = ref a[0]; s = 9; return 1; }
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let by_address = method(&app, "PokeByAddress", vec![ints], |e| {
        e.ldarg(0).ldc_i4(0);
        e.emit(Instruction::new(
            OpCode::Ldelema,
            Operand::Token(int32.clone().into()),
        ));
        e.ldc_i4(9).op(OpCode::Stind_I4).ldc_i4(1).ret();
    });
    for target in [&poke, &by_address] {
        let array = Value::array(Some(TypeSig::INT32), vec![Value::I32(1)]);
        let args = [array.clone()];
        let run = Run::method(target).args(&args).options(arguments_only());
        assert_eq!(impurity(run.explained()), Impurity::HeapWrite);
        let Value::Array(items) = &array else {
            unreachable!()
        };
        assert_eq!(items.borrow()[0], Value::I32(1), "the array is untouched");

        // A permissive run writes it.
        assert_eq!(Run::method(target).args(&args).value(), Some(Value::I32(1)));
        assert_eq!(items.borrow()[0], Value::I32(9));
    }
}

#[test]
fn arguments_only_refuses_a_field_write_to_an_object_passed_in() {
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let app = module.add_static_class("Pure", "App").unwrap();
    let cell = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Pure",
        "Cell",
        Some(object),
    ));
    let held = cell.add_field(Field::new(
        FieldFlags::Public,
        "Held",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let written = held.clone();
    // static int Poke(Cell c) { c.Held = 9; return 1; }
    let poke = method(
        &app,
        "Poke",
        vec![TypeSig::class(TypeDefOrRef::TypeDef(cell.clone()))],
        |e| {
            e.ldarg(0).ldc_i4(9).stfld(written).ldc_i4(1).ret();
        },
    );
    let instance = hao_vm::ObjectBuilder::new(cell).build();
    let args = [instance.clone()];
    let run = Run::method(&poke).args(&args).options(arguments_only());
    assert_eq!(impurity(run.explained()), Impurity::HeapWrite);
    let Value::Object(state) = &instance else {
        unreachable!()
    };
    assert_eq!(state.borrow().load(&held), Value::I32(0));
}

#[test]
fn arguments_only_refuses_writes_to_storage_reached_through_a_static() {
    let mut module = module();
    let app = module.add_static_class("Pure", "App").unwrap();
    let buffer = static_field(
        &app,
        "Buffer",
        TypeSig::sz_array(TypeSig::INT32),
        FieldFlags::InitOnly,
    );
    let read = buffer.clone();
    // static int Next() { return Buffer[0]++; }
    let next = method(&app, "Next", vec![], |e| {
        e.ldsfld(read.clone()).ldc_i4(0);
        e.ldsfld(read).ldc_i4(0).op(OpCode::Ldelem_I4);
        e.ldc_i4(1).op(OpCode::Add).op(OpCode::Stelem_I4);
        e.ldc_i4(1).ret();
    });
    let mut statics = StaticStore::new();
    statics.set(
        &buffer,
        Value::array(Some(TypeSig::INT32), vec![Value::I32(4)]),
    );
    // The caller's word that the array reads the same at every call lets
    // the run read it, not write it.
    let invariant = |_: &StaticField| true;
    let options = VmOptions {
        invariant_statics: Some(&invariant),
        ..arguments_only()
    };
    let run = Run::method(&next).statics(&mut statics).options(options);
    assert_eq!(impurity(run.explained()), Impurity::HeapWrite);
}

#[test]
fn arguments_only_lets_a_run_write_what_it_allocated() {
    let mut module = module();
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let app = module.add_static_class("Pure", "App").unwrap();
    // static int Sum(int x) { var a = new int[2]; a[0] = x; a[1] = 2; return a[0] + a[1]; }
    let sum = method(&app, "Sum", vec![TypeSig::INT32], |e| {
        e.ldc_i4(2).newarr(int32).stloc(0);
        e.ldloc(0).ldc_i4(0).ldarg(0).op(OpCode::Stelem_I4);
        e.ldloc(0).ldc_i4(1).ldc_i4(2).op(OpCode::Stelem_I4);
        e.ldloc(0).ldc_i4(0).op(OpCode::Ldelem_I4);
        e.ldloc(0).ldc_i4(1).op(OpCode::Ldelem_I4);
        e.op(OpCode::Add).ret();
    });
    sum.get_mut().body.as_mut().unwrap().locals = vec![TypeSig::sz_array(TypeSig::INT32)];
    let args = [Value::I32(40)];
    let run = Run::method(&sum).args(&args).options(arguments_only());
    assert_eq!(run.explained().unwrap(), Value::I32(42));
}

#[test]
fn arguments_only_reads_only_invariant_statics() {
    let mut module = module();
    let app = module.add_static_class("Pure", "App").unwrap();
    let key = int_static(&app, "Key");
    let fixed = static_field(&app, "Fixed", TypeSig::INT32, FieldFlags::InitOnly);
    let (read_key, read_fixed) = (key.clone(), fixed.clone());
    let get_key = method(&app, "GetKey", vec![], |e| {
        e.ldsfld(read_key).ret();
    });
    let get_fixed = method(&app, "GetFixed", vec![], |e| {
        e.ldsfld(read_fixed).ret();
    });
    let mut statics = StaticStore::new();
    statics.set(&key, Value::I32(3));
    statics.set(&fixed, Value::I32(4));

    // A field anything may write isn't a function of the arguments.
    let run = Run::method(&get_key)
        .statics(&mut statics)
        .options(arguments_only());
    assert_eq!(
        impurity(run.explained()),
        Impurity::StaticRead("Pure.App::Key".to_owned())
    );
    // An `initonly` number keeps the value its type's initializer gave it.
    let run = Run::method(&get_fixed)
        .statics(&mut statics)
        .options(arguments_only());
    assert_eq!(run.explained().unwrap(), Value::I32(4));
    // A caller that answers for the statics answers for every one of them:
    // it vouches for a field it knows nothing writes, and for no other.
    let invariant = |field: &StaticField| field.field == key;
    let options = || VmOptions {
        invariant_statics: Some(&invariant),
        ..arguments_only()
    };
    let run = Run::method(&get_key)
        .statics(&mut statics)
        .options(options());
    assert_eq!(run.explained().unwrap(), Value::I32(3));
    let run = Run::method(&get_fixed)
        .statics(&mut statics)
        .options(options());
    assert_eq!(
        impurity(run.explained()),
        Impurity::StaticRead("Pure.App::Fixed".to_owned())
    );
}

/// Whether an arguments-only run with no one vouching for statics may read
/// an `initonly` static of the type `build_type` makes:
/// `static int Touch() { _ = App.Held; return 1; }`.
fn reads_initonly_static_of(build_type: impl FnOnce(&mut Module) -> TypeSig) -> bool {
    let mut module = module();
    let ty = build_type(&mut module);
    let app = module.add_static_class("Pure", "App").unwrap();
    let held = static_field(&app, "Held", ty, FieldFlags::InitOnly);
    let touch = method(&app, "Touch", vec![], |e| {
        e.ldsfld(held).pop().ldc_i4(1).ret();
    });
    let mut statics = StaticStore::new();
    let run = Run::method(&touch)
        .statics(&mut statics)
        .options(arguments_only());
    match run.explained() {
        Ok(value) => {
            assert_eq!(value, Value::I32(1));
            true
        }
        Err(VmError::Impure(Impurity::StaticRead(name))) => {
            assert_eq!(name, "Pure.App::Held");
            false
        }
        other => panic!("unexpected outcome {other:?}"),
    }
}

/// `struct <name> { public <field> Item; }`
fn struct_holding(module: &mut Module, name: &str, field: TypeSig) -> TypeSig {
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Pure",
        name,
        Some(value_type),
    ));
    ty.add_field(Field::new(
        FieldFlags::Public,
        "Item",
        FieldSig { ty: field },
    ));
    TypeSig::ValueType(TypeDefOrRef::TypeDef(ty))
}

#[test]
fn an_initonly_static_is_read_unvouched_only_when_its_type_is_immutable_data() {
    // The slot is fixed; what it holds must be too.
    assert!(reads_initonly_static_of(|_| TypeSig::INT64));
    assert!(reads_initonly_static_of(|_| TypeSig::STRING));
    assert!(reads_initonly_static_of(|module| {
        // enum Color : int
        let base = module.corlib_type(SystemType::Enum).unwrap();
        let color = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Sealed,
            "Pure",
            "Color",
            Some(base),
        ));
        color.add_field(Field::new(
            FieldFlags::Public,
            "value__",
            FieldSig { ty: TypeSig::INT32 },
        ));
        TypeSig::ValueType(TypeDefOrRef::TypeDef(color))
    }));
    assert!(reads_initonly_static_of(|module| {
        let inner = struct_holding(module, "Inner", TypeSig::INT32);
        struct_holding(module, "Outer", inner)
    }));

    // An array, an object, and a struct that holds one: other code may write
    // what the slot refers to.
    assert!(!reads_initonly_static_of(|_| TypeSig::sz_array(
        TypeSig::INT32
    )));
    assert!(!reads_initonly_static_of(|_| TypeSig::OBJECT));
    assert!(!reads_initonly_static_of(|module| {
        let node = module.add_type(TypeDef::new(TypeAttributes::Public, "Pure", "Node", None));
        TypeSig::Class(TypeDefOrRef::TypeDef(node))
    }));
    assert!(!reads_initonly_static_of(|module| {
        let inner = struct_holding(module, "Inner", TypeSig::sz_array(TypeSig::INT32));
        struct_holding(module, "Outer", inner)
    }));
}

#[test]
fn an_initonly_static_of_an_abandoned_initializer_is_not_read() {
    let mut module = module();
    let app = module.add_static_class("Pure", "App").unwrap();
    let config = module.add_static_class("Pure", "Config").unwrap();
    let level = static_field(&config, "Level", TypeSig::INT32, FieldFlags::InitOnly);
    // An internal call: no IL, so the run can't follow the initializer past it.
    let native = config.add_method(Method::public_static(
        "Native",
        MethodSig::new_static(TypeSig::INT32, vec![]),
    ));
    let stored = level.clone();
    // static Config() { Level = 4; if (Native() != 0) Level = 5; }
    config.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
        let done = e.label();
        e.ldc_i4(4).stsfld(stored.clone());
        e.emit(Instruction::call(native));
        e.branch(OpCode::Brfalse, done);
        e.ldc_i4(5).stsfld(stored);
        e.mark(done);
        e.ret();
    })));
    let read = level.clone();
    let get = method(&app, "Get", vec![], |e| {
        e.ldsfld(read).ret();
    });

    // An earlier run starts the initializer and can't finish it: `Level`
    // holds what it wrote before it stopped.
    let mut statics = StaticStore::new();
    let earlier = VmOptions {
        init_types: true,
        ..VmOptions::default()
    };
    let _ = Run::method(&get)
        .statics(&mut statics)
        .options(earlier)
        .value();
    assert!(statics.initializer_failed_in(&config, &[]));
    assert_eq!(statics.get(&level), Value::I32(4));

    let run = Run::method(&get)
        .statics(&mut statics)
        .options(initializing());
    assert_eq!(
        impurity(run.explained()),
        Impurity::StaticRead("Pure.Config::Level".to_owned())
    );
}

#[test]
fn a_static_handed_in_by_address_is_read_and_written_as_one_named() {
    let mut module = module();
    let app = module.add_static_class("Pure", "App").unwrap();
    let key = int_static(&app, "Key");
    let fixed = static_field(&app, "Fixed", TypeSig::INT32, FieldFlags::InitOnly);
    let by_ref = || vec![TypeSig::ByRef(Box::new(TypeSig::INT32))];
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    // static int Read(ref int slot) => slot;
    let read = method(&app, "Read", by_ref(), |e| {
        e.ldarg(0).op(OpCode::Ldind_I4).ret();
    });
    // The same through `ldobj`.
    let read_object = method(&app, "ReadObject", by_ref(), |e| {
        e.ldarg(0).emit(Instruction::new(
            OpCode::Ldobj,
            Operand::Token(int32.into()),
        ));
        e.ret();
    });
    // static int Write(ref int slot) { slot = 9; return 1; }
    let write = method(&app, "Write", by_ref(), |e| {
        e.ldarg(0).ldc_i4(9).op(OpCode::Stind_I4).ldc_i4(1).ret();
    });
    let mut statics = StaticStore::new();
    statics.set(&key, Value::I32(3));
    statics.set(&fixed, Value::I32(4));
    let pointer_to =
        |field: &Entry<Field>| [Value::StaticRef(Box::new(StaticField::new(field.clone())))];
    let (to_key, to_fixed) = (pointer_to(&key), pointer_to(&fixed));

    for reader in [&read, &read_object] {
        let run = Run::method(reader)
            .args(&to_key)
            .statics(&mut statics)
            .options(arguments_only());
        assert_eq!(
            impurity(run.explained()),
            Impurity::StaticRead("Pure.App::Key".to_owned())
        );
        let run = Run::method(reader)
            .args(&to_fixed)
            .statics(&mut statics)
            .options(arguments_only());
        assert_eq!(run.explained().unwrap(), Value::I32(4));
    }
    let run = Run::method(&write)
        .args(&to_fixed)
        .statics(&mut statics)
        .options(arguments_only());
    assert_eq!(
        impurity(run.explained()),
        Impurity::StaticWrite("Pure.App::Fixed".to_owned())
    );
    assert_eq!(statics.get(&fixed), Value::I32(4));
}

/// `Table`, whose initializer fills `Table.Values`.
struct Initialized {
    _module: Module,
    app: Entry<TypeDef>,
    values: Entry<Field>,
    table: Entry<TypeDef>,
}

fn initialized() -> Initialized {
    let mut module = module();
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let app = module.add_static_class("Pure", "App").unwrap();
    let table = module.add_static_class("Pure", "Table").unwrap();
    let values = static_field(
        &table,
        "Values",
        TypeSig::sz_array(TypeSig::INT32),
        FieldFlags::InitOnly,
    );
    let stored = values.clone();
    // static Table() { Values = new int[2]; Values[1] = 9; }
    table.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
        e.ldc_i4(2).newarr(int32).stsfld(stored.clone());
        e.ldsfld(stored).ldc_i4(1).ldc_i4(9).op(OpCode::Stelem_I4);
        e.ret();
    })));
    Initialized {
        _module: module,
        app,
        values,
        table,
    }
}

fn initializing<'a>() -> VmOptions<'a> {
    VmOptions {
        init_types: true,
        ..arguments_only()
    }
}

#[test]
fn arguments_only_lets_a_type_initializer_set_up_its_own_type() {
    let f = initialized();
    let values = f.values.clone();
    // static int Get() => Table.Values[1];
    let get = method(&f.app, "Get", vec![], |e| {
        e.ldsfld(values).ldc_i4(1).op(OpCode::Ldelem_I4).ret();
    });
    let mut statics = StaticStore::new();
    // The run can't know that nothing else writes the array: without the
    // caller's word it doesn't read it.
    let run = Run::method(&get)
        .statics(&mut statics)
        .options(initializing());
    assert_eq!(
        impurity(run.explained()),
        Impurity::StaticRead("Pure.Table::Values".to_owned())
    );
    let invariant = |field: &StaticField| field.field == f.values;
    for _ in 0..2 {
        let options = VmOptions {
            invariant_statics: Some(&invariant),
            ..initializing()
        };
        let run = Run::method(&get).statics(&mut statics).options(options);
        assert_eq!(run.explained().unwrap(), Value::I32(9));
    }
    assert!(statics.is_initialized(&f.table));
}

#[test]
fn arguments_only_refuses_a_write_to_what_an_initializer_left_in_a_static() {
    let f = initialized();
    let values = f.values.clone();
    // static int Poke() { Table.Values[0] = 1; return 2; }
    let poke = method(&f.app, "Poke", vec![], |e| {
        e.ldsfld(values).ldc_i4(0).ldc_i4(1).op(OpCode::Stelem_I4);
        e.ldc_i4(2).ret();
    });
    // The same answer whether this run or an earlier one initialized the type.
    let mut statics = StaticStore::new();
    let invariant = |_: &StaticField| true;
    for _ in 0..2 {
        let options = VmOptions {
            invariant_statics: Some(&invariant),
            ..initializing()
        };
        let run = Run::method(&poke).statics(&mut statics).options(options);
        assert_eq!(impurity(run.explained()), Impurity::HeapWrite);
    }
}

#[test]
fn arguments_only_refuses_an_initializer_writing_another_types_static() {
    let mut module = module();
    let app = module.add_static_class("Pure", "App").unwrap();
    let tally = module.add_static_class("Pure", "Tally").unwrap();
    let count = int_static(&tally, "Count");
    let counter = module.add_static_class("Pure", "Counter").unwrap();
    let x = static_field(&counter, "X", TypeSig::INT32, FieldFlags::InitOnly);
    // static Counter() { Tally.Count = 1; }
    counter.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
        e.ldc_i4(1).stsfld(count).ret();
    })));
    // static int Get() => Counter.X;
    let get = method(&app, "Get", vec![], |e| {
        e.ldsfld(x).ret();
    });
    let mut statics = StaticStore::new();
    statics.mark_initialized(&tally);
    let run = Run::method(&get)
        .statics(&mut statics)
        .options(initializing());
    assert_eq!(
        impurity(run.explained()),
        Impurity::StaticWrite("Pure.Tally::Count".to_owned())
    );
}

#[test]
fn arguments_only_also_refuses_what_strict_refuses() {
    use hao::prelude::well_known::{EnvironmentMethod, WellKnownMethod};
    let mut module = module();
    let cpus = module
        .import_well_known_method(WellKnownMethod::Environment(
            EnvironmentMethod::GetProcessorCount,
        ))
        .unwrap();
    let body = Emitter::build(|e| {
        e.emit(Instruction::call(cpus));
        e.ret();
    });
    let run = Run::body(&body).options(arguments_only());
    assert!(matches!(
        impurity(run.explained()),
        Impurity::EffectOrEnvironment(_)
    ));
}
