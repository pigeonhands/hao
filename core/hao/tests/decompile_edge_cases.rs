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

#[test]
fn negations_and_casts_of_negative_values_keep_apart() {
    let neg_neg = code(vec![
        Instruction::ldarg(0),
        op(OpCode::Neg),
        op(OpCode::Neg),
        Instruction::ret(),
    ]);
    let text = decompile(vec![TypeSig::INT32], TypeSig::INT32, neg_neg);
    assert_has(&text, &["return -(-arg0);"]);
    let neg_const = code(vec![
        Instruction::ldc_i4(-5),
        op(OpCode::Neg),
        Instruction::ret(),
    ]);
    let text = decompile(vec![], TypeSig::INT32, neg_const);
    assert_has(&text, &["return -(-5);"]);
    let neg_float = code(vec![
        Instruction::new(OpCode::Ldc_R8, Operand::Float64(-1.5)),
        op(OpCode::Neg),
        Instruction::ret(),
    ]);
    let text = decompile(vec![], TypeSig::FLOAT64, neg_float);
    assert_has(&text, &["return -(-1.5);"]);

    // (C)-1 would parse as a subtraction.
    let (_module, ty) = module_and_type();
    let token = MemberToken::TypeDef(ty.clone());
    let body = code(vec![
        Instruction::ldc_i4(-1),
        Instruction::new(OpCode::Box, Operand::Token(token.clone())),
        Instruction::new(OpCode::Unbox_Any, Operand::Token(token)),
        Instruction::ret(),
    ]);
    let method = static_method(&ty, vec![], TypeSig::OBJECT, body);
    let text = method.decompile().unwrap().text;
    assert_has(&text, &["return (C)(-1);"]);
}

#[test]
fn literals_escape_line_separators_and_controls() {
    let body = code(vec![
        Instruction::new(
            OpCode::Ldstr,
            Operand::String("a\u{2028}b\u{2029}c\u{85}d".into()),
        ),
        Instruction::ret(),
    ]);
    let text = decompile(vec![], TypeSig::STRING, body);
    assert_has(&text, &["return \"a\\u2028b\\u2029c\\u0085d\";"]);
}

#[test]
fn field_constants_are_csharp_literals() {
    let (module, ty) = module_and_type();
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let constant = |name: &str, sig: TypeSig, element_type, value| {
        let mut field = Field::new(
            FieldFlags::Public | FieldFlags::Static | FieldFlags::Literal,
            name,
            FieldSig::new(sig),
        );
        field.constant = Some(Constant {
            element_type,
            value,
        });
        ty.add_field(field);
    };
    constant(
        "S",
        TypeSig::STRING,
        ElementType::String,
        utf16("a\u{1}b\u{200b}"),
    );
    constant(
        "D",
        TypeSig::FLOAT64,
        ElementType::R8,
        f64::NAN.to_le_bytes().to_vec(),
    );
    constant(
        "C",
        TypeSig::CHAR,
        ElementType::Char,
        0x2028u16.to_le_bytes().to_vec(),
    );
    let text = module.to_csharp();
    assert_has(
        &text,
        &[
            "S = \"a\\u0001b\\u200b\";",
            "D = double.NaN;",
            "C = '\\u2028';",
        ],
    );
}

#[test]
fn keyword_empty_and_duplicate_names_are_made_valid() {
    let (module, ty) = module_and_type();
    let field = ty.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "int",
        FieldSig::new(TypeSig::INT32),
    ));
    let mut method = Method::new(
        MethodFlags::Public | MethodFlags::Static,
        "M",
        MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32; 4]),
    );
    for (sequence, name) in [(1, "class"), (2, ""), (3, "x"), (4, "x")] {
        method.params.push(Entry::new(Param::new(sequence, name)));
    }
    let mut instructions = Vec::new();
    for arg in 0..4 {
        instructions.push(Instruction::ldarg(arg));
        instructions.push(Instruction::new(
            OpCode::Stsfld,
            Operand::Token(MemberToken::Field(field.clone())),
        ));
    }
    instructions.push(Instruction::ret());
    method.body = Some(code(instructions));
    let method = ty.add_method(method);
    let text = method.decompile().unwrap().text;
    assert_has(
        &text,
        &[
            "M(int @class, int arg1, int x, int x2)",
            "@int = @class;",
            "@int = arg1;",
            "@int = x;",
            "@int = x2;",
        ],
    );
    assert_has(&module.to_csharp(), &["public static int @int;"]);
}

#[test]
fn a_static_field_named_like_a_variable_is_qualified() {
    let (_module, ty) = module_and_type();
    let field = ty.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "num",
        FieldSig::new(TypeSig::INT32),
    ));
    let body = MethodBody {
        locals: vec![TypeSig::INT32],
        instructions: vec![
            Instruction::ldc_i4(5),
            Instruction::stloc(0),
            Instruction::ldloc(0),
            Instruction::ldloc(0),
            op(OpCode::Add),
            Instruction::new(
                OpCode::Stsfld,
                Operand::Token(MemberToken::Field(field.clone())),
            ),
            Instruction::ret(),
        ],
        ..Default::default()
    };
    let method = static_method(&ty, vec![], TypeSig::VOID, body);
    let text = method.decompile().unwrap().text;
    assert_has(&text, &["C.num = num + num;"]);
}

/// A `System`-namespace type reference.
fn system_type(namespace: &str, name: &str) -> Entry<TypeRef> {
    Entry::new(TypeRef {
        namespace: namespace.into(),
        name: name.into(),
        ..Default::default()
    })
}

fn method_ref(parent: &Entry<TypeRef>, name: &str, sig: MethodSig) -> MemberToken {
    MemberToken::MemberRef(Entry::new(MemberRef {
        parent: MemberRefParent::TypeRef(parent.clone()),
        name: name.into(),
        signature: MemberRefSig::Method(sig),
        ..Default::default()
    }))
}

fn call(opcode: OpCode, method: &MemberToken) -> Instruction {
    Instruction::new(opcode, Operand::Token(method.clone()))
}

fn static_helper(ty: &Entry<TypeDef>, name: &str, ret: TypeSig) -> MemberToken {
    let mut method = Method::new(
        MethodFlags::Public | MethodFlags::Static,
        name,
        MethodSig::new_static(ret, vec![]),
    );
    method.body = Some(code(vec![op(OpCode::Ldnull), Instruction::ret()]));
    MemberToken::Method(ty.add_method(method))
}

#[test]
fn a_call_is_not_inlined_into_a_conditional_arm() {
    // t = F(); return a ? t + 1 : 0;   F runs on both paths.
    let (_module, ty) = module_and_type();
    let f = static_helper(&ty, "F", TypeSig::INT32);
    let body = code(vec![
        call(OpCode::Call, &f), // 0
        Instruction::ldarg(0),  // 1
        br(OpCode::Brfalse, 6), // 2
        Instruction::ldc_i4(1), // 3
        op(OpCode::Add),        // 4
        br(OpCode::Br, 8),      // 5
        op(OpCode::Pop),        // 6
        Instruction::ldc_i4(0), // 7
        Instruction::ret(),     // 8
    ]);
    let method = static_method(&ty, vec![TypeSig::BOOL], TypeSig::INT32, body);
    let text = method.decompile().unwrap().text;
    let before_condition = text.split('?').next().unwrap();
    assert!(before_condition.contains("F()"), "{text}");
}

#[test]
fn values_that_can_throw_are_kept_when_discarded() {
    let (_module, ty) = module_and_type();
    let token = MemberToken::TypeDef(ty.clone());
    let cast = code(vec![
        Instruction::ldarg(0),
        Instruction::new(OpCode::Castclass, Operand::Token(token)),
        op(OpCode::Pop),
        Instruction::ret(),
    ]);
    let method = static_method(&ty, vec![TypeSig::OBJECT], TypeSig::VOID, cast);
    assert_has(&method.decompile().unwrap().text, &["(C)arg0;"]);
    let division = code(vec![
        Instruction::ldarg(0),
        Instruction::ldarg(1),
        op(OpCode::Div),
        op(OpCode::Pop),
        Instruction::ret(),
    ]);
    let text = decompile(vec![TypeSig::INT32; 2], TypeSig::VOID, division);
    assert_has(&text, &["arg0 / arg1;"]);
    // A dead stack temp: stored at the end of one block, dropped in the next.
    let dead = code(vec![
        Instruction::ldarg(0),  // 0
        Instruction::ldarg(1),  // 1
        op(OpCode::Div),        // 2
        Instruction::ldarg(2),  // 3
        br(OpCode::Brfalse, 5), // 4
        op(OpCode::Pop),        // 5
        Instruction::ret(),     // 6
    ]);
    let params = vec![TypeSig::INT32, TypeSig::INT32, TypeSig::BOOL];
    let text = decompile(params, TypeSig::VOID, dead);
    assert_has(&text, &["arg0 / arg1"]);

    // ldvirtftn evaluates its object.
    let (_module, ty) = module_and_type();
    let g = static_helper(&ty, "G", TypeSig::OBJECT);
    let object = system_type("System", "Object");
    let to_string = method_ref(
        &object,
        "ToString",
        MethodSig::new_instance(TypeSig::STRING, vec![]),
    );
    let body = code(vec![
        call(OpCode::Call, &g),
        call(OpCode::Ldvirtftn, &to_string),
        op(OpCode::Pop),
        Instruction::ret(),
    ]);
    let method = static_method(&ty, vec![], TypeSig::VOID, body);
    assert_has(&method.decompile().unwrap().text, &["G()"]);
}

#[test]
fn concat_of_non_strings_stays_a_call() {
    let string = system_type("System", "String");
    let int32 = system_type("System", "Int32");
    let int_token = MemberToken::TypeRef(int32);
    let concat_objects = method_ref(
        &string,
        "Concat",
        MethodSig::new_static(TypeSig::STRING, vec![TypeSig::OBJECT, TypeSig::OBJECT]),
    );
    let body = code(vec![
        Instruction::ldc_i4(1),
        Instruction::new(OpCode::Box, Operand::Token(int_token.clone())),
        Instruction::ldc_i4(2),
        Instruction::new(OpCode::Box, Operand::Token(int_token)),
        call(OpCode::Call, &concat_objects),
        Instruction::ret(),
    ]);
    let text = decompile(vec![], TypeSig::STRING, body);
    assert_has(&text, &["string.Concat(1, 2)"]);
    // With a string operand it's still `+`.
    let body = code(vec![
        Instruction::new(OpCode::Ldstr, Operand::String("a".into())),
        Instruction::ldc_i4(2),
        Instruction::new(
            OpCode::Box,
            Operand::Token(MemberToken::TypeRef(system_type("System", "Int32"))),
        ),
        call(OpCode::Call, &concat_objects),
        Instruction::ret(),
    ]);
    let text = decompile(vec![], TypeSig::STRING, body);
    assert_has(&text, &["return \"a\" + 2;"]);
}

#[test]
fn a_compound_assignment_keeps_both_calls() {
    // *F() = *F() + 1: two calls, so not `*F() += 1`.
    let (_module, ty) = module_and_type();
    let f = static_helper(&ty, "F", TypeSig::ByRef(Box::new(TypeSig::INT32)));
    let body = code(vec![
        call(OpCode::Call, &f),
        call(OpCode::Call, &f),
        op(OpCode::Ldind_I4),
        Instruction::ldc_i4(1),
        op(OpCode::Add),
        op(OpCode::Stind_I4),
        Instruction::ret(),
    ]);
    let method = static_method(&ty, vec![], TypeSig::VOID, body);
    let text = method.decompile().unwrap().text;
    let body = text.split_once('{').unwrap().1;
    assert_eq!(body.matches("F()").count(), 2, "{text}");
}

#[test]
fn foreach_needs_a_finally_that_only_disposes() {
    let (_module, ty) = module_and_type();
    let g = static_helper(&ty, "G", TypeSig::VOID);
    let enumerable = system_type("System.Collections", "IEnumerable");
    let enumerator = system_type("System.Collections", "IEnumerator");
    let enumerator_sig = TypeSig::Class(TypeDefOrRef::TypeRef(enumerator.clone()));
    let get_enumerator = method_ref(
        &enumerable,
        "GetEnumerator",
        MethodSig::new_instance(enumerator_sig.clone(), vec![]),
    );
    let move_next = method_ref(
        &enumerator,
        "MoveNext",
        MethodSig::new_instance(TypeSig::BOOL, vec![]),
    );
    let current = method_ref(
        &enumerator,
        "get_Current",
        MethodSig::new_instance(TypeSig::OBJECT, vec![]),
    );
    let body = MethodBody {
        locals: vec![enumerator_sig, TypeSig::OBJECT],
        instructions: vec![
            Instruction::ldarg(0),                   // 0
            call(OpCode::Callvirt, &get_enumerator), // 1
            Instruction::stloc(0),                   // 2
            br(OpCode::Br, 7),                       // 3 try
            Instruction::ldloc(0),                   // 4
            call(OpCode::Callvirt, &current),        // 5
            Instruction::stloc(1),                   // 6
            Instruction::ldloc(0),                   // 7
            call(OpCode::Callvirt, &move_next),      // 8
            br(OpCode::Brtrue, 4),                   // 9
            br(OpCode::Leave, 13),                   // 10
            call(OpCode::Call, &g),                  // 11 finally
            op(OpCode::Endfinally),                  // 12
            Instruction::ret(),                      // 13
        ],
        exception_handlers: vec![ExceptionHandler {
            kind: HandlerKind::Finally,
            try_start: Label(3),
            try_end: Label(11),
            handler_start: Label(11),
            handler_end: Label(13),
        }],
        ..Default::default()
    };
    let object_sig = TypeSig::OBJECT;
    let method = static_method(&ty, vec![object_sig], TypeSig::VOID, body);
    let text = method.decompile().unwrap().text;
    assert!(!text.contains("foreach"), "{text}");
    assert_has(&text, &["G();"]);
}

#[test]
fn a_base_call_after_field_stores_stays_in_place() {
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let base = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "Base",
        Some(object),
    ));
    let base_ctor = base.add_method(Method::new_ctor(vec![TypeSig::INT32]));
    let derived = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "Derived",
        Some(TypeDefOrRef::TypeDef(base.clone())),
    ));
    let field = derived.add_field(Field::new(
        FieldFlags::Public,
        "f",
        FieldSig::new(TypeSig::INT32),
    ));
    let base_call = |arg: i32| {
        vec![
            Instruction::ldarg(0),
            Instruction::ldc_i4(arg),
            Instruction::new(
                OpCode::Call,
                Operand::Token(MemberToken::Method(base_ctor.clone())),
            ),
        ]
    };
    let store = vec![
        Instruction::ldarg(0),
        Instruction::ldc_i4(5),
        Instruction::new(OpCode::Stfld, Operand::Token(MemberToken::Field(field))),
    ];
    // f = 5 runs before base(1): hoisting the call would reorder them.
    let mut late = store.clone();
    late.extend(base_call(1));
    late.push(Instruction::ret());
    let ctor = derived.add_method(Method::new_ctor(vec![]).with_body(code(late)));
    let text = ctor.decompile().unwrap().text;
    assert!(!text.contains(": base(1)"), "{text}");
    let (store_at, call_at) = (text.find("f = 5;").unwrap(), text.find("base(1)").unwrap());
    assert!(store_at < call_at, "{text}");
    // A base call that comes first is the initializer.
    let mut early = base_call(2);
    early.extend(store);
    early.push(Instruction::ret());
    let ctor = derived.add_method(Method::new_ctor(vec![TypeSig::INT32]).with_body(code(early)));
    assert_has(&ctor.decompile().unwrap().text, &[" : base(2)"]);
}

#[test]
fn nested_generic_types_split_their_arguments() {
    let outer = system_type("Ns", "Outer`1");
    let inner = Entry::new(TypeRef {
        namespace: String::new(),
        name: "Inner`1".into(),
        scope: Some(ResolutionScope::TypeRef(outer)),
        ..Default::default()
    });
    let instance = TypeSig::GenericInst {
        generic: Box::new(TypeSig::Class(TypeDefOrRef::TypeRef(inner))),
        args: vec![TypeSig::INT32, TypeSig::STRING],
    };
    let body = MethodBody {
        locals: vec![instance],
        instructions: vec![
            op(OpCode::Ldnull),
            Instruction::stloc(0),
            Instruction::ldloc(0),
            Instruction::ldloc(0),
            op(OpCode::Ceq),
            op(OpCode::Pop),
            Instruction::ret(),
        ],
        ..Default::default()
    };
    let text = decompile(vec![], TypeSig::VOID, body);
    assert_has(&text, &["Outer<int>.Inner<string>"]);
}

/// `return a + 1 + 1 + ...` nested `depth` deep.
fn deep_expression(depth: usize) -> MethodBody {
    let mut instructions = vec![Instruction::ldarg(0)];
    for _ in 0..depth {
        instructions.push(Instruction::ldc_i4(1));
        instructions.push(op(OpCode::Add));
    }
    instructions.push(Instruction::ret());
    code(instructions)
}

/// `count` branches that each test `a` and skip to the end: a chain of
/// `&&` conditions, `count` deep.
fn deep_conditions(count: usize) -> MethodBody {
    let mut instructions = Vec::new();
    for _ in 0..count {
        instructions.push(Instruction::ldarg(0));
        instructions.push(br(OpCode::Brfalse, 2 * count + 2));
    }
    instructions.push(Instruction::ldc_i4(1));
    instructions.push(Instruction::new(OpCode::Starg, Operand::Arg(0)));
    instructions.push(Instruction::ret());
    code(instructions)
}

/// `if (a) { a = true; if (a) { a = true; ... } }` nested `depth` deep.
fn deep_ifs(depth: usize) -> MethodBody {
    let end = 4 * depth;
    let mut instructions = Vec::new();
    for _ in 0..depth {
        instructions.push(Instruction::ldarg(0));
        instructions.push(br(OpCode::Brfalse, end));
        instructions.push(Instruction::ldc_i4(1));
        instructions.push(Instruction::new(OpCode::Starg, Operand::Arg(0)));
    }
    instructions.push(Instruction::ret());
    code(instructions)
}

#[test]
fn a_deep_expression_is_an_error_not_a_stack_overflow() {
    let int = || vec![TypeSig::INT32];
    let deep = try_decompile(int(), TypeSig::INT32, deep_expression(1000));
    assert!(deep.unwrap_err().to_string().contains("nesting"));
    let text = decompile(int(), TypeSig::INT32, deep_expression(300));
    assert!(text.contains("arg0 + 1 + 1"), "{text}");
}

#[test]
fn a_long_condition_chain_is_split() {
    let bool_ = || vec![TypeSig::BOOL];
    // Split into nested ifs instead of growing past the limit.
    let split = decompile(bool_(), TypeSig::VOID, deep_conditions(1000));
    assert_eq!(
        split.matches("&& arg0").count(),
        1000 - split.matches("if (").count()
    );
    let text = decompile(bool_(), TypeSig::VOID, deep_conditions(300));
    assert_eq!(text.matches("if (").count(), 1, "{text}");
}

/// `try { try { ... } finally { } } finally { }` nested `depth` deep.
fn deep_tries(depth: usize) -> MethodBody {
    let mut instructions = vec![op(OpCode::Nop); depth];
    instructions.push(br(OpCode::Leave, 2 * depth + 1));
    // Try `j` holds the tries and handlers inside it; innermost first.
    let exception_handlers = (0..depth)
        .rev()
        .map(|j| {
            let handler = 2 * depth - j;
            ExceptionHandler {
                kind: HandlerKind::Finally,
                try_start: Label(j),
                try_end: Label(handler),
                handler_start: Label(handler),
                handler_end: Label(handler + 1),
            }
        })
        .collect();
    instructions.extend(vec![op(OpCode::Endfinally); depth]);
    instructions.push(Instruction::ret());
    MethodBody {
        instructions,
        exception_handlers,
        ..Default::default()
    }
}

#[test]
fn deeply_nested_statements_are_an_error_not_a_stack_overflow() {
    let bool_ = || vec![TypeSig::BOOL];
    let deep = try_decompile(bool_(), TypeSig::VOID, deep_ifs(1000));
    assert!(deep.unwrap_err().to_string().contains("nesting"));
    let deep = try_decompile(vec![], TypeSig::VOID, deep_tries(400));
    assert!(deep.unwrap_err().to_string().contains("nesting"));

    let text = decompile(bool_(), TypeSig::VOID, deep_ifs(300));
    assert_eq!(text.matches("if (arg0)").count(), 300);
    let text = decompile(vec![], TypeSig::VOID, deep_tries(300));
    assert_eq!(text.matches("finally").count(), 300);
}

/// An `explicit this` signature lists the receiver as its first parameter,
/// so a call pops it once, not twice.
fn explicit_this_sig() -> MethodSig {
    MethodSig {
        flags: SignatureFlags::HAS_THIS | SignatureFlags::EXPLICIT_THIS,
        ..MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::OBJECT, TypeSig::INT32])
    }
}

#[test]
fn calli_with_explicit_this_pops_the_receiver_once() {
    let body = code(vec![
        op(OpCode::Ldarg_0),
        op(OpCode::Ldc_I4_1),
        op(OpCode::Ldarg_1),
        Instruction::new(OpCode::Calli, Operand::Sig(Box::new(explicit_this_sig()))),
        Instruction::ret(),
    ]);
    let text = decompile(
        vec![TypeSig::OBJECT, TypeSig::NATIVE_INT],
        TypeSig::INT32,
        body,
    );
    assert!(text.contains("return"), "{text}");
}

#[test]
fn call_with_explicit_this_pops_the_receiver_once() {
    let (_module, ty) = module_and_type();
    let target = ty.add_method(Method::new(MethodFlags::Public, "F", explicit_this_sig()));
    let body = code(vec![
        op(OpCode::Ldarg_0),
        op(OpCode::Ldc_I4_1),
        Instruction::new(OpCode::Call, Operand::Token(MemberToken::Method(target))),
        Instruction::ret(),
    ]);
    let method = static_method(&ty, vec![TypeSig::OBJECT], TypeSig::INT32, body);
    let text = method.decompile().unwrap().text;
    assert!(text.contains("arg0.F(1)"), "{text}");
}
