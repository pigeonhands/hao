//! Call-result inlining: replace a call whose result is statically known with a
//! load of that constant.
//!
//! When every argument to a call is known ([`crate::engine::emul`]) and a [`CallResolver`]
//! recognizes the callee as a pure function, the call is replaced in place by
//! `pop`s that discard the (now dead) arguments followed by a load of the result.
//! This is the seam the constant/string decrypters plug into: a protector-specific
//! resolver reproduces the decryption, and this pass does the rewriting.

use std::cell::{Cell, RefCell};

use hao::dotnet::entries::{Entry, TypeDef};
use hao::dotnet::il::{FlowControl, Instruction, MemberToken, OpCode, Operand};

use crate::engine::address_taken::AddressTaken;
use crate::engine::blocks::Blocks;
use crate::engine::body_versions::BodyVersions;
use crate::engine::callees::is_evaluable;
use crate::engine::emul::Emulator;
use crate::engine::evaluation_cache::EvaluationCache;
use crate::engine::interp::{RunCache, VmError};
use crate::engine::purity;
use crate::engine::type_init;
use crate::engine::value::Value;

/// Resolves the constant a recognized pure call returns, given its (all known)
/// arguments in parameter order (`this` first for instance methods).
pub trait CallResolver {
    /// The value the call yields, or `None` if the callee isn't recognized.
    /// Asked only about a callee [`may_resolve`](Self::may_resolve) accepts.
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value>;

    /// Whether [`resolve`](Self::resolve) may recognize `callee` at all, whatever
    /// the arguments. A block with no such call is skipped, so a cheap `false`
    /// saves tracking its values. `true` by default.
    fn may_resolve(&self, _callee: &MemberToken) -> bool {
        true
    }
}

/// Inlines every resolvable call in `blocks`. Returns whether anything changed.
pub fn inline_calls(blocks: &mut Blocks, resolver: &dyn CallResolver) -> bool {
    inline_calls_counting(blocks, resolver) > 0
}

/// [`inline_calls`], returning how many calls were replaced.
pub(crate) fn inline_calls_counting(blocks: &mut Blocks, resolver: &dyn CallResolver) -> usize {
    let num_locals = blocks.locals.len();
    let address_taken = AddressTaken::of(blocks);
    let mut inlined = 0;
    for id in blocks.block_ids() {
        // Values are tracked from the block's start up to the last call that
        // could be replaced; a block without one needs no tracking.
        let Some(last_candidate) = blocks[id]
            .instructions
            .iter()
            .rposition(|insn| is_candidate(insn, resolver))
        else {
            continue;
        };
        let block = blocks.block_mut(id);
        let mut e = Emulator::new(0, num_locals);
        let mut out = Vec::with_capacity(block.instructions.len());
        let mut inlined_in_block = 0;
        let mut prefixed = false;
        for insn in &block.instructions[..=last_candidate] {
            // A prefix (`tail.`, `constrained.`) and its call stay together.
            let resolved = if prefixed {
                None
            } else {
                try_resolve(&e, insn, resolver)
            };
            prefixed = insn.opcode.flow_control() == FlowControl::Meta;
            if let Some((argc, result)) = resolved {
                if let Some(load) = result.load_instruction() {
                    // Discard the computed arguments, then push the constant.
                    for _ in 0..argc {
                        out.push(Instruction::simple(OpCode::Pop));
                        e.pop();
                    }
                    out.push(load);
                    e.push(result);
                    inlined_in_block += 1;
                    continue;
                }
            }
            address_taken.emulate(&mut e, insn);
            out.push(insn.clone());
        }
        if inlined_in_block > 0 {
            out.extend(block.instructions.drain(last_candidate + 1..));
            block.instructions = out;
            inlined += inlined_in_block;
        }
    }
    inlined
}

/// Whether `insn` is a call `resolver` may recognize.
pub(crate) fn is_candidate(insn: &Instruction, resolver: &dyn CallResolver) -> bool {
    matches!(insn.opcode, OpCode::Call | OpCode::Callvirt)
        && matches!(&insn.operand, Operand::Token(callee) if resolver.may_resolve(callee))
}

/// If `insn` is a call with all-known arguments that `resolver` recognizes,
/// returns the argument count and the resolved value.
fn try_resolve(
    e: &Emulator,
    insn: &Instruction,
    resolver: &dyn CallResolver,
) -> Option<(usize, Value)> {
    if !is_candidate(insn, resolver) {
        return None;
    }
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let argc = insn.arg_count()?;
    if e.stack.len() < argc {
        return None;
    }
    let args = &e.stack[e.stack.len() - argc..];
    if !args.iter().all(Value::is_known) {
        return None;
    }
    let result = resolver.resolve(token, args)?;
    Some((argc, result))
}

/// Inlines calls to static methods that are a function of their arguments
/// alone, whose body the [interpreter](crate::engine::interp) can fully
/// evaluate from the given arguments — including methods with branches and
/// (bounded) loops, as numeric constant decoders use.
///
/// The interpreter decides whether a call is one
/// ([`Purity::ArgumentsOnly`](hao_vm::Purity::ArgumentsOnly)): a run gives
/// nothing once it writes a static or an array it was handed, reads a static
/// that can change, or reaches a call with an effect (console output, …), an
/// environment reader (`Environment.ProcessorCount`, the clock, …), an
/// unmodeled BCL call or a P/Invoke. The run has no statics, so a value that
/// depends on one isn't known either.
///
/// Two things are checked around the run. The arguments must be plain data
/// (numbers, strings, `null` and arrays of them). And no type the run used
/// may have a `.cctor` that does more than assign the type's own statics:
/// the replaced call may have been what ran it.
#[derive(Default)]
pub struct PureMethodResolver;

impl CallResolver for PureMethodResolver {
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value> {
        evaluate_pure(callee, args, None).ok()
    }

    fn may_resolve(&self, callee: &MemberToken) -> bool {
        matches!(callee, MemberToken::Method(method)
            if method.get().is_static() && is_evaluable(method))
    }
}

/// The value a call of static `callee` with `args` returns when it is a
/// function of them alone, or why it can't be replaced by one.
fn evaluate_pure(
    callee: &MemberToken,
    args: &[Value],
    run_cache: Option<&mut RunCache>,
) -> Result<Value, VmError> {
    let MemberToken::Method(method) = callee else {
        return Err(VmError::NotInterpretable);
    };
    if !method.get().is_static() || !purity::are_plain_data(args) {
        return Err(VmError::NotInterpretable);
    }
    let owner = method.get().declaring_type.upgrade();
    let evaluated = {
        let method = method.get();
        let body = method.body.as_ref().ok_or(VmError::NotInterpretable)?;
        purity::evaluate(body, args, None, run_cache)?
    };
    // The run initialized no type, so what the initializers of the types it
    // used would have done is read off their bodies. Entering a method runs
    // one only for a type that isn't marked to wait for a field access.
    let read: Vec<Entry<TypeDef>> = evaluated.owners_of_statics_read().collect();
    let may_be_initialized_by_the_call = |ty: &Entry<TypeDef>| {
        read.contains(ty) || type_init::runs_initializer_when_called(&ty.get())
    };
    let drops_an_initializer = owner
        .iter()
        .chain(&evaluated.types_used)
        .any(|ty| may_be_initialized_by_the_call(ty) && !type_init::initializes_silently(ty));
    if drops_an_initializer {
        return Err(VmError::NotInterpretable);
    }
    Ok(evaluated.value)
}

/// A [`PureMethodResolver`] that remembers what it evaluated: a call repeated
/// with the same constant arguments is run once, for as long as the bodies the
/// run could enter stay the same.
#[derive(Default)]
pub(crate) struct CachedPureMethods {
    evaluations: RefCell<EvaluationCache>,
    run_cache: RefCell<RunCache>,
    /// The [stretch](BodyVersions::stretch) `run_cache` was filled in.
    run_cache_stretch: Cell<Option<(u64, u64)>>,
}

impl CachedPureMethods {
    /// The resolver for one method's blocks: `versions` is the count of body
    /// rewrites recorded with them, if one was.
    pub(crate) fn resolver<'a>(
        &'a self,
        versions: Option<&'a BodyVersions>,
    ) -> impl CallResolver + 'a {
        // What the runs looked up holds until the module changes in more
        // than its bodies; with no count of rewrites that can't be told, and
        // each run keeps its own lookups.
        let stretch = versions.map(BodyVersions::stretch);
        if stretch != self.run_cache_stretch.get() {
            self.run_cache.borrow_mut().clear();
            self.run_cache_stretch.set(stretch);
        }
        CachedResolver {
            evaluations: &self.evaluations,
            run_cache: versions.is_some().then_some(&self.run_cache),
            versions,
        }
    }
}

struct CachedResolver<'a> {
    evaluations: &'a RefCell<EvaluationCache>,
    run_cache: Option<&'a RefCell<RunCache>>,
    versions: Option<&'a BodyVersions>,
}

impl CallResolver for CachedResolver<'_> {
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value> {
        let evaluate = || {
            let mut run_cache = self.run_cache.map(RefCell::borrow_mut);
            evaluate_pure(callee, args, run_cache.as_deref_mut()).ok()
        };
        match callee {
            MemberToken::Method(method) => {
                self.evaluations
                    .borrow_mut()
                    .get_or_evaluate(method, args, self.versions, evaluate)
            }
            MemberToken::Field(_)
            | MemberToken::MemberRef(_)
            | MemberToken::MethodSpec(_)
            | MemberToken::TypeDef(_)
            | MemberToken::TypeRef(_)
            | MemberToken::TypeSpec(_) => evaluate(),
        }
    }

    fn may_resolve(&self, callee: &MemberToken) -> bool {
        PureMethodResolver.may_resolve(callee)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::OpCode;

    #[test]
    fn load_instruction_covers_scalars() {
        // ldc_i4(7) picks a short form; the exact opcode just has to be a load.
        assert!(Value::I32(7).load_instruction().is_some());
        assert_eq!(
            Value::Str("x".into()).load_instruction().unwrap().opcode,
            OpCode::Ldstr
        );
        assert!(Value::Unknown.load_instruction().is_none());
    }
}
