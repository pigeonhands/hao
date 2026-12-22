//! Static evaluation of the interpreter `.cctor` into its tables: the
//! encrypted blob, keystream, opcode map, entry offsets, operand tables and
//! operand cipher.

use super::isa::{self, Lcg, OperandCipher};
use super::{is_i4, loaded_local, stored_local, VmTables};
use crate::prelude::*;
use hao::dotnet::entries::{Entry, Field, TypeDef};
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
/// decrypts in place. Returns `None` if a table is missing or if two fields
/// could fill the same role: picking one of them would be a guess. That is
/// also how [`find_interpreter`](super::recognize::find_interpreter) rejects a
/// type that merely happens to have a `Run`-shaped method.
pub(super) fn recover_tables(interpreter: &Entry<TypeDef>) -> Option<VmTables> {
    let td = interpreter.get();
    let cctor = td.methods.iter().find(|m| m.get().is_cctor()).cloned()?;
    let cctor = cctor.get();
    let body = cctor.body.as_ref()?;
    let instrs = &body.instructions;

    // Classify each static array field by element type. The code/opcode-map
    // byte[] pair is split structurally: only the code blob is re-read
    // (`ldsfld`) in the cctor, by the in-place decrypt loop; the opcode map is
    // only built and stored.
    let (mut code, mut opcode_map) = (Role::default(), Role::default());
    let (mut entries, mut strings) = (Role::default(), Role::default());
    let (mut methods, mut fields) = (Role::default(), Role::default());
    for field in &td.fields {
        let fd = field.get();
        if !fd.is_static() {
            continue;
        }
        let TypeSig::SzArray(elem) = &fd.signature.ty else {
            continue;
        };
        let role = match classify_elem(elem) {
            ElemKind::Byte if loads_field(instrs, field) => &mut code,
            ElemKind::Byte => &mut opcode_map,
            ElemKind::Int => &mut entries,
            ElemKind::Str => &mut strings,
            ElemKind::Methods => &mut methods,
            ElemKind::Fields => &mut fields,
            ElemKind::Other => continue,
        };
        role.claim(field);
    }

    let code_field = code.only()?;
    let code: Vec<u8> = byte_array(instrs, &code_field)?;
    let opcode_map = byte_array(instrs, &opcode_map.only()?)?;
    let entries: Vec<u32> = int_array(instrs, &entries.only()?)?
        .into_iter()
        .map(|v| v as u32)
        .collect();
    let methods = token_array(instrs, &methods.only()?)?;
    let fields = token_array(instrs, &fields.only()?)?;
    let strings = string_array(instrs, &strings.only()?)?;
    let lcg = recover_lcg(instrs)?;
    let cipher = recover_operand_cipher(interpreter, &code_field);

    Some(VmTables {
        code,
        lcg,
        opcode_map,
        entries,
        methods,
        fields,
        strings,
        cipher,
    })
}

/// The fields that could hold one table.
#[derive(Default)]
struct Role(Vec<Entry<Field>>);

impl Role {
    fn claim(&mut self, field: &Entry<Field>) {
        self.0.push(field.clone());
    }

    /// The field holding the table, when exactly one could.
    fn only(self) -> Option<Entry<Field>> {
        match <[Entry<Field>; 1]>::try_from(self.0) {
            Ok([field]) => Some(field),
            Err(_) => None,
        }
    }
}

/// Whether `insn` names `field` as its operand.
pub(super) fn names_field(insn: &Instruction, field: &Entry<Field>) -> bool {
    matches!(&insn.operand, Operand::Token(MemberToken::Field(named)) if named == field)
}

/// Whether the `.cctor` loads (`ldsfld`) `field`. True for the code blob,
/// re-read by the in-place decrypt loop, and false for the opcode map, which
/// is only built and stored; this is what tells the two `byte[]`s apart.
fn loads_field(instrs: &[Instruction], field: &Entry<Field>) -> bool {
    instrs
        .iter()
        .any(|i| i.opcode == OpCode::Ldsfld && names_field(i, field))
}

/// Recovers the per-build [`OperandCipher`] by analyzing the interpreter's byte
/// readers. Each reader assembles N little-endian bytes out of the `Code` blob
/// and XORs the result against a baked key (a trailing `ldc; xor` before the
/// `ret`); a reader with no `xor` leaves that width's key `0` (the identity).
/// The number of `ldelem.u1` byte loads identifies the width — 2 ⇒ the `u16`
/// key, 4 ⇒ the `i32` key (also covers 32-bit immediates, branch targets and the
/// `switch` count), 8 ⇒ the `i64` key — so the keys are read straight out of the
/// emitted IL without executing anything.
fn recover_operand_cipher(interpreter: &Entry<TypeDef>, code: &Entry<Field>) -> OperandCipher {
    let mut cipher = OperandCipher::IDENTITY;
    for m in interpreter.get().methods.iter() {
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
            .any(|i| i.opcode == OpCode::Ldsfld && names_field(i, code))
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
/// field `field`, which the `.cctor` must store exactly once: from just after the array's `newarr` up to (not
/// including) its `stsfld`. Each table is built `newarr …; (dup; …; stelem)*;
/// stsfld F` or `newarr …; dup; ldtoken data; call InitializeArray; stsfld F`, and the one non-array region in between (the in-place `Code`
/// decrypt loop) contains no `newarr`, so the nearest preceding `newarr` always
/// opens the right array.
fn fill_region<'a>(instrs: &'a [Instruction], field: &Entry<Field>) -> Option<&'a [Instruction]> {
    let mut stores = instrs
        .iter()
        .enumerate()
        .filter(|(_, i)| i.opcode == OpCode::Stsfld && names_field(i, field))
        .map(|(index, _)| index);
    // A field stored twice holds whichever array ran last; neither is read.
    let (Some(stsfld), None) = (stores.next(), stores.next()) else {
        return None;
    };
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
fn byte_array(instrs: &[Instruction], field: &Entry<Field>) -> Option<Vec<u8>> {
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
fn int_array(instrs: &[Instruction], field: &Entry<Field>) -> Option<Vec<i32>> {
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
fn string_array(instrs: &[Instruction], field: &Entry<Field>) -> Option<Vec<String>> {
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
fn token_array(instrs: &[Instruction], field: &Entry<Field>) -> Option<Vec<MemberToken>> {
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

    fn table_field() -> Entry<Field> {
        Entry::new(Field::new(
            FieldFlags::Static,
            "F",
            FieldSig {
                ty: TypeSig::sz_array(TypeSig::INT32),
            },
        ))
    }

    /// `field = new <element>[length] { … }`, filled by `fill`.
    fn table(
        module: &mut Module,
        field: &Entry<Field>,
        element: SystemType,
        length: i32,
        fill: impl FnOnce(&mut Emitter),
    ) -> Vec<Instruction> {
        let element = module.corlib_type(element).unwrap();
        Emitter::build(|e| {
            e.ldc_i4(length).newarr(element);
            fill(e);
            e.stsfld(field.clone()).ret();
        })
        .instructions
    }

    #[test]
    fn a_table_reads_the_same_from_element_stores_and_from_initial_data() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let values = [1i32, -2, 0x0102_0304];
        let field = table_field();
        let stored = table(&mut module, &field, SystemType::Int32, 3, |e| {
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
        let initialized = table(&mut module, &field, SystemType::Int32, 3, |e| {
            e.dup().ldtoken(data).call(initialize);
        });

        assert_eq!(int_array(&stored, &field).unwrap(), values);
        assert_eq!(int_array(&initialized, &field).unwrap(), values);
        assert_eq!(byte_array(&initialized, &field).unwrap(), bytes);
    }

    #[test]
    fn a_table_is_read_by_field_identity_not_name() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let (field, namesake) = (table_field(), table_field());
        let stored = table(&mut module, &field, SystemType::Int32, 1, |e| {
            e.dup().ldc_i4(0).ldc_i4(9).op(OpCode::Stelem_I4);
        });
        assert_eq!(int_array(&stored, &field).unwrap(), [9]);
        assert!(int_array(&stored, &namesake).is_none());
    }

    #[test]
    fn a_table_stored_twice_is_not_read() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let field = table_field();
        let mut twice = table(&mut module, &field, SystemType::Int32, 1, |e| {
            e.dup().ldc_i4(0).ldc_i4(9).op(OpCode::Stelem_I4);
        });
        twice.pop();
        twice.extend(table(&mut module, &field, SystemType::Int32, 1, |e| {
            e.dup().ldc_i4(0).ldc_i4(7).op(OpCode::Stelem_I4);
        }));
        assert!(int_array(&twice, &field).is_none());
    }

    #[test]
    fn two_fields_for_one_role_recover_nothing() {
        let mut role = Role::default();
        role.claim(&table_field());
        assert!(role.only().is_some());
        let mut ambiguous = Role::default();
        ambiguous.claim(&table_field());
        ambiguous.claim(&table_field());
        assert!(ambiguous.only().is_none());
        assert!(Role::default().only().is_none());
    }
}
