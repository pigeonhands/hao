//! The decompiler on hand-built IL: malformed or adversarial bodies must
//! terminate without panicking, and edge cases must keep their meaning.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// A module with one public class `App.C` to hold test methods.
fn module_and_type() -> (Module, Entry<TypeDef>) {
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "C",
        Some(object),
    ));
    (module, ty)
}

fn static_method(
    ty: &Entry<TypeDef>,
    params: Vec<TypeSig>,
    ret: TypeSig,
    body: MethodBody,
) -> Entry<Method> {
    let mut method = Method::new(
        MethodFlags::Public | MethodFlags::Static,
        "M",
        MethodSig::new_static(ret, params),
    );
    method.body = Some(body);
    ty.add_method(method)
}

/// Decompiles a static `M(params) -> ret` with `body`.
fn try_decompile(
    params: Vec<TypeSig>,
    ret: TypeSig,
    body: MethodBody,
) -> Result<String, hao::dotnet::csharp::DecompileError> {
    let (_module, ty) = module_and_type();
    let method = static_method(&ty, params, ret, body);
    let text = method.decompile()?.text;
    println!("{text}");
    Ok(text)
}

fn decompile(params: Vec<TypeSig>, ret: TypeSig, body: MethodBody) -> String {
    try_decompile(params, ret, body).unwrap()
}

fn code(instructions: Vec<Instruction>) -> MethodBody {
    MethodBody {
        instructions,
        ..Default::default()
    }
}

fn br(op: OpCode, to: usize) -> Instruction {
    Instruction::new(op, Operand::Target(Label(to)))
}

fn op(op: OpCode) -> Instruction {
    Instruction::simple(op)
}

#[test]
fn a_cycle_of_empty_gotos_terminates() {
    let body = code(vec![
        Instruction::ldarg(0), // 0
        br(OpCode::Brtrue, 3), // 1
        Instruction::ret(),    // 2
        br(OpCode::Br, 4),     // 3
        br(OpCode::Br, 3),     // 4
    ]);
    let text = decompile(vec![TypeSig::BOOL], TypeSig::VOID, body);
    assert!(
        text.contains("goto") || text.contains("while (true)"),
        "{text}"
    );
}

#[test]
fn a_chain_of_dups_stays_linear() {
    // x + x, then that doubled 40 times: cloning the tree per `dup` is 2^40.
    let mut instructions = vec![Instruction::ldarg(0)];
    for _ in 0..40 {
        instructions.push(op(OpCode::Dup));
        instructions.push(op(OpCode::Add));
    }
    instructions.push(Instruction::ret());
    let text = decompile(vec![TypeSig::INT32], TypeSig::INT32, code(instructions));
    assert!(text.len() < 20_000, "{} bytes", text.len());
}

#[test]
fn a_conditional_branch_or_switch_ending_the_body_is_an_error() {
    let cond = code(vec![Instruction::ldarg(0), br(OpCode::Brtrue, 0)]);
    assert!(try_decompile(vec![TypeSig::BOOL], TypeSig::VOID, cond).is_err());
    let switch = code(vec![
        Instruction::ldarg(0),
        Instruction::new(OpCode::Switch, Operand::Switch(vec![Label(0)])),
    ]);
    assert!(try_decompile(vec![TypeSig::INT32], TypeSig::VOID, switch).is_err());
}

#[test]
fn cross_nested_handlers_are_an_error() {
    // A's try sits in B's handler and B's try in A's handler.
    let mut instructions = vec![op(OpCode::Nop); 10];
    instructions.push(Instruction::ret());
    let finally = |try_range: (usize, usize), handler: (usize, usize)| ExceptionHandler {
        kind: HandlerKind::Finally,
        try_start: Label(try_range.0),
        try_end: Label(try_range.1),
        handler_start: Label(handler.0),
        handler_end: Label(handler.1),
    };
    let body = MethodBody {
        instructions,
        exception_handlers: vec![finally((0, 4), (4, 10)), finally((6, 8), (0, 6))],
        ..Default::default()
    };
    assert!(try_decompile(vec![], TypeSig::VOID, body).is_err());
}
