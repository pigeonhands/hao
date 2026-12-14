//! ConfuserEx constant/string decryption.
//!
//! ConfuserEx replaces every literal with a call to a decrypter — `ldc.i4 <id>;
//! call Decrypt(<id>)` — backed by a static buffer that a module initializer
//! fills (from FieldRVA, via `RuntimeHelpers.InitializeArray`, transformed by a
//! keystream). We undo it by *executing* that runtime with the
//! [interpreter](crate::engine::interp): run the initializers to populate the
//! static buffer, then replace each resolvable decrypter call with the literal
//! it computes.
//!
//! Decryption runs the decrypter — a read-only function of its arguments and the
//! shared statics — so inlining it preserves behavior. Methods that *write*
//! statics are run only as initializers (for their effect on the buffer), never
//! inlined, so no store is ever dropped.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use hao::dotnet::entries::{Entry, Field, Method, ResourceData};
use hao::dotnet::il::{Const, Instruction, MemberToken, MethodBody, OpCode, Operand};

use crate::engine::interp::{self, ResourceProvider, StaticStore, VmOptions};
use crate::engine::{blocks::Blocks, inline};
use crate::prelude::*;

/// Decrypts ConfuserEx constants in `module`: populate the static buffer by
/// running the initializers, then inline every resolvable decrypter call.
/// Returns whether anything was inlined.
/// Folds decrypter/constant calls back to literals across the module, returning
/// how many calls were inlined.
// `Entry<Field>` keys below carry interior mutability but hash/compare purely by
// pointer identity (see hao's `Entry` impls), so `mutable_key_type` is a false
// positive here — the key's observable hash never changes.
#[allow(clippy::mutable_key_type)]
pub fn decrypt(module: &Module) -> usize {
    let resources = ModuleResources { module };
    let mut statics = StaticStore::new();
    run_initializers(module, &mut statics, &resources);

    // The method set is walked by several passes below; compute it once.
    let methods = module.all_methods();

    // Fold constant-pool reads (`ldsfld pool; ldc idx; ldelem`) and reads of
    // cctor-only (effectively readonly) static scalars against the now populated
    // static store, before the call inlining — this turns field-keyed opaque
    // guards back into constant ones for the later control-flow simplification.
    let pooled = fold_static_array_reads(&methods, &mut statics, &resources);
    let written = runtime_written_statics(&methods);
    let scalars = fold_readonly_static_scalars(&methods, &mut statics, &resources, &written);

    let resolver = DecrypterResolver {
        statics: RefCell::new(statics),
        folded: Cell::new(0),
        resources,
    };
    for method in &methods {
        method.edit_body(|body| {
            let mut blocks = Blocks::from_body(body);
            if inline::inline_calls(&mut blocks, &resolver) {
                *body = blocks.to_body();
            }
        });
    }
    resolver.folded.get() + pooled + scalars
}

/// Static fields written outside any `.cctor` — i.e. mutated at runtime, so NOT
/// safe to fold their `ldsfld` to a single cctor-time value. An identity
/// [`HashSet`] (`Entry` hashes/compares by pointer) so dedup and later lookups
/// are O(1).
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn runtime_written_statics(methods: &[Entry<Method>]) -> HashSet<Entry<Field>> {
    let mut written: HashSet<Entry<Field>> = HashSet::new();
    for method in methods {
        let md = method.get();
        if md.is_cctor() {
            continue;
        }
        if let Some(body) = md.body.as_ref() {
            for insn in &body.instructions {
                if insn.opcode == OpCode::Stsfld {
                    if let Operand::Token(MemberToken::Field(f)) = &insn.operand {
                        written.insert(f.clone());
                    }
                }
            }
        }
    }
    written
}

/// Folds `ldsfld F` to the literal `F` holds, for a static *scalar* field that is
/// only written by a `.cctor` (so its value is invariant) and whose `.cctor`-time
/// value is a known `i32` in `statics`. This reverses field-keyed opaque
/// predicates: the guard's `ldsfld` becomes a constant, which the control-flow
/// pass then resolves. Per-block, so branch targets stay valid.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn fold_readonly_static_scalars(
    methods: &[Entry<Method>],
    statics: &mut StaticStore,
    resources: &dyn ResourceProvider,
    written: &HashSet<Entry<Field>>,
) -> usize {
    let mut folded = 0usize;
    for method in methods {
        method.edit_body(|body| {
            let mut blocks = Blocks::from_body(body);
            let mut changed = false;
            for block in &mut blocks.blocks {
                for insn in &mut block.instructions {
                    if insn.opcode != OpCode::Ldsfld {
                        continue;
                    }
                    let field = match &insn.operand {
                        Operand::Token(MemberToken::Field(f)) => f.clone(),
                        _ => continue,
                    };
                    if written.contains(&field) {
                        continue; // mutated at runtime — not a constant
                    }
                    let synthetic = MethodBody {
                        instructions: vec![insn.clone(), Instruction::ret()],
                        ..Default::default()
                    };
                    let opts = VmOptions {
                        resources: Some(resources),
                        ..VmOptions::default()
                    };
                    if let Some(Value::I32(v)) =
                        interp::eval_with_statics_options(&synthetic, &[], statics, opts)
                    {
                        *insn = Instruction::ldc_i4(v);
                        changed = true;
                        folded += 1;
                    }
                }
            }
            if changed {
                *body = blocks.to_body();
            }
        });
    }
    folded
}

/// Folds integer constant-pool reads — `ldsfld <static array>; ldc idx;
/// ldelem.*` — back to the literal they load, using the `.cctor`-populated
/// `statics`. The three instructions are evaluated as a tiny read-only body
/// (the interpreter already models `ldsfld` against the store and `ldelem`), and
/// only folded when the result is a known `i32`. Per-block, so branch targets
/// stay valid. Returns how many reads were folded.
fn fold_static_array_reads(
    methods: &[Entry<Method>],
    statics: &mut StaticStore,
    resources: &dyn ResourceProvider,
) -> usize {
    let mut folded = 0usize;
    for method in methods {
        method.edit_body(|body| {
            let mut blocks = Blocks::from_body(body);
            let mut changed = false;
            for block in &mut blocks.blocks {
                let code = &mut block.instructions;
                let mut i = 0;
                while i + 2 < code.len() {
                    if code[i].opcode == OpCode::Ldsfld
                        && matches!(code[i + 1].const_value(), Some(Const::I4(_)))
                        && is_int_ldelem(code[i + 2].opcode)
                    {
                        let synthetic = MethodBody {
                            instructions: vec![
                                code[i].clone(),
                                code[i + 1].clone(),
                                code[i + 2].clone(),
                                Instruction::ret(),
                            ],
                            ..Default::default()
                        };
                        let opts = VmOptions {
                            resources: Some(resources),
                            ..VmOptions::default()
                        };
                        if let Some(Value::I32(v)) =
                            interp::eval_with_statics_options(&synthetic, &[], statics, opts)
                        {
                            code.splice(i..=i + 2, [Instruction::ldc_i4(v)]);
                            changed = true;
                            folded += 1;
                            continue;
                        }
                    }
                    i += 1;
                }
            }
            if changed {
                *body = blocks.to_body();
            }
        });
    }
    folded
}

/// Whether `op` is an `ldelem` that pushes an `i32` (so its result can fold to
/// `ldc.i4`).
fn is_int_ldelem(op: OpCode) -> bool {
    matches!(
        op,
        OpCode::Ldelem_I4
            | OpCode::Ldelem_U4
            | OpCode::Ldelem_I1
            | OpCode::Ldelem_U1
            | OpCode::Ldelem_I2
            | OpCode::Ldelem_U2
    )
}

/// Runs every interpretable static constructor (`.cctor`) against the shared
/// static store — this is what fills ConfuserEx's constant buffer and hao-obf's
/// `HaoPool`/`HaoGuard`.
///
/// Repeated to a fixpoint: a `.cctor` can depend on a static another `.cctor`
/// sets (e.g. hao-obf pools the opaque-field guard's value, so `HaoGuard::.cctor`
/// reads `HaoPool.Values[..]`), and `all_types()` order need not place the
/// producer first. Each pass propagates one more dependency level; the store
/// only grows, so iterate until it stops (capped, for safety).
fn run_initializers(module: &Module, statics: &mut StaticStore, resources: &dyn ResourceProvider) {
    // Iterate until the store stops growing (a fixpoint); capped so a pathological
    // `.cctor` can never spin forever.
    const MAX_PASSES: usize = 16;
    for _ in 0..MAX_PASSES {
        let before = statics.iter().count();
        for ty in module.all_types() {
            let methods = ty.get().methods.clone();
            for method in methods {
                let method = method.get();
                if method.is_cctor() {
                    if let Some(body) = method.body.as_ref() {
                        let opts = VmOptions {
                            resources: Some(resources),
                            ..VmOptions::default()
                        };
                        interp::eval_with_statics_options(body, &[], statics, opts);
                    }
                }
            }
        }
        if statics.iter().count() == before {
            break;
        }
    }
}

/// Resolves a decrypter call by running the (read-only) decrypter over the
/// populated static store, with the module's resources available to it.
struct DecrypterResolver<'a> {
    statics: RefCell<StaticStore>,
    folded: Cell<usize>,
    resources: ModuleResources<'a>,
}

impl inline::CallResolver for DecrypterResolver<'_> {
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value> {
        // Resolves a generic decrypter (`Decrypt<T>`, a MethodSpec) to its
        // definition too.
        let method = interp::callee_method(callee)?;
        let method = method.get();
        let body = method.body.as_ref()?;
        // Only inline read-only decrypters: a callee that writes a static could
        // not be replaced by its return value without dropping that write.
        if !method.is_static() || writes_static(body) {
            return None;
        }
        let opts = VmOptions {
            resources: Some(&self.resources),
            ..VmOptions::default()
        };
        let result =
            interp::eval_with_statics_options(body, args, &mut self.statics.borrow_mut(), opts);
        if result.is_some() {
            self.folded.set(self.folded.get() + 1);
        }
        result
    }
}

/// A [`ResourceProvider`] backed by the module's embedded manifest resources, so
/// a decrypter (or its `.cctor`) can read a key/blob from a resource while it runs.
struct ModuleResources<'a> {
    module: &'a Module,
}

impl ResourceProvider for ModuleResources<'_> {
    fn resource(&self, name: &str) -> Option<Vec<u8>> {
        self.module.resources.iter().find_map(|res| {
            let res = res.get();
            match &res.data {
                ResourceData::Embedded(bytes) if res.name == name => Some(bytes.clone()),
                _ => None,
            }
        })
    }
}

/// Whether a method body writes any static field.
fn writes_static(body: &hao::dotnet::il::MethodBody) -> bool {
    body.instructions.iter().any(|i| i.opcode == OpCode::Stsfld)
}
