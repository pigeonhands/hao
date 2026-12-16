//! A catch handler begins with the exception object on the stack, so that depth
//! must count toward `maxstack` even when the handler immediately pops it —
//! otherwise the CLR rejects the body (e.g. `InvalidProgramException`).

use hao::dotnet::il::compute_max_stack;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

#[test]
fn catch_handler_exception_counts_toward_max_stack() {
    let mut module = Module::new("M", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let exception = module.corlib_type(SystemType::Exception).unwrap();

    // `try { } catch (Exception) { pop }` — nothing pushed except the exception the
    // runtime hands the handler.
    let body = Emitter::build(|e| {
        e.try_catch(
            exception,
            |_try| {},
            |handler| {
                handler.pop();
            },
        );
        e.ret();
    });

    let max = compute_max_stack(&body.instructions, &body.exception_handlers, false).unwrap();
    assert!(
        max >= 1,
        "the handler's exception object must count toward max stack, got {max}"
    );
}
