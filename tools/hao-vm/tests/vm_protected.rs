//! End-to-end: a method virtualized by hao-obf's VM protection, then interpreted
//! by hao-vm. The virtualized stub calls `HaoVm.Run`, whose bytecode interpreter
//! reads its stack pointer `HaoVm::Sp` — an `int` static the `.cctor` leaves
//! implicit-zero. Interpreting it requires `Sp` to read as `0` (not `Unknown`),
//! which needs `init_types` so `HaoVm::.cctor` runs (allocating the `Stack`
//! array) and the type is marked initialized.

use hao::prelude::*;
use hao_obf::protections::vm::Vm;
use hao_obf::{Obfuscator, Scope};
use hao_vm::interp::VmOptions;
use hao_vm::{StaticStore, Value};

/// `static int Sum(int n)` = `1 + 2 + … + n` (a loop → backward branch). Mirrors
/// the hao-obf vm test's `sum_module`.
fn sum_module() -> Module {
    use hao::dotnet::il::OpCode;
    let mut module = Module::new("Sum", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let program = module.add_static_class("", "Program").unwrap();
    program.add_method(
        Method::public_static(
            "Sum",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let s = e.declare_local(TypeSig::INT32);
            let i = e.declare_local(TypeSig::INT32);
            let body = e.label();
            let cond = e.label();
            e.ldc_i4(0).stloc(s);
            e.ldc_i4(1).stloc(i);
            e.branch(OpCode::Br, cond);
            e.mark(body);
            e.ldloc(s).ldloc(i).op(OpCode::Add).stloc(s);
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
            e.mark(cond);
            e.ldloc(i).ldarg(0);
            e.branch(OpCode::Ble, body);
            e.ldloc(s).ret();
        })),
    );
    module
}

#[test]
fn hao_vm_interprets_a_vm_protected_method() {
    let mut module = sum_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Sum"))
        .obfuscate(&mut module)
        .unwrap();

    // Sanity: the method was virtualized (HaoVm injected).
    assert!(
        module.all_types().iter().any(|t| t.get().name == "HaoVm"),
        "the VM protection should inject HaoVm"
    );

    let sum = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Sum")
        .expect("Sum exists");

    // Interpret the virtualized stub (which drives HaoVm.Run) in hao-vm. This
    // reads HaoVm::Sp; without the zero-default-for-initialized-statics fix it
    // returns Unknown and the run yields no value.
    let opts = VmOptions {
        init_types: true,
        ..VmOptions::default()
    };
    let mut statics = StaticStore::new();
    let result = hao_vm::Run::method(&sum)
        .args(&[Value::I32(5)])
        .statics(&mut statics)
        .options(opts)
        .explained();

    assert_eq!(
        result.ok(),
        Some(Value::I32(15)),
        "hao-vm should interpret the virtualized Sum(5) = 15"
    );
}
