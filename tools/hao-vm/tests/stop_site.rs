//! A run that stops reports where: the innermost instruction that couldn't
//! be interpreted.

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::DictionaryTMethod;
use hao::prelude::*;
use hao_vm::{Run, StaticStore, StopSite, Value, VmOptions};

fn module() -> (Module, Entry<TypeDef>) {
    let mut module = Module::new("Stops", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Stops", "Holder").unwrap();
    (module, holder)
}

fn add(
    holder: &Entry<TypeDef>,
    name: &str,
    params: Vec<TypeSig>,
    body: MethodBody,
) -> Entry<Method> {
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(TypeSig::INT32, params)).with_body(body),
    )
}

/// `static int Branch(bool flag) => flag ? 2 : 1;`
fn branch(holder: &Entry<TypeDef>) -> Entry<Method> {
    add(
        holder,
        "Branch",
        vec![TypeSig::BOOL],
        Emitter::build(|e| {
            let taken = e.label();
            e.ldarg(0).branch(OpCode::Brtrue, taken);
            e.ldc_i4(1).ret();
            e.mark(taken);
            e.ldc_i4(2).ret();
        }),
    )
}

fn stop(method: &Entry<Method>, args: &[Value]) -> StopSite {
    let (value, report) = Run::method(method)
        .args(args)
        .statics(&mut StaticStore::new())
        .options(VmOptions::default())
        .reported()
        .unwrap();
    assert_eq!(value, None);
    *report.stop.expect("the run stops")
}

#[test]
fn a_branch_on_an_unknown_value_is_where_it_stops() {
    let (_module, holder) = module();
    let site = stop(&branch(&holder), &[Value::Unknown]);
    assert_eq!(site.method, "Stops.Holder::Branch");
    assert_eq!((site.index, site.opcode), (1, OpCode::Brtrue));
    assert_eq!(site.callee, None);
}

/// `static int Outer() => Branch(Unknown) + 1;`: the stop is inside `Branch`.
#[test]
fn a_nested_stop_reports_the_inner_frame() {
    let (_module, holder) = module();
    let inner = branch(&holder);
    let outer = add(
        &holder,
        "Outer",
        vec![TypeSig::BOOL],
        Emitter::build(move |e| {
            e.ldarg(0).call(inner).ldc_i4(1).op(OpCode::Add).ret();
        }),
    );
    let site = stop(&outer, &[Value::Unknown]);
    assert_eq!(site.method, "Stops.Holder::Branch");
    assert_eq!(site.opcode, OpCode::Brtrue);
}

/// `new Dictionary<int, int>()[5]`: a missing key, which the model doesn't
/// throw for, stops at the call.
#[test]
fn a_call_the_model_cannot_answer_names_its_callee() {
    let (mut module, holder) = module();
    let args = [TypeSig::INT32, TypeSig::INT32];
    let new = module
        .import_well_known_method_generic(DictionaryTMethod::New, &args, &[])
        .unwrap();
    let insert = module
        .import_well_known_method_generic(DictionaryTMethod::Add, &args, &[])
        .unwrap();
    let get = module
        .import_well_known_method_generic(DictionaryTMethod::GetItem, &args, &[])
        .unwrap();
    // `var d = new Dictionary<int, int> { [1] = 1 }; return d[key];` with an
    // unknown key: whether it is 1 can't be decided.
    let method = add(
        &holder,
        "Lookup",
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.newobj(new)
                .op(OpCode::Dup)
                .ldc_i4(1)
                .ldc_i4(1)
                .callvirt(insert);
            e.ldarg(0).callvirt(get).ret();
        }),
    );
    let site = stop(&method, &[Value::Unknown]);
    assert_eq!((site.index, site.opcode), (6, OpCode::Callvirt));
    let callee = site.callee.clone().expect("a call names its callee");
    assert!(callee.contains("get_Item"), "{callee}");
    assert_eq!(
        site.to_string(),
        format!("Stops.Holder::Lookup [6] Callvirt {callee}")
    );
}

/// `static int Outer(int x) { Same(x); return 5; }`: `Same` returns a value
/// that isn't known, which `Outer` drops, so the run finishes.
#[test]
fn an_unknown_result_that_nothing_uses_does_not_stop_the_run() {
    let (_module, holder) = module();
    let same = add(
        &holder,
        "Same",
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldarg(0).ret();
        }),
    );
    let outer = add(
        &holder,
        "Outer",
        vec![TypeSig::INT32],
        Emitter::build(move |e| {
            e.ldarg(0).call(same).op(OpCode::Pop).ldc_i4(5).ret();
        }),
    );
    let (value, report) = Run::method(&outer)
        .args(&[Value::Unknown])
        .statics(&mut StaticStore::new())
        .options(VmOptions::default())
        .reported()
        .unwrap();
    assert_eq!(value, Some(Value::I32(5)));
    assert!(report.stop.is_none());
}
