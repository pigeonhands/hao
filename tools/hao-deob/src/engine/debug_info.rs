//! Keeping a method's debug info across a rewrite of its body.
//!
//! A body rebuilt from its block graph carries no debug info: the sequence
//! points and local scopes of the old body are pinned to instruction indices
//! that mean nothing in the new one. [`DebugInfoSnapshot`] remembers the
//! bodies that had debug info before a run and, after it, pins each point to
//! the instruction of the new body that came from the one it sat on.
//!
//! The two bodies are lined up by their longest common subsequence of
//! instructions (branch targets aside, since every rewrite moves them). A
//! point whose instruction was removed moves to the next one that survived;
//! one with nothing after it is dropped. Local scopes are kept only when the
//! rewrite left the locals as they were, since their names go by slot.

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::{Instruction, LocalScope, MethodBody, MethodDebug, Operand, SequencePoint};
use hao::dotnet::signature::TypeSig;
use hao::Module;

/// The most instruction pairs lined up for one method: past it (a method of
/// thousands of instructions rewritten from end to end), only the unchanged
/// start and end of the body keep their points.
const ALIGNMENT_LIMIT: usize = 4_000_000;

/// The debug info of a module's methods, and the bodies it was pinned to.
pub struct DebugInfoSnapshot {
    methods: Vec<Remembered>,
}

struct Remembered {
    method: Entry<Method>,
    instructions: Vec<Instruction>,
    locals: Vec<TypeSig>,
    debug: MethodDebug,
}

impl DebugInfoSnapshot {
    /// Remembers every method body of `module` that has debug info.
    pub fn of(module: &Module) -> Self {
        let methods = module
            .all_methods()
            .into_iter()
            .filter_map(|method| {
                let remembered = {
                    let entry = method.get();
                    let body = entry.body.as_ref()?;
                    let debug = body.debug.clone()?;
                    (body.instructions.clone(), body.locals.clone(), debug)
                };
                let (instructions, locals, debug) = remembered;
                Some(Remembered {
                    method,
                    instructions,
                    locals,
                    debug,
                })
            })
            .collect();
        Self { methods }
    }

    /// Gives its debug info back to every remembered method whose body lost
    /// it, and returns how many did.
    pub fn restore(&self) -> usize {
        let mut restored = 0;
        for remembered in &self.methods {
            let mut method = remembered.method.get_mut();
            let Some(body) = method.body.as_mut() else {
                continue;
            };
            if body.debug.is_none() {
                body.debug = Some(carry_over(
                    &remembered.instructions,
                    &remembered.locals,
                    &remembered.debug,
                    body,
                ));
                restored += 1;
            }
        }
        restored
    }
}

/// The debug info `debug`, pinned to `original`, as it applies to `rewritten`.
fn carry_over(
    original: &[Instruction],
    original_locals: &[TypeSig],
    debug: &MethodDebug,
    rewritten: &MethodBody,
) -> MethodDebug {
    let survivors = align(original, &rewritten.instructions);
    // The first surviving instruction at or after each original index.
    let mut next_survivor = vec![None; original.len() + 1];
    for index in (0..original.len()).rev() {
        next_survivor[index] = survivors[index].or(next_survivor[index + 1]);
    }
    let moved = |index: usize| next_survivor.get(index).copied().flatten();

    let mut sequence_points: Vec<SequencePoint> = Vec::new();
    for point in &debug.sequence_points {
        let Some(instruction) = moved(point.instruction) else {
            continue;
        };
        // One point per instruction: the first to land on it.
        if sequence_points
            .last()
            .is_none_or(|last| last.instruction < instruction)
        {
            sequence_points.push(SequencePoint {
                instruction,
                span: point.span,
            });
        }
    }
    let scopes = if original_locals == rewritten.locals.as_slice() {
        debug
            .scopes
            .iter()
            .filter_map(|scope| {
                let start = moved(scope.start)?;
                let end = moved(scope.end).unwrap_or(rewritten.instructions.len());
                (start < end).then(|| LocalScope {
                    start,
                    end,
                    locals: scope.locals.clone(),
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    MethodDebug {
        document: debug.document.clone(),
        sequence_points,
        scopes,
    }
}

/// For each instruction of `original`, the index in `rewritten` of the
/// instruction it survives as, if it does.
fn align(original: &[Instruction], rewritten: &[Instruction]) -> Vec<Option<usize>> {
    let mut survivors = vec![None; original.len()];
    let prefix = original
        .iter()
        .zip(rewritten)
        .take_while(|(a, b)| same(a, b))
        .count();
    for (index, survivor) in survivors.iter_mut().enumerate().take(prefix) {
        *survivor = Some(index);
    }
    let (original_rest, rewritten_rest) = (&original[prefix..], &rewritten[prefix..]);
    let suffix = original_rest
        .iter()
        .rev()
        .zip(rewritten_rest.iter().rev())
        .take_while(|(a, b)| same(a, b))
        .count();
    for back in 1..=suffix {
        survivors[original.len() - back] = Some(rewritten.len() - back);
    }
    let a = &original_rest[..original_rest.len() - suffix];
    let b = &rewritten_rest[..rewritten_rest.len() - suffix];
    if a.is_empty() || b.is_empty() || a.len().saturating_mul(b.len()) > ALIGNMENT_LIMIT {
        return survivors;
    }
    // lengths[i][j]: the longest common subsequence of a[i..] and b[j..].
    let width = b.len() + 1;
    let mut lengths = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lengths[i * width + j] = if same(&a[i], &b[j]) {
                lengths[(i + 1) * width + j + 1] + 1
            } else {
                lengths[(i + 1) * width + j].max(lengths[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if same(&a[i], &b[j]) {
            survivors[prefix + i] = Some(prefix + j);
            i += 1;
            j += 1;
        } else if lengths[(i + 1) * width + j] >= lengths[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    survivors
}

/// Whether two instructions are the same one, as far as a rewrite that moves
/// code around can tell: branch targets don't count.
fn same(a: &Instruction, b: &Instruction) -> bool {
    a.opcode == b.opcode
        && match (&a.operand, &b.operand) {
            (Operand::Target(_), Operand::Target(_)) | (Operand::Switch(_), Operand::Switch(_)) => {
                true
            }
            (a, b) => a == b,
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Document, Emitter, LocalVariable, OpCode, SourceSpan};
    use hao::prelude::*;

    fn line(line: u32) -> SourceSpan {
        SourceSpan {
            start_line: line,
            start_column: 1,
            end_line: line,
            end_column: 9,
        }
    }

    /// `int M() { int x = 1 + 2; return x; }`, a point on each statement.
    fn module_with_debug_info() -> (Module, Entry<Method>) {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        let mut body = Emitter::build(|e| {
            let (start, end) = (e.label(), e.label());
            e.set_document(Document::new("H.cs"));
            e.mark(start);
            e.sequence_point(line(10));
            e.ldc_i4(1).ldc_i4(2).op(OpCode::Add).stloc(0);
            e.sequence_point(line(11));
            e.ldloc(0).ret();
            e.mark(end);
            e.local_scope(
                start,
                end,
                vec![LocalVariable {
                    index: 0,
                    name: "x".into(),
                }],
            );
        });
        body.locals = vec![TypeSig::INT32];
        let method = holder.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::INT32, vec![]))
                .with_body(body),
        );
        (module, method)
    }

    fn lines(method: &Entry<Method>) -> Vec<(usize, Option<u32>)> {
        let method = method.get();
        let debug = method.body.as_ref().unwrap().debug.as_ref().unwrap();
        debug
            .sequence_points
            .iter()
            .map(|point| (point.instruction, point.span.map(|span| span.start_line)))
            .collect()
    }

    #[test]
    fn points_follow_the_instructions_that_survive() {
        let (module, method) = module_with_debug_info();
        let snapshot = DebugInfoSnapshot::of(&module);
        // `1 + 2` folded: ldc 3; stloc 0; ldloc 0; ret.
        method.get_mut().body = Some(MethodBody {
            locals: vec![TypeSig::INT32],
            ..Emitter::build(|e| {
                e.ldc_i4(3).stloc(0).ldloc(0).ret();
            })
        });
        assert_eq!(snapshot.restore(), 1);
        // Line 10's first instruction is gone; its point moves to the store.
        assert_eq!(lines(&method), [(1, Some(10)), (2, Some(11))]);
        let method = method.get();
        let debug = method.body.as_ref().unwrap().debug.as_ref().unwrap();
        assert_eq!(debug.document.as_ref().unwrap().name, "H.cs");
        assert_eq!((debug.scopes[0].start, debug.scopes[0].end), (1, 4));
    }

    #[test]
    fn scopes_go_when_the_locals_are_renumbered() {
        let (module, method) = module_with_debug_info();
        let snapshot = DebugInfoSnapshot::of(&module);
        method.get_mut().body = Some(Emitter::build(|e| {
            e.ldc_i4(3).ret();
        }));
        assert_eq!(snapshot.restore(), 1);
        assert_eq!(lines(&method), [(1, Some(10))]);
        let method = method.get();
        let debug = method.body.as_ref().unwrap().debug.as_ref().unwrap();
        assert!(debug.scopes.is_empty());
    }

    #[test]
    fn a_body_that_kept_its_debug_info_is_left_alone() {
        let (module, method) = module_with_debug_info();
        let snapshot = DebugInfoSnapshot::of(&module);
        assert_eq!(snapshot.restore(), 0);
        assert_eq!(lines(&method), [(0, Some(10)), (4, Some(11))]);
    }
}
