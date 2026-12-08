//! The constant-pool protection: integer constants behind an array lookup.
//!
//! Every 32-bit integer literal in the module is collected into a single static
//! `int[]` field, and each `ldc.i4 V` is replaced with `ldsfld pool; ldc.i4 idx;
//! ldelem.i4`. The literal no longer appears at its use site — it lives in one
//! array, built once in the pool type's `.cctor`.
//!
//! Unlike the [`arithmetic`](super::arithmetic) protection (which a peephole
//! folds), reversing this needs the deobfuscator to know the pool array's
//! contents — i.e. to run the initializer and read the element back out. hao-deob
//! does exactly that (its constant pass runs `.cctor`s into a static store, then
//! folds `ldsfld pool; ldc idx; ldelem` against it).

use std::collections::HashMap;

use hao::dotnet::il::{Const, Instruction, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

use crate::pipeline::{Context, Protection};
use crate::Result;

/// The type that holds the pooled-constants array.
const POOL_TYPE: &str = "HaoPool";

/// Integer constant pooling (see [module docs](self)).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ConstantPool {}

impl ConstantPool {
    /// A constant-pool protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for ConstantPool {
    fn name(&self) -> &str {
        "constant-pool"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        // The methods present before we add the pool type — so the pool's own
        // `.cctor` (built from literals) is never itself pooled.
        // Snapshot before injecting the pool type, so its `.cctor` isn't pooled.
        let methods: Vec<_> = cx.target_methods().collect();

        // Collect the distinct integer literals, assigning each a pool slot.
        let mut slot_of: HashMap<i32, usize> = HashMap::new();
        let mut values: Vec<i32> = Vec::new();
        for method in &methods {
            if let Some(body) = method.get().body.as_ref() {
                for insn in &body.instructions {
                    if let Some(Const::I4(v)) = insn.const_value() {
                        slot_of.entry(v).or_insert_with(|| {
                            values.push(v);
                            values.len() - 1
                        });
                    }
                }
            }
        }
        if values.is_empty() {
            return Ok(());
        }

        // Build the pool: `static int[] Values`, filled in the type's `.cctor`.
        let int = cx.module.corlib_type(SystemType::Int32)?;
        let holder = cx.module.add_static_class("", POOL_TYPE)?;
        let pool = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "Values",
            FieldSig {
                ty: TypeSig::sz_array(TypeSig::INT32),
            },
        ));
        let cctor_body = Emitter::build(|e| {
            e.ldc_i4(values.len() as i32);
            e.newarr(int.clone());
            for (i, &v) in values.iter().enumerate() {
                e.op(OpCode::Dup);
                e.ldc_i4(i as i32);
                e.ldc_i4(v);
                e.op(OpCode::Stelem_I4);
            }
            e.stsfld(pool.clone());
            e.ret();
        });
        holder.add_method(
            Method::new(
                MethodFlags::Static
                    | MethodFlags::HideBySig
                    | MethodFlags::SpecialName
                    | MethodFlags::RTSpecialName,
                ".cctor",
                MethodSig::new_static(TypeSig::VOID, vec![]),
            )
            .with_body(cctor_body),
        );

        // Replace each integer load with a pool read.
        let mut pooled = 0usize;
        for method in &methods {
            let mut md = method.get_mut();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            for i in (0..body.instructions.len()).rev() {
                if let Some(Const::I4(v)) = body.instructions[i].const_value() {
                    let slot = slot_of[&v];
                    body.instructions[i] =
                        Instruction::new(OpCode::Ldsfld, Operand::Token(pool.clone().into()));
                    body.insert(
                        i + 1,
                        [
                            Instruction::ldc_i4(slot as i32),
                            Instruction::simple(OpCode::Ldelem_I4),
                        ],
                    );
                    pooled += 1;
                }
            }
        }
        cx.report_count(pooled, "constants pooled");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ConstantPool;
    use crate::pipeline::{Context, NoProgress, Protection};
    use hao::dotnet::il::{Const, OpCode};
    use hao::prelude::*;

    fn module_with_constant() -> Module {
        let mut module = Module::new("Pool", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Pool", "Holder").unwrap();
        holder.add_method(
            Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldc_i4(9999);
                    e.ret();
                }),
            ),
        );
        module
    }

    #[test]
    fn pools_integer_literals() {
        let mut module = module_with_constant();
        let mut progress = NoProgress;
        let mut cx = Context::new(&mut module, 1, &mut progress);
        ConstantPool::new().run(&mut cx).unwrap();

        // The literal is gone from Get, replaced by a pool read.
        let get = module
            .all_methods()
            .into_iter()
            .find(|m| m.get().name == "Get")
            .unwrap();
        let body = get.get().body.clone().unwrap();
        assert!(
            !body
                .instructions
                .iter()
                .any(|i| i.const_value() == Some(Const::I4(9999))),
            "the literal should be pooled away"
        );
        assert!(
            body.instructions
                .iter()
                .any(|i| i.opcode == OpCode::Ldelem_I4),
            "the use site reads from the pool"
        );
        // The pool type was injected.
        assert!(module.all_types().iter().any(|t| t.get().name == "HaoPool"));
    }
}
