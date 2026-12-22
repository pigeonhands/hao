//! Mixed Boolean-Arithmetic (MBA) substitution.
//!
//! Replaces a primitive binary operation with an equal mixed bitwise/arithmetic
//! expression. Each eligible op has *several* equivalent expansions and one is
//! chosen at random per site (see `expansions`), so the same primitive does
//! not always read as the same shape. All identities hold in two's-complement
//! mod 2ⁿ, so they are valid on IL integers without range checks — for example:
//!
//! ```text
//!   a + b  =  (a ^ b) + 2*(a & b)   =  (a | b) + (a & b)   =  2*(a | b) - (a ^ b)
//!   a - b  =  a + ~b + 1            =  (a ^ b) - 2*(~a & b)
//!   a ^ b  =  (a | b) - (a & b)     =  (a | b) & ~(a & b)
//!   a & b  =  (a | b) - (a ^ b)     =  a + b - (a | b)
//!   a | b  =  (a & b) + (a ^ b)     =  a + b - (a & b)
//! ```
//!
//! Randomizing the identity per site defeats a fixed reverse-codebook that keys
//! on one shape. The strength is chosen on its own merits — an algebraic
//! simplifier or solver can still reduce any of these, which is expected.
//!
//! For the expansions that need each operand twice, the operation is substituted
//! only when both operands are *pure loads* (`ldarg`/`ldloc`/`ldc.i4`) that can
//! be re-emitted with no side effects.
//!
//! The bitwise ops these identities introduce (`not`/`and`/`or`/`xor`) are
//! **integer-only** in IL, but `+`/`-` are equally valid on `float32`/`float64`.
//! So `add`/`sub` are rewritten only when both operands are provably integer
//! (a pure load of an integer-typed arg/local, or an `ldc.i4`); a float `add`/`sub`
//! is left alone, or the pass would emit invalid IL. `and`/`or`/`xor` are already
//! integer-only in valid input, so they need no such check.
//!
//! Refs: Zhou et al. (WISA'07); OLLVM instruction substitution; the identities are
//! the standard carry/borrow forms (Warren, *Hacker's Delight*).

use hao::dotnet::il::{Instruction, OpCode, SlotAccess};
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
        let mut rng = cx.rng.stream(self.name());
        let mut substituted = 0usize;
        for method in cx.target_methods() {
            let mut md = method.get_mut();
            let has_this = md.signature.has_this();
            let params = md.signature.params.clone();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            let locals = body.locals.clone();
            // Collect each substitution against the original indices and rebuild
            // the body once. Descending so the per-site expansions are drawn from
            // the RNG in the same order a per-insert loop would.
            body.edit(|editor| {
                let code = editor.instructions();
                // Whether the operand pair at `i-2`/`i-1` are two pure loads of
                // provably-integer values (the only case where `+`/`-` may be
                // rewritten into the integer-only bitwise identities without
                // risking float IL).
                let integer_operands = |i: usize| {
                    i >= 2
                        && loads_integer(&code[i - 2], has_this, &params, &locals)
                        && loads_integer(&code[i - 1], has_this, &params, &locals)
                };
                let edits: Vec<(usize, Vec<Instruction>)> = (0..code.len())
                    .rev()
                    .filter_map(|i| {
                        let op = code[i].opcode;
                        let eligible = match op {
                            // `+`/`-` are valid on floats and int64 too; the
                            // integer gate proves both operands are int32-stack
                            // pure loads, so the `add`/`sub` expansions' spliced
                            // `ldc.i4` constants stay well-typed. `not` is also
                            // illegal on floats — same gate.
                            OpCode::Add | OpCode::Sub => integer_operands(i),
                            // `|`/`&`/`^` are integer-only in valid IL already;
                            // their expansions are constant-free, so they are
                            // correct for int32 and int64 alike — only a
                            // re-emittable pure-load pair is required.
                            OpCode::Or | OpCode::And | OpCode::Xor => {
                                i >= 2 && is_pure_load(&code[i - 2]) && is_pure_load(&code[i - 1])
                            }
                            _ => false,
                        };
                        if !eligible {
                            return None;
                        }
                        let a = code[i - 2].clone();
                        let b = code[i - 1].clone();
                        let forms = expansions(op, &a, &b);
                        let pick = rng.below(forms.len() as u32) as usize;
                        let (first, tail) = forms
                            .into_iter()
                            .nth(pick)
                            .expect("every eligible op has at least one expansion");
                        substituted += 1;
                        Some((i, std::iter::once(first).chain(tail).collect()))
                    })
                    .collect();
                for (i, replacement) in edits {
                    editor.replace(i, replacement);
                }
            });
        }
        cx.report_count(substituted, "ops MBA-substituted");
        Ok(())
    }
}

/// The equivalent expansions for `a <op> b` where `a`/`b` are on the stack: the
/// first sub-op consumes them; the tail re-emits the (pure-load) operands as
/// needed. Each entry is `(instruction replacing the op, instructions inserted
/// after it)`, and every entry's net stack effect is `(.., a, b) -> (.., a op b)`.
/// One entry is chosen at random per site.
///
/// The `add`/`sub` expansions may splice `ldc.i4` constants (their operands are
/// gated to int32); the `or`/`and`/`xor` expansions are constant-free so they
/// stay well-typed for int64 operands too. Every identity holds mod 2ⁿ.
pub(crate) fn expansions(
    op: OpCode,
    a: &Instruction,
    b: &Instruction,
) -> Vec<(Instruction, Vec<Instruction>)> {
    use OpCode::*;
    let s = Instruction::simple;
    let la = || a.clone();
    let lb = || b.clone();
    let c = Instruction::ldc_i4;
    match op {
        // a + b  (operands int32)
        Add => vec![
            // (a ^ b) + 2*(a & b)
            (s(Xor), vec![la(), lb(), s(And), c(2), s(Mul), s(Add)]),
            // (a | b) + (a & b)
            (s(Or), vec![la(), lb(), s(And), s(Add)]),
            // 2*(a | b) - (a ^ b)
            (s(Or), vec![c(2), s(Mul), la(), lb(), s(Xor), s(Sub)]),
        ],
        // a - b  (operands int32)
        Sub => vec![
            // a + ~b + 1   (in place: the stack operands stay)
            (s(Not), vec![s(Add), c(1), s(Add)]),
            // (a ^ b) - 2*(~a & b)
            (
                s(Xor),
                vec![la(), s(Not), lb(), s(And), c(2), s(Mul), s(Sub)],
            ),
        ],
        // a | b
        Or => vec![
            // (a & b) + (a ^ b)
            (s(And), vec![la(), lb(), s(Xor), s(Add)]),
            // a + b - (a & b)
            (s(Add), vec![la(), lb(), s(And), s(Sub)]),
        ],
        // a & b
        And => vec![
            // (a | b) - (a ^ b)
            (s(Or), vec![la(), lb(), s(Xor), s(Sub)]),
            // a + b - (a | b)
            (s(Add), vec![la(), lb(), s(Or), s(Sub)]),
        ],
        // a ^ b
        Xor => vec![
            // (a | b) - (a & b)
            (s(Or), vec![la(), lb(), s(And), s(Sub)]),
            // (a | b) & ~(a & b)
            (s(Or), vec![la(), lb(), s(And), s(Not), s(And)]),
        ],
        _ => unreachable!("expansions called with a non-substituted op"),
    }
}

/// Whether `instr` is a side-effect-free, idempotent value load, so it can be
/// re-emitted to duplicate an operand: an argument or local *load* (in any
/// encoding) or an `int32` constant. Address loads (`ldloca`/`ldarga`), wider
/// and floating constants, and `ldnull`/`ldstr` are excluded — the MBA
/// identities splice `ldc.i4` constants and are only valid on int32-stack
/// operands.
pub(crate) fn is_pure_load(instr: &Instruction) -> bool {
    matches!(instr.arg_access(), Some((SlotAccess::Load, _)))
        || matches!(instr.local_access(), Some((SlotAccess::Load, _)))
        || loads_int32_constant(instr.opcode)
}

/// Whether `op` pushes an `int32` constant carried by the instruction: an
/// `ldc.i4` in any form.
fn loads_int32_constant(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Ldc_I4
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
pub(crate) fn loads_integer(
    instr: &Instruction,
    has_this: bool,
    params: &[TypeSig],
    locals: &[TypeSig],
) -> bool {
    if loads_int32_constant(instr.opcode) {
        return true;
    }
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

/// The argument index a load-argument opcode refers to, if it is one (any
/// `ldarg` encoding; not `starg`/`ldarga`).
pub(crate) fn arg_index(instr: &Instruction) -> Option<u16> {
    match instr.arg_access() {
        Some((SlotAccess::Load, index)) => Some(index),
        _ => None,
    }
}

/// The local index a load-local opcode refers to, if it is one (any `ldloc`
/// encoding; not `stloc`/`ldloca`).
pub(crate) fn local_index(instr: &Instruction) -> Option<u16> {
    match instr.local_access() {
        Some((SlotAccess::Load, index)) => Some(index),
        _ => None,
    }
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
pub(crate) fn is_integer_sig(ty: &TypeSig) -> bool {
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
    use hao::dotnet::il::{Const, OpCode};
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

    /// Whether the body introduced a bitwise op — every MBA expansion emits at
    /// least one of `and`/`or`/`xor`/`not`, so this is a shape-agnostic "was
    /// substituted?" signal that holds whichever random form was chosen.
    fn has_bitwise(body: &hao::dotnet::il::MethodBody) -> bool {
        body.instructions.iter().any(|i| {
            matches!(
                i.opcode,
                OpCode::And | OpCode::Or | OpCode::Xor | OpCode::Not
            )
        })
    }

    #[test]
    fn substitutes_add() {
        let mut module = module_with_add();
        run_mba(&mut module);
        let body = op_body(&module);
        // `a + b` was replaced by one of its MBA expansions (bitwise ops appear,
        // and the body grew past the original ldarg;ldarg;add;ret).
        assert!(has_bitwise(&body), "add gained an MBA expansion: {body:?}");
        assert!(body.instructions.len() > 4, "the op expanded");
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
        // An integer `a - b` is rewritten into one of its MBA forms (not present
        // on the float case, which is left alone).
        let mut module = module_with_binop(TypeSig::INT32, OpCode::Sub);
        run_mba(&mut module);
        let body = op_body(&module);
        assert!(has_bitwise(&body), "int sub gained an MBA expansion");
    }

    /// Evaluate a body built from `module_with_binop` on `args` using a tiny
    /// stack machine. It only has to handle the opcodes MBA can produce:
    /// arg/const loads, `add`/`sub`/`mul`/`and`/`or`/`xor`, `not`, and `ret`.
    fn eval_body(body: &hao::dotnet::il::MethodBody, args: &[i32]) -> i32 {
        let mut stack: Vec<i32> = Vec::new();
        for insn in &body.instructions {
            use OpCode::*;
            match insn.opcode {
                Ret => break,
                Not => {
                    let x = stack.pop().expect("not operand");
                    stack.push(!x);
                }
                Add | Sub | Mul | And | Or | Xor => {
                    let b = stack.pop().expect("rhs");
                    let a = stack.pop().expect("lhs");
                    stack.push(match insn.opcode {
                        Add => a.wrapping_add(b),
                        Sub => a.wrapping_sub(b),
                        Mul => a.wrapping_mul(b),
                        And => a & b,
                        Or => a | b,
                        Xor => a ^ b,
                        _ => unreachable!(),
                    });
                }
                _ => {
                    if let Some(Const::I4(v)) = insn.const_value() {
                        stack.push(v);
                    } else if let Some(idx) = super::arg_index(insn) {
                        stack.push(args[idx as usize]);
                    } else {
                        panic!("unhandled opcode in MBA body: {:?}", insn.opcode);
                    }
                }
            }
        }
        stack.pop().expect("a result")
    }

    #[test]
    fn mba_preserves_semantics() {
        // Correctness proven by evaluation, independent of any deobfuscator:
        // across every op and many random streams, the substituted body must
        // compute the same value as the primitive for a spread of inputs.
        use OpCode::*;
        type BinOp = fn(i32, i32) -> i32;
        let ops: [(OpCode, BinOp); 5] = [
            (Add, |a, b| a.wrapping_add(b)),
            (Sub, |a, b| a.wrapping_sub(b)),
            (And, |a, b| a & b),
            (Or, |a, b| a | b),
            (Xor, |a, b| a ^ b),
        ];
        let inputs = [
            (0, 0),
            (1, 2),
            (-5, 7),
            (i32::MIN, i32::MAX),
            (123_456, -987_654),
            (-1, -1),
            (0x7FFF_FFFE, 3),
        ];
        for (op, reference) in ops {
            for seed in 0..64u64 {
                let mut module = module_with_binop(TypeSig::INT32, op);
                let mut progress = NoProgress;
                let mut cx = Context::new(&mut module, seed, &mut progress);
                Mba::new().run(&mut cx).unwrap();
                let body = op_body(&module);
                for (a, b) in inputs {
                    assert_eq!(
                        eval_body(&body, &[a, b]),
                        reference(a, b),
                        "op={op:?} seed={seed} a={a} b={b}"
                    );
                }
            }
        }
    }
}
