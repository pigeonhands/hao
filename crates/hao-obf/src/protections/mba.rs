//! Mixed Boolean-Arithmetic (MBA) substitution.
//!
//! Replaces a primitive binary operation with an equal mixed bitwise/arithmetic
//! expression. All identities hold in two's-complement mod 2ⁿ, so they are valid
//! on IL `int32`/native int without range checks:
//!
//! ```text
//!   a + b  =  (a ^ b) + 2*(a & b)
//!   a - b  =  a + ~b + 1
//!   a ^ b  =  (a | b) - (a & b)
//!   a & b  =  (a | b) - (a ^ b)
//!   a | b  =  (a & b) + (a ^ b)
//! ```
//!
//! For the four that need each operand twice, the operation is substituted only
//! when both operands are *pure loads* (`ldarg`/`ldloc`/`ldc.i4`) that can be
//! re-emitted with no side effects.
//!
//! The bitwise ops these identities introduce (`not`/`and`/`or`/`xor`) are
//! **integer-only** in IL, but `+`/`-` are equally valid on `float32`/`float64`.
//! So `add`/`sub` are rewritten only when both operands are provably integer
//! (a pure load of an integer-typed arg/local, or an `ldc.i4`); a float `add`/`sub`
//! is left alone, or the pass would emit invalid IL. `and`/`or`/`xor` are already
//! integer-only in valid input, so they need no such check.
//!
//! hao-deob reverses these with a reverse-codebook peephole (the exact identities
//! here), after which constant folding finishes any now-constant result.
//!
//! Refs: Zhou et al. (WISA'07); OLLVM instruction substitution; the identities are
//! the standard carry/borrow forms (Warren, *Hacker's Delight*).

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::signature::{PrimitiveType, TypeSig};

use crate::pipeline::{Context, Protection};
use crate::Result;

/// MBA operation substitution (see [module docs](self)).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Mba {}

impl Mba {
    /// An MBA protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for Mba {
    fn name(&self) -> &str {
        "mba"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut substituted = 0usize;
        for method in cx.target_methods() {
            let mut md = method.get_mut();
            let has_this = md.signature.has_this();
            let params = md.signature.params.clone();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            let locals = body.locals.clone();
            // Whether the operand pair at `i-2`/`i-1` are two pure loads of
            // provably-integer values (the only case where `+`/`-` may be rewritten
            // into the integer-only bitwise identities without risking float IL).
            let integer_operands = |body: &hao::dotnet::il::MethodBody, i: usize| {
                i >= 2
                    && loads_integer(&body.instructions[i - 2], has_this, &params, &locals)
                    && loads_integer(&body.instructions[i - 1], has_this, &params, &locals)
            };
            // Descending so an insertion never shifts an index still to process,
            // and the expanded ops (inserted above `i`) are never revisited.
            for i in (0..body.instructions.len()).rev() {
                let op = body.instructions[i].opcode;
                match op {
                    // `a - b = a + ~b + 1`; operands stay on the stack (used once).
                    // Integer-only: `not` is illegal on floats.
                    OpCode::Sub if integer_operands(body, i) => {
                        body.instructions[i] = Instruction::simple(OpCode::Not);
                        body.insert(
                            i + 1,
                            [
                                Instruction::simple(OpCode::Add),
                                Instruction::ldc_i4(1),
                                Instruction::simple(OpCode::Add),
                            ],
                        );
                        substituted += 1;
                    }
                    // `+` is also valid on floats, so it needs the same integer gate
                    // (and, like `|`/`&`/`^`, it re-emits each operand, hence pure loads).
                    OpCode::Add if integer_operands(body, i) => {
                        let a = body.instructions[i - 2].clone();
                        let b = body.instructions[i - 1].clone();
                        let (first, tail) = expand(op, a, b);
                        body.instructions[i] = first;
                        body.insert(i + 1, tail);
                        substituted += 1;
                    }
                    // `|`/`&`/`^` are integer-only in valid IL already — no float risk.
                    OpCode::Or | OpCode::And | OpCode::Xor
                        if i >= 2
                            && is_pure_load(body.instructions[i - 2].opcode)
                            && is_pure_load(body.instructions[i - 1].opcode) =>
                    {
                        let a = body.instructions[i - 2].clone();
                        let b = body.instructions[i - 1].clone();
                        let (first, tail) = expand(op, a, b);
                        body.instructions[i] = first;
                        body.insert(i + 1, tail);
                        substituted += 1;
                    }
                    _ => {}
                }
            }
        }
        cx.report_count(substituted, "ops MBA-substituted");
        Ok(())
    }
}

/// The expansion for `a <op> b` where `a`/`b` are on the stack: the first sub-op
/// consumes them; the tail re-emits the (pure-load) operands as needed. Returns
/// `(instruction replacing the op, instructions inserted after it)`.
fn expand(op: OpCode, a: Instruction, b: Instruction) -> (Instruction, Vec<Instruction>) {
    let s = Instruction::simple;
    match op {
        // (a ^ b) + 2*(a & b)
        OpCode::Add => (
            s(OpCode::Xor),
            vec![
                a,
                b,
                s(OpCode::And),
                Instruction::ldc_i4(2),
                s(OpCode::Mul),
                s(OpCode::Add),
            ],
        ),
        // (a & b) + (a ^ b)
        OpCode::Or => (s(OpCode::And), vec![a, b, s(OpCode::Xor), s(OpCode::Add)]),
        // (a | b) - (a ^ b)
        OpCode::And => (s(OpCode::Or), vec![a, b, s(OpCode::Xor), s(OpCode::Sub)]),
        // (a | b) - (a & b)
        OpCode::Xor => (s(OpCode::Or), vec![a, b, s(OpCode::And), s(OpCode::Sub)]),
        _ => unreachable!("expand called with a non-substituted op"),
    }
}

/// Whether `op` is a side-effect-free, idempotent value load, so it can be
/// re-emitted to duplicate an operand.
fn is_pure_load(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Ldarg_0
            | Ldarg_1
            | Ldarg_2
            | Ldarg_3
            | Ldarg
            | Ldarg_S
            | Ldloc_0
            | Ldloc_1
            | Ldloc_2
            | Ldloc_3
            | Ldloc
            | Ldloc_S
            | Ldc_I4
            | Ldc_I4_S
            | Ldc_I4_0
            | Ldc_I4_1
            | Ldc_I4_2
            | Ldc_I4_3
            | Ldc_I4_4
            | Ldc_I4_5
            | Ldc_I4_6
            | Ldc_I4_7
            | Ldc_I4_8
            | Ldc_I4_M1
    )
}

/// Whether a *pure load* pushes a provably integer-typed value — an `ldc.i4`, or an
/// `ldarg`/`ldloc` of an integer-typed parameter/local. Conservative: anything it
/// can't prove integer (floats, object refs, field/call results, unknown) is `false`,
/// so `+`/`-` are never rewritten into the integer-only bitwise identities for them.
fn loads_integer(
    instr: &Instruction,
    has_this: bool,
    params: &[TypeSig],
    locals: &[TypeSig],
) -> bool {
    use OpCode::*;
    match instr.opcode {
        Ldc_I4 | Ldc_I4_S | Ldc_I4_0 | Ldc_I4_1 | Ldc_I4_2 | Ldc_I4_3 | Ldc_I4_4 | Ldc_I4_5
        | Ldc_I4_6 | Ldc_I4_7 | Ldc_I4_8 | Ldc_I4_M1 => true,
        _ => {
            if let Some(idx) = arg_index(instr) {
                // `ldarg.0` is `this` in an instance method; parameters follow it.
                let param = if has_this {
                    (idx as usize).checked_sub(1)
                } else {
                    Some(idx as usize)
                };
                param
                    .and_then(|p| params.get(p))
                    .is_some_and(is_integer_sig)
            } else if let Some(idx) = local_index(instr) {
                locals.get(idx as usize).is_some_and(is_integer_sig)
            } else {
                false
            }
        }
    }
}

/// The argument index a load-argument opcode refers to, if it is one.
fn arg_index(instr: &Instruction) -> Option<u16> {
    use OpCode::*;
    Some(match instr.opcode {
        Ldarg_0 => 0,
        Ldarg_1 => 1,
        Ldarg_2 => 2,
        Ldarg_3 => 3,
        Ldarg | Ldarg_S => match instr.operand {
            Operand::Arg(i) => i,
            _ => return None,
        },
        _ => return None,
    })
}

/// The local index a load-local opcode refers to, if it is one.
fn local_index(instr: &Instruction) -> Option<u16> {
    use OpCode::*;
    Some(match instr.opcode {
        Ldloc_0 => 0,
        Ldloc_1 => 1,
        Ldloc_2 => 2,
        Ldloc_3 => 3,
        Ldloc | Ldloc_S => match instr.operand {
            Operand::Local(i) => i,
            _ => return None,
        },
        _ => return None,
    })
}

/// Whether a signature type is an integer that lives on the IL stack as
/// `int32`/native int — the types the bitwise MBA identities are valid for *and*
/// for which the expansions (which splice in `ldc.i4` constants) stay well-typed.
///
/// Deliberately excludes `int64` (`I8`/`U8`): the `Add`/`Sub` expansions emit
/// `ldc.i4 1` / `ldc.i4 2`, so rewriting a `long` op would mix `int32` with
/// `int64` in the spliced `mul`/`add` — invalid, unverifiable IL. `int32`
/// (shorter integers widen to it on the stack) and native int both accept
/// `int32` operands in binary numeric ops, so they stay well-typed.
fn is_integer_sig(ty: &TypeSig) -> bool {
    matches!(
        ty,
        TypeSig::Primitive(
            PrimitiveType::Boolean
                | PrimitiveType::Char
                | PrimitiveType::I1
                | PrimitiveType::U1
                | PrimitiveType::I2
                | PrimitiveType::U2
                | PrimitiveType::I4
                | PrimitiveType::U4
                | PrimitiveType::I
                | PrimitiveType::U
        )
    )
}

#[cfg(test)]
mod tests {
    use super::{Mba, Protection};
    use crate::pipeline::{Context, NoProgress};
    use hao::dotnet::il::OpCode;
    use hao::prelude::*;

    /// `static int Add(int a, int b) => a + b;`
    fn module_with_add() -> Module {
        let mut module = Module::new("Mba", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Mba", "Holder").unwrap();
        holder.add_method(
            Method::public_static(
                "Add",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.ldarg(1);
                e.op(OpCode::Add);
                e.ret();
            })),
        );
        module
    }

    /// `static TYPE Op(TYPE a, TYPE b)` whose body is `a <op> b` over `ty`.
    fn module_with_binop(ty: TypeSig, op: OpCode) -> Module {
        let mut module = Module::new("Mba", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Mba", "Holder").unwrap();
        holder.add_method(
            Method::public_static(
                "Op",
                MethodSig::new_static(ty.clone(), vec![ty.clone(), ty]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.ldarg(1);
                e.op(op);
                e.ret();
            })),
        );
        module
    }

    fn run_mba(module: &mut Module) {
        let mut progress = NoProgress;
        let mut cx = Context::new(module, 1, &mut progress);
        Mba::new().run(&mut cx).unwrap();
    }

    fn op_body(module: &Module) -> hao::dotnet::il::MethodBody {
        module
            .all_methods()
            .into_iter()
            .find(|m| m.get().name == "Op" || m.get().name == "Add")
            .unwrap()
            .get()
            .body
            .clone()
            .unwrap()
    }

    #[test]
    fn substitutes_add() {
        let mut module = module_with_add();
        run_mba(&mut module);
        let body = op_body(&module);
        // `a + b` became `(a^b) + 2*(a&b)`: xor/and/mul now present.
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Xor));
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::And));
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Mul));
    }

    #[test]
    fn leaves_float_add_and_sub_untouched() {
        // `not`/`and`/`xor` are illegal on floats, so a float `add`/`sub` must not
        // be MBA-substituted — doing so would emit invalid IL.
        for op in [OpCode::Add, OpCode::Sub] {
            let mut module = module_with_binop(TypeSig::FLOAT64, op);
            run_mba(&mut module);
            let body = op_body(&module);
            let opcodes: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
            assert!(
                opcodes.contains(&op),
                "float {op:?} should be left in place, got {opcodes:?}"
            );
            assert!(
                !opcodes.contains(&OpCode::Not) && !opcodes.contains(&OpCode::Xor),
                "float {op:?} must not gain integer-only bitwise ops: {opcodes:?}"
            );
        }
    }

    #[test]
    fn leaves_long_add_and_sub_untouched() {
        // The Add/Sub expansions splice in `ldc.i4` constants, so rewriting a
        // `long` op would mix int32 with int64 in the spliced `mul`/`add` =
        // invalid IL. `int64` operands must therefore be left alone.
        for op in [OpCode::Add, OpCode::Sub] {
            let mut module = module_with_binop(TypeSig::INT64, op);
            run_mba(&mut module);
            let body = op_body(&module);
            let opcodes: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
            assert!(
                opcodes.contains(&op),
                "long {op:?} should be left in place, got {opcodes:?}"
            );
            assert!(
                !opcodes.contains(&OpCode::Not)
                    && !opcodes.contains(&OpCode::Xor)
                    && !opcodes.contains(&OpCode::And),
                "long {op:?} must not gain the int-only MBA expansion: {opcodes:?}"
            );
        }
    }

    #[test]
    fn substitutes_integer_sub() {
        // The int case still rewrites `a - b` to `a + ~b + 1` (not present on floats).
        let mut module = module_with_binop(TypeSig::INT32, OpCode::Sub);
        run_mba(&mut module);
        let body = op_body(&module);
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Not));
    }
}
