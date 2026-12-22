//! The heap budget: a run's allocations together are bounded by
//! `VmLimits::heap_bytes`, so input that grows memory without bound (a
//! doubling string, a huge padding, an array per iteration) stops the run
//! with `Limit::HeapBytes` instead of exhausting the host.

use hao::dotnet::il::{Emitter, Instruction, OpCode};
use hao::prelude::well_known::{StringBuilderMethod, StringMethod, SystemType};
use hao::prelude::*;
use hao_vm::{Limit, Run, StaticStore, Value, VmError, VmLimits, VmOptions};

fn module() -> Module {
    Module::new("Heap", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn run(method: &Entry<Method>, heap_bytes: usize) -> Result<Value, VmError> {
    let opts = VmOptions {
        limits: VmLimits {
            heap_bytes,
            ..VmLimits::default()
        },
        ..VmOptions::default()
    };
    Run::method(method)
        .statics(&mut StaticStore::new())
        .options(opts)
        .explained()
}

fn entry(holder: &Entry<TypeDef>, ret: TypeSig, body: impl FnOnce(&mut Emitter)) -> Entry<Method> {
    holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(ret, vec![]))
            .with_body(Emitter::build(body)),
    )
}

fn hit_heap(result: Result<Value, VmError>) -> bool {
    matches!(result, Err(VmError::LimitExceeded(Limit::HeapBytes)))
}

#[test]
fn a_huge_padding_stops_on_the_heap_budget() {
    let mut module = module();
    let pad = module
        .import_well_known_method(StringMethod::PadLeft)
        .unwrap();
    let holder = module.add_static_class("Heap", "Holder").unwrap();
    // return "x".PadLeft(int.MaxValue).Length;
    let method = entry(&holder, TypeSig::STRING, |e| {
        e.ldstr("x").ldc_i4(i32::MAX).callvirt(pad).ret();
    });
    assert!(hit_heap(run(&method, 1 << 20)));
}

#[test]
fn a_doubling_string_stops_on_the_heap_budget() {
    let mut module = module();
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let holder = module.add_static_class("Heap", "Holder").unwrap();
    // string s = "ab"; for (int i = 0; i < 40; i++) s += s; return s;
    let method = entry(&holder, TypeSig::STRING, |e| {
        let s = e.declare_local(TypeSig::STRING);
        let i = e.declare_local(TypeSig::INT32);
        let (head, body) = (e.label(), e.label());
        e.ldstr("ab").stloc(s).ldc_i4(0).stloc(i);
        e.branch(OpCode::Br, head);
        e.mark(body);
        e.ldloc(s).ldloc(s).call(concat).stloc(s);
        e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
        e.mark(head);
        e.ldloc(i).ldc_i4(40).branch(OpCode::Blt, body);
        e.ldloc(s).ret();
    });
    assert!(hit_heap(run(&method, 1 << 20)));
}

#[test]
fn a_huge_repeated_append_stops_on_the_heap_budget() {
    let mut module = module();
    let new = module
        .import_well_known_method(StringBuilderMethod::New)
        .unwrap();
    let append = module
        .import_well_known_method(StringBuilderMethod::AppendCharRepeat)
        .unwrap();
    let holder = module.add_static_class("Heap", "Holder").unwrap();
    // new StringBuilder().Append('x', int.MaxValue)
    let method = entry(&holder, TypeSig::OBJECT, |e| {
        e.newobj(new)
            .ldc_i4('x' as i32)
            .ldc_i4(i32::MAX)
            .callvirt(append)
            .ret();
    });
    assert!(hit_heap(run(&method, 1 << 20)));
}

#[test]
fn arrays_allocated_in_a_loop_stop_on_the_heap_budget() {
    let mut module = module();
    let byte = module.corlib_type(SystemType::Byte).unwrap();
    let holder = module.add_static_class("Heap", "Holder").unwrap();
    // for (int i = 0; i < 1000; i++) _ = new byte[100_000]; return 0;
    let method = entry(&holder, TypeSig::INT32, |e| {
        let i = e.declare_local(TypeSig::INT32);
        let (head, body) = (e.label(), e.label());
        e.ldc_i4(0).stloc(i).branch(OpCode::Br, head);
        e.mark(body);
        e.ldc_i4(100_000)
            .emit(Instruction::newarr(byte))
            .op(OpCode::Pop);
        e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
        e.mark(head);
        e.ldloc(i).ldc_i4(1000).branch(OpCode::Blt, body);
        e.ldc_i4(0).ret();
    });
    assert!(hit_heap(run(&method, 16 << 20)));
    // Within budget, it runs.
    assert_eq!(run(&method, usize::MAX).ok(), Some(Value::I32(0)));
}
