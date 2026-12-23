//! One instruction of a body as text, with a chosen branch target style.

use hao::prelude::{
    well_known::{StringMethod, SystemType},
    *,
};

const BY_OFFSET: InstructionFormat = InstructionFormat {
    branch_targets: BranchTargetStyle::IlOffset,
};
const BY_INDEX: InstructionFormat = InstructionFormat {
    branch_targets: BranchTargetStyle::Index,
};

fn body(instructions: Vec<Instruction>) -> MethodBody {
    MethodBody {
        instructions,
        ..Default::default()
    }
}

/// The instruction and operand text of instruction `index`, in both styles.
fn texts(body: &MethodBody, index: usize) -> [String; 4] {
    [
        body.format_instruction(index, &BY_OFFSET).unwrap(),
        body.format_operand(index, &BY_OFFSET).unwrap(),
        body.format_instruction(index, &BY_INDEX).unwrap(),
        body.format_operand(index, &BY_INDEX).unwrap(),
    ]
}

#[test]
fn a_branch_names_its_target_in_the_chosen_style() {
    let body = body(vec![
        Instruction::ldarg(0),
        Instruction::branch(OpCode::Brtrue_S, Label(3)),
        Instruction::new(OpCode::Ldc_I4, Operand::Int32(1000)),
        Instruction::ret(),
    ]);
    assert_eq!(
        texts(&body, 1),
        ["brtrue.s IL_0008", "IL_0008", "brtrue.s @3", "@3"]
    );
    // The default format is the listing's.
    assert_eq!(InstructionFormat::default(), BY_OFFSET);
}

#[test]
fn a_switch_lists_every_target() {
    let body = body(vec![
        Instruction::ldarg(0),
        Instruction::new(
            OpCode::Switch,
            Operand::Switch(vec![Label(2), Label(3), Label(4)]),
        ),
        Instruction::simple(OpCode::Nop),
        Instruction::simple(OpCode::Nop),
        Instruction::ret(),
    ]);
    assert_eq!(
        texts(&body, 1),
        [
            "switch (IL_0012, IL_0013, IL_0014)",
            "(IL_0012, IL_0013, IL_0014)",
            "switch (@2, @3, @4)",
            "(@2, @3, @4)",
        ]
    );
    // A label one past the last instruction is the end of the code; one
    // further out names nothing.
    let mut body = body;
    body.instructions[1].operand = Operand::Switch(vec![Label(5), Label(9)]);
    assert_eq!(
        texts(&body, 1),
        [
            "switch (IL_0011, IL_????)",
            "(IL_0011, IL_????)",
            "switch (@5, @9)",
            "(@5, @9)",
        ]
    );
}

#[test]
fn calls_fields_and_tokens_are_written_with_their_signatures() {
    let mut module = Module::new("Format", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let concat = module
        .import_well_known_method(WellKnownMethod::String(StringMethod::Concat2))
        .unwrap();
    let guid = module.corlib_type(SystemType::Guid).unwrap();
    let counter = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Demo",
        "Counter",
        None,
    ));
    let count = counter.add_field(Field::public_static(
        "Count",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let body = body(vec![
        Instruction::call(concat),
        Instruction::new(OpCode::Ldsfld, Operand::Token(MemberToken::Field(count))),
        Instruction::new(OpCode::Ldtoken, Operand::Token(guid.into())),
        Instruction::ret(),
    ]);
    // Operands other than branch targets read the same in both styles.
    assert_eq!(
        texts(&body, 0),
        [
            "call string System.String::Concat(string, string)",
            "string System.String::Concat(string, string)",
            "call string System.String::Concat(string, string)",
            "string System.String::Concat(string, string)",
        ]
    );
    assert_eq!(
        texts(&body, 1)[..2],
        [
            "ldsfld int32 Demo.Counter::Count",
            "int32 Demo.Counter::Count"
        ]
    );
    assert_eq!(texts(&body, 2)[..2], ["ldtoken System.Guid", "System.Guid"]);
    assert_eq!(texts(&body, 3), ["ret", "", "ret", ""]);
    assert_eq!(body.format_instruction(4, &BY_OFFSET), None);
    assert_eq!(body.format_operand(4, &BY_INDEX), None);
}

#[test]
fn strings_are_escaped() {
    let body = body(vec![
        Instruction::ldstr("a\"b\\c\n\u{1}"),
        Instruction::new(OpCode::Ldstr, Operand::RawString(vec![0x61, 0xD800])),
        Instruction::ret(),
    ]);
    assert_eq!(
        texts(&body, 0)[..2],
        [r#"ldstr "a\"b\\c\n\u{1}""#, r#""a\"b\\c\n\u{1}""#]
    );
    assert_eq!(
        texts(&body, 1)[..2],
        [r#"ldstr "a\u{D800}""#, r#""a\u{D800}""#]
    );
}

#[test]
fn instructions_are_formatted_in_their_written_form() {
    // `br.s` over 200 bytes of `nop` is written as a 5-byte `br`.
    let mut instructions = vec![Instruction::branch(OpCode::Br_S, Label(201))];
    instructions.extend((0..200).map(|_| Instruction::simple(OpCode::Nop)));
    instructions.push(Instruction::ret());
    let body = body(instructions);
    assert_eq!(
        texts(&body, 0),
        ["br IL_00cd", "IL_00cd", "br @201", "@201"]
    );
    let formatter = body.instruction_formatter(&BY_OFFSET);
    assert_eq!(formatter.instruction_count(), 202);
    assert_eq!(formatter.opcode(0), Some(OpCode::Br));
    assert_eq!(formatter.label(Label(201)), "IL_00cd");
}

#[test]
fn the_listing_is_made_of_the_formatted_instructions() {
    let body = Emitter::build(|e| {
        let otherwise = e.label();
        e.ldarg(0).branch(OpCode::Brfalse_S, otherwise);
        e.ldstr("yes").pop();
        e.mark(otherwise);
        e.ret();
    });
    let formatter = body.instruction_formatter(&InstructionFormat::default());
    let mut expected = format!(".maxstack {}\n", body.max_stack);
    for index in 0..formatter.instruction_count() {
        expected.push_str(&format!(
            "{}: {}\n",
            formatter.label(Label(index)),
            formatter.instruction(index).unwrap()
        ));
    }
    assert_eq!(body.disassemble(), expected);
}
