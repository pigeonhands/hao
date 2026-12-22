//! Call a **real** native function through the VM's P/Invoke hook, using the
//! `native` feature: build a module that imports `int abs(int)` from libc, then
//! interpret a method that calls it — the handler runs the actual libc function
//! via [`ExternCall::call_native`] and the result flows back into the fold.
//!
//! Linux on x86/x86_64 only (where the `native` crate can load libc and generate
//! call stubs). Registered with `required-features = ["native"]`, so it is built
//! only when that feature is on.
//!
//! Run with: `cargo run -p hao-vm --features native --example native_call`

#[cfg(all(target_os = "linux", any(target_arch = "x86", target_arch = "x86_64")))]
fn main() {
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::dotnet::signature::{MethodSig, TypeSig};
    use hao::prelude::*;
    use hao_vm::{
        ExternCall, ExternHandler, ExternOutcome, Host, Run, StaticStore, Value, VmOptions,
    };

    // A handler that really runs each resolved P/Invoke via the `native` crate —
    // one line, and it never names the `native` crate itself.
    struct RealLibraries;
    impl ExternHandler for RealLibraries {
        fn call(&self, call: &ExternCall<'_>) -> ExternOutcome {
            // SAFETY: this example means to actually execute the imported function.
            match unsafe { call.call_native() } {
                Ok(value) => ExternOutcome::Value(value),
                Err(e) => {
                    eprintln!(
                        "extern call to {}!{} failed: {e}",
                        call.library, call.entry_point
                    );
                    ExternOutcome::Bail
                }
            }
        }
    }

    // Build a module importing `int abs(int)` from libc, and a method
    // `int AbsPlusOne(int x) => abs(x) + 1;` that calls it.
    let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let libc = module.add_module_ref("libc.so.6");
    let holder = module.add_static_class("Demo", "Native").unwrap();
    let abs = holder.add_method(Method::new_pinvoke(
        "abs",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        libc,
        "abs",
        PInvokeMapFlags::empty(),
    ));
    let caller = holder.add_method(
        Method::public_static(
            "AbsPlusOne",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0);
            e.call(abs.clone());
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.ret();
        })),
    );

    // Interpret AbsPlusOne(-5): the VM reaches `call abs`, the handler runs the
    // real libc `abs` (-> 5), and the VM folds `5 + 1`.
    let handler = RealLibraries;
    let opts = VmOptions {
        host: Host {
            pinvoke: Some(&handler),
            ..Host::default()
        },
        ..VmOptions::default()
    };
    let out = Run::method(&caller)
        .args(&[Value::I32(-5)])
        .statics(&mut StaticStore::new())
        .options(opts)
        .value();
    println!("AbsPlusOne(-5) via real libc abs => {out:?}"); // Some(I32(6))
    assert_eq!(out, Some(Value::I32(6)));
    let _ = module; // keep the module (and `caller`'s backing) alive
}

#[cfg(not(all(target_os = "linux", any(target_arch = "x86", target_arch = "x86_64"))))]
fn main() {
    println!("this example needs Linux on x86/x86_64 (to load and call libc)");
}
