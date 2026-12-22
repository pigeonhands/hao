//! Emitting the normal form back as IL.

use hao::dotnet::il::{Instruction, OpCode};

use super::normal_form::{Atom, Leaf, Lin};

pub(super) fn emit_lin(lin: &Lin) -> Vec<Instruction> {
    let mut out = Vec::new();

    // Peephole: recover a clean `neg`/`not` for a single negated atom, rather
    // than the linear `-x` / `-x-1` the normalizer folds them into.
    if lin.terms.len() == 1 {
        let (atom, &coeff) = lin.terms.iter().next().unwrap();
        if coeff == -1 && (lin.constant == 0 || lin.constant == -1) {
            emit_atom(&mut out, atom);
            out.push(Instruction::simple(if lin.constant == -1 {
                OpCode::Not
            } else {
                OpCode::Neg
            }));
            return out;
        }
    }

    // A term that is added leads, so that each one subtracted is a `sub`
    // rather than a negation followed by an `add`.
    let leading = lin
        .terms
        .iter()
        .position(|(_, &coeff)| coeff > 0)
        .unwrap_or(0);
    let ordered = lin
        .terms
        .iter()
        .skip(leading)
        .take(1)
        .chain(lin.terms.iter().take(leading))
        .chain(lin.terms.iter().skip(leading + 1));
    let mut started = false;
    for (atom, &coeff) in ordered {
        if coeff == 0 {
            continue;
        }
        if !started {
            emit_scaled_atom(&mut out, atom, coeff);
            started = true;
        } else if coeff < 0 && coeff != i32::MIN {
            emit_scaled_atom(&mut out, atom, coeff.wrapping_neg());
            out.push(Instruction::simple(OpCode::Sub));
        } else {
            emit_scaled_atom(&mut out, atom, coeff);
            out.push(Instruction::simple(OpCode::Add));
        }
    }
    if !started {
        out.push(Instruction::ldc_i4(lin.constant));
    } else if lin.constant != 0 {
        out.push(Instruction::ldc_i4(lin.constant));
        out.push(Instruction::simple(OpCode::Add));
    }
    out
}

/// Pushes `k · atom`.
pub(super) fn emit_scaled_atom(out: &mut Vec<Instruction>, atom: &Atom, k: i32) {
    emit_atom(out, atom);
    match k {
        1 => {}
        -1 => out.push(Instruction::simple(OpCode::Neg)),
        _ => {
            out.push(Instruction::ldc_i4(k));
            out.push(Instruction::simple(OpCode::Mul));
        }
    }
}

pub(super) fn emit_atom(out: &mut Vec<Instruction>, atom: &Atom) {
    match atom {
        Atom::Leaf(Leaf::Arg(i)) => out.push(Instruction::ldarg(*i)),
        Atom::Leaf(Leaf::Local(i)) => out.push(Instruction::ldloc(*i)),
        Atom::Bit(op, a, b) => {
            out.extend(emit_lin(a));
            out.extend(emit_lin(b));
            out.push(Instruction::simple(op.opcode()));
        }
        Atom::Mul(a, b) => {
            out.extend(emit_lin(a));
            out.extend(emit_lin(b));
            out.push(Instruction::simple(OpCode::Mul));
        }
    }
}
