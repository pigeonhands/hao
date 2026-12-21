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

use hao::dotnet::entries::{Entry, Field, MemberRefParent, Method, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Const, Instruction, MemberToken, MethodBody, OpCode, Operand};
use hao::dotnet::md::streams::tables_stream::FieldFlags;
use hao::dotnet::signature::MemberRefSig;

use crate::engine::access::field_externally_visible;
use crate::engine::interp::{self, Host, ResourceProvider, StaticStore, VmOptions};
use crate::engine::module_host::{ModuleIntrinsics, ModuleResources};
use crate::engine::{blocks::Blocks, inline};
use crate::prelude::*;
use hao_vm::debug::{DebugAction, DebugHook, Frame};
use hao_vm::Purity;

/// Decrypts ConfuserEx constants in `module`: populate the static buffer by
/// running the initializers, then inline every resolvable decrypter call.
/// Returns whether anything was inlined.
/// Folds decrypter/constant calls back to literals across the module, returning
/// how many calls were inlined.
// `Entry<Field>` keys below carry interior mutability but hash/compare purely by
// pointer identity (see hao's `Entry` impls), so `mutable_key_type` is a false
// positive here — the key's observable hash never changes.
pub fn decrypt(module: &Module) -> usize {
    decrypt_trusting(module, |_| false)
}

/// [`decrypt`], treating the statics of every type `protector_type` accepts
/// as private to the module even when they are public: a protector's own
/// injected scaffolding (a public constant pool) is written only by the
/// protector's code, whatever its visibility. Any other public static of a
/// visible type may be assigned by another assembly and is never folded.
#[allow(clippy::mutable_key_type)]
pub fn decrypt_trusting(module: &Module, protector_type: fn(&TypeDef) -> bool) -> usize {
    let resources = ModuleResources::new(module);
    let mut statics = StaticStore::new();

    // The method set is walked by every pass below; compute it once.
    let methods = module.all_methods();
    // Running the `.cctor`s fills the store; `incomplete` are the statics left by
    // a cctor that *bailed* partway (an unknown `brtrue`/unsupported op stops the
    // run with a partial store), whose values are not sound constants.
    let incomplete = run_initializers(&methods, &mut statics, &resources);

    // Static fields that are *not* invariant at runtime, so folding a read of
    // them to a cctor-time value would be stale: those reassigned at runtime
    // (`stsfld`, or address-taken via `ldsflda`), and, for arrays, those whose
    // elements are mutated (`stelem`/`ldelema`). Both folders below skip them.
    // A field left by an incomplete cctor is lumped in: it is folded only if its
    // declaring cctor ran to `ret` and no bailing cctor wrote it.
    let mut written = runtime_written_statics(&methods);
    written.extend(incomplete);
    // Another assembly may assign a visible static (unless it is readonly) or
    // write the elements of a visible array.
    let visible = externally_visible_statics(module, protector_type);
    let mut array_mutated = runtime_mutated_array_statics(&methods);
    array_mutated.extend(visible.iter().cloned());
    written.extend(
        visible
            .into_iter()
            .filter(|f| !f.get().flags.contains(FieldFlags::InitOnly)),
    );

    // Fold constant-pool reads (`ldsfld pool; ldc idx; ldelem`) and reads of
    // cctor-only (effectively readonly) static scalars against the now populated
    // static store, before the call inlining — this turns field-keyed opaque
    // guards back into constant ones for the later control-flow simplification.
    let pooled =
        fold_static_array_reads(&methods, &mut statics, &resources, &written, &array_mutated);
    let scalars = fold_readonly_static_scalars(&methods, &mut statics, &resources, &written);

    let resolver = DecrypterResolver {
        statics: RefCell::new(statics),
        folded: Cell::new(0),
        resources,
        unstable: written,
    };
    for method in &methods {
        method.edit_body(|body| {
            let Ok(mut blocks) = Blocks::from_body(body) else {
                return;
            };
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
///
/// A field is "written" if it is reassigned (`stsfld`) *or* its address is taken
/// (`ldsflda`): a stored address can be written through (`stind`/`stobj`/`initobj`
/// or passed by-ref), so a field that is `ldsflda`'d at runtime is conservatively
/// treated as mutable — otherwise a mutable field would be folded as readonly.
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
                if matches!(insn.opcode, OpCode::Stsfld | OpCode::Ldsflda) {
                    if let Operand::Token(token) = &insn.operand {
                        if let Some(f) = resolve_field(token) {
                            written.insert(f);
                        }
                    }
                }
            }
        }
    }
    written
}

/// Static *array* fields whose elements may be changed at runtime (outside any
/// `.cctor`): every array a `ldsfld F` loads whose reference is used for
/// anything but reading an element (`ldelem*`) or the length (`ldlen`). An
/// element store or address (`stelem`/`ldelema`), a call it is passed to, a
/// local or field it is stored in, a `dup` that is then used so, or a block
/// boundary it crosses on the stack all let the array be written; the
/// cctor-time contents of such a field are not invariant, so a `ldsfld arr;
/// idx; ldelem` read must not be folded to the cctor-time element.
///
/// Reassignment of the field itself (`stsfld`/`ldsflda`) is handled by
/// [`runtime_written_statics`]; this pass covers the orthogonal case where the
/// field is never reassigned but the array object it points at is written into.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn runtime_mutated_array_statics(methods: &[Entry<Method>]) -> HashSet<Entry<Field>> {
    let mut mutated: HashSet<Entry<Field>> = HashSet::new();
    for method in methods {
        let md = method.get();
        if md.is_cctor() {
            continue;
        }
        let Some(body) = md.body.as_ref() else {
            continue;
        };
        let Ok(blocks) = Blocks::from_body(body) else {
            // A body the block graph can't represent: every array it loads
            // may be written.
            mutated.extend(
                body.instructions
                    .iter()
                    .filter(|insn| insn.opcode == OpCode::Ldsfld)
                    .filter_map(static_field),
            );
            continue;
        };
        for block in blocks.blocks() {
            // `stack[k] = Some(F)` means that evaluation-stack slot holds the
            // array reference loaded by `ldsfld F`.
            let mut stack: Vec<Option<Entry<Field>>> = Vec::new();
            for insn in &block.instructions {
                if insn.opcode == OpCode::Dup {
                    let top = stack.last().cloned().flatten();
                    stack.push(top);
                    continue;
                }
                let (pop, push) = insn.stack_delta(false);
                let pop = pop.max(0) as usize;
                let popped = stack.split_off(stack.len().saturating_sub(pop));
                // Only an element read or `ldlen` may consume the array without
                // letting it be written.
                let reads_only = is_element_read(insn.opcode) || insn.opcode == OpCode::Ldlen;
                for (k, slot) in popped.into_iter().enumerate() {
                    if let Some(field) = slot {
                        if !(reads_only && k == 0) {
                            mutated.insert(field);
                        }
                    }
                }
                for k in 0..push.max(0) as usize {
                    let slot = if k == 0 && insn.opcode == OpCode::Ldsfld {
                        static_field(insn)
                    } else {
                        None
                    };
                    stack.push(slot);
                }
            }
            // Left on the stack for a successor: what it does there is not
            // tracked.
            mutated.extend(stack.into_iter().flatten());
        }
    }
    mutated
}

/// Whether `op` loads an array element by value.
fn is_element_read(op: OpCode) -> bool {
    matches!(
        op,
        OpCode::Ldelem
            | OpCode::Ldelem_I
            | OpCode::Ldelem_I1
            | OpCode::Ldelem_I2
            | OpCode::Ldelem_I4
            | OpCode::Ldelem_I8
            | OpCode::Ldelem_U1
            | OpCode::Ldelem_U2
            | OpCode::Ldelem_U4
            | OpCode::Ldelem_R4
            | OpCode::Ldelem_R8
            | OpCode::Ldelem_Ref
    )
}

/// The module's static fields another assembly can reach (see
/// [`field_externally_visible`]).
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn externally_visible_statics(
    module: &Module,
    protector_type: fn(&TypeDef) -> bool,
) -> HashSet<Entry<Field>> {
    module
        .all_types()
        .iter()
        .filter(|t| !protector_type(&t.get()))
        .flat_map(|t| t.get().fields.clone())
        .filter(|f| f.get().flags.contains(FieldFlags::Static) && field_externally_visible(f))
        .collect()
}

/// The static field an `ldsfld`/`ldsflda` loads, if its operand resolves to one.
fn static_field(insn: &Instruction) -> Option<Entry<Field>> {
    match &insn.operand {
        Operand::Token(token) => resolve_field(token),
        _ => None,
    }
}

/// The in-module [`FieldDef`](Field) a field token names, directly (`FieldDef`)
/// or through a `MemberRef` on an in-module type — the form the IL of a generic
/// type uses to reach its own static field (`stsfld !0 class Pool`1<!T>::Values`).
///
/// Write- and array-mutation detection keys on this resolved [`Entry<Field>`], so
/// it matches the read-side folding (which the interpreter resolves the same
/// way). Without it, a static written via a `MemberRef` was missed while a
/// `FieldDef`-token read of the *same* field still folded — yielding a stale,
/// cctor-time value. Mirrors `hao_vm::interp`'s own `field_of` (not public).
fn resolve_field(token: &MemberToken) -> Option<Entry<Field>> {
    match token {
        MemberToken::Field(f) => Some(f.clone()),
        MemberToken::MemberRef(r) => {
            let r = r.get();
            if !matches!(r.signature, MemberRefSig::Field(_)) {
                return None;
            }
            let owner = member_ref_owner(&r.parent)?;
            let owner = owner.get();
            owner
                .fields
                .iter()
                .find(|f| f.get().name == r.name)
                .cloned()
        }
        _ => None,
    }
}

/// The in-module type a `MemberRef`'s parent names: the type itself, or the
/// generic definition behind an instantiation of it (`Pool`1<int>`). A type of
/// another assembly is not one.
fn member_ref_owner(parent: &MemberRefParent) -> Option<Entry<TypeDef>> {
    match parent {
        MemberRefParent::TypeDef(t) => Some(t.clone()),
        MemberRefParent::TypeSpec(spec) => match spec.get().signature.type_def_or_ref()? {
            TypeDefOrRef::TypeDef(t) => Some(t.clone()),
            _ => None,
        },
        _ => None,
    }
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
            let Ok(mut blocks) = Blocks::from_body(body) else {
                return;
            };
            let mut changed = false;
            for id in blocks.block_ids() {
                let block = blocks.block_mut(id);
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
                        host: Host {
                            intrinsics: &ModuleIntrinsics::new(resources),
                            ..Host::default()
                        },
                        purity: Purity::Strict,
                        init_types: true,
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
/// stay valid. A field that is reassigned (`written`) or whose elements are
/// mutated at runtime (`array_mutated`) is skipped — its cctor-time contents are
/// not invariant, so folding would substitute a stale element. Returns how many
/// reads were folded.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn fold_static_array_reads(
    methods: &[Entry<Method>],
    statics: &mut StaticStore,
    resources: &dyn ResourceProvider,
    written: &HashSet<Entry<Field>>,
    array_mutated: &HashSet<Entry<Field>>,
) -> usize {
    let mut folded = 0usize;
    for method in methods {
        method.edit_body(|body| {
            let Ok(mut blocks) = Blocks::from_body(body) else {
                return;
            };
            let mut changed = false;
            for id in blocks.block_ids() {
                let block = blocks.block_mut(id);
                let code = &mut block.instructions;
                let mut i = 0;
                while i + 2 < code.len() {
                    if code[i].opcode == OpCode::Ldsfld
                        && matches!(code[i + 1].const_value(), Some(Const::I4(_)))
                        && is_int_ldelem(code[i + 2].opcode)
                        && static_field(&code[i])
                            .is_none_or(|f| !written.contains(&f) && !array_mutated.contains(&f))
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
                            host: Host {
                                intrinsics: &ModuleIntrinsics::new(resources),
                                ..Host::default()
                            },
                            purity: Purity::Strict,
                            init_types: true,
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

/// Runs every static constructor (`.cctor`) once against the shared static
/// store — this is what fills ConfuserEx's constant buffer and hao-obf's
/// `HaoPool`/`HaoGuard`.
///
/// As the CLR does, a type is initialized at most once, on first use: the
/// runs initialize types lazily ([`VmOptions::init_types`]), so a `.cctor`
/// reading another type's static runs that type's `.cctor` first, wherever it
/// sits in metadata order; a `.cctor` already run that way isn't run again.
/// Running one twice against the same store would be wrong for any that isn't
/// idempotent (`Counter += 1`, an in-place decrypt of a buffer).
///
/// The runs are strictly pure ([`Purity::Strict`]): a `.cctor` that reads the
/// environment (`Cpus = Environment.ProcessorCount`) or reaches an unmodeled
/// call stops there.
///
/// Returns the static fields of every type whose `.cctor` did **not** run to
/// completion (stopped on an unknown branch, an unsupported op, an impure
/// call, or a throw), plus the fields such a `.cctor` writes: their values in
/// the store are not sound constants, and the caller never folds them.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn run_initializers(
    methods: &[Entry<Method>],
    statics: &mut StaticStore,
    resources: &dyn ResourceProvider,
) -> HashSet<Entry<Field>> {
    let cctors: Vec<&Entry<Method>> = methods.iter().filter(|m| m.get().is_cctor()).collect();
    let intrinsics = ModuleIntrinsics::new(resources);
    let mut incomplete: HashSet<Entry<Field>> = HashSet::new();
    let mut taint = |owner: &Entry<TypeDef>, cctor: &Entry<Method>| {
        incomplete.extend(owner.get().fields.iter().cloned());
        if let Some(body) = cctor.get().body.as_ref() {
            for insn in &body.instructions {
                if insn.opcode == OpCode::Stsfld {
                    if let Operand::Token(token) = &insn.operand {
                        incomplete.extend(resolve_field(token));
                    }
                }
            }
        }
    };

    for cctor in &cctors {
        let Some(owner) = cctor.get().declaring_type.upgrade() else {
            continue;
        };
        if statics.is_initialized(&owner) {
            continue; // already run, as another `.cctor`'s dependency
        }
        statics.mark_initialized(&owner);
        let completion = CctorCompletion::default();
        let opts = VmOptions {
            host: Host {
                intrinsics: &intrinsics,
                debug: Some(&completion),
                ..Host::default()
            },
            purity: Purity::Strict,
            init_types: true,
            ..VmOptions::default()
        };
        interp::run_method_with_options(cctor, &[], statics, opts);
        if !completion.completed.get() {
            taint(&owner, cctor);
        }
    }
    // A `.cctor` run as a dependency records its own failure in the store.
    for cctor in &cctors {
        if let Some(owner) = cctor.get().declaring_type.upgrade() {
            if statics.initializer_failed_in(&owner, &[]) {
                taint(&owner, cctor);
            }
        }
    }
    incomplete
}

/// A [`DebugHook`] that records whether the run reached a `ret` in its top frame
/// (`depth == 0`) — i.e. the `.cctor` ran to completion rather than bailing
/// partway. The interpreter calls [`step`](DebugHook::step) with each instruction
/// *before* it executes, so seeing a depth-0 `ret` means it is about to return
/// cleanly. (The `.cctor` is the only depth-0 frame; its in-module calls, and
/// the `.cctor`s of the types it initializes, run deeper.)
#[derive(Default)]
struct CctorCompletion {
    completed: Cell<bool>,
}

impl DebugHook for CctorCompletion {
    fn step(&self, frame: &mut Frame<'_>) -> DebugAction {
        if frame.depth == 0 && frame.body.instructions[frame.pc].opcode == OpCode::Ret {
            self.completed.set(true);
        }
        DebugAction::Continue
    }
}

/// Resolves a decrypter call by running the (read-only) decrypter over the
/// populated static store, with the module's resources available to it.
struct DecrypterResolver<'a> {
    statics: RefCell<StaticStore>,
    folded: Cell<usize>,
    resources: ModuleResources<'a>,
    /// Statics whose value at a call isn't the initialized one (written at
    /// runtime, by another assembly, or left by an incomplete `.cctor`).
    unstable: HashSet<Entry<Field>>,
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
        // Nor one whose result depends on a static that changes at runtime.
        let reads_unstable = body.instructions.iter().any(|i| {
            i.opcode == OpCode::Ldsfld
                && static_field(i).is_some_and(|f| self.unstable.contains(&f))
        });
        if reads_unstable {
            return None;
        }
        // Strict: a decrypter that prints, reads the environment or reaches an
        // unmodeled call can't be replaced by the value one run computed.
        let opts = VmOptions {
            host: Host {
                intrinsics: &ModuleIntrinsics::new(&self.resources),
                ..Host::default()
            },
            purity: Purity::Strict,
            init_types: true,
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

/// Whether a method body writes any static field.
fn writes_static(body: &hao::dotnet::il::MethodBody) -> bool {
    body.instructions.iter().any(|i| i.opcode == OpCode::Stsfld)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::entries::{MemberRef, TypeSpec};
    use hao::dotnet::signature::FieldSig;
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    fn bare_module() -> Module {
        Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    /// Bug #4: a static field written through a `MemberRef` on a generic-type
    /// instantiation (`Pool`1<int>::Values`) — not a bare `FieldDef` token — is
    /// still detected as a runtime write, so a `FieldDef`-token read of the same
    /// field is not folded to a stale cctor-time value.
    #[test]
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
    fn memberref_stsfld_counts_as_runtime_write() {
        let mut module = bare_module();
        let object = module.corlib_type(SystemType::Object).unwrap();
        // A generic holder `Pool`1<T>` with a static `Values` field.
        let pool = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "",
            "Pool`1",
            Some(object),
        ));
        let field = pool.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "Values",
            FieldSig { ty: TypeSig::INT32 },
        ));
        // A MemberRef reaching `Values` through the closed instantiation.
        let closed = Entry::new(TypeSpec {
            signature: TypeSig::generic_class(
                TypeDefOrRef::TypeDef(pool.clone()),
                vec![TypeSig::INT32],
            ),
            custom_attributes: Vec::new(),
        });
        let values_ref = Entry::new(MemberRef {
            parent: MemberRefParent::TypeSpec(closed),
            name: "Values".into(),
            signature: MemberRefSig::Field(FieldSig { ty: TypeSig::INT32 }),
            custom_attributes: Vec::new(),
        });
        let token: MemberToken = values_ref.into();
        // A non-cctor method writing the static through the MemberRef token.
        pool.add_method(void_method(
            "Mut",
            Emitter::build({
                let token = token.clone();
                move |e| {
                    e.ldc_i4(7);
                    e.emit(Instruction::new(
                        OpCode::Stsfld,
                        Operand::Token(token.clone()),
                    ));
                    e.ret();
                }
            }),
        ));

        let methods = module.all_methods();
        let written = runtime_written_statics(&methods);
        assert!(
            written.contains(&field),
            "a MemberRef stsfld must mark the resolved FieldDef as runtime-written"
        );
        // The resolver maps the MemberRef to that same FieldDef.
        assert!(resolve_field(&token).is_some_and(|f| f.ptr_eq(&field)));
    }

    fn void_method(name: &str, body: MethodBody) -> Method {
        Method::public_static(name, MethodSig::new_static(TypeSig::VOID, vec![])).with_body(body)
    }

    fn cctor_method(body: MethodBody) -> Method {
        Method::new(
            MethodFlags::Private
                | MethodFlags::Static
                | MethodFlags::RTSpecialName
                | MethodFlags::SpecialName,
            ".cctor",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(body)
    }

    fn int_static(holder: &Entry<TypeDef>, name: &str) -> Entry<Field> {
        holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig { ty: TypeSig::INT32 },
        ))
    }

    /// Bug #2: a `.cctor` that bails partway (here an unknown `brtrue` stops the
    /// run with a partial store) must taint the statics it wrote, so a later read
    /// is not folded to that half-run value. A cctor that runs to `ret` must not
    /// taint its statics.
    #[test]
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
    fn bailed_cctor_taints_its_partial_stores_but_completed_does_not() {
        let mut module = bare_module();

        // H::.cctor: F = 999; if (Environment.ProcessorCount != 0) {} else { F = 42; }
        // — the strict run stops at the environment read, leaving F = 999.
        let cpus = module
            .import_well_known_method(hao::prelude::well_known::WellKnownMethod::Environment(
                hao::prelude::well_known::EnvironmentMethod::GetProcessorCount,
            ))
            .unwrap();
        let holder = module.add_static_class("", "H").unwrap();
        let f = int_static(&holder, "F");
        holder.add_method(cctor_method(Emitter::build({
            let f = f.clone();
            move |e| {
                let done = e.label();
                e.ldc_i4(999);
                e.stsfld(f.clone());
                e.call(&cpus); // impure -> the run stops here
                e.branch(OpCode::Brtrue, done);
                e.ldc_i4(42);
                e.stsfld(f.clone());
                e.mark(done);
                e.ret();
            }
        })));

        // H2::.cctor: F2 = 7; ret  — runs to completion.
        let holder2 = module.add_static_class("", "H2").unwrap();
        let f2 = int_static(&holder2, "F2");
        holder2.add_method(cctor_method(Emitter::build({
            let f2 = f2.clone();
            move |e| {
                e.ldc_i4(7);
                e.stsfld(f2.clone());
                e.ret();
            }
        })));

        let methods = module.all_methods();
        let mut statics = StaticStore::new();
        let resources = ModuleResources::new(&module);
        let incomplete = run_initializers(&methods, &mut statics, &resources);

        assert!(
            incomplete.contains(&f),
            "a bailed cctor must taint the static it partially wrote"
        );
        assert!(
            !incomplete.contains(&f2),
            "a cctor that ran to ret must not taint its static"
        );
    }

    /// Bug #3: a static written only through a stored address (`ldsflda …;
    /// stind`) — not a direct `stsfld` — is still a runtime write, so it must
    /// not be folded as readonly.
    #[test]
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
    fn ldsflda_counts_as_runtime_write() {
        let mut module = bare_module();
        let holder = module.add_static_class("", "H").unwrap();
        let field = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "K",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let f = field.clone();
        holder.add_method(void_method(
            "Mut",
            Emitter::build(move |e| {
                e.emit(Instruction::new(
                    OpCode::Ldsflda,
                    Operand::Token(MemberToken::Field(f.clone())),
                ));
                e.ldc_i4(7);
                e.op(OpCode::Stind_I4);
                e.ret();
            }),
        ));

        let methods = module.all_methods();
        let written = runtime_written_statics(&methods);
        assert!(
            written.contains(&field),
            "ldsflda must mark the static as runtime-written"
        );
    }

    /// Bug #2: a static array whose elements are mutated at runtime (`ldsfld A;
    /// idx; val; stelem`) is detected, so its reads are not folded to stale
    /// cctor-time elements.
    #[test]
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
    fn stelem_marks_static_array_as_mutated() {
        let mut module = bare_module();
        let holder = module.add_static_class("", "H").unwrap();
        let field = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "A",
            FieldSig {
                ty: TypeSig::sz_array(TypeSig::INT32),
            },
        ));
        let a = field.clone();
        holder.add_method(void_method(
            "Mut",
            Emitter::build(move |e| {
                e.ldsfld(a.clone()); // array
                e.ldc_i4(0); // index
                e.ldc_i4(42); // value
                e.op(OpCode::Stelem_I4);
                e.ret();
            }),
        ));

        let methods = module.all_methods();
        let mutated = runtime_mutated_array_statics(&methods);
        assert!(
            mutated.contains(&field),
            "stelem into a static array must mark it mutated"
        );
    }

    /// Bug #2 (no false positive): a read-only pool access (`ldsfld A; idx;
    /// ldelem`) — the ConfuserEx constant-pool shape — is NOT flagged mutated,
    /// so it still folds.
    #[test]
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
    fn readonly_array_read_is_not_marked_mutated() {
        let mut module = bare_module();
        let holder = module.add_static_class("", "H").unwrap();
        let field = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "A",
            FieldSig {
                ty: TypeSig::sz_array(TypeSig::INT32),
            },
        ));
        let a = field.clone();
        holder.add_method(void_method(
            "Read",
            Emitter::build(move |e| {
                e.ldsfld(a.clone());
                e.ldc_i4(0);
                e.op(OpCode::Ldelem_I4);
                e.op(OpCode::Pop);
                e.ret();
            }),
        ));

        let methods = module.all_methods();
        let mutated = runtime_mutated_array_statics(&methods);
        assert!(
            !mutated.contains(&field),
            "a read-only pool access must not be flagged mutated"
        );
    }
}
