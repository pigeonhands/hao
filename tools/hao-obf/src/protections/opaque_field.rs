//! Field-dependent opaque predicates.
//!
//! Like [`opaque`](super::opaque), but the guard reads a value from a static
//! field instead of computing one inline, so each guard is a cheap `ldsfld` and
//! the runtime value is read only once:
//!
//! ```text
//!   ldsfld HaoGuard::K   ; K = Environment.ProcessorCount | 1, set in the .cctor
//!   brtrue  L            ; always taken (K is odd, hence non-zero)
//!   ldc.i4 <junk>        ; dead
//!   pop
//! L: <original code>
//! ```
//!
//! `K` is seeded in the guard type's `.cctor` from a BCL call
//! (`Environment.ProcessorCount`) OR-ed with 1, so it is non-zero for any
//! processor count yet cannot be folded back to a literal: a constant
//! propagation that runs the `.cctor` hits an un-evaluable call and gives up.
//! Methods with exception handlers are skipped (branching into a try region is
//! invalid IL).

use hao::dotnet::il::{Instruction, Label, OpCode, Operand};
use hao::prelude::well_known::EnvironmentMethod;
use hao::prelude::*;

use crate::pipeline::{Context, Protection};
use crate::Result;

/// The type that holds the guard field.
const GUARD_TYPE: &str = "HaoGuard";
/// Length of the injected prologue; the original code begins at this index.
const PROLOGUE: usize = 4;

/// Field-dependent opaque-predicate injection (see [module docs](self)).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct OpaqueFieldPredicates {}

impl OpaqueFieldPredicates {
    /// A field-opaque-predicates protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for OpaqueFieldPredicates {
    fn name(&self) -> &str {
        "opaque-field-predicates"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        // The methods present before we inject the guard type, so its own `.cctor`
        // is never itself guarded.
        // Snapshot before injecting the guard type, so its `.cctor` isn't guarded.
        let methods: Vec<_> = cx.target_methods().collect();

        // Import the runtime int source: Environment.ProcessorCount, a BCL call
        // whose value a static analyzer cannot evaluate.
        let processor_count = cx
            .module
            .import_well_known_method(EnvironmentMethod::GetProcessorCount)?;

        // `static int K`, seeded once in the guard type's `.cctor` to
        // `ProcessorCount | 1` — odd, hence non-zero for any count, and not
        // foldable to a literal (the value comes from the call).
        let holder = cx.module.add_static_class("", GUARD_TYPE)?;
        let guard = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "K",
            FieldSig { ty: TypeSig::INT32 },
        ));
        // `.cctor`: `K = Environment.ProcessorCount | 1;`
        let k_field = guard.clone();
        let cctor_body = Emitter::build(move |e| {
            e.emit(Instruction::call(processor_count.clone()));
            e.ldc_i4(1);
            e.op(OpCode::Or);
            e.emit(Instruction::stsfld(k_field.clone()));
            e.ret();
        });
        holder.add_method(Method::new_cctor().with_body(cctor_body));

        let mut inserted = 0usize;
        for method in &methods {
            let mut md = method.get_mut();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            if !body.exception_handlers.is_empty() || body.instructions.is_empty() {
                continue;
            }
            let junk = rng.next_u32() as i32;
            body.prefix([
                Instruction::ldsfld(guard.clone()),
                Instruction::new(OpCode::Brtrue, Operand::Target(Label(PROLOGUE))),
                Instruction::ldc_i4(junk),
                Instruction::simple(OpCode::Pop),
            ]);
            inserted += 1;
        }
        cx.report_count(inserted, "field opaque predicates inserted");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::OpaqueFieldPredicates;
    use crate::pipeline::{Context, NoProgress, Protection};
    use hao::dotnet::il::OpCode;
    use hao::prelude::*;

    fn module_with_method() -> Module {
        let mut module = Module::new("Og", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Og", "Holder").unwrap();
        holder.add_method(
            Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldc_i4(7);
                    e.ret();
                }),
            ),
        );
        module
    }

    #[test]
    fn injects_a_field_guard() {
        let mut module = module_with_method();
        let mut progress = NoProgress;
        let mut cx = Context::new(&mut module, 1, &mut progress);
        OpaqueFieldPredicates::new().run(&mut cx).unwrap();

        assert!(module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoGuard"));
        let get = module
            .all_methods()
            .into_iter()
            .find(|m| m.get().name == "Get")
            .unwrap();
        let body = get.get().body.clone().unwrap();
        assert_eq!(body.instructions[0].opcode, OpCode::Ldsfld);
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Brtrue));
    }
}
