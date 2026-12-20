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

#[test]
fn an_early_leave_from_a_loop_in_a_try_still_exits() {
    // try { while (x < 10) { if (a) { x = 7; return; } x++; } x = 5; } finally { }
    let body = MethodBody {
        locals: vec![TypeSig::INT32],
        instructions: vec![
            Instruction::ldloc(0),   // 0
            Instruction::ldc_i4(10), // 1
            br(OpCode::Bge, 13),     // 2
            Instruction::ldarg(0),   // 3
            br(OpCode::Brfalse, 8),  // 4
            Instruction::ldc_i4(7),  // 5
            Instruction::stloc(0),   // 6
            br(OpCode::Leave, 17),   // 7
            Instruction::ldloc(0),   // 8
            Instruction::ldc_i4(1),  // 9
            op(OpCode::Add),         // 10
            Instruction::stloc(0),   // 11
            br(OpCode::Br, 0),       // 12
            Instruction::ldc_i4(5),  // 13
            Instruction::stloc(0),   // 14
            br(OpCode::Leave, 17),   // 15
            op(OpCode::Endfinally),  // 16
            Instruction::ret(),      // 17
        ],
        exception_handlers: vec![ExceptionHandler {
            kind: HandlerKind::Finally,
            try_start: Label(0),
            try_end: Label(16),
            handler_start: Label(16),
            handler_end: Label(17),
        }],
        ..Default::default()
    };
    let text = decompile(vec![TypeSig::BOOL], TypeSig::VOID, body);
    // Both exits leave the try: neither runs into the other's code.
    for store in ["num = 5;", "num = 7;"] {
        let after = text.split(store).nth(1).unwrap_or_default();
        let next = after.lines().map(str::trim).find(|l| !l.is_empty());
        assert!(
            next.is_some_and(|l| l == "}" || l.starts_with("goto") || l == "return;"),
            "{store} falls into other code:\n{text}"
        );
    }
}

#[test]
fn an_inner_if_without_a_join_stops_at_the_outer_join() {
    // if (a) { if (b) x = 1; else { x = 2; return; } } x = 3; return;
    let body = MethodBody {
        locals: vec![TypeSig::INT32],
        instructions: vec![
            Instruction::ldarg(0),   // 0
            br(OpCode::Brfalse, 10), // 1
            Instruction::ldarg(1),   // 2
            br(OpCode::Brfalse, 7),  // 3
            Instruction::ldc_i4(1),  // 4
            Instruction::stloc(0),   // 5
            br(OpCode::Br, 10),      // 6
            Instruction::ldc_i4(2),  // 7
            Instruction::stloc(0),   // 8
            Instruction::ret(),      // 9
            Instruction::ldc_i4(3),  // 10
            Instruction::stloc(0),   // 11
            Instruction::ret(),      // 12
        ],
        ..Default::default()
    };
    let text = decompile(vec![TypeSig::BOOL, TypeSig::BOOL], TypeSig::VOID, body);
    // The join runs on both paths: it sits at the body's own indentation.
    assert!(text.contains("\n    num = 3;"), "{text}");
}

fn assert_has(text: &str, expected: &[&str]) {
    for e in expected {
        assert!(text.contains(e), "missing {e:?} in\n{text}");
    }
}

/// `return a <op> b;` for two parameters of `ty`.
fn binary_body(opcode: OpCode) -> MethodBody {
    code(vec![
        Instruction::ldarg(0),
        Instruction::ldarg(1),
        op(opcode),
        Instruction::ret(),
    ])
}

#[test]
fn unsigned_integer_operations_cast_their_operands() {
    let int2 = || vec![TypeSig::INT32, TypeSig::INT32];
    let text = decompile(int2(), TypeSig::BOOL, binary_body(OpCode::Clt_Un));
    assert_has(&text, &["return (uint)arg0 < (uint)arg1;"]);
    let text = decompile(int2(), TypeSig::BOOL, binary_body(OpCode::Cgt_Un));
    assert_has(&text, &["return (uint)arg0 > (uint)arg1;"]);
    let text = decompile(int2(), TypeSig::INT32, binary_body(OpCode::Div_Un));
    assert_has(&text, &["(uint)arg0 / (uint)arg1"]);
    let text = decompile(int2(), TypeSig::INT32, binary_body(OpCode::Rem_Un));
    assert_has(&text, &["(uint)arg0 % (uint)arg1"]);
    let text = decompile(int2(), TypeSig::INT32, binary_body(OpCode::Shr_Un));
    assert_has(&text, &["(uint)arg0 >> arg1"]);
    let long2 = vec![TypeSig::INT64, TypeSig::INT64];
    let text = decompile(long2, TypeSig::BOOL, binary_body(OpCode::Clt_Un));
    assert_has(&text, &["return (ulong)arg0 < (ulong)arg1;"]);
    // Already unsigned operands stay as they are.
    let uint2 = vec![TypeSig::Primitive(PrimitiveType::U4); 2];
    let text = decompile(uint2, TypeSig::BOOL, binary_body(OpCode::Clt_Un));
    assert_has(&text, &["return arg0 < arg1;"]);
    let conv = code(vec![
        Instruction::ldarg(0),
        op(OpCode::Conv_R_Un),
        Instruction::ret(),
    ]);
    let text = decompile(vec![TypeSig::INT32], TypeSig::FLOAT64, conv);
    assert_has(&text, &["return (double)(uint)arg0;"]);
    // An unsigned branch.
    let branch = MethodBody {
        locals: vec![TypeSig::INT32],
        instructions: vec![
            Instruction::ldarg(0),  // 0
            Instruction::ldarg(1),  // 1
            br(OpCode::Bge_Un, 5),  // 2
            Instruction::ldc_i4(1), // 3
            Instruction::stloc(0),  // 4
            Instruction::ret(),     // 5
        ],
        ..Default::default()
    };
    let text = decompile(int2(), TypeSig::VOID, branch);
    assert_has(&text, &["if ((uint)arg0 < (uint)arg1)"]);
}

#[test]
fn unordered_float_comparisons_are_not_inverted() {
    let double2 = || vec![TypeSig::FLOAT64, TypeSig::FLOAT64];
    // clt.un is true for NaN: !(a >= b), not a < b.
    let text = decompile(double2(), TypeSig::BOOL, binary_body(OpCode::Clt_Un));
    assert_has(&text, &["return !(arg0 >= arg1);"]);
    // An ordered branch skipped on NaN: the fall-through runs when !(a >= b).
    let branch = MethodBody {
        locals: vec![TypeSig::INT32],
        instructions: vec![
            Instruction::ldarg(0),  // 0
            Instruction::ldarg(1),  // 1
            br(OpCode::Bge, 5),     // 2
            Instruction::ldc_i4(1), // 3
            Instruction::stloc(0),  // 4
            Instruction::ret(),     // 5
        ],
        ..Default::default()
    };
    let text = decompile(double2(), TypeSig::VOID, branch);
    assert_has(&text, &["if (!(arg0 >= arg1))"]);
    // And bge.un, taken on NaN: the fall-through runs only when a < b.
    let branch = MethodBody {
        locals: vec![TypeSig::INT32],
        instructions: vec![
            Instruction::ldarg(0),  // 0
            Instruction::ldarg(1),  // 1
            br(OpCode::Bge_Un, 5),  // 2
            Instruction::ldc_i4(1), // 3
            Instruction::stloc(0),  // 4
            Instruction::ret(),     // 5
        ],
        ..Default::default()
    };
    let text = decompile(double2(), TypeSig::VOID, branch);
    assert_has(&text, &["if (arg0 < arg1)"]);
}

#[test]
fn negative_literals_stored_as_unsigned_are_unsigned_literals() {
    let body = MethodBody {
        locals: vec![
            TypeSig::Primitive(PrimitiveType::U4),
            TypeSig::Primitive(PrimitiveType::U8),
            TypeSig::Primitive(PrimitiveType::U8),
        ],
        instructions: vec![
            Instruction::ldc_i4(-1),
            Instruction::stloc(0),
            Instruction::new(OpCode::Ldc_I8, Operand::Int64(-2)),
            Instruction::stloc(1),
            Instruction::ldc_i4(-3),
            op(OpCode::Conv_I8),
            Instruction::stloc(2),
            Instruction::ret(),
        ],
        ..Default::default()
    };
    let text = decompile(vec![], TypeSig::VOID, body);
    assert_has(
        &text,
        &[
            "= 4294967295u;",
            "= 18446744073709551614uL;",
            "= 18446744073709551613uL;",
        ],
    );
}
