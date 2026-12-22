//! A class deriving from a BCL type the interpreter models: its constructor's
//! call to the base constructor builds the modeled base, and the base type's
//! members work on it.

use hao::dotnet::entries::{TypeDefOrRef, TypeSpec};
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{
    DictionaryTMethod, EnumerableMethod, ListTMethod, SystemCollectionsGenericType,
};
use hao::prelude::*;
use hao_vm::{run_method, Impurity, ObjectState, Purity, Run, Value, Vm, VmError, VmOptions};

fn module() -> Module {
    Module::new("Bases", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `class <name> : <generic><args> { public <name>() : base() {} }`, with its
/// constructor.
fn derived(
    module: &mut Module,
    name: &str,
    generic: SystemCollectionsGenericType,
    args: &[TypeSig],
    base_constructor: MemberToken,
) -> (Entry<TypeDef>, Entry<Method>) {
    let generic = module.import_well_known_type(generic).unwrap();
    let base = TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
        signature: TypeSig::GenericInst {
            generic: Box::new(TypeSig::Class(generic)),
            args: args.to_vec(),
        },
        custom_attributes: Vec::new(),
    }));
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Bases",
        name,
        Some(base),
    ));
    let constructor = ty.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(move |e| {
        e.ldarg(0).call(base_constructor).ret();
    })));
    (ty, constructor)
}

fn entry(module: &mut Module, body: impl FnOnce(&mut Emitter) + 'static) -> Entry<Method> {
    let holder = module.add_static_class("Bases", "Holder").unwrap();
    holder.add_method(
        Method::public_static("Run", MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(Emitter::build(body)),
    )
}

#[test]
fn a_dictionary_subclass_keeps_its_entries_in_the_modeled_base() {
    // class Bag : Dictionary<string, int> { public int Extra; }
    // var b = new Bag(); b.Add("a", 5); b["b"] = 7; b.Extra = 100;
    // return b["a"] + b["b"] * 10 + b.Count * 1000 + b.Extra;
    let mut module = module();
    let args = [TypeSig::STRING, TypeSig::INT32];
    let mut import = |method: DictionaryTMethod| {
        module
            .import_well_known_method_generic(method, &args, &[])
            .unwrap()
    };
    let (new, add, set, get, count) = (
        import(DictionaryTMethod::New),
        import(DictionaryTMethod::Add),
        import(DictionaryTMethod::SetItem),
        import(DictionaryTMethod::GetItem),
        import(DictionaryTMethod::GetCount),
    );
    let (bag, constructor) = derived(
        &mut module,
        "Bag",
        SystemCollectionsGenericType::Dictionary_2,
        &args,
        new,
    );
    let extra = bag.add_field(Field::new(
        FieldFlags::Public,
        "Extra",
        FieldSig::new(TypeSig::INT32),
    ));
    let run = entry(&mut module, move |e| {
        let b = e.declare_local(TypeSig::Class(TypeDefOrRef::TypeDef(bag)));
        e.newobj(constructor).stloc(b);
        e.ldloc(b).ldstr("a").ldc_i4(5).callvirt(add);
        e.ldloc(b).ldstr("b").ldc_i4(7).callvirt(set);
        e.ldloc(b).ldc_i4(100).stfld(extra.clone());
        e.ldloc(b).ldstr("a").callvirt(get.clone());
        e.ldloc(b)
            .ldstr("b")
            .callvirt(get)
            .ldc_i4(10)
            .op(OpCode::Mul)
            .op(OpCode::Add);
        e.ldloc(b)
            .callvirt(count)
            .ldc_i4(1000)
            .op(OpCode::Mul)
            .op(OpCode::Add);
        e.ldloc(b).ldfld(extra).op(OpCode::Add).ret();
    });
    assert_eq!(run_method(&run, &[]), Some(Value::I32(2175)));
}

#[test]
fn a_list_subclass_is_enumerable_as_an_argument() {
    // class Numbers : List<int> {}
    // var n = new Numbers(); n.Add(3); n.Add(4); return Enumerable.Sum(n);
    let mut module = module();
    let args = [TypeSig::INT32];
    let new = module
        .import_well_known_method_generic(ListTMethod::New, &args, &[])
        .unwrap();
    let add = module
        .import_well_known_method_generic(ListTMethod::Add, &args, &[])
        .unwrap();
    let sum = module
        .import_well_known_method(EnumerableMethod::SumInt32)
        .unwrap();
    let (numbers, constructor) = derived(
        &mut module,
        "Numbers",
        SystemCollectionsGenericType::List_1,
        &args,
        new,
    );
    let run = entry(&mut module, move |e| {
        let n = e.declare_local(TypeSig::Class(TypeDefOrRef::TypeDef(numbers)));
        e.newobj(constructor).stloc(n);
        e.ldloc(n).ldc_i4(3).callvirt(add.clone());
        e.ldloc(n).ldc_i4(4).callvirt(add);
        e.ldloc(n).call(sum).ret();
    });
    assert_eq!(run_method(&run, &[]), Some(Value::I32(7)));
}

/// `class Numbers : List<int>`, with its constructor and `List<int>.Add`.
fn numbers(module: &mut Module) -> (Entry<TypeDef>, Entry<Method>, MemberToken) {
    let args = [TypeSig::INT32];
    let new = module
        .import_well_known_method_generic(ListTMethod::New, &args, &[])
        .unwrap();
    let add = module
        .import_well_known_method_generic(ListTMethod::Add, &args, &[])
        .unwrap();
    let (numbers, constructor) = derived(
        module,
        "Numbers",
        SystemCollectionsGenericType::List_1,
        &args,
        new,
    );
    (numbers, constructor, add)
}

fn arguments_only() -> VmOptions<'static> {
    VmOptions {
        purity: Purity::ArgumentsOnly,
        ..VmOptions::default()
    }
}

#[test]
fn an_arguments_only_run_builds_and_fills_its_own_instance() {
    // var n = new Numbers(); n.Add(3); return Enumerable.Sum(n);
    let mut module = module();
    let (numbers, constructor, add) = numbers(&mut module);
    let sum = module
        .import_well_known_method(EnumerableMethod::SumInt32)
        .unwrap();
    let run = entry(&mut module, move |e| {
        let n = e.declare_local(TypeSig::Class(TypeDefOrRef::TypeDef(numbers)));
        e.newobj(constructor).stloc(n);
        e.ldloc(n).ldc_i4(3).callvirt(add);
        e.ldloc(n).call(sum).ret();
    });
    let outcome = Run::method(&run).options(arguments_only()).explained();
    assert_eq!(outcome.ok(), Some(Value::I32(3)));
}

#[test]
fn an_arguments_only_run_builds_no_base_for_an_instance_it_was_handed() {
    // static int Init(Numbers n) { n..ctor(); return 1; }
    let mut module = module();
    let (numbers, constructor, _) = numbers(&mut module);
    let holder = module.add_static_class("Bases", "Holder").unwrap();
    let parameter = TypeSig::Class(TypeDefOrRef::TypeDef(numbers.clone()));
    let init = holder.add_method(
        Method::public_static(
            "Init",
            MethodSig::new_static(TypeSig::INT32, vec![parameter]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0).call(constructor).ldc_i4(1).ret();
        })),
    );
    let handed = [ObjectState::new(numbers).into_object()];
    let outcome = Run::method(&init)
        .args(&handed)
        .options(arguments_only())
        .explained();
    assert!(matches!(outcome, Err(VmError::Impure(Impurity::HeapWrite))));
    // Any other run builds it.
    assert_eq!(
        Run::method(&init).args(&handed).value(),
        Some(Value::I32(1))
    );
}

#[test]
fn an_arguments_only_run_adds_nothing_to_a_collection_it_was_handed() {
    // static int Grow(Numbers n) { n.Add(3); return 1; }
    let mut module = module();
    let (numbers, constructor, add) = numbers(&mut module);
    let holder = module.add_static_class("Bases", "Holder").unwrap();
    let parameter = TypeSig::Class(TypeDefOrRef::TypeDef(numbers.clone()));
    let int = |params| MethodSig::new_static(TypeSig::INT32, params);
    let grow = holder.add_method(
        Method::public_static("Grow", int(vec![parameter.clone()])).with_body(Emitter::build(
            move |e| {
                e.ldarg(0).ldc_i4(3).callvirt(add).ldc_i4(1).ret();
            },
        )),
    );
    // An earlier run builds the instance the arguments-only run is handed.
    let handed = [ObjectState::new(numbers).into_object()];
    let init = holder.add_method(
        Method::public_static("Init", int(vec![parameter])).with_body(Emitter::build(move |e| {
            e.ldarg(0).call(constructor).ldc_i4(1).ret();
        })),
    );
    assert_eq!(
        Run::method(&init).args(&handed).value(),
        Some(Value::I32(1))
    );

    let outcome = Run::method(&grow)
        .args(&handed)
        .options(arguments_only())
        .explained();
    assert!(matches!(outcome, Err(VmError::Impure(Impurity::HeapWrite))));
}

#[test]
fn a_sandbox_builds_no_modeled_base() {
    // new Numbers() is a newobj, and its constructor a call.
    let mut module = module();
    let (numbers, constructor, _) = numbers(&mut module);
    let built = constructor.clone();
    let run = entry(&mut module, move |e| {
        let n = e.declare_local(TypeSig::Class(TypeDefOrRef::TypeDef(numbers)));
        e.newobj(built).stloc(n);
        e.ldc_i4(1).ret();
    });
    let sandbox = Vm::sandbox();
    let options = VmOptions {
        vm: Some(&sandbox),
        ..VmOptions::default()
    };
    assert!(matches!(
        Run::method(&run).options(options).explained(),
        Err(VmError::MissingCapability(OpCode::Newobj))
    ));
    let body = constructor.get().body.clone().unwrap();
    assert_eq!(sandbox.can_run(&body), Err(OpCode::Call));
}
