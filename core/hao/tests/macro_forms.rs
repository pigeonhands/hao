//! Macro and short opcode forms survive simplify → optimize → write → read:
//! the writer emits exactly the forms `optimize_macros` chose, and reading
//! them back and simplifying gives the general-form body again.

use hao::prelude::{well_known::SystemType, *};

/// A general-form body touching every argument, local and `ldc.i4` encoding
/// (operands at the edge of each form) and both branch sizes.
fn general_body() -> MethodBody {
    let mut code = vec![];
    for index in [0u16, 1, 2, 3, 4, 255, 256, 1000] {
        code.push(Instruction::new(OpCode::Ldarg, Operand::Arg(index)));
        code.push(Instruction::new(OpCode::Starg, Operand::Arg(index)));
        code.push(Instruction::new(OpCode::Ldarga, Operand::Arg(index)));
        code.push(Instruction::simple(OpCode::Pop));
        code.push(Instruction::new(OpCode::Ldloc, Operand::Local(index)));
        code.push(Instruction::new(OpCode::Stloc, Operand::Local(index)));
        code.push(Instruction::new(OpCode::Ldloca, Operand::Local(index)));
        code.push(Instruction::simple(OpCode::Pop));
    }
    for value in [i32::MIN, -129, -128, -1, 0, 5, 8, 9, 127, 128, i32::MAX] {
        code.push(Instruction::new(OpCode::Ldc_I4, Operand::Int32(value)));
        code.push(Instruction::simple(OpCode::Pop));
    }
    // A near branch, then a far one over 200 nops.
    let near = code.len() + 2;
    code.push(Instruction::branch(OpCode::Br, Label(near)));
    code.push(Instruction::simple(OpCode::Nop));
    let far = near + 1 + 200;
    code.push(Instruction::branch(OpCode::Br, Label(far)));
    code.extend(std::iter::repeat_with(|| Instruction::simple(OpCode::Nop)).take(200));
    code.push(Instruction::ret());
    MethodBody {
        instructions: code,
        locals: vec![TypeSig::INT32; 1001],
        init_locals: true,
        ..Default::default()
    }
}

#[test]
fn optimized_forms_round_trip_through_the_writer() {
    let general = general_body();
    let mut optimized = general.clone();
    optimized.optimize_macros();
    assert_ne!(optimized.instructions, general.instructions);

    let mut module = Module::new("Macros", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Forms",
        Some(object),
    ));
    let sig = MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32; 1001]);
    ty.add_method(Method::public_static("M", sig).with_body(optimized.clone()));
    let bytes = module.write().unwrap();

    let loaded = Module::from_bytes(&bytes).unwrap();
    let method = loaded
        .find_type(("NS", "Forms"))
        .unwrap()
        .get()
        .find_method("M")
        .unwrap();
    let mut read = method.get().body.clone().unwrap();
    assert_eq!(read.instructions, optimized.instructions);

    read.simplify_macros();
    assert_eq!(read.instructions, general.instructions);
}
