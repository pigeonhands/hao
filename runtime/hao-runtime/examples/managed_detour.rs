//! Hooks a compiled method at the address of its code, with the hooking crate
//! and `Runtime::managed_detour`: the callback is told the method's types as
//! it runs, collects garbage, calls the original, and changes what it takes
//! and returns.
//!
//! ```sh
//! cargo run -p hao-runtime --example managed_detour
//! ```

#[cfg(target_arch = "x86_64")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::ptr::NonNull;

    use hao::prelude::{well_known::GcMethod, *};
    use hao_runtime::hook::CallOutcome;
    use hao_runtime::{jit, OriginalArgument, OriginalOutcome, OriginalResult, Runtime};
    use native::Value;

    // public static class Player {
    //     public static int TakeDamage(int health, int amount) => health - amount;
    //     public static void Collect() => GC.Collect();
    // }
    let mut module = Module::new(
        "Game",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let collect = module.import_well_known_method(GcMethod::Collect)?;
    let player = module.add_static_class("Game", "Player")?;
    player.add_method(
        Method::public_static(
            "TakeDamage",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Sub).ret();
        })),
    );
    player.add_method(
        Method::public_static("Collect", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.call(collect).ret();
            }),
        ),
    );
    let runtime = Runtime::coreclr()?;
    runtime.load_module(&module)?;
    let take_damage = runtime.method_pointer("Game", "Game.Player", "TakeDamage")? as usize;
    let collect = runtime.method_pointer("Game", "Game.Player", "Collect")? as usize;
    // SAFETY: the arguments are the method's.
    let hit = || unsafe { runtime.invoke(take_damage, &[100, 40]) };
    println!("before the hook: {}", hit()? as i32);

    // SAFETY: a method's entry point.
    let code = || unsafe { jit::resolve_jit_body(take_damage) };
    // The method keeps the code the hook is in.
    let _kept = runtime.keep_compiled_code(code()?)?;
    let code = code()?;
    let in_callback = runtime.clone();
    let detour = runtime.managed_detour(code, move |call| {
        println!("  called: {} with {:?}", call.signature(), call.argument(1));
        // SAFETY: it takes nothing.
        unsafe { in_callback.invoke(collect, &[]) }.expect("a collection");
        if let Value::I32(amount) = call.argument(1) {
            let half = OriginalArgument::Value(Value::I32(amount / 2));
            call.set_argument(1, &half).expect("the argument is an int");
        }
        match call.call_original() {
            Ok(OriginalOutcome::Returned(OriginalResult::Value(Value::I32(health)))) => {
                println!("  the original returned {health}");
                CallOutcome::Return(Value::I32(health + 1))
            }
            Ok(OriginalOutcome::Threw(caught)) => CallOutcome::Throw(caught),
            Ok(OriginalOutcome::Returned(_)) | Err(_) => CallOutcome::ReturnOriginal,
        }
    })?;
    let target = NonNull::new(code as *mut _).ok_or("no code")?;
    // SAFETY: the detour was made for the method with that code, and the
    // hook's original is the way past the hook.
    let mut hook = unsafe {
        let mut hook = hooking::Hook::create(target, detour.entry())?;
        detour.set_original(hook.original_function());
        hook.apply_hook()?;
        hook
    };
    println!("hooked: {}", hit()? as i32);
    // SAFETY: no other thread runs the method.
    unsafe { hook.remove_hook()? };
    println!("removed: {}", hit()? as i32);
    Ok(())
}

#[cfg(not(target_arch = "x86_64"))]
fn main() {
    println!("hooks are for x86-64");
}
