//! Static evaluation of the interpreter `.cctor` into its tables: the
//! encrypted blob, keystream, opcode map, entry offsets, operand tables and
//! operand cipher.

use super::isa::{self, Lcg, OperandCipher, OPCODE_COUNT};
use super::{field_named, is_i4, loaded_local, stored_local, VmTables};
use crate::prelude::*;
use hao::dotnet::entries::{Entry, TypeDef};
use hao::dotnet::il::Const;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{
    RuntimeHelpersMethod, SystemReflectionType, SystemType, WellKnownMethod,
};

/// What role an array-field's element type assigns the field. Classifies by the
/// element type — primitive encoding *or* named `Class`/`ValueType` — so it holds
/// across both signature encodings and a full rename (BCL names can't be stripped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ElemKind {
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
pub(super) fn classify_elem(elem: &TypeSig) -> ElemKind {
    if elem.is_well_known(SystemType::Byte) {
        ElemKind::Byte
    } else if elem.is_well_known(SystemType::Int32) {
        ElemKind::Int
    } else if elem.is_well_known(SystemType::String) {
        ElemKind::Str
    } else if elem.is_well_known(SystemReflectionType::MethodBase) {
        ElemKind::Methods
    } else if elem.is_well_known(SystemReflectionType::FieldInfo) {
        ElemKind::Fields
    } else {
        ElemKind::Other
    }
}

/// Statically evaluates the interpreter `.cctor` into its [`VmTables`]. Each table
/// is identified by the **shape** of the static array field that holds it, never
/// by field name: its element type (`byte`/`int`/`string`/`MethodBase`/
/// `FieldInfo`), with the two `byte[]`s told apart by which one the `.cctor`
/// decrypts in place. BCL element names (`MethodBase`/`FieldInfo`) can't be
/// stripped, so this recovers from a fully-renamed build. Returns `None` if any
/// table is missing — which is also how
/// [`is_vm_interpreter`](super::recognize::is_vm_interpreter) rejects a non-VM
/// type that merely happens to have a `Run`-shaped method.
pub(super) fn recover_tables(haovm: &Entry<TypeDef>) -> Option<VmTables> {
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
/// stsfld F` or `newarr …; dup; ldtoken data; call InitializeArray; stsfld F`, and the one non-array region in between (the in-place `Code`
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

/// The bytes a fill region copies from a `FieldRVA` blob: the initial data of
/// the field in `dup; ldtoken data; call RuntimeHelpers.InitializeArray`.
fn initialized_bytes(region: &[Instruction]) -> Option<Vec<u8>> {
    region.windows(2).find_map(|w| {
        let initializes = w[1].callee()?.well_known_method()
            == Some(WellKnownMethod::RuntimeHelpers(
                RuntimeHelpersMethod::InitializeArray,
            ));
        match &w[0].operand {
            Operand::Token(MemberToken::Field(data))
                if initializes && w[0].opcode == OpCode::Ldtoken =>
            {
                data.get().initial_value.clone()
            }
            _ => None,
        }
    })
}

/// Reads a `byte[]` table (`Code`, `OpMap`): its `FieldRVA` data, or the
/// `ldc.i4` that each group stores with `stelem.i1`.
fn byte_array(instrs: &[Instruction], field: &str) -> Option<Vec<u8>> {
    let region = fill_region(instrs, field)?;
    if let Some(bytes) = initialized_bytes(region) {
        return Some(bytes);
    }
    element_groups(region)
        .into_iter()
        .map(|g| group_i4(g).map(|v| v as u8))
        .collect()
}

/// Reads an `int[]` table (`Entries`), from `FieldRVA` data or element stores.
fn int_array(instrs: &[Instruction], field: &str) -> Option<Vec<i32>> {
    let region = fill_region(instrs, field)?;
    if let Some(bytes) = initialized_bytes(region) {
        let (values, []) = bytes.as_chunks::<4>() else {
            return None;
        };
        return Some(values.iter().map(|v| i32::from_le_bytes(*v)).collect());
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::*;

    /// `F = new <element>[length] { … }`, filled by `fill`.
    fn table(
        module: &mut Module,
        element: SystemType,
        length: i32,
        fill: impl FnOnce(&mut Emitter),
    ) -> Vec<Instruction> {
        let element = module.corlib_type(element).unwrap();
        let field = Entry::new(Field::new(
            FieldFlags::Static,
            "F",
            FieldSig {
                ty: TypeSig::sz_array(TypeSig::INT32),
            },
        ));
        Emitter::build(|e| {
            e.ldc_i4(length).newarr(element);
            fill(e);
            e.stsfld(field).ret();
        })
        .instructions
    }

    #[test]
    fn a_table_reads_the_same_from_element_stores_and_from_initial_data() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let values = [1i32, -2, 0x0102_0304];
        let stored = table(&mut module, SystemType::Int32, 3, |e| {
            for (i, value) in values.iter().enumerate() {
                e.dup()
                    .ldc_i4(i as i32)
                    .ldc_i4(*value)
                    .op(OpCode::Stelem_I4);
            }
        });
        let initialize = module
            .import_well_known_method(RuntimeHelpersMethod::InitializeArray)
            .unwrap();
        let mut data = Field::new(
            FieldFlags::Static | FieldFlags::HasFieldRVA,
            "D",
            FieldSig { ty: TypeSig::INT32 },
        );
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        data.initial_value = Some(bytes.clone());
        let data = Entry::new(data);
        let initialized = table(&mut module, SystemType::Int32, 3, |e| {
            e.dup().ldtoken(data).call(initialize);
        });

        assert_eq!(int_array(&stored, "F").unwrap(), values);
        assert_eq!(int_array(&initialized, "F").unwrap(), values);
        assert_eq!(byte_array(&initialized, "F").unwrap(), bytes);
    }
}
