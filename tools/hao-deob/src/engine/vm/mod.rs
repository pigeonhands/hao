//! Devirtualizer for hao-obf's VM protection — a best-effort inverse, built by
//! **analysis** of an emitted interpreter, not by importing hao-obf.
//!
//! hao-obf virtualizes static `int(int…)` methods into a shared bytecode blob
//! interpreted by an emitted `HaoVm` type, replacing each original body with a
//! thin stub that calls `HaoVm.Run(methodId, args)`. This pass recovers the
//! original CIL statically, without running the interpreter, and without any
//! Cargo dependency on hao-obf — the bytecode format is reverse-engineered in
//! [`isa`] and this pass decodes with that local model. The two crates
//! are independent adversaries: if a hao-obf build changes the VM encoding, this
//! pass is allowed to fall behind until re-analyzed.
//!
//! 1. [`find_haovm`] recognizes the interpreter by its **observable surface**: a
//!    static, empty-namespace type named `HaoVm` with a `Run` method and a
//!    `.cctor` that builds the `Code`/`OpMap`/`Entries` and
//!    `Methods`/`Fields`/`Strings` tables. It deliberately does *not* key on the
//!    `Stack`/`Sp` fields (an interpreter may keep those as per-invocation
//!    locals rather than static fields).
//! 2. [`recover_tables`] statically reads the `.cctor` to recover the encrypted
//!    blob bytes, the LCG keystream ([`recover_lcg`] — seed *and* recurrence), the
//!    `OpMap` tag-inverse table, the `Entries` offsets, and the method/field/
//!    string operand tables (the `Methods`/`Fields` tokens come straight off the
//!    `ldtoken` operands). The `OpMap` recovered here *is* the per-build opcode
//!    permutation, read by analysis.
//! 3. [`model::recover_model`] recovers what each canonical opcode *means* from
//!    the interpreter's dispatch `switch` (rather than assuming hao-obf's order).
//!    The blob is decrypted, decoded per method with [`model::decode_all`]
//!    (driven by the recovered [`TagPermutation`] and semantics), and [`lift`]
//!    turns each [`VmInstr`] back into CIL, restored onto its stub method.
//!
//! The leftover `HaoVm` type is then unreferenced (every stub now runs real
//! code) and removed by the dead-type cleanup.
//!
//! **Coverage.** [`lift_one`] carries a `V::…` arm for every [`VmInstr`] the
//! local model decodes: the integer core — 32- *and* 64-bit (`ldc.i4`/`ldc.i8`,
//! `conv.*`, and arithmetic/bitwise/compare/branch opcodes), **floating point**
//! (`ldc.r4`/`ldc.r8`, `conv.r4`/`conv.r8`/`conv.r.un`), method calls, `ldstr`,
//! and field access — instance (`ldfld`/`stfld`) and static (`ldsfld`/`stsfld`).
//! Because the VM is type-erased (one `Add` serves every width),
//! [`infer_local_types`] abstractly interprets the lifted stream to give each
//! local its CIL type: `int32`/`int64`/`float32`/`float64` for numbers (a slot
//! widens only when a wider value is provably stored into it), and for
//! references the type stored into it (a string literal, a constructed class,
//! a call result, a field or argument), `object` when paths disagree.
//!
//! **Not yet handled:** arrays (`newarr`/`ldelem`/`stelem`/`ldlen`), `ldflda`,
//! `box`/`unbox`, and exception regions. An emitted method that uses any of
//! these decodes to an unknown tag (or a [`VmInstr`] with no `lift_one` arm) and
//! is left virtualized rather than mis-lifted. Likewise, if any dispatch handler
//! fails to classify ([`model::recover_model`] reports a
//! [`Semantic::Unknown`](model::Semantic::Unknown)), the whole VM is left
//! virtualized — the devirtualizer never acts on an ISA it cannot fully recover.

use std::collections::HashMap;

/// The devirtualizer's own reverse-engineered model of hao-obf's VM bytecode
/// format and keystream — kept independent of `hao-obf` (no Cargo dep).
pub(crate) mod isa;

/// C3: recovers the opcode-index→semantics map by analysing the interpreter's
/// dispatch `switch` and handler bodies (rather than assuming hao-obf's order).
pub(crate) mod model;

use self::isa::{call_flags, Lcg, OperandCipher, TagPermutation, VmInstr, OPCODE_COUNT};
use crate::engine::blocks::method_arg_types;
use crate::prelude::*;
use hao::dotnet::entries::{Entry, Method, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Const, EmitLabel, Emitter};
use hao::dotnet::signature::TypeSig;

/// Recovered contents of the `HaoVm` type's `.cctor`, everything the lifter needs
/// to turn the blob back into CIL.
struct VmTables {
    /// The bytecode blob as stored in `Code` — still LCG-encrypted.
    code: Vec<u8>,
    /// The LCG keystream (seed + recurrence) the `.cctor` decrypts `Code` with.
    lcg: Lcg,
    /// `OpMap[tag] = canonical opcode` — the per-build tag permutation's inverse.
    opmap: [u8; OPCODE_COUNT],
    /// `Entries[methodId]` — the blob offset each virtualized method starts at.
    entries: Vec<u32>,
    /// `Methods[i]` — the call/newobj target tokens.
    methods: Vec<MemberToken>,
    /// `Fields[i]` — the `ldfld` field tokens.
    fields: Vec<MemberToken>,
    /// `Strings[i]` — the `ldstr` literals.
    strings: Vec<String>,
    /// The per-build operand cipher, recovered from the interpreter's byte
    /// readers — operands are XOR-keyed in the blob and must be un-keyed on
    /// decode.
    cipher: OperandCipher,
}

/// Devirtualizes every method hao-obf's VM protection virtualized, restoring the
/// original CIL onto each stub. A no-op (returns 0) on a module with no VM
/// interpreter ([`present`]). The now-dead interpreter type is left for the
/// scaffolding cleanup (the [`VmDevirt`](crate::deobfuscators::generic::VmDevirt)
/// leaf drops it). A method that can't be decoded or lifted keeps its stub (see
/// [`devirtualize_reporting`]).
pub fn devirtualize(module: &mut Module) -> Result<usize> {
    Ok(devirtualize_reporting(module).lifted)
}

/// The [`ProgressEvent::Custom`] kind reported for a virtualized method that
/// was left as a stub.
pub const SKIPPED_METHOD_EVENT: &str = "vm-method-skipped";

/// What [`devirtualize_reporting`] did.
#[derive(Debug, Default)]
pub struct DevirtualizeReport {
    /// How many stubs got their original CIL back.
    pub lifted: usize,
    /// The stubs left in place, with why: their bytecode didn't decode or
    /// lift (malformed or of an unknown shape).
    pub skipped: Vec<(Entry<Method>, String)>,
}

/// [`devirtualize`], reporting each method it had to leave virtualized
/// instead of failing the whole run.
pub fn devirtualize_reporting(module: &mut Module) -> DevirtualizeReport {
    let mut report = DevirtualizeReport::default();
    let Some(haovm) = find_haovm(module) else {
        return report;
    };
    let Some(tables) = recover_tables(&haovm) else {
        return report;
    };
    // Soundness gate: only devirtualize a VM whose per-handler semantics we can
    // fully recover by analysing its dispatch (rather than assuming hao-obf's
    // opcode order). A single unrecognized handler leaves the whole VM
    // virtualized rather than risking a mis-lift.
    let Some(semantics) = model::recover_model(&haovm) else {
        return report;
    };
    if !semantics.is_complete() {
        return report;
    }

    let perm = TagPermutation::from_inverse_table(tables.opmap);
    let blob = tables.lcg.decrypt(&tables.code);

    for (id, method) in find_stubs(module, &haovm) {
        let Some(&start) = tables.entries.get(id as usize) else {
            continue;
        };
        let end = tables
            .entries
            .get(id as usize + 1)
            .copied()
            .unwrap_or(blob.len() as u32);
        let lifted = blob
            .get(start as usize..end as usize)
            .ok_or_else(|| format!("method {id}: blob range {start}..{end} out of bounds"))
            .and_then(|slice| {
                model::decode_all(slice, &perm, &tables.cipher, &semantics)
                    .map_err(|e| format!("method {id}: decoding failed: {e}"))
            })
            .and_then(|decoded| {
                let arg_types = method_arg_types(&method.get());
                lift(&decoded, start, &tables, &arg_types).map_err(|e| format!("method {id}: {e}"))
            });
        match lifted {
            Ok(body) => {
                method.get_mut().body = Some(body);
                report.lifted += 1;
            }
            Err(why) => report.skipped.push((method, why)),
        }
    }
    report
}

/// Whether a VM interpreter — hao-obf's or any structurally-equivalent one — is
/// present in `module`. Used by [`VmDevirt`](crate::deobfuscators::generic::VmDevirt)
/// to detect a module worth devirtualizing without committing to a name.
pub fn present(module: &Module) -> bool {
    find_haovm(module).is_some()
}

/// Removes the VM interpreter type once [`devirtualize`] has lifted every stub, so
/// the dead interpreter is dropped even when it is `public` (the generic
/// reachability pass keeps visible types) and no protector cleanup runs. Returns
/// whether a type was removed.
///
/// Guarded by a reachability check: the interpreter is removed only if nothing
/// outside it still references it, so a partially-devirtualized module (a stub the
/// lifter couldn't recover) is left intact rather than dangling.
pub fn remove_interpreter(module: &mut Module) -> bool {
    let Some(haovm) = find_haovm(module) else {
        return false;
    };
    let referenced = module.all_types().into_iter().any(|t| {
        if t == haovm {
            return false; // self-references vanish with the type
        }
        let mut refs = Vec::new();
        crate::engine::deadcode::collect_type_refs(module, &t, &mut refs);
        refs.into_iter().any(|r| r == haovm)
    });
    if referenced {
        return false;
    }
    let before = module.types.len();
    module.types.retain(|t| *t != haovm);
    module.types.len() < before
}

/// Finds the VM interpreter type by its **structural** surface, independent of any
/// name. The recognizer keys on three producer-neutral facts — a `.cctor`, a
/// `Run`-shaped `(int32, object[]) -> object` dispatch method, and a `.cctor`
/// whose static array fields recover into a complete [`VmTables`] by shape — so it
/// fires on a renamed hao-obf build, or a different obfuscator's stack VM with the
/// same bytecode format, exactly as it does on the stock `HaoVm` type.
fn find_haovm(module: &Module) -> Option<Entry<TypeDef>> {
    module.all_types().into_iter().find(is_vm_interpreter)
}

/// Whether `t` is a VM interpreter: a static class carrying a `.cctor`, a
/// `Run`-shaped dispatch method, and a `.cctor` whose tables recover by shape.
fn is_vm_interpreter(t: &Entry<TypeDef>) -> bool {
    let has_surface = {
        let td = t.get();
        td.methods.iter().any(|m| m.get().is_cctor())
            && td.methods.iter().any(|m| is_run_shape(&m.get()))
    };
    // `recover_tables` is the decisive signal; gate it behind the cheap surface
    // check so it only runs on the handful of types that could be an interpreter.
    has_surface && recover_tables(t).is_some()
}

/// Whether `md` has the interpreter entry shape: a static `(int32, object[]) ->
/// object` method — the `Run(methodId, args)` dispatcher the stubs call.
fn is_run_shape(md: &Method) -> bool {
    let sig = &md.signature;
    md.is_static()
        && md.body.is_some()
        && sig.params.len() == 2
        && sig_is_int32(&sig.params[0])
        && matches!(&sig.params[1], TypeSig::SzArray(e) if sig_is_object(e))
        && sig_is_object(&sig.ret)
}

/// Whether a signature type is `System.Object`, in either encoding: the compact
/// `ELEMENT_TYPE_OBJECT` primitive, or a named `Class`/`ValueType` reference.
/// Named types resolve to the stable BCL name, so this is rename-independent.
fn sig_is_object(ty: &TypeSig) -> bool {
    use hao::dotnet::signature::PrimitiveType as P;
    matches!(ty, TypeSig::Primitive(P::Object))
        || matches!(ty, TypeSig::Class(t) | TypeSig::ValueType(t) if t.name() == "Object")
}

/// Whether a signature type is `System.Int32`, in either encoding (compact
/// primitive or a named reference).
fn sig_is_int32(ty: &TypeSig) -> bool {
    use hao::dotnet::signature::PrimitiveType as P;
    matches!(ty, TypeSig::Primitive(P::I4))
        || matches!(ty, TypeSig::Class(t) | TypeSig::ValueType(t) if t.name() == "Int32")
}

/// What role an array-field's element type assigns the field. Classifies by the
/// element type — primitive encoding *or* named `Class`/`ValueType` — so it holds
/// across both signature encodings and a full rename (BCL names can't be stripped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElemKind {
    /// `byte[]` — `Code` or `OpMap`.
    Byte,
    /// `int[]` — `Entries`.
    Int,
    /// `string[]` — `Strings`.
    Str,
    /// `MethodBase[]` — `Methods`.
    Methods,
    /// `FieldInfo[]` — `Fields`.
    Fields,
    /// Anything else (e.g. the `object[]` operand stack) — ignored.
    Other,
}

/// Classifies an array field's element type into the table role it fills.
fn classify_elem(elem: &TypeSig) -> ElemKind {
    use hao::dotnet::signature::PrimitiveType as P;
    match elem {
        TypeSig::Primitive(P::U1) => ElemKind::Byte,
        TypeSig::Primitive(P::I4) => ElemKind::Int,
        TypeSig::Primitive(P::String) => ElemKind::Str,
        TypeSig::Class(t) | TypeSig::ValueType(t) => match t.name().as_str() {
            "Byte" => ElemKind::Byte,
            "Int32" => ElemKind::Int,
            "String" => ElemKind::Str,
            "MethodBase" => ElemKind::Methods,
            "FieldInfo" => ElemKind::Fields,
            _ => ElemKind::Other,
        },
        _ => ElemKind::Other,
    }
}

/// Statically evaluates the interpreter `.cctor` into its [`VmTables`]. Each table
/// is identified by the **shape** of the static array field that holds it, never
/// by field name: its element type (`byte`/`int`/`string`/`MethodBase`/
/// `FieldInfo`), with the two `byte[]`s told apart by which one the `.cctor`
/// decrypts in place. BCL element names (`MethodBase`/`FieldInfo`) can't be
/// stripped, so this recovers from a fully-renamed build. Returns `None` if any
/// table is missing — which is also how [`is_vm_interpreter`] rejects a non-VM
/// type that merely happens to have a `Run`-shaped method.
fn recover_tables(haovm: &Entry<TypeDef>) -> Option<VmTables> {
    let td = haovm.get();
    let cctor = td.methods.iter().find(|m| m.get().is_cctor()).cloned()?;
    let cctor = cctor.get();
    let body = cctor.body.as_ref()?;
    let instrs = &body.instructions;

    // Classify each static array field by element type. The `Code`/`OpMap`
    // byte[] pair is split structurally: only `Code` is re-read (`ldsfld`) in the
    // cctor, by the in-place LCG decrypt loop; `OpMap` is only built and stored.
    let (mut code_name, mut opmap_name) = (None, None);
    let (mut entries_name, mut strings_name) = (None, None);
    let (mut methods_name, mut fields_name) = (None, None);
    for f in &td.fields {
        let fd = f.get();
        if !fd.is_static() {
            continue;
        }
        let TypeSig::SzArray(elem) = &fd.signature.ty else {
            continue;
        };
        match classify_elem(elem) {
            ElemKind::Byte => {
                if field_ldsfld_in(instrs, &fd.name) {
                    code_name = Some(fd.name.clone());
                } else {
                    opmap_name = Some(fd.name.clone());
                }
            }
            ElemKind::Int => entries_name = Some(fd.name.clone()),
            ElemKind::Str => strings_name = Some(fd.name.clone()),
            ElemKind::Methods => methods_name = Some(fd.name.clone()),
            ElemKind::Fields => fields_name = Some(fd.name.clone()),
            ElemKind::Other => {}
        }
    }

    let code_name = code_name?;
    let code: Vec<u8> = byte_array(instrs, &code_name)?;
    let opmap_vec = byte_array(instrs, &opmap_name?)?;
    let opmap: [u8; OPCODE_COUNT] = opmap_vec.try_into().ok()?;
    let entries: Vec<u32> = int_array(instrs, &entries_name?)?
        .into_iter()
        .map(|v| v as u32)
        .collect();
    let methods = token_array(instrs, &methods_name?)?;
    let fields = token_array(instrs, &fields_name?)?;
    let strings = string_array(instrs, &strings_name?)?;
    let lcg = recover_lcg(instrs)?;
    let cipher = recover_operand_cipher(haovm, &code_name);

    Some(VmTables {
        code,
        lcg,
        opmap,
        entries,
        methods,
        fields,
        strings,
        cipher,
    })
}

/// Whether the `.cctor` loads (`ldsfld`) the static field named `name`. True for
/// the `Code` blob — re-read by the in-place decrypt loop — and false for `OpMap`,
/// which is only built and stored; this is what tells the two `byte[]`s apart.
fn field_ldsfld_in(instrs: &[Instruction], name: &str) -> bool {
    instrs
        .iter()
        .any(|i| i.opcode == OpCode::Ldsfld && field_named(i, name))
}

/// Recovers the per-build [`OperandCipher`] by analyzing the interpreter's byte
/// readers. Each reader assembles N little-endian bytes out of the `Code` blob
/// and XORs the result against a baked key (a trailing `ldc; xor` before the
/// `ret`); a reader with no `xor` leaves that width's key `0` (the identity).
/// The number of `ldelem.u1` byte loads identifies the width — 2 ⇒ the `u16`
/// key, 4 ⇒ the `i32` key (also covers 32-bit immediates, branch targets and the
/// `switch` count), 8 ⇒ the `i64` key — so the keys are read straight out of the
/// emitted IL without executing anything.
fn recover_operand_cipher(haovm: &Entry<TypeDef>, code_name: &str) -> OperandCipher {
    let mut cipher = OperandCipher::IDENTITY;
    for m in haovm.get().methods.iter() {
        let md = m.get();
        if md.is_cctor() {
            continue;
        }
        let Some(body) = md.body.as_ref() else {
            continue;
        };
        let instrs = &body.instructions;
        // Only the blob's byte readers: they load `Code` and index it per byte.
        if !instrs
            .iter()
            .any(|i| i.opcode == OpCode::Ldsfld && field_named(i, code_name))
        {
            continue;
        }
        let width = instrs
            .iter()
            .filter(|i| i.opcode == OpCode::Ldelem_U1)
            .count();
        match (width, trailing_xor_const(instrs)) {
            (2, Some(Const::I4(k))) => cipher.u16_key = k as u16,
            (4, Some(Const::I4(k))) => cipher.i32_key = k,
            (8, Some(Const::I8(k))) => cipher.i64_key = k,
            _ => {}
        }
    }
    cipher
}

/// The constant feeding the last `xor` in a method body (the operand-cipher key
/// a byte reader applies), or `None` when the body has no `xor` (an unkeyed
/// width — the byte-assembly itself uses only `or`/`shl`, never `xor`).
fn trailing_xor_const(instrs: &[Instruction]) -> Option<Const> {
    let xor = instrs.iter().rposition(|i| i.opcode == OpCode::Xor)?;
    instrs.get(xor.checked_sub(1)?)?.const_value()
}

/// The slice of `.cctor` instructions that fills the array stored into static
/// field `field_name`: from just after the array's `newarr` up to (not
/// including) its `stsfld`. Each table is built `newarr …; (dup; …; stelem)*;
/// stsfld F`, and the one non-array region in between (the in-place `Code`
/// decrypt loop) contains no `newarr`, so the nearest preceding `newarr` always
/// opens the right array.
fn fill_region<'a>(instrs: &'a [Instruction], field_name: &str) -> Option<&'a [Instruction]> {
    let stsfld = instrs
        .iter()
        .position(|i| i.opcode == OpCode::Stsfld && field_named(i, field_name))?;
    let newarr = instrs[..stsfld]
        .iter()
        .rposition(|i| i.opcode == OpCode::Newarr)?;
    Some(&instrs[newarr + 1..stsfld])
}

/// The `dup`-delimited element groups of an array fill region. Each group is
/// `[dup, ldc idx, <value…>, stelem*]`.
fn element_groups(region: &[Instruction]) -> Vec<&[Instruction]> {
    let starts: Vec<usize> = region
        .iter()
        .enumerate()
        .filter(|(_, i)| i.opcode == OpCode::Dup)
        .map(|(k, _)| k)
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(k, &s)| {
            let end = starts.get(k + 1).copied().unwrap_or(region.len());
            &region[s..end]
        })
        .collect()
}

/// Reads a `byte[]` table (`Code`, `OpMap`): the value in each group is the
/// `ldc.i4` stored by `stelem.i1`.
fn byte_array(instrs: &[Instruction], field: &str) -> Option<Vec<u8>> {
    let region = fill_region(instrs, field)?;
    element_groups(region)
        .into_iter()
        .map(|g| group_i4(g).map(|v| v as u8))
        .collect()
}

/// Reads an `int[]` table (`Entries`).
fn int_array(instrs: &[Instruction], field: &str) -> Option<Vec<i32>> {
    let region = fill_region(instrs, field)?;
    element_groups(region).into_iter().map(group_i4).collect()
}

/// Reads a `string[]` table (`Strings`): the `ldstr` literal in each group.
fn string_array(instrs: &[Instruction], field: &str) -> Option<Vec<String>> {
    let region = fill_region(instrs, field)?;
    element_groups(region)
        .into_iter()
        .map(|g| {
            g.iter().find_map(|i| match &i.operand {
                Operand::String(s) if i.opcode == OpCode::Ldstr => Some(s.clone()),
                _ => None,
            })
        })
        .collect()
}

/// Reads a token table (`Methods`, `Fields`): each group is `dup; ldc idx;
/// ldtoken member; ldtoken type; call GetXFromHandle; stelem.ref`, so the value
/// is the first `ldtoken` operand (the member itself).
fn token_array(instrs: &[Instruction], field: &str) -> Option<Vec<MemberToken>> {
    let region = fill_region(instrs, field)?;
    element_groups(region)
        .into_iter()
        .map(|g| {
            g.iter().find_map(|i| match &i.operand {
                Operand::Token(t) if i.opcode == OpCode::Ldtoken => Some(t.clone()),
                _ => None,
            })
        })
        .collect()
}

/// The `ldc.i4` value an element group stores (the one right before its
/// `stelem`, i.e. the last constant in the group — the first `ldc.i4` is the
/// index).
fn group_i4(group: &[Instruction]) -> Option<i32> {
    group.iter().rev().find_map(|i| match i.const_value() {
        Some(Const::I4(v)) => Some(v),
        _ => None,
    })
}

/// Recovers the LCG the `.cctor` decrypts the `Code` blob with — seed *and*
/// recurrence. The loop derives the keystream byte from the state local, either
/// as its low byte (`ldloc state; ldc.i4 0xff; and`) or its high byte (`ldloc
/// state; ldc.i4 24; shr.un`), so the `ldloc state` feeding that extraction pins
/// the state local; the seed is the constant stored into it before the loop
/// (`ldc.i4 seed; stloc state`), and the multiplier/increment are read from the
/// update `ldloc state; ldc a; mul; ldc c; add; stloc state` (falling back to the
/// glibc defaults if the update isn't in that shape).
pub(crate) fn recover_lcg(instrs: &[Instruction]) -> Option<Lcg> {
    let state = instrs.windows(3).find_map(|w| {
        let extracts_keystream_byte = (is_i4(&w[1], 0xff) && w[2].opcode == OpCode::And)
            || (is_i4(&w[1], 24) && w[2].opcode == OpCode::Shr_Un);
        extracts_keystream_byte
            .then(|| loaded_local(&w[0]))
            .flatten()
    })?;
    let seed = instrs.windows(2).find_map(|w| {
        let k = match w[0].const_value() {
            Some(Const::I4(v)) => v,
            _ => return None,
        };
        (stored_local(&w[1]) == Some(state)).then_some(k)
    })?;
    let (a, c) = recover_lcg_recurrence(instrs, state).unwrap_or((isa::DEFAULT_A, isa::DEFAULT_C));
    Some(Lcg { seed, a, c })
}

/// The `(multiplier, increment)` of the LCG update `ldloc state; ldc a; mul; ldc
/// c; add; stloc state`, when the loop has that exact shape.
fn recover_lcg_recurrence(instrs: &[Instruction], state: u16) -> Option<(u32, u32)> {
    instrs.windows(6).find_map(|w| {
        let (Some(Const::I4(a)), Some(Const::I4(c))) = (w[1].const_value(), w[3].const_value())
        else {
            return None;
        };
        (loaded_local(&w[0]) == Some(state)
            && w[2].opcode == OpCode::Mul
            && w[4].opcode == OpCode::Add
            && stored_local(&w[5]) == Some(state))
        .then_some((a as u32, c as u32))
    })
}

/// Every virtualized-method stub, as `(methodId, method)`. A stub calls the
/// interpreter's `Run` method and begins with `ldc.i4 <methodId>` (the stub shape
/// from `stub::install`). The interpreter's own (possibly renamed) type and method
/// names come from `haovm`, so a stripped build's stubs are found the same way.
fn find_stubs(module: &Module, haovm: &Entry<TypeDef>) -> Vec<(i32, Entry<Method>)> {
    let (vm_ns, vm_name, run_names) = {
        let td = haovm.get();
        // Every run-shaped entry the interpreter exposes. The public entry the
        // stubs call and an inner dispatch worker it delegates to share the same
        // `(int32, object[]) -> object` shape, so collect all of them and match a
        // stub that calls any one (a stub only ever calls the public entry).
        let run_names: Vec<String> = td
            .methods
            .iter()
            .filter(|m| is_run_shape(&m.get()))
            .map(|m| m.get().name.clone())
            .collect();
        if run_names.is_empty() {
            return Vec::new();
        }
        (td.namespace.clone(), td.name.clone(), run_names)
    };
    module
        .all_methods()
        .into_iter()
        .filter_map(|m| {
            let (is_stub, id) = {
                let md = m.get();
                let body = md.body.as_ref()?;
                let is_stub = body
                    .instructions
                    .iter()
                    .any(|i| calls_run(i, &vm_ns, &vm_name, &run_names));
                let id = match body.instructions.first().and_then(|i| i.const_value()) {
                    Some(Const::I4(v)) => v,
                    _ => return None,
                };
                (is_stub, id)
            };
            is_stub.then_some((id, m))
        })
        .collect()
}

/// Whether `insn` calls one of the interpreter's run-shaped entries, matched by
/// the interpreter's own type and method names (`vm_ns::vm_name::<run>`) rather
/// than a fixed `HaoVm.Run`, so stubs of a renamed build still match.
fn calls_run(insn: &Instruction, vm_ns: &str, vm_name: &str, run_names: &[String]) -> bool {
    insn.callee().is_some_and(|t| {
        run_names.iter().any(|n| *n == t.name())
            && t.declaring_type()
                .is_some_and(|d| d.name() == vm_name && d.namespace() == vm_ns)
    })
}

/// Lifts a decoded method's VM bytecode back to a CIL [`MethodBody`] — the 1:1
/// inverse of the compiler's `translate`. `start` is the method's base offset in
/// the blob, so a branch's absolute blob-offset operand maps to the local
/// instruction it targets.
fn lift(
    decoded: &[(u32, VmInstr)],
    start: u32,
    tables: &VmTables,
    arg_types: &[TypeSig],
) -> Result<MethodBody> {
    // Absolute blob offset -> instruction index within this method.
    let offset_to_index: HashMap<u32, usize> = decoded
        .iter()
        .enumerate()
        .map(|(i, (at, _))| (start + at, i))
        .collect();
    let n = decoded.len();

    // Locals: declare max-index-plus-one slots, each typed by abstract
    // interpretation of the lifted stream: `int32`/`int64`/`float32`/`float64`
    // for numbers, the reference type stored into it for references (`object`
    // when paths disagree or only `null` is stored), `int32` for a slot never
    // stored.
    let num_locals = decoded
        .iter()
        .filter_map(|(_, vm)| match vm {
            VmInstr::Ldloc(n) | VmInstr::Stloc(n) => Some(*n as usize + 1),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let args: Vec<Abt> = arg_types.iter().map(abt_of_typesig).collect();
    let local_types = infer_local_types(decoded, start, tables, &args, num_locals);

    let mut e = Emitter::new();
    for kind in local_types {
        e.declare_local(match kind {
            Abt::I64 => TypeSig::INT64,
            Abt::R4 => TypeSig::FLOAT32,
            Abt::R8 => TypeSig::FLOAT64,
            Abt::Ref(ty) => ty,
            Abt::Null | Abt::Object => TypeSig::OBJECT,
            Abt::Unset | Abt::I32 => TypeSig::INT32,
        });
    }
    let labels: Vec<EmitLabel> = (0..n).map(|_| e.label()).collect();
    let end = e.label();
    let target = |abs: u32| -> EmitLabel {
        match offset_to_index.get(&abs) {
            Some(&i) => labels[i],
            None => end,
        }
    };

    for (i, (_, vm)) in decoded.iter().enumerate() {
        e.mark(labels[i]);
        lift_one(&mut e, vm, &target, tables)?;
    }
    e.mark(end);
    Ok(e.finish())
}

/// The CIL stack type of a value, for local-type inference: the VM's numeric
/// widths, or a reference.
#[derive(Clone, PartialEq, Eq)]
enum Abt {
    /// Nothing stored yet (a local's starting point).
    Unset,
    I32,
    I64,
    R4,
    R8,
    /// The `null` literal: fits any reference type.
    Null,
    /// A reference of this type.
    Ref(TypeSig),
    /// A reference whose paths disagree on its type.
    Object,
}

impl Abt {
    fn is_reference(&self) -> bool {
        matches!(self, Abt::Null | Abt::Ref(_) | Abt::Object)
    }

    /// The type of a value that is `self` on one path and `other` on another.
    /// For well-typed CIL both share a kind, so a merge only matters at join
    /// points: the wider/floatier number wins, so a slot written on one path as
    /// `long`/float keeps that width; references of different types meet at
    /// `object`, and `null` takes the other side's type.
    fn widen(&self, other: &Abt) -> Abt {
        use Abt::*;
        match (self, other) {
            (Unset, x) | (x, Unset) => x.clone(),
            (Null, x) | (x, Null) if x.is_reference() => x.clone(),
            (Ref(a), Ref(b)) if a == b => Ref(a.clone()),
            (a, b) if a.is_reference() && b.is_reference() => Object,
            // A number meeting a reference is unbalanced IL; keep the number.
            (a, b) if a.is_reference() => b.clone(),
            (a, b) if b.is_reference() => a.clone(),
            (R8, _) | (_, R8) => R8,
            (R4, _) | (_, R4) => R4,
            (I64, _) | (_, I64) => I64,
            _ => I32,
        }
    }
}

/// The stack type of a value of `ty`: `long`/`ulong` are 64-bit, floats keep
/// their width, references keep their type (a generic parameter is an
/// `object`), and every other value is a 32-bit integer.
fn abt_of_typesig(ty: &TypeSig) -> Abt {
    use hao::dotnet::signature::PrimitiveType as P;
    match ty {
        TypeSig::Primitive(P::I8) | TypeSig::Primitive(P::U8) => Abt::I64,
        TypeSig::Primitive(P::R4) => Abt::R4,
        TypeSig::Primitive(P::R8) => Abt::R8,
        TypeSig::Primitive(P::String) | TypeSig::Primitive(P::Object) => Abt::Ref(ty.clone()),
        TypeSig::Class(_) | TypeSig::SzArray(_) | TypeSig::Array { .. } => Abt::Ref(ty.clone()),
        TypeSig::GenericInst { generic, .. } if matches!(**generic, TypeSig::Class(_)) => {
            Abt::Ref(ty.clone())
        }
        TypeSig::Var(_) | TypeSig::MVar(_) => Abt::Object,
        TypeSig::Modified { ty, .. } => abt_of_typesig(ty),
        _ => Abt::I32,
    }
}

/// The type `newobj` of `ctor` pushes: its declaring type, a class unless it
/// resolves to a value type; `object` when the type can't be named.
fn constructed_abt(ctor: &MemberToken) -> Abt {
    let Some(declaring) = ctor.declaring_type() else {
        return Abt::Object;
    };
    let is_value_type = match &declaring {
        TypeDefOrRef::TypeDef(t) => Some(t.get().is_value_type()),
        TypeDefOrRef::TypeRef(r) => r.get().resolve().map(|t| t.get().is_value_type()),
        TypeDefOrRef::TypeSpec(_) => None,
    };
    match is_value_type {
        Some(false) => Abt::Ref(TypeSig::Class(declaring)),
        Some(true) => Abt::Ref(TypeSig::ValueType(declaring)),
        None => Abt::Object,
    }
}

/// The width of a field operand's type (for `ldfld`/`ldsfld`).
fn field_abt(tok: &MemberToken) -> Abt {
    use hao::dotnet::signature::MemberRefSig;
    let ty = match tok {
        MemberToken::Field(f) => Some(f.get().signature.ty.clone()),
        MemberToken::MemberRef(m) => match &m.get().signature {
            MemberRefSig::Field(fs) => Some(fs.ty.clone()),
            _ => None,
        },
        _ => None,
    };
    ty.map(|t| abt_of_typesig(&t)).unwrap_or(Abt::I32)
}

/// The width of a call target's return type.
fn call_result_abt(tok: &MemberToken) -> Abt {
    tok.method_sig()
        .map(|s| abt_of_typesig(&s.ret))
        .unwrap_or(Abt::I32)
}

/// Applies one [`VmInstr`]'s stack effect to `stack`, recording the width of any
/// value stored into a local. Returns `(fall_through, branch_target_offsets)`.
fn transfer(
    stack: &mut Vec<Abt>,
    vm: &VmInstr,
    tables: &VmTables,
    args: &[Abt],
    locals: &mut [Abt],
) -> (bool, Vec<u32>) {
    use VmInstr as V;
    let pop = |s: &mut Vec<Abt>| s.pop().unwrap_or(Abt::I32);
    match vm {
        V::Nop => {}
        V::Pop => {
            pop(stack);
        }
        V::Dup => {
            let t = stack.last().cloned().unwrap_or(Abt::I32);
            stack.push(t);
        }
        V::LdNull => stack.push(Abt::Null),
        V::LdcI4(_) => stack.push(Abt::I32),
        V::LdcI8(_) => stack.push(Abt::I64),
        V::LdcR4(_) => stack.push(Abt::R4),
        V::LdcR8(_) => stack.push(Abt::R8),
        V::Ldarg(n) => stack.push(args.get(*n as usize).cloned().unwrap_or(Abt::I32)),
        V::Starg(_) => {
            pop(stack);
        }
        V::Ldloc(n) => stack.push(locals.get(*n as usize).cloned().unwrap_or(Abt::I32)),
        V::Stloc(n) => {
            let t = pop(stack);
            if let Some(slot) = locals.get_mut(*n as usize) {
                *slot = slot.widen(&t);
            }
        }
        // Binary arithmetic/bitwise: result width is the wider operand's.
        V::Add
        | V::Sub
        | V::Mul
        | V::Div
        | V::DivUn
        | V::Rem
        | V::RemUn
        | V::And
        | V::Or
        | V::Xor => {
            let b = pop(stack);
            let a = pop(stack);
            stack.push(a.widen(&b));
        }
        // Shifts: the count (int32) is discarded; the result width is the value's.
        V::Shl | V::Shr | V::ShrUn => {
            pop(stack);
            let a = pop(stack);
            stack.push(a);
        }
        V::Neg | V::Not => {
            let a = pop(stack);
            stack.push(a);
        }
        // Conversions push their target width.
        V::ConvI4 | V::ConvU4 | V::ConvU1 | V::ConvU2 => {
            pop(stack);
            stack.push(Abt::I32);
        }
        V::ConvI8 | V::ConvU8 => {
            pop(stack);
            stack.push(Abt::I64);
        }
        V::ConvR4 => {
            pop(stack);
            stack.push(Abt::R4);
        }
        V::ConvR8 | V::ConvRUn => {
            pop(stack);
            stack.push(Abt::R8);
        }
        // Comparisons push a 0/1 int32.
        V::Ceq | V::Cgt | V::CgtUn | V::Clt | V::CltUn => {
            pop(stack);
            pop(stack);
            stack.push(Abt::I32);
        }
        V::Br(t) => return (false, vec![*t]),
        V::Brtrue(t) | V::Brfalse(t) => {
            pop(stack);
            return (true, vec![*t]);
        }
        V::Beq(t)
        | V::BneUn(t)
        | V::Bge(t)
        | V::BgeUn(t)
        | V::Bgt(t)
        | V::BgtUn(t)
        | V::Ble(t)
        | V::BleUn(t)
        | V::Blt(t)
        | V::BltUn(t) => {
            pop(stack);
            pop(stack);
            return (true, vec![*t]);
        }
        V::Switch(ts) => {
            pop(stack);
            return (true, ts.clone());
        }
        V::Ret => {
            pop(stack);
            return (false, vec![]);
        }
        V::Call {
            method,
            argc,
            flags,
        } => {
            for _ in 0..*argc {
                pop(stack);
            }
            if flags & call_flags::HAS_THIS != 0 {
                pop(stack);
            }
            if flags & call_flags::PUSH_RESULT != 0 {
                let width = if flags & call_flags::IS_CTOR != 0 {
                    tables
                        .methods
                        .get(*method as usize)
                        .map(constructed_abt)
                        .unwrap_or(Abt::Object)
                } else {
                    tables
                        .methods
                        .get(*method as usize)
                        .map(call_result_abt)
                        .unwrap_or(Abt::I32)
                };
                stack.push(width);
            }
        }
        V::Ldfld(n) => {
            pop(stack);
            let w = tables
                .fields
                .get(*n as usize)
                .map(field_abt)
                .unwrap_or(Abt::I32);
            stack.push(w);
        }
        V::Ldsfld(n) => {
            let w = tables
                .fields
                .get(*n as usize)
                .map(field_abt)
                .unwrap_or(Abt::I32);
            stack.push(w);
        }
        V::Stsfld(_) => {
            pop(stack);
        }
        // Instance field store: pops the value, then the receiver.
        V::Stfld(_) => {
            pop(stack);
            pop(stack);
        }
        V::Ldstr(_) => stack.push(Abt::Ref(TypeSig::STRING)),
    }
    (true, vec![])
}

/// Merges `incoming` into `existing` element-wise; returns the merged stack if it
/// changed, else `None`. Mismatched depths (unbalanced IL) don't merge.
fn merge_stacks(existing: &[Abt], incoming: &[Abt]) -> Option<Vec<Abt>> {
    if existing.len() != incoming.len() {
        return None;
    }
    let merged: Vec<Abt> = existing
        .iter()
        .zip(incoming)
        .map(|(a, b)| a.widen(b))
        .collect();
    (merged != existing).then_some(merged)
}

/// Infers each local slot's type by abstract interpretation of the decoded
/// stream: the merge ([`Abt::widen`]) of everything stored into it. The outer
/// loop re-runs the stack dataflow
/// until local widths stabilize, so a `ldloc` processed before the `stloc` that
/// widens its slot still gets the widened type.
fn infer_local_types(
    decoded: &[(u32, VmInstr)],
    start: u32,
    tables: &VmTables,
    args: &[Abt],
    num_locals: usize,
) -> Vec<Abt> {
    let n = decoded.len();
    let mut locals = vec![Abt::Unset; num_locals];
    if n == 0 {
        return locals;
    }
    let off_to_index: HashMap<u32, usize> = decoded
        .iter()
        .enumerate()
        .map(|(i, (at, _))| (start + at, i))
        .collect();

    loop {
        let before = locals.clone();
        let mut entry: Vec<Option<Vec<Abt>>> = vec![None; n];
        entry[0] = Some(Vec::new());
        let mut work = vec![0usize];
        while let Some(i) = work.pop() {
            let Some(mut stack) = entry[i].clone() else {
                continue;
            };
            let (fall_through, targets) =
                transfer(&mut stack, &decoded[i].1, tables, args, &mut locals);
            let mut succs: Vec<usize> = Vec::new();
            if fall_through && i + 1 < n {
                succs.push(i + 1);
            }
            for t in targets {
                if let Some(&s) = off_to_index.get(&t) {
                    succs.push(s);
                }
            }
            for s in succs {
                let merged = match &entry[s] {
                    None => Some(stack.clone()),
                    Some(existing) => merge_stacks(existing, &stack),
                };
                if let Some(m) = merged {
                    entry[s] = Some(m);
                    if !work.contains(&s) {
                        work.push(s);
                    }
                }
            }
        }
        if locals == before {
            break;
        }
    }
    locals
}

/// Emits the CIL for one [`VmInstr`].
fn lift_one(
    e: &mut Emitter,
    vm: &VmInstr,
    target: &impl Fn(u32) -> EmitLabel,
    tables: &VmTables,
) -> Result<()> {
    use VmInstr as V;
    // Nullary opcodes that map straight to a CIL opcode.
    if let Some(op) = simple_opcode(vm) {
        e.op(op);
        return Ok(());
    }
    match vm {
        V::Nop => {
            e.op(OpCode::Nop);
        }
        V::Pop => {
            e.pop();
        }
        V::Dup => {
            e.dup();
        }
        V::LdNull => {
            e.ldnull();
        }
        V::LdcI4(v) => {
            e.ldc_i4(*v);
        }
        V::LdcI8(v) => {
            e.ldc_i8(*v);
        }
        V::LdcR4(v) => {
            e.load_const(&Const::R4(*v));
        }
        V::LdcR8(v) => {
            e.load_const(&Const::R8(*v));
        }
        V::Ldarg(n) => {
            e.ldarg(*n);
        }
        V::Starg(n) => {
            e.starg(*n);
        }
        V::Ldloc(n) => {
            e.ldloc(*n);
        }
        V::Stloc(n) => {
            e.stloc(*n);
        }
        V::Br(t) => {
            e.branch(OpCode::Br, target(*t));
        }
        V::Brtrue(t) => {
            e.branch(OpCode::Brtrue, target(*t));
        }
        V::Brfalse(t) => {
            e.branch(OpCode::Brfalse, target(*t));
        }
        V::Beq(t) => {
            e.branch(OpCode::Beq, target(*t));
        }
        V::BneUn(t) => {
            e.branch(OpCode::Bne_Un, target(*t));
        }
        V::Bge(t) => {
            e.branch(OpCode::Bge, target(*t));
        }
        V::BgeUn(t) => {
            e.branch(OpCode::Bge_Un, target(*t));
        }
        V::Bgt(t) => {
            e.branch(OpCode::Bgt, target(*t));
        }
        V::BgtUn(t) => {
            e.branch(OpCode::Bgt_Un, target(*t));
        }
        V::Ble(t) => {
            e.branch(OpCode::Ble, target(*t));
        }
        V::BleUn(t) => {
            e.branch(OpCode::Ble_Un, target(*t));
        }
        V::Blt(t) => {
            e.branch(OpCode::Blt, target(*t));
        }
        V::BltUn(t) => {
            e.branch(OpCode::Blt_Un, target(*t));
        }
        V::Switch(ts) => {
            e.switch(ts.iter().map(|&t| target(t)).collect());
        }
        V::Ret => {
            e.ret();
        }
        V::Call { method, flags, .. } => {
            let tok = tables
                .methods
                .get(*method as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: method index {method} out of range")))?;
            if flags & call_flags::IS_CTOR != 0 {
                e.newobj(tok);
            } else if flags & call_flags::HAS_THIS != 0 {
                e.callvirt(tok);
            } else {
                e.call(tok);
            }
        }
        V::Ldfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.ldfld(tok);
        }
        V::Ldsfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.ldsfld(tok);
        }
        V::Stsfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.stsfld(tok);
        }
        V::Stfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.stfld(tok);
        }
        V::Ldstr(n) => {
            let s = tables
                .strings
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: string index {n} out of range")))?;
            e.ldstr(s);
        }
        // Handled by `simple_opcode` above.
        _ => unreachable!("simple opcode not handled by simple_opcode"),
    }
    Ok(())
}

/// The CIL opcode a nullary arithmetic/bitwise/comparison [`VmInstr`] maps to.
fn simple_opcode(vm: &VmInstr) -> Option<OpCode> {
    use VmInstr as V;
    Some(match vm {
        V::Add => OpCode::Add,
        V::Sub => OpCode::Sub,
        V::Mul => OpCode::Mul,
        V::Div => OpCode::Div,
        V::DivUn => OpCode::Div_Un,
        V::Rem => OpCode::Rem,
        V::RemUn => OpCode::Rem_Un,
        V::And => OpCode::And,
        V::Or => OpCode::Or,
        V::Xor => OpCode::Xor,
        V::Shl => OpCode::Shl,
        V::Shr => OpCode::Shr,
        V::ShrUn => OpCode::Shr_Un,
        V::Neg => OpCode::Neg,
        V::Not => OpCode::Not,
        V::ConvI4 => OpCode::Conv_I4,
        V::ConvI8 => OpCode::Conv_I8,
        V::ConvU4 => OpCode::Conv_U4,
        V::ConvU8 => OpCode::Conv_U8,
        V::ConvU1 => OpCode::Conv_U1,
        V::ConvU2 => OpCode::Conv_U2,
        V::ConvR4 => OpCode::Conv_R4,
        V::ConvR8 => OpCode::Conv_R8,
        V::ConvRUn => OpCode::Conv_R_Un,
        V::Ceq => OpCode::Ceq,
        V::Cgt => OpCode::Cgt,
        V::CgtUn => OpCode::Cgt_Un,
        V::Clt => OpCode::Clt,
        V::CltUn => OpCode::Clt_Un,
        _ => return None,
    })
}

/// Whether `insn` is `stsfld`/`ldsfld`/etc. naming a field with this simple name.
fn field_named(insn: &Instruction, name: &str) -> bool {
    matches!(&insn.operand, Operand::Token(t) if t.name() == name)
}

/// Whether `insn` is `ldc.i4 value`.
fn is_i4(insn: &Instruction, value: i32) -> bool {
    insn.const_value() == Some(Const::I4(value))
}

/// The local index an `ldloc`/`ldloc.s`/`ldloc.N` loads.
fn loaded_local(insn: &Instruction) -> Option<u16> {
    match insn.opcode {
        OpCode::Ldloc_0 => Some(0),
        OpCode::Ldloc_1 => Some(1),
        OpCode::Ldloc_2 => Some(2),
        OpCode::Ldloc_3 => Some(3),
        OpCode::Ldloc | OpCode::Ldloc_S => match insn.operand {
            Operand::Local(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}

/// The local index a `stloc`/`stloc.s`/`stloc.N` stores into.
fn stored_local(insn: &Instruction) -> Option<u16> {
    match insn.opcode {
        OpCode::Stloc_0 => Some(0),
        OpCode::Stloc_1 => Some(1),
        OpCode::Stloc_2 => Some(2),
        OpCode::Stloc_3 => Some(3),
        OpCode::Stloc | OpCode::Stloc_S => match insn.operand {
            Operand::Local(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}
