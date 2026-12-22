//! The per-method block fixpoint, and which methods a later round can skip.

use std::collections::HashSet;
use std::rc::Rc;

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::md::streams::tables_stream::MethodFlags;
use hao::Module;

use crate::deobfuscators::group::round_limit_event;
use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::blocks::{method_argument_types, Blocks, FIXPOINT_ROUND_LIMIT};
use crate::engine::body_versions::BodyVersions;
use crate::engine::callees::{called_static_method, is_evaluable, Callers};
use crate::engine::names::method_full_name;
use crate::pipeline::Progress;

/// A list of block hooks, run over a module's methods round after round.
///
/// It remembers the *settled* methods: those the last run over them left alone
/// and whose inputs ([`BlockInputs`]) haven't changed since. Running the hooks
/// over them again would change nothing, so a round skips them. That only
/// holds for one list of hooks, which is why the simplifier owns it.
pub(crate) struct MethodSimplifier {
    hooks: Vec<Box<dyn Deobfuscator>>,
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    settled: HashSet<Entry<Method>>,
    /// Every body rewrite of the rounds, for hooks that keep results computed
    /// from other methods' bodies.
    versions: Rc<BodyVersions>,
}

impl MethodSimplifier {
    /// A simplifier running `hooks`, in order.
    pub(crate) fn new(hooks: Vec<Box<dyn Deobfuscator>>) -> Self {
        Self {
            hooks,
            settled: HashSet::new(),
            versions: Rc::new(BodyVersions::new()),
        }
    }

    /// The hooks, in run order.
    pub(crate) fn hooks(&self) -> &[Box<dyn Deobfuscator>] {
        &self.hooks
    }

    /// The hooks, for running their module-scoped work. A hook whose block
    /// work depends on what that leaves in it declares
    /// [`BlockInputs::Module`], so no method stays settled across it.
    pub(crate) fn hooks_mut(&mut self) -> &mut [Box<dyn Deobfuscator>] {
        &mut self.hooks
    }

    /// Adds a hook after the others. What settled under the shorter list
    /// isn't settled under this one.
    pub(crate) fn push_hook(&mut self, hook: Box<dyn Deobfuscator>) {
        self.hooks.push(hook);
        self.module_changed();
    }

    /// Forgets the settled methods: something other than this simplifier changed
    /// the module.
    pub(crate) fn module_changed(&mut self) {
        self.settled.clear();
        self.versions.note_all_changed();
    }

    /// Runs the hooks to a fixpoint over every method that isn't settled;
    /// returns whether any changed. A method whose fixpoint stopped at its
    /// round limit is reported to `progress`, and doesn't settle.
    pub(crate) fn run(&mut self, module: &mut Module, progress: &mut dyn Progress) -> bool {
        run_hooks(
            &self.hooks,
            &mut self.settled,
            &self.versions,
            module,
            progress,
        )
    }
}

/// One round of `hooks` over the methods of `module` that aren't in `settled`,
/// which is brought up to date.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
pub(crate) fn run_hooks(
    hooks: &[Box<dyn Deobfuscator>],
    settled: &mut HashSet<Entry<Method>>,
    versions: &Rc<BodyVersions>,
    module: &mut Module,
    progress: &mut dyn Progress,
) -> bool {
    let inputs = hooks
        .iter()
        .map(|hook| hook.block_inputs())
        .max()
        .unwrap_or(BlockInputs::Blocks);
    if inputs == BlockInputs::Module {
        settled.clear();
    }
    let methods = module.all_methods();
    let mut changed_methods = HashSet::new();
    for method in &methods {
        if settled.contains(method) {
            continue;
        }
        let outcome = simplify_method(method, hooks, versions);
        if !outcome.limits_hit.is_empty() {
            let name = method_full_name(method);
            progress.event(&round_limit_event(
                format!(
                    "{name}: {} stopped at the round limit",
                    outcome.limits_hit.join(", ")
                ),
                name,
            ));
        }
        if outcome.changed {
            versions.note_changed(method);
            changed_methods.insert(method.clone());
        } else if outcome.limits_hit.is_empty() {
            settled.insert(method.clone());
        }
    }
    if inputs == BlockInputs::EvaluatedCallees && !changed_methods.is_empty() {
        unsettle_callers(settled, &methods, &changed_methods);
    }
    !changed_methods.is_empty()
}

/// Unsettles the methods that call a static method whose evaluation could
/// enter one of `changed_methods`.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
fn unsettle_callers(
    settled: &mut HashSet<Entry<Method>>,
    methods: &[Entry<Method>],
    changed_methods: &HashSet<Entry<Method>>,
) {
    if settled.is_empty() {
        return;
    }
    let callers = Callers::of(methods);
    let mut evaluation_changed = callers.reaching(changed_methods);
    // A call that isn't tied to the method it names may enter a virtual
    // method that changed.
    if changed_methods
        .iter()
        .any(|method| method.get().flags.contains(MethodFlags::Virtual))
    {
        evaluation_changed.extend(callers.reaching_a_dispatch());
    }
    settled.retain(|method| {
        !method.get().body.as_ref().is_some_and(|body| {
            body.instructions
                .iter()
                .filter_map(called_static_method)
                .any(|callee| {
                    // A body the evaluator refuses is refused whatever it calls.
                    changed_methods.contains(callee)
                        || evaluation_changed.contains(callee) && is_evaluable(callee)
                })
        })
    });
}

/// What simplifying one method did.
#[derive(Default)]
struct Outcome {
    changed: bool,
    /// The fixpoints that stopped at [`FIXPOINT_ROUND_LIMIT`].
    limits_hit: Vec<&'static str>,
}

/// Runs `passes`' block hooks over `method` to a fixpoint, rewriting its body
/// only if something changed.
fn simplify_method(
    method: &Entry<Method>,
    passes: &[Box<dyn Deobfuscator>],
    versions: &Rc<BodyVersions>,
) -> Outcome {
    let arg_types = method_argument_types(&method.get());
    method
        .edit_body(|body| {
            // A body the block graph can't represent is left as it is.
            let Ok(blocks) = Blocks::from_body(body) else {
                return Outcome::default();
            };
            let mut blocks = blocks
                .with_argument_types(arg_types)
                .with_body_versions(versions.clone());
            let mut changed = run_fixpoint(&mut blocks, passes);
            for pass in passes.iter().filter(|p| !p.in_fixpoint()) {
                changed |= pass.deobfuscate_block(&mut blocks);
            }
            if changed {
                *body = blocks.to_body();
            }
            Outcome {
                changed,
                limits_hit: blocks.round_limits_hit().to_vec(),
            }
        })
        .unwrap_or_default()
}

/// Repeats the [`in_fixpoint`](Deobfuscator::in_fixpoint) hooks of `passes`, in
/// order, until none changes the blocks. A hook that already left the blocks
/// alone as they are now isn't run over them again.
fn run_fixpoint(blocks: &mut Blocks, passes: &[Box<dyn Deobfuscator>]) -> bool {
    // How many changes the hooks have made, and the count at which each hook
    // last found nothing to do.
    let mut changes = 0usize;
    let mut settled_at: Vec<Option<usize>> = vec![None; passes.len()];
    let mut rounds = 0;
    loop {
        if rounds == FIXPOINT_ROUND_LIMIT {
            blocks.note_round_limit("block fixpoint");
            break;
        }
        rounds += 1;
        let changes_before_round = changes;
        for (pass, settled_at) in passes.iter().zip(&mut settled_at) {
            if !pass.in_fixpoint()
                || (*settled_at == Some(changes) && pass.block_inputs() != BlockInputs::Module)
            {
                continue;
            }
            if pass.deobfuscate_block(blocks) {
                changes += 1;
            } else {
                *settled_at = Some(changes);
            }
        }
        if changes == changes_before_round {
            break;
        }
    }
    changes > 0
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::pipeline::NoProgress;
    use crate::Pipeline;
    use hao::dotnet::il::{Const, Emitter, Instruction, MethodBody, OpCode, Operand};
    use hao::prelude::*;

    /// A block hook that records the first constant of each method it is run
    /// over, and turns a leading `ldc.i4 1` into a `2`.
    struct Recorder {
        visits: Rc<RefCell<Vec<i32>>>,
        inputs: BlockInputs,
    }

    impl Deobfuscator for Recorder {
        fn name(&self) -> &str {
            "recorder"
        }

        fn deobfuscate_block(&self, blocks: &mut Blocks) -> bool {
            let entry = blocks.entry();
            let first = &mut blocks.block_mut(entry).instructions[0];
            let Operand::Int32(value) = first.operand else {
                return false;
            };
            self.visits.borrow_mut().push(value);
            if value == 1 {
                *first = Instruction::new(OpCode::Ldc_I4, Operand::Int32(2));
            }
            value == 1
        }

        fn block_inputs(&self) -> BlockInputs {
            self.inputs
        }
    }

    fn int_signature() -> MethodSig {
        MethodSig::new_static(TypeSig::INT32, vec![])
    }

    fn starting_with(value: i32, rest: impl FnOnce(&mut Emitter)) -> MethodBody {
        Emitter::build(|e| {
            e.emit(Instruction::new(OpCode::Ldc_I4, Operand::Int32(value)));
            rest(e);
            e.ret();
        })
    }

    /// `Caller` (starts with 10, calls `Changing`), `Bystander` (20) and
    /// `Changing` (1, which the recorder rewrites), in that order.
    fn module() -> Module {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        let add = |name: &str| holder.add_method(Method::public_static(name, int_signature()));
        let (caller, bystander, changing) = (add("Caller"), add("Bystander"), add("Changing"));
        caller.get_mut().body = Some(starting_with(10, |e| {
            e.call(changing.clone()).op(OpCode::Add);
        }));
        bystander.get_mut().body = Some(starting_with(20, |_| {}));
        changing.get_mut().body = Some(starting_with(1, |_| {}));
        module
    }

    /// The methods each of two runs of the recorder visited.
    fn visits(inputs: BlockInputs) -> [Vec<i32>; 2] {
        let mut module = module();
        let visits = Rc::new(RefCell::new(Vec::new()));
        let mut simplifier = MethodSimplifier::new(vec![Box::new(Recorder {
            visits: visits.clone(),
            inputs,
        })]);
        std::array::from_fn(|run| {
            visits.borrow_mut().clear();
            let changed = simplifier.run(&mut module, &mut NoProgress);
            assert_eq!(changed, run == 0);
            let mut visited = visits.borrow().clone();
            visited.dedup();
            visited
        })
    }

    #[test]
    fn a_later_run_visits_only_what_may_change() {
        assert_eq!(visits(BlockInputs::Blocks), [vec![10, 20, 1, 2], vec![2]]);
        assert_eq!(
            visits(BlockInputs::EvaluatedCallees),
            [vec![10, 20, 1, 2], vec![10, 2]],
            "the caller of a changed static method is visited again"
        );
        assert_eq!(
            visits(BlockInputs::Module),
            [vec![10, 20, 1, 2], vec![10, 20, 2]]
        );
    }

    #[test]
    fn a_call_is_inlined_once_its_callee_becomes_evaluable() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        let field = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "F",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let caller = holder.add_method(Method::public_static("Caller", int_signature()));
        // `if (false) return F; return 7;`: the static read keeps the evaluator
        // out until cleanup drops the dead branch, after the caller's turn.
        let callee = holder.add_method(Method::public_static("Callee", int_signature()).with_body(
            Emitter::build(|e| {
                let dead = e.label();
                e.ldc_i4(0).branch(OpCode::Brtrue, dead);
                e.ldc_i4(7).ret();
                e.mark(dead);
                e.ldsfld(field).ret();
            }),
        ));
        caller.get_mut().body = Some(Emitter::build(|e| {
            e.call(callee).ret();
        }));

        let _module = Pipeline::new().run(module).unwrap();

        let caller = caller.get();
        let code = &caller.body.as_ref().unwrap().instructions;
        assert_eq!(code[0].const_value(), Some(Const::I4(7)), "{code:?}");
    }
}
