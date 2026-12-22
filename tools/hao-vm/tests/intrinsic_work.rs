//! Work an intrinsic does beyond one instruction is charged to the step
//! budget, and dictionary and set lookups of string and integer keys are
//! indexed rather than scanned.

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{DictionaryTMethod, HashSetTMethod, ListTMethod};
use hao::prelude::*;
use hao_vm::{Limit, Run, StaticStore, Value, VmError, VmLimits, VmOptions};

fn module() -> Module {
    Module::new("Work", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn run(method: &Entry<Method>, steps: usize) -> Result<Value, VmError> {
    let opts = VmOptions {
        limits: VmLimits {
            steps,
            ..VmLimits::default()
        },
        ..VmOptions::default()
    };
    Run::method(method)
        .statics(&mut StaticStore::new())
        .options(opts)
        .explained()
}

fn entry(holder: &Entry<TypeDef>, body: impl FnOnce(&mut Emitter)) -> Entry<Method> {
    holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(Emitter::build(body)),
    )
}

/// `for (int i = 0; i < count; i++) { body(i) }`, with `i` in `counter`.
fn counted_loop(e: &mut Emitter, count: i32, body: impl Fn(&mut Emitter, u16)) {
    let counter = e.declare_local(TypeSig::INT32);
    let (head, top) = (e.label(), e.label());
    e.ldc_i4(0).stloc(counter).branch(OpCode::Br, head);
    e.mark(top);
    body(e, counter);
    e.ldloc(counter).ldc_i4(1).op(OpCode::Add).stloc(counter);
    e.mark(head);
    e.ldloc(counter).ldc_i4(count).branch(OpCode::Blt, top);
}

#[test]
fn scanning_a_large_list_is_charged_to_the_step_budget() {
    let mut module = module();
    let int = [TypeSig::INT32];
    let new = module
        .import_well_known_method_generic(ListTMethod::New, &int, &[])
        .unwrap();
    let add = module
        .import_well_known_method_generic(ListTMethod::Add, &int, &[])
        .unwrap();
    let contains = module
        .import_well_known_method_generic(ListTMethod::Contains, &int, &[])
        .unwrap();
    let holder = module.add_static_class("Work", "Holder").unwrap();
    // A list of 20 000 elements, then 2 000 failed Contains scans: about
    // 200 000 instructions, but 40 million elements compared.
    let method = entry(&holder, |e| {
        let list = e.declare_local(TypeSig::OBJECT);
        e.newobj(new).stloc(list);
        counted_loop(e, 20_000, |e, i| {
            e.ldloc(list).ldloc(i).callvirt(add.clone());
        });
        counted_loop(e, 2_000, |e, _| {
            e.ldloc(list)
                .ldc_i4(-1)
                .callvirt(contains.clone())
                .op(OpCode::Pop);
        });
        e.ldc_i4(0).ret();
    });
    assert!(matches!(
        run(&method, 400_000),
        Err(VmError::LimitExceeded(Limit::Steps))
    ));
    assert_eq!(run(&method, 10_000_000).ok(), Some(Value::I32(0)));
}

#[test]
fn integer_dictionary_keys_are_found_without_a_scan() {
    let mut module = module();
    let args = [TypeSig::INT32, TypeSig::INT32];
    let new = module
        .import_well_known_method_generic(DictionaryTMethod::New, &args, &[])
        .unwrap();
    let set = module
        .import_well_known_method_generic(DictionaryTMethod::SetItem, &args, &[])
        .unwrap();
    let get = module
        .import_well_known_method_generic(DictionaryTMethod::GetItem, &args, &[])
        .unwrap();
    let remove = module
        .import_well_known_method_generic(DictionaryTMethod::Remove, &args, &[])
        .unwrap();
    let count = module
        .import_well_known_method_generic(DictionaryTMethod::GetCount, &args, &[])
        .unwrap();
    let holder = module.add_static_class("Work", "Holder").unwrap();
    // d[i] = i * 2 for 20 000 keys; remove the even ones; d[19 999] + count.
    let method = entry(&holder, |e| {
        let d = e.declare_local(TypeSig::OBJECT);
        e.newobj(new).stloc(d);
        counted_loop(e, 20_000, |e, i| {
            e.ldloc(d).ldloc(i).ldloc(i).ldc_i4(2).op(OpCode::Mul);
            e.callvirt(set.clone());
        });
        counted_loop(e, 10_000, |e, i| {
            e.ldloc(d).ldloc(i).ldc_i4(2).op(OpCode::Mul);
            e.callvirt(remove.clone()).op(OpCode::Pop);
        });
        e.ldloc(d).ldc_i4(19_999).callvirt(get);
        e.ldloc(d).callvirt(count).op(OpCode::Add).ret();
    });
    // A scan per operation would cost hundreds of millions of steps.
    assert_eq!(
        run(&method, 1_000_000).ok(),
        Some(Value::I32(39_998 + 10_000))
    );
}

#[test]
fn set_lookups_of_strings_use_the_index_and_reuse_freed_slots() {
    let mut module = module();
    let args = [TypeSig::STRING];
    let new = module
        .import_well_known_method_generic(HashSetTMethod::New, &args, &[])
        .unwrap();
    let add = module
        .import_well_known_method_generic(HashSetTMethod::Add, &args, &[])
        .unwrap();
    let remove = module
        .import_well_known_method_generic(HashSetTMethod::Remove, &args, &[])
        .unwrap();
    let contains = module
        .import_well_known_method_generic(HashSetTMethod::Contains, &args, &[])
        .unwrap();
    let holder = module.add_static_class("Work", "Holder").unwrap();
    // s.Add("a"); s.Add("b"); s.Remove("a"); s.Add("c");
    // return s.Contains("a") * 100 + s.Contains("c") * 10 + s.Add("b");
    let method = entry(&holder, |e| {
        let s = e.declare_local(TypeSig::OBJECT);
        e.newobj(new).stloc(s);
        for (method, text) in [(&add, "a"), (&add, "b"), (&remove, "a"), (&add, "c")] {
            e.ldloc(s)
                .ldstr(text)
                .callvirt(method.clone())
                .op(OpCode::Pop);
        }
        e.ldloc(s).ldstr("a").callvirt(contains.clone());
        e.ldc_i4(100).op(OpCode::Mul);
        e.ldloc(s).ldstr("c").callvirt(contains);
        e.ldc_i4(10).op(OpCode::Mul).op(OpCode::Add);
        e.ldloc(s).ldstr("b").callvirt(add).op(OpCode::Add).ret();
    });
    assert_eq!(run(&method, 1_000).ok(), Some(Value::I32(10)));
}
