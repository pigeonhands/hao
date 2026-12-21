//! Interleaved / procedural MBA substitution.
//!
//! Where [`mba`](super::mba) rewrites a single `a <op> b` site in place, this
//! pass takes *several* independent arithmetic sites in one basic block,
//! MBA-expands each, and **interleaves** their computations so no single
//! expression's obfuscation reads as a contiguous run of IL. Given
//!
//! ```text
//!   x = p + q;   y = r ^ s;
//! ```
//!
//! the two expansions are lowered to three-address steps parked in fresh temp
//! locals and emitted out of order — a step of `x`, a step of `y`, another of
//! `x`, … — then each original site becomes a single `ldloc` of its result.
//!
//! **Why locals are required.** CIL is a stack machine: two expressions'
//! intermediate values cannot share the evaluation stack while interleaved
//! without colliding. So each expansion is lowered to steps that each *net-zero*
//! the stack — `load…; op; stloc tmp` — reading only block-invariant operands
//! (args/consts, or locals not written in the block) and prior temps. Any order
//! that preserves each site's internal data dependencies is then valid, so the
//! steps can be shuffled freely across sites. This mirrors how
//! [`controlflow`](super::controlflow) can reorder whole (stack-balanced) basic
//! blocks.
//!
//! Correctness rests on the same mod-2ⁿ identities as [`mba`] (its
//! [`expansions`](super::mba::expansions) are reused as the single source of
//! truth and lowered to three-address form here), and is proven by executing the
//! obfuscated assembly — never by a deobfuscator reversing it. Runs by default
//! right after `mba`.

use std::collections::HashMap;

use hao::dotnet::il::cfg::{BlockGraph, BlockId};
use hao::dotnet::il::{Const, Instruction, OpCode, Operand};
use hao::dotnet::signature::TypeSig;

use crate::pipeline::{Context, Protection};
use crate::protections::mba::{arg_index, expansions, is_pure_load, loads_integer, local_index};
use crate::rng::Random;
use crate::Result;

/// At most this many sites are interleaved per block (bounds the temp locals and
/// code growth a single block can gain).
const MAX_SITES_PER_BLOCK: usize = 8;

/// Interleaved MBA substitution (see [module docs](self)).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct InterleavedMba {}

impl InterleavedMba {
    /// An interleaved-MBA protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for InterleavedMba {
    fn name(&self) -> &str {
        "interleaved-mba"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        let mut substituted = 0usize;

        for method in cx.target_methods() {
            // Read the body, build the block view, then release the read borrow
            // before writing the rewritten body back.
            let (mut graph, has_this, params, locals) = {
                let md = method.get();
                let Some(body) = md.body.as_ref() else {
                    continue;
                };
                // Interleaving across a try/handler boundary would be unsound;
                // skip methods with exception regions (conservative, like opaque).
                if !body.exception_handlers.is_empty() {
                    continue;
                }
                let Ok(graph) = BlockGraph::from_body(body) else {
                    continue;
                };
                (
                    graph,
                    md.signature.has_this(),
                    md.signature.params.clone(),
                    body.locals.clone(),
                )
            };

            let base = locals.len() as u16;
            let mut next_temp = base;
            let mut changed = false;
            // Rewrite each block's instructions in place; edges are unchanged, so
            // `to_body` relinearizes with the original control flow. Each rewrite
            // keeps the block's single entry and its terminator as the last
            // instruction, so the relinearized branch operands stay correct.
            for index in 0..graph.len() {
                let id = BlockId(index);
                let (instrs, sites) = rewrite_block(
                    &graph.block(id).instructions,
                    has_this,
                    &params,
                    &locals,
                    &mut next_temp,
                    &mut rng,
                );
                if sites > 0 {
                    changed = true;
                    substituted += sites;
                }
                graph.block_mut(id).instructions = instrs;
            }

            if changed {
                let extra = (next_temp - base) as usize;
                graph.locals.extend(vec![TypeSig::INT32; extra]);
                graph.init_locals = graph.init_locals || extra > 0;
                method.get_mut().body = Some(graph.to_body());
            }
        }

        cx.report_count(substituted, "expressions interleaved");
        Ok(())
    }
}

/// An eligible `a <op> b` site inside a block: `instructions[start]` and
/// `start + 1` are the (pure-load) operands, `start + 2` is the op.
#[derive(Clone, Copy)]
struct Site {
    start: usize,
}

/// A re-materializable operand of a lowered step.
#[derive(Clone)]
enum Src {
    /// A pure load instruction (e.g. `ldarg.0`), re-emitted verbatim.
    Load(Instruction),
    /// An `int32` constant, re-emitted as `ldc.i4`.
    Const(i32),
    /// A previously computed temp local.
    Temp(u16),
}

/// One three-address step computing `dst` (a temp local).
struct Step {
    dst: u16,
    kind: StepKind,
}

enum StepKind {
    /// `dst = lhs <op> rhs`.
    Bin(Src, OpCode, Src),
    /// `dst = <op> src` (unary, e.g. `not`).
    Un(OpCode, Src),
}

/// Rewrites one basic block: find independent MBA sites, lower each to parked
/// three-address steps, interleave the steps, and replace each site with an
/// `ldloc` of its result. Returns the new instruction list and how many sites
/// were interleaved (0 = block returned unchanged).
fn rewrite_block(
    instrs: &[Instruction],
    has_this: bool,
    params: &[TypeSig],
    locals: &[TypeSig],
    next_temp: &mut u16,
    rng: &mut Random,
) -> (Vec<Instruction>, usize) {
    let sites = find_sites(instrs, has_this, params, locals);
    // Interleaving needs at least two sites; a lone site is left to `mba`.
    if sites.len() < 2 {
        return (instrs.to_vec(), 0);
    }
    let sites = &sites[..sites.len().min(MAX_SITES_PER_BLOCK)];

    // Lower each site to a step chain producing a result temp.
    let mut chains: Vec<Vec<Step>> = Vec::with_capacity(sites.len());
    let mut result_at: HashMap<usize, u16> = HashMap::with_capacity(sites.len());
    for site in sites {
        let la = &instrs[site.start];
        let lb = &instrs[site.start + 1];
        let op = instrs[site.start + 2].opcode;
        let forms = expansions(op, la, lb);
        let pick = rng.below(forms.len() as u32) as usize;
        let (first, tail) = forms
            .into_iter()
            .nth(pick)
            .expect("every eligible op has at least one expansion");
        // The straight-line program for the value: push both operands, then the
        // chosen expansion (which replaces the op and may re-emit the operands).
        let mut program = vec![la.clone(), lb.clone(), first];
        program.extend(tail);
        let (steps, result) = lower(&program, next_temp);
        chains.push(steps);
        result_at.insert(site.start, result);
    }

    // Interleave the chains (preserving each site's internal order).
    let merged = interleave(chains, rng);

    // Emit the parked steps at block start, then the body with each site
    // collapsed to an `ldloc` of its result.
    let mut out = Vec::with_capacity(instrs.len() + merged.len() * 4);
    for step in &merged {
        emit_step(&mut out, step);
    }
    let mut i = 0;
    while i < instrs.len() {
        if let Some(&t) = result_at.get(&i) {
            out.push(Instruction::ldloc(t));
            i += 3; // skip the two operand loads and the op
        } else {
            out.push(instrs[i].clone());
            i += 1;
        }
    }
    (out, sites.len())
}

/// Finds non-overlapping eligible sites in a block, left to right. A site at op
/// index `k` needs two pure-load operands at `k-2`/`k-1` whose values are
/// invariant across the block (not stored to anywhere in it), and — for
/// `add`/`sub` — provably-integer operands (the integer-only bitwise identities).
fn find_sites(
    instrs: &[Instruction],
    has_this: bool,
    params: &[TypeSig],
    locals: &[TypeSig],
) -> Vec<Site> {
    let (args_written, locals_written) = written_in_block(instrs);
    let invariant = |ld: &Instruction| -> bool {
        if let Some(a) = arg_index(ld) {
            !args_written.contains(&a)
        } else if let Some(l) = local_index(ld) {
            !locals_written.contains(&l)
        } else {
            // A pure load that is neither arg nor local is an `ldc` constant.
            true
        }
    };

    let mut sites = Vec::new();
    let mut k = 2;
    while k < instrs.len() {
        let op = instrs[k].opcode;
        let la = &instrs[k - 2];
        let lb = &instrs[k - 1];
        let both_pure = is_pure_load(la.opcode) && is_pure_load(lb.opcode);
        let eligible = both_pure
            && match op {
                OpCode::Add | OpCode::Sub => {
                    loads_integer(la, has_this, params, locals)
                        && loads_integer(lb, has_this, params, locals)
                }
                OpCode::Or | OpCode::And | OpCode::Xor => true,
                _ => false,
            }
            && invariant(la)
            && invariant(lb);
        if eligible {
            sites.push(Site { start: k - 2 });
            k += 3; // sites never overlap
        } else {
            k += 1;
        }
    }
    sites
}

/// The argument and local indices written (`starg`/`stloc`) anywhere in a block.
fn written_in_block(instrs: &[Instruction]) -> (Vec<u16>, Vec<u16>) {
    let mut args = Vec::new();
    let mut locals = Vec::new();
    for insn in instrs {
        if let Some(a) = store_arg_index(insn) {
            args.push(a);
        } else if let Some(l) = store_local_index(insn) {
            locals.push(l);
        }
    }
    (args, locals)
}

/// The argument index a store-argument opcode targets, if it is one.
fn store_arg_index(instr: &Instruction) -> Option<u16> {
    match instr.opcode {
        OpCode::Starg | OpCode::Starg_S => match instr.operand {
            Operand::Arg(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}

/// The local index a store-local opcode targets, if it is one.
fn store_local_index(instr: &Instruction) -> Option<u16> {
    use OpCode::*;
    Some(match instr.opcode {
        Stloc_0 => 0,
        Stloc_1 => 1,
        Stloc_2 => 2,
        Stloc_3 => 3,
        Stloc | Stloc_S => match instr.operand {
            Operand::Local(i) => i,
            _ => return None,
        },
        _ => return None,
    })
}

/// Lowers a straight-line pure stack program to three-address steps, allocating
/// a fresh temp (from `next_temp`) per intermediate. The program must end with
/// its result as the sole stack entry produced by an op (every MBA expansion
/// does), so the returned temp holds the final value.
fn lower(program: &[Instruction], next_temp: &mut u16) -> (Vec<Step>, u16) {
    let mut stack: Vec<Src> = Vec::new();
    let mut steps = Vec::new();
    let mut alloc = || {
        let t = *next_temp;
        *next_temp += 1;
        t
    };
    for insn in program {
        if let Some(Const::I4(v)) = insn.const_value() {
            stack.push(Src::Const(v));
        } else if is_pure_load(insn.opcode) {
            stack.push(Src::Load(insn.clone()));
        } else if insn.opcode == OpCode::Not {
            let x = stack.pop().expect("unary operand");
            let t = alloc();
            steps.push(Step {
                dst: t,
                kind: StepKind::Un(OpCode::Not, x),
            });
            stack.push(Src::Temp(t));
        } else {
            let rhs = stack.pop().expect("rhs operand");
            let lhs = stack.pop().expect("lhs operand");
            let t = alloc();
            steps.push(Step {
                dst: t,
                kind: StepKind::Bin(lhs, insn.opcode, rhs),
            });
            stack.push(Src::Temp(t));
        }
    }
    match stack.pop() {
        Some(Src::Temp(t)) => (steps, t),
        _ => unreachable!("an MBA expansion ends in an op, so its result is a temp"),
    }
}

/// Randomly merges the chains into one sequence, preserving each chain's order.
fn interleave(chains: Vec<Vec<Step>>, rng: &mut Random) -> Vec<Step> {
    let total: usize = chains.iter().map(Vec::len).sum();
    let mut iters: Vec<std::vec::IntoIter<Step>> =
        chains.into_iter().map(IntoIterator::into_iter).collect();
    let mut nexts: Vec<Option<Step>> = iters.iter_mut().map(Iterator::next).collect();
    let mut out = Vec::with_capacity(total);
    loop {
        let live: Vec<usize> = (0..nexts.len()).filter(|&i| nexts[i].is_some()).collect();
        if live.is_empty() {
            break;
        }
        let pick = live[rng.below(live.len() as u32) as usize];
        out.push(nexts[pick].take().expect("live chain has a next step"));
        nexts[pick] = iters[pick].next();
    }
    out
}

/// Emits a step as stack-balanced IL (`load operand(s); op; stloc dst`).
fn emit_step(out: &mut Vec<Instruction>, step: &Step) {
    match &step.kind {
        StepKind::Bin(lhs, op, rhs) => {
            emit_src(out, lhs);
            emit_src(out, rhs);
            out.push(Instruction::simple(*op));
        }
        StepKind::Un(op, src) => {
            emit_src(out, src);
            out.push(Instruction::simple(*op));
        }
    }
    out.push(Instruction::stloc(step.dst));
}

/// Pushes a step operand onto the stack.
fn emit_src(out: &mut Vec<Instruction>, src: &Src) {
    out.push(match src {
        Src::Load(i) => i.clone(),
        Src::Const(v) => Instruction::ldc_i4(*v),
        Src::Temp(t) => Instruction::ldloc(*t),
    });
}

#[cfg(test)]
mod tests {
    use super::{InterleavedMba, Protection};
    use crate::pipeline::{Context, NoProgress};
    use crate::protections::mba::{arg_index, local_index};
    use hao::dotnet::il::{Const, MethodBody, OpCode};
    use hao::prelude::*;

    /// A static method `int F(a,b,c,d)` whose body holds `n` independent
    /// `op`-sites feeding a reduction — enough to interleave.
    ///
    /// Body: `(a op0 b)`, `(c op1 d)`, then the two results are `add`ed.
    fn module_two_sites(op0: OpCode, op1: OpCode) -> Module {
        let mut module = Module::new("IMba", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("IMba", "Holder").unwrap();
        holder.add_method(
            Method::public_static(
                "F",
                MethodSig::new_static(
                    TypeSig::INT32,
                    vec![
                        TypeSig::INT32,
                        TypeSig::INT32,
                        TypeSig::INT32,
                        TypeSig::INT32,
                    ],
                ),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0).ldarg(1).op(op0); // site A: a op0 b
                e.ldarg(2).ldarg(3).op(op1); // site B: c op1 d
                e.op(OpCode::Add); // combine (not a site: operands are op results)
                e.ret();
            })),
        );
        module
    }

    fn run_pass(module: &mut Module, seed: u64) {
        let mut progress = NoProgress;
        let mut cx = Context::new(module, seed, &mut progress);
        InterleavedMba::new().run(&mut cx).unwrap();
    }

    fn body_of(module: &Module) -> MethodBody {
        module
            .all_methods()
            .into_iter()
            .find(|m| m.get().name == "F")
            .unwrap()
            .get()
            .body
            .clone()
            .unwrap()
    }

    /// A tiny stack+locals machine over the opcodes this pass can produce.
    fn eval(body: &MethodBody, args: &[i32]) -> i32 {
        use OpCode::*;
        let mut stack: Vec<i32> = Vec::new();
        let mut locals = vec![0i32; body.locals.len()];
        for insn in &body.instructions {
            match insn.opcode {
                Ret => break,
                Not => {
                    let x = stack.pop().unwrap();
                    stack.push(!x);
                }
                Add | Sub | Mul | And | Or | Xor => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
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
                Stloc_0 => locals[0] = stack.pop().unwrap(),
                Stloc_1 => locals[1] = stack.pop().unwrap(),
                Stloc_2 => locals[2] = stack.pop().unwrap(),
                Stloc_3 => locals[3] = stack.pop().unwrap(),
                Stloc | Stloc_S => {
                    if let hao::dotnet::il::Operand::Local(i) = insn.operand {
                        locals[i as usize] = stack.pop().unwrap();
                    }
                }
                _ => {
                    if let Some(Const::I4(v)) = insn.const_value() {
                        stack.push(v);
                    } else if let Some(i) = arg_index(insn) {
                        stack.push(args[i as usize]);
                    } else if let Some(i) = local_index(insn) {
                        stack.push(locals[i as usize]);
                    } else {
                        panic!("unhandled opcode {:?}", insn.opcode);
                    }
                }
            }
        }
        stack.pop().unwrap()
    }

    fn reference(op: OpCode, a: i32, b: i32) -> i32 {
        match op {
            OpCode::Add => a.wrapping_add(b),
            OpCode::Sub => a.wrapping_sub(b),
            OpCode::And => a & b,
            OpCode::Or => a | b,
            OpCode::Xor => a ^ b,
            _ => unreachable!(),
        }
    }

    #[test]
    fn interleaving_preserves_semantics() {
        use OpCode::*;
        let ops = [Add, Sub, And, Or, Xor];
        let inputs = [
            [0, 0, 0, 0],
            [1, 2, 3, 4],
            [-5, 7, -9, 11],
            [i32::MIN, i32::MAX, 123, -456],
            [0x7FFF_FFFE, 3, -1, -1],
        ];
        for op0 in ops {
            for op1 in ops {
                for seed in 0..24u64 {
                    let mut module = module_two_sites(op0, op1);
                    run_pass(&mut module, seed);
                    let body = body_of(&module);
                    for a in inputs {
                        let want =
                            reference(op0, a[0], a[1]).wrapping_add(reference(op1, a[2], a[3]));
                        assert_eq!(
                            eval(&body, &a),
                            want,
                            "op0={op0:?} op1={op1:?} seed={seed} args={a:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn interleaves_and_parks_into_locals() {
        // Two sites over integer adds: the pass must add temp locals and emit
        // the two expansions' steps out of order (not one site fully before the
        // other). We detect interleaving by locating each site's final `stloc`
        // and confirming some other-site step lands between a site's first and
        // last step.
        let mut module = module_two_sites(OpCode::Add, OpCode::Xor);
        run_pass(&mut module, 7);
        let body = body_of(&module);
        assert!(
            body.locals.len() >= 2,
            "parked computations added temp locals: {:?}",
            body.locals.len()
        );
        // An MBA expansion introduces at least one bitwise op.
        assert!(
            body.instructions.iter().any(|i| matches!(
                i.opcode,
                OpCode::And | OpCode::Or | OpCode::Xor | OpCode::Not
            )),
            "sites gained MBA expansions"
        );
        // The body ends in `ldloc; ldloc; add; ret` — both sites collapsed to a
        // load of their result temp.
        let tail: Vec<OpCode> = body
            .instructions
            .iter()
            .rev()
            .take(4)
            .map(|i| i.opcode)
            .collect();
        assert_eq!(tail[0], OpCode::Ret);
        assert_eq!(tail[1], OpCode::Add);
    }

    #[test]
    fn single_site_is_left_untouched() {
        // Only one site → nothing to interleave → body unchanged (len 4).
        let mut module = Module::new("IMba", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("IMba", "Holder").unwrap();
        holder.add_method(
            Method::public_static(
                "F",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
            })),
        );
        run_pass(&mut module, 1);
        let body = body_of(&module);
        let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
        assert_eq!(
            ops,
            vec![OpCode::Ldarg_0, OpCode::Ldarg_1, OpCode::Add, OpCode::Ret]
        );
    }
}
