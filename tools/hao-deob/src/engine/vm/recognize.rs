//! Structural recognition of the interpreter type and of the stubs that call
//! into it.

use super::recover_tables;
use crate::prelude::*;
use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::Const;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::SystemType;

/// Finds the VM interpreter type by its **structural** surface, independent of any
/// name. The recognizer keys on three producer-neutral facts — a `.cctor`, a
/// `Run`-shaped `(int32, object[]) -> object` dispatch method, and a `.cctor`
/// whose static array fields recover into a complete [`VmTables`](super::VmTables) by shape — so it
/// fires on a renamed hao-obf build, or a different obfuscator's stack VM with the
/// same bytecode format, exactly as it does on the stock `HaoVm` type.
pub(super) fn find_haovm(module: &Module) -> Option<Entry<TypeDef>> {
    module.all_types().into_iter().find(is_vm_interpreter)
}

/// Whether `t` is a VM interpreter: a static class carrying a `.cctor`, a
/// `Run`-shaped dispatch method, and a `.cctor` whose tables recover by shape.
fn is_vm_interpreter(t: &Entry<TypeDef>) -> bool {
    let has_surface = {
        let td = t.get();
        td.methods.iter().any(|m| m.get().is_cctor())
            && td.methods.iter().any(|m| is_run_shape(&m.get()))
    };
    // `recover_tables` is the decisive signal; gate it behind the cheap surface
    // check so it only runs on the handful of types that could be an interpreter.
    has_surface && recover_tables(t).is_some()
}

/// Whether `md` has the interpreter entry shape: a static `(int32, object[]) ->
/// object` method — the `Run(methodId, args)` dispatcher the stubs call.
pub(super) fn is_run_shape(md: &Method) -> bool {
    let sig = &md.signature;
    md.is_static()
        && md.body.is_some()
        && sig.params.len() == 2
        && sig_is_int32(&sig.params[0])
        && matches!(&sig.params[1], TypeSig::SzArray(e) if sig_is_object(e))
        && sig_is_object(&sig.ret)
}

/// Whether a signature type is `System.Object`, in either encoding: the compact
/// `ELEMENT_TYPE_OBJECT` primitive, or a named reference. BCL names survive any
/// rename, so this is rename-independent.
pub(super) fn sig_is_object(ty: &TypeSig) -> bool {
    ty.is_well_known(SystemType::Object)
}

/// Whether a signature type is `System.Int32`, in either encoding (compact
/// primitive or a named reference).
fn sig_is_int32(ty: &TypeSig) -> bool {
    ty.is_well_known(SystemType::Int32)
}

/// Every virtualized-method stub, as `(methodId, method)`. A stub calls the
/// interpreter's `Run` method and begins with `ldc.i4 <methodId>` (the stub shape
/// from `stub::install`). The interpreter's own (possibly renamed) type and method
/// names come from `haovm`, so a stripped build's stubs are found the same way.
pub(super) fn find_stubs(module: &Module, haovm: &Entry<TypeDef>) -> Vec<(i32, Entry<Method>)> {
    let (vm_ns, vm_name, run_names) = {
        let td = haovm.get();
        // Every run-shaped entry the interpreter exposes. The public entry the
        // stubs call and an inner dispatch worker it delegates to share the same
        // `(int32, object[]) -> object` shape, so collect all of them and match a
        // stub that calls any one (a stub only ever calls the public entry).
        let run_names: Vec<String> = td
            .methods
            .iter()
            .filter(|m| is_run_shape(&m.get()))
            .map(|m| m.get().name.clone())
            .collect();
        if run_names.is_empty() {
            return Vec::new();
        }
        (td.namespace.clone(), td.name.clone(), run_names)
    };
    module
        .all_methods()
        .into_iter()
        .filter_map(|m| {
            let (is_stub, id) = {
                let md = m.get();
                let body = md.body.as_ref()?;
                let is_stub = body
                    .instructions
                    .iter()
                    .any(|i| calls_run(i, &vm_ns, &vm_name, &run_names));
                let id = match body.instructions.first().and_then(|i| i.const_value()) {
                    Some(Const::I4(v)) => v,
                    _ => return None,
                };
                (is_stub, id)
            };
            is_stub.then_some((id, m))
        })
        .collect()
}

/// Whether `insn` calls one of the interpreter's run-shaped entries, matched by
/// the interpreter's own type and method names (`vm_ns::vm_name::<run>`) rather
/// than a fixed `HaoVm.Run`, so stubs of a renamed build still match.
fn calls_run(insn: &Instruction, vm_ns: &str, vm_name: &str, run_names: &[String]) -> bool {
    insn.callee().is_some_and(|t| {
        run_names.iter().any(|n| *n == t.name())
            && t.declaring_type()
                .is_some_and(|d| d.name() == vm_name && d.namespace() == vm_ns)
    })
}
