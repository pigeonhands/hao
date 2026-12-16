//! Emit IL from *registry* items directly against an `Emitter` — no body macro.
//!
//! `#[derive(MethodRegistry)]` / `#[derive(FieldRegistry)]` / `#[derive(TypeRegistry)]`
//! values (and hao's built-in `WellKnown*` catalog) can import themselves and emit the
//! right IL in one call: `EmitCall::emit_call`, `FieldRegistry::emit_load`/`emit_store`,
//! `EmitType::emit_newarr`/`emit_castclass`/`emit_ldtoken`. Here we build three methods
//! entirely that way, against real BCL types, then JIT and call them.
//!
//! ```sh
//! cargo run -p hao-runtime --example registry_emit
//! ```

use hao::dotnet::entries::well_known::{
    StringMethod, SystemRuntimeInteropServicesType, SystemType,
};
use hao::dotnet::entries::Method;
use hao::dotnet::il::{EmitCall, EmitType, Emitter, OpCode};
use hao::dotnet::module::{ModuleKind, TargetRuntime};
use hao::dotnet::signature::{MethodSig, TypeSig};
use hao::{error::Result, FieldRegistry, MethodRegistry, Module};
use hao_runtime::Runtime;

/// A user-defined *method* registry over a real BCL method (`System.Math.Max`).
#[derive(MethodRegistry)]
#[registry(on = SystemType::Math)]
enum MyMath {
    #[sig(static "Max" (i32, i32) -> i32)]
    Max,
}

/// A user-defined *field* registry over a real BCL static field (`System.String.Empty`).
#[derive(FieldRegistry)]
#[registry(on = SystemType::String)]
enum StrField {
    // `String.Empty`'s field type is the `string` primitive (ELEMENT_TYPE_STRING),
    // not `class System.String` — the signature must match for the ref to bind.
    #[field(static "Empty" : string)]
    Empty,
}

fn build() -> Result<Module> {
    let mut module = Module::new(
        "RegEmit",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(8),
    );
    let cls = module.add_static_class("RegEmit", "Demo")?;
    let uco =
        module.corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)?;
    let int_method = |name: &str, params: usize| {
        Method::public_static(
            name,
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32; params]),
        )
        .with_attribute(uco.clone())
    };

    // Max(a, b) — a custom MethodRegistry emits a static call to Math.Max.
    let mut max = Emitter::new();
    max.ldarg(0).ldarg(1);
    MyMath::Max.emit_call(&mut module, &mut max)?;
    max.ret();
    cls.add_method(int_method("Max", 2).with_body(max.finish()));

    // EmptyLen() = String.Empty.Length — a FieldRegistry emits `ldsfld`, then the
    // catalog's String.get_Length emits `callvirt`.
    let mut empty_len = Emitter::new();
    StrField::Empty.emit_load(&mut module, &mut empty_len)?;
    StringMethod::GetLength.emit_call(&mut module, &mut empty_len)?;
    empty_len.ret();
    cls.add_method(int_method("EmptyLen", 0).with_body(empty_len.finish()));

    // MakeArrayLen() = new string[3].Length — a TypeRegistry emits `newarr`.
    let mut arr_len = Emitter::new();
    arr_len.ldc_i4(3);
    SystemType::String.emit_newarr(&mut module, &mut arr_len)?;
    arr_len.op(OpCode::Ldlen).op(OpCode::Conv_I4);
    arr_len.ret();
    cls.add_method(int_method("MakeArrayLen", 0).with_body(arr_len.finish()));

    Ok(module)
}

fn main() -> hao_runtime::Result<()> {
    let runtime = Runtime::coreclr()?;
    runtime.load_module(&build().expect("a valid module"))?;

    let f = |name| runtime.function_pointer("RegEmit", "RegEmit.Demo", name);
    let max: extern "C" fn(i32, i32) -> i32 = unsafe { std::mem::transmute(f("Max")?) };
    let empty_len: extern "C" fn() -> i32 = unsafe { std::mem::transmute(f("EmptyLen")?) };
    let arr_len: extern "C" fn() -> i32 = unsafe { std::mem::transmute(f("MakeArrayLen")?) };

    println!("Max(40, 2)     = {}", max(40, 2)); // 40
    println!("EmptyLen()     = {}", empty_len()); // 0 (String.Empty is "")
    println!("MakeArrayLen() = {}", arr_len()); // 3
    Ok(())
}
