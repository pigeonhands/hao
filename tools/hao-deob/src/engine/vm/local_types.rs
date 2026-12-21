//! Local-type inference: abstract interpretation of a lifted method to give
//! each type-erased VM local its CIL type.

use std::collections::HashMap;

use super::isa::{call_flags, VmInstr};
use super::VmTables;
use crate::prelude::*;
use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::signature::TypeSig;

/// The CIL stack type of a value, for local-type inference: the VM's numeric
/// widths, or a reference.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Abt {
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
pub(super) fn abt_of_typesig(ty: &TypeSig) -> Abt {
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
pub(super) fn infer_local_types(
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
