//! Stage 3: simulates the evaluation stack, turning each block's instructions
//! into statements over expression trees and a terminator.
//!
//! Values stay on the simulated stack as expressions until something consumes
//! them, so `ldarg a; ldarg b; add; stloc x` becomes `x = a + b`. Before a
//! statement with side effects, values still on the stack that it could change
//! are spilled to temps, so evaluation order is kept. Values left on the stack
//! at the end of a block become stack temps, assigned at the end of each
//! predecessor and read at the start of the successor; the slots of blocks
//! joined by an edge share one temp.

use std::{collections::HashMap, ops::Range};

use super::{
    ast::{too_deep, BinOp, CallKind, Const, Expr, Stmt, StmtKind, UnOp, MAX_EXPRESSION_NESTING},
    blocks::Cfg,
    types::{field_type, method_sig, Types},
};
use crate::dotnet::{
    entries::Method,
    il::{stack_effect, HandlerKind, Instruction, MethodBody, OpCode, Operand},
    signature::{PrimitiveType, TypeSig},
};

/// How a block ends.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Term {
    /// Continues at a block.
    Goto(usize),
    /// `leave`: exits a protected region or handler to a block.
    Leave(usize),
    /// Goes to the first block when the condition holds, else the second.
    Cond(Expr, usize, usize),
    /// `switch`: a target per value from 0, and the default.
    Switch(Expr, Vec<usize>, usize),
    Return(Option<Expr>),
    /// `throw e`, or `rethrow` when `None`.
    Throw(Option<Expr>),
    EndFinally,
    EndFilter(Expr),
    /// Runs off the end of the code (invalid IL, or a `jmp`).
    End,
}

impl Term {
    /// The blocks control can go to next.
    pub fn targets(&self) -> Vec<usize> {
        match self {
            Self::Goto(t) | Self::Leave(t) => vec![*t],
            Self::Cond(_, a, b) => vec![*a, *b],
            Self::Switch(_, ts, d) => {
                let mut v = ts.clone();
                v.push(*d);
                v
            }
            _ => Vec::new(),
        }
    }

    /// Redirects every edge to `from` to `to`.
    pub fn retarget(&mut self, from: usize, to: usize) {
        let f = |t: &mut usize| {
            if *t == from {
                *t = to
            }
        };
        match self {
            Self::Goto(t) | Self::Leave(t) => f(t),
            Self::Cond(_, a, b) => {
                f(a);
                f(b);
            }
            Self::Switch(_, ts, d) => {
                ts.iter_mut().for_each(f);
                f(d);
            }
            _ => {}
        }
    }
}

/// A block as statements.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BlockCode {
    pub stmts: Vec<Stmt>,
    pub term: Term,
    /// The IL of the instructions that make up the terminator.
    pub term_il: Range<u32>,
    /// The IL offset of the block's first instruction.
    pub offset: u32,
}

/// The result of the stack simulation.
pub(crate) struct Lifted {
    /// One entry per CFG block; `None` for unreachable blocks.
    pub blocks: Vec<Option<BlockCode>>,
    /// Types of the stack temps that are known.
    pub temp_types: HashMap<u32, TypeSig>,
}

struct UnionFind(Vec<usize>);

impl UnionFind {
    fn find(&mut self, x: usize) -> usize {
        let mut root = x;
        while self.0[root] != root {
            root = self.0[root];
        }
        let mut x = x;
        while self.0[x] != root {
            let next = self.0[x];
            self.0[x] = root;
            x = next;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[b] = a;
        }
    }
}

/// The entry stack depth of each reachable block, and whether it starts a
/// catch or filter (whose one entry value is the exception).
fn entry_depths(
    insns: &[Instruction],
    body: &MethodBody,
    cfg: &Cfg,
    returns_value: bool,
) -> Result<(Vec<Option<usize>>, Vec<bool>), String> {
    let mut depth: Vec<Option<usize>> = vec![None; cfg.blocks.len()];
    let mut exception_entry = vec![false; cfg.blocks.len()];
    let mut work = vec![(0usize, 0usize)];
    for h in &body.exception_handlers {
        let start = cfg.block_of.get(h.handler_start.0).copied();
        let Some(start) = start.filter(|&s| s < cfg.blocks.len()) else {
            continue;
        };
        let catches = matches!(h.kind, HandlerKind::Catch(_) | HandlerKind::Filter(_));
        work.push((start, catches as usize));
        exception_entry[start] |= catches;
        if let HandlerKind::Filter(f) = h.kind {
            if let Some(&f) = cfg.block_of.get(f.0).filter(|&&f| f < cfg.blocks.len()) {
                work.push((f, 1));
                exception_entry[f] = true;
            }
        }
    }
    while let Some((b, d)) = work.pop() {
        // A corrupt body can name a block that isn't there.
        if b >= cfg.blocks.len() {
            return Err(format!(
                "no block {b} (a branch or handler outside the body)"
            ));
        }
        match depth[b] {
            Some(old) if old == d => continue,
            Some(old) => {
                return Err(format!(
                    "stack depth {} and {} meet at instruction {}",
                    old, d, cfg.blocks[b].start
                ))
            }
            None => depth[b] = Some(d),
        }
        let block = &cfg.blocks[b];
        let mut h = d as i32;
        for insn in &insns[block.start..block.end] {
            let (pop, push) = stack_effect(insn, returns_value);
            if h < pop {
                return Err(format!("stack underflow in block at {}", block.start));
            }
            h = h - pop + push;
        }
        let last = &insns[block.end - 1];
        if last.opcode == OpCode::Leave {
            h = 0;
        }
        for &s in &block.succs {
            work.push((s, h as usize));
        }
    }
    Ok((depth, exception_entry))
}

struct Lifter<'a> {
    types: Types<'a>,
    returns_value: bool,
    offsets: &'a [u32],
    stack: Vec<Expr>,
    stmts: Vec<Stmt>,
    next_temp: u32,
    /// IL offset where the statement being built started.
    stmt_start: u32,
    constrained: bool,
}

impl Lifter<'_> {
    fn pop(&mut self, at: usize) -> Result<Expr, String> {
        self.stack
            .pop()
            .ok_or_else(|| format!("stack underflow at IL_{:04x}", self.offsets[at]))
    }

    fn pop_n(&mut self, n: usize, at: usize) -> Result<Vec<Expr>, String> {
        if self.stack.len() < n {
            return Err(format!("stack underflow at IL_{:04x}", self.offsets[at]));
        }
        Ok(self.stack.split_off(self.stack.len() - n))
    }

    fn new_temp(&mut self, value: &Expr) -> Expr {
        let t = self.next_temp;
        self.next_temp += 1;
        if let Some(ty) = self.types.of(value) {
            self.types.temps.insert(t, ty);
        }
        Expr::Temp(t)
    }

    /// Spills stack values that `stmt` could change, then adds it.
    fn emit(&mut self, kind: StmtKind, end: u32) {
        let (stored, effects) = match &kind {
            StmtKind::Expr(Expr::Assign(target, value)) => match &**target {
                Expr::Local(_) | Expr::Arg(_) | Expr::Temp(_) => {
                    (Some((**target).clone()), value.has_side_effects())
                }
                _ => (None, true),
            },
            _ => (None, true),
        };
        for i in 0..self.stack.len() {
            let e = &self.stack[i];
            let spill = (effects && !e.is_stable()) || stored.as_ref().is_some_and(|v| e.reads(v));
            if spill {
                let value = self.stack[i].clone();
                let temp = self.new_temp(&value);
                self.stmts.push(Stmt::new(
                    StmtKind::Expr(Expr::assign(temp.clone(), value)),
                    Some(self.stmt_start..end),
                ));
                self.stack[i] = temp;
            }
        }
        self.stmts.push(Stmt::new(kind, Some(self.stmt_start..end)));
        self.stmt_start = end;
    }

    /// The declared type of the `i`th argument after any receiver. An
    /// `explicit this` signature lists the receiver as its first parameter,
    /// so the arguments start after it.
    fn arg_type(&self, sig: &crate::dotnet::signature::MethodSig, i: usize) -> Option<TypeSig> {
        let explicit_this = sig.has_this()
            && sig
                .flags
                .contains(crate::dotnet::signature::SignatureFlags::EXPLICIT_THIS);
        sig.params.get(i + explicit_this as usize).cloned()
    }

    fn call(&mut self, insn: &Instruction, at: usize, end: u32) -> Result<(), String> {
        let Operand::Token(token) = &insn.operand else {
            return Err(format!("{} without a method", insn.opcode));
        };
        let sig = method_sig(token).ok_or_else(|| format!("{} of a non-method", insn.opcode))?;
        let n = sig.stack_argument_count(false);
        let args = self.pop_n(n, at)?;
        let args: Vec<Expr> = args
            .into_iter()
            .enumerate()
            .map(|(i, a)| self.types.coerce(a, self.arg_type(&sig, i).as_ref()))
            .collect();
        let kind = match insn.opcode {
            OpCode::Newobj => CallKind::New,
            OpCode::Callvirt => CallKind::Virt,
            _ => CallKind::Call,
        };
        if kind == CallKind::New {
            if let [target, Expr::FnPtr(method)] = args.as_slice() {
                self.stack.push(Expr::Delegate {
                    ctor: token.clone(),
                    target: (!matches!(target, Expr::Const(Const::Null)))
                        .then(|| Box::new(target.clone())),
                    method: method.clone(),
                });
                return Ok(());
            }
        }
        let this = if sig.has_this() && kind != CallKind::New {
            let mut this = self.pop(at)?;
            if std::mem::take(&mut self.constrained) {
                if let Expr::AddrOf(inner) = this {
                    this = *inner;
                }
            }
            Some(Box::new(this))
        } else {
            None
        };
        let call = Expr::Call {
            kind,
            method: token.clone(),
            this,
            args,
        };
        if kind != CallKind::New && sig.ret.is_void() {
            self.emit(StmtKind::Expr(call), end);
        } else {
            self.stack.push(call);
        }
        Ok(())
    }

    fn store(&mut self, target: Expr, value: Expr, ty: Option<TypeSig>, end: u32) {
        let value = self.types.coerce(value, ty.as_ref());
        self.emit(StmtKind::Expr(Expr::assign(target, value)), end);
    }

    fn token(insn: &Instruction) -> Result<crate::dotnet::il::MemberToken, String> {
        match &insn.operand {
            Operand::Token(t) => Ok(t.clone()),
            _ => Err(format!("{} without a token", insn.opcode)),
        }
    }

    fn binary(&mut self, op: BinOp, at: usize) -> Result<(), String> {
        let b = self.pop(at)?;
        let a = self.pop(at)?;
        let e = match (op, b) {
            // `x + -1` reads better as `x - 1`.
            (BinOp::Add, Expr::Const(Const::I4(v))) if v < 0 && v != i32::MIN => {
                Expr::binary(BinOp::Sub, a, Expr::i4(-v))
            }
            (op, b) if op.is_comparison() => self.types.compare(op, a, b),
            (op, b) => Expr::binary(op, a, b),
        };
        self.stack.push(e);
        Ok(())
    }

    /// An unsigned `div.un`/`rem.un`/`shr.un`: the operands that are read as
    /// unsigned are cast (only the left one for a shift).
    fn binary_unsigned(&mut self, op: BinOp, at: usize) -> Result<(), String> {
        let b = self.pop(at)?;
        let a = self.pop(at)?;
        let a = self.types.as_unsigned(a);
        let b = if op == BinOp::Shr {
            b
        } else {
            self.types.as_unsigned(b)
        };
        self.stack.push(Expr::binary(op, a, b));
        Ok(())
    }

    /// `cgt.un`/`clt.un`.
    fn compare_unsigned_or_unordered(&mut self, op: BinOp, at: usize) -> Result<(), String> {
        let b = self.pop(at)?;
        let a = self.pop(at)?;
        let e = self.types.compare_unsigned_or_unordered(op, a, b);
        self.stack.push(e);
        Ok(())
    }

    fn conv(&mut self, p: PrimitiveType, at: usize) -> Result<(), String> {
        let e = self.pop(at)?;
        let same = self
            .types
            .of(&e)
            .is_some_and(|t| *t.unmodified() == TypeSig::Primitive(p));
        self.stack
            .push(if same { e } else { Expr::Conv(p, Box::new(e)) });
        Ok(())
    }

    /// Lifts one instruction; returns the block's terminator if it ends it.
    fn step(
        &mut self,
        insn: &Instruction,
        at: usize,
        blocks: &BlockMap,
    ) -> Result<Option<Term>, String> {
        use std::boxed::Box;
        use OpCode::*;
        let end = self.offsets[at + 1];
        let target = |l: usize| blocks.block_of(l);
        match insn.opcode {
            Nop | Break | Volatile | Tail | Readonly | Unaligned | No => {}
            Constrained => self.constrained = true,
            Ldarg => {
                let Operand::Arg(i) = insn.operand else {
                    return Err("ldarg".into());
                };
                self.stack.push(Expr::Arg(i));
            }
            Ldarga => {
                let Operand::Arg(i) = insn.operand else {
                    return Err("ldarga".into());
                };
                self.stack.push(Expr::AddrOf(Box::new(Expr::Arg(i))));
            }
            Starg => {
                let Operand::Arg(i) = insn.operand else {
                    return Err("starg".into());
                };
                let v = self.pop(at)?;
                let ty = self.types.arg(i);
                self.store(Expr::Arg(i), v, ty, end);
            }
            Ldloc => {
                let Operand::Local(i) = insn.operand else {
                    return Err("ldloc".into());
                };
                self.stack.push(Expr::Local(i));
            }
            Ldloca => {
                let Operand::Local(i) = insn.operand else {
                    return Err("ldloca".into());
                };
                self.stack.push(Expr::AddrOf(Box::new(Expr::Local(i))));
            }
            Stloc => {
                let Operand::Local(i) = insn.operand else {
                    return Err("stloc".into());
                };
                let v = self.pop(at)?;
                let ty = self.types.locals.get(i as usize).cloned();
                self.store(Expr::Local(i), v, ty, end);
            }
            Ldnull => self.stack.push(Expr::Const(Const::Null)),
            Ldc_I4 => {
                let Operand::Int32(v) = insn.operand else {
                    return Err("ldc.i4".into());
                };
                self.stack.push(Expr::i4(v));
            }
            Ldc_I8 => {
                let Operand::Int64(v) = insn.operand else {
                    return Err("ldc.i8".into());
                };
                self.stack.push(Expr::Const(Const::I8(v)));
            }
            Ldc_R4 => {
                let Operand::Float32(v) = insn.operand else {
                    return Err("ldc.r4".into());
                };
                self.stack.push(Expr::Const(Const::R4(v)));
            }
            Ldc_R8 => {
                let Operand::Float64(v) = insn.operand else {
                    return Err("ldc.r8".into());
                };
                self.stack.push(Expr::Const(Const::R8(v)));
            }
            Ldstr => {
                let value = match &insn.operand {
                    Operand::String(s) => s.clone(),
                    // An unpaired surrogate has no `String` form; the rendered
                    // literal shows U+FFFD in its place.
                    Operand::RawString(units) => String::from_utf16_lossy(units),
                    _ => return Err("ldstr".into()),
                };
                self.stack.push(Expr::Const(Const::Str(value)));
            }
            Dup => {
                let v = self.pop(at)?;
                // Only leaves are copied: copying a tree per `dup` grows it
                // exponentially along a chain of them.
                let v = if v.is_stable_leaf() {
                    v
                } else {
                    let t = self.new_temp(&v);
                    self.emit(StmtKind::Expr(Expr::assign(t.clone(), v)), end);
                    t
                };
                self.stack.push(v.clone());
                self.stack.push(v);
            }
            Pop => {
                let v = self.pop(at)?;
                if !v.is_pure() {
                    self.emit(StmtKind::Expr(v), end);
                }
            }
            Call | Callvirt | Newobj => self.call(insn, at, end)?,
            Calli => {
                let Operand::Sig(sig) = &insn.operand else {
                    return Err("calli".into());
                };
                // The arguments, any receiver, and the function pointer.
                let n = sig.stack_argument_count(true) + 1;
                let args = self.pop_n(n, at)?;
                let e = Expr::Unknown("calli", args);
                if sig.ret.is_void() {
                    self.emit(StmtKind::Expr(e), end);
                } else {
                    self.stack.push(e);
                }
            }
            Jmp => return Ok(Some(Term::End)),
            Ret => {
                let v = if self.returns_value {
                    let v = self.pop(at)?;
                    let ret = self.types.method.signature.ret.clone();
                    Some(self.types.coerce(v, Some(&ret)))
                } else {
                    None
                };
                return Ok(Some(Term::Return(v)));
            }
            Br => {
                let Operand::Target(t) = insn.operand else {
                    return Err("br".into());
                };
                return Ok(Some(Term::Goto(target(t.0)?)));
            }
            Leave => {
                let Operand::Target(t) = insn.operand else {
                    return Err("leave".into());
                };
                self.stack.clear();
                return Ok(Some(Term::Leave(target(t.0)?)));
            }
            Brfalse | Brtrue => {
                let Operand::Target(t) = insn.operand else {
                    return Err("brtrue".into());
                };
                let v = self.pop(at)?;
                let c = self.types.truthy(v);
                let c = if insn.opcode == Brfalse { c.not() } else { c };
                return Ok(Some(Term::Cond(c, target(t.0)?, target(at + 1)?)));
            }
            Beq | Bne_Un | Bge | Bge_Un | Bgt | Bgt_Un | Ble | Ble_Un | Blt | Blt_Un => {
                let Operand::Target(t) = insn.operand else {
                    return Err("branch".into());
                };
                let b = self.pop(at)?;
                let a = self.pop(at)?;
                let op = match insn.opcode {
                    Beq => BinOp::Eq,
                    Bne_Un => BinOp::Ne,
                    Bge | Bge_Un => BinOp::Ge,
                    Bgt | Bgt_Un => BinOp::Gt,
                    Ble | Ble_Un => BinOp::Le,
                    _ => BinOp::Lt,
                };
                let c = match insn.opcode {
                    Bne_Un | Bge_Un | Bgt_Un | Ble_Un | Blt_Un => {
                        self.types.compare_unsigned_or_unordered(op, a, b)
                    }
                    _ => self.types.compare(op, a, b),
                };
                return Ok(Some(Term::Cond(c, target(t.0)?, target(at + 1)?)));
            }
            Switch => {
                let Operand::Switch(ts) = &insn.operand else {
                    return Err("switch".into());
                };
                let v = self.pop(at)?;
                let ts = ts.iter().map(|t| target(t.0)).collect::<Result<_, _>>()?;
                return Ok(Some(Term::Switch(v, ts, target(at + 1)?)));
            }
            Ldind_I1 | Ldind_U1 | Ldind_I2 | Ldind_U2 | Ldind_I4 | Ldind_U4 | Ldind_I8
            | Ldind_I | Ldind_R4 | Ldind_R8 | Ldind_Ref | Ldobj => {
                let a = self.pop(at)?;
                self.stack.push(deref(a));
            }
            Stind_Ref | Stind_I1 | Stind_I2 | Stind_I4 | Stind_I8 | Stind_R4 | Stind_R8
            | Stind_I | Stobj => {
                let v = self.pop(at)?;
                let a = self.pop(at)?;
                let target = deref(a);
                let ty = self.types.of(&target);
                self.store(target, v, ty, end);
            }
            Add | Add_Ovf | Add_Ovf_Un => self.binary(BinOp::Add, at)?,
            Sub | Sub_Ovf | Sub_Ovf_Un => self.binary(BinOp::Sub, at)?,
            Mul | Mul_Ovf | Mul_Ovf_Un => self.binary(BinOp::Mul, at)?,
            Div => self.binary(BinOp::Div, at)?,
            Div_Un => self.binary_unsigned(BinOp::Div, at)?,
            Rem => self.binary(BinOp::Rem, at)?,
            Rem_Un => self.binary_unsigned(BinOp::Rem, at)?,
            And => self.binary(BinOp::And, at)?,
            Or => self.binary(BinOp::Or, at)?,
            Xor => self.binary(BinOp::Xor, at)?,
            Shl => self.binary(BinOp::Shl, at)?,
            Shr => self.binary(BinOp::Shr, at)?,
            Shr_Un => self.binary_unsigned(BinOp::Shr, at)?,
            Ceq => self.binary(BinOp::Eq, at)?,
            Cgt => self.binary(BinOp::Gt, at)?,
            Cgt_Un => self.compare_unsigned_or_unordered(BinOp::Gt, at)?,
            Clt => self.binary(BinOp::Lt, at)?,
            Clt_Un => self.compare_unsigned_or_unordered(BinOp::Lt, at)?,
            Neg => {
                let a = self.pop(at)?;
                self.stack.push(Expr::Unary(UnOp::Neg, Box::new(a)));
            }
            Not => {
                let a = self.pop(at)?;
                self.stack.push(Expr::Unary(UnOp::BitNot, Box::new(a)));
            }
            Conv_I1 | Conv_Ovf_I1 | Conv_Ovf_I1_Un => self.conv(PrimitiveType::I1, at)?,
            Conv_I2 | Conv_Ovf_I2 | Conv_Ovf_I2_Un => self.conv(PrimitiveType::I2, at)?,
            Conv_I4 | Conv_Ovf_I4 | Conv_Ovf_I4_Un => self.conv(PrimitiveType::I4, at)?,
            Conv_I8 | Conv_Ovf_I8 | Conv_Ovf_I8_Un => self.conv(PrimitiveType::I8, at)?,
            Conv_U1 | Conv_Ovf_U1 | Conv_Ovf_U1_Un => self.conv(PrimitiveType::U1, at)?,
            Conv_U2 | Conv_Ovf_U2 | Conv_Ovf_U2_Un => self.conv(PrimitiveType::U2, at)?,
            Conv_U4 | Conv_Ovf_U4 | Conv_Ovf_U4_Un => self.conv(PrimitiveType::U4, at)?,
            Conv_U8 | Conv_Ovf_U8 | Conv_Ovf_U8_Un => self.conv(PrimitiveType::U8, at)?,
            Conv_R4 => self.conv(PrimitiveType::R4, at)?,
            Conv_R8 => self.conv(PrimitiveType::R8, at)?,
            Conv_R_Un => {
                let e = self.pop(at)?;
                let e = self.types.as_unsigned(e);
                self.stack.push(e);
                self.conv(PrimitiveType::R8, at)?;
            }
            Conv_I | Conv_Ovf_I | Conv_Ovf_I_Un => self.conv(PrimitiveType::I, at)?,
            Conv_U | Conv_Ovf_U | Conv_Ovf_U_Un => self.conv(PrimitiveType::U, at)?,
            Castclass | Unbox_Any => {
                let a = self.pop(at)?;
                self.stack.push(Expr::Cast(Self::token(insn)?, Box::new(a)));
            }
            Unbox => {
                let a = self.pop(at)?;
                let cast = Expr::Cast(Self::token(insn)?, Box::new(a));
                self.stack.push(Expr::AddrOf(Box::new(cast)));
            }
            Isinst => {
                let a = self.pop(at)?;
                self.stack.push(Expr::As(Self::token(insn)?, Box::new(a)));
            }
            OpCode::Box => {
                // Boxing is implicit in C#.
            }
            Throw => {
                let v = self.pop(at)?;
                return Ok(Some(Term::Throw(Some(v))));
            }
            Rethrow => return Ok(Some(Term::Throw(None))),
            Ldfld | Ldflda => {
                let obj = self.pop(at)?;
                let field = Expr::Field {
                    field: Self::token(insn)?,
                    target: Some(Box::new(strip_addr(obj))),
                };
                self.stack.push(if insn.opcode == Ldflda {
                    Expr::AddrOf(Box::new(field))
                } else {
                    field
                });
            }
            Ldsfld | Ldsflda => {
                let field = Expr::Field {
                    field: Self::token(insn)?,
                    target: None,
                };
                self.stack.push(if insn.opcode == Ldsflda {
                    Expr::AddrOf(Box::new(field))
                } else {
                    field
                });
            }
            Stfld => {
                let v = self.pop(at)?;
                let obj = self.pop(at)?;
                let token = Self::token(insn)?;
                let ty = field_type(&token);
                let target = Expr::Field {
                    field: token,
                    target: Some(Box::new(strip_addr(obj))),
                };
                self.store(target, v, ty, end);
            }
            Stsfld => {
                let v = self.pop(at)?;
                let token = Self::token(insn)?;
                let ty = field_type(&token);
                self.store(
                    Expr::Field {
                        field: token,
                        target: None,
                    },
                    v,
                    ty,
                    end,
                );
            }
            Newarr => {
                let n = self.pop(at)?;
                self.stack
                    .push(Expr::NewArr(Self::token(insn)?, Box::new(n)));
            }
            Ldlen => {
                let a = self.pop(at)?;
                self.stack.push(Expr::Len(Box::new(a)));
            }
            Ldelema | Ldelem_I1 | Ldelem_U1 | Ldelem_I2 | Ldelem_U2 | Ldelem_I4 | Ldelem_U4
            | Ldelem_I8 | Ldelem_I | Ldelem_R4 | Ldelem_R8 | Ldelem_Ref | Ldelem => {
                let i = self.pop(at)?;
                let a = self.pop(at)?;
                let e = Expr::Elem(Box::new(a), Box::new(i));
                self.stack.push(if insn.opcode == Ldelema {
                    Expr::AddrOf(Box::new(e))
                } else {
                    e
                });
            }
            Stelem_I | Stelem_I1 | Stelem_I2 | Stelem_I4 | Stelem_I8 | Stelem_R4 | Stelem_R8
            | Stelem_Ref | Stelem => {
                let v = self.pop(at)?;
                let i = self.pop(at)?;
                let a = self.pop(at)?;
                let target = Expr::Elem(Box::new(a), Box::new(i));
                let ty = self.types.of(&target);
                self.store(target, v, ty, end);
            }
            Ldtoken => self.stack.push(Expr::Token(Self::token(insn)?)),
            Sizeof => self.stack.push(Expr::SizeOf(Self::token(insn)?)),
            Initobj => {
                let a = self.pop(at)?;
                let token = Self::token(insn)?;
                self.store(deref(a), Expr::Default(token), None, end);
            }
            Ldftn => self.stack.push(Expr::FnPtr(Self::token(insn)?)),
            Ldvirtftn => {
                let object = self.pop(at)?;
                if !object.is_pure() {
                    self.emit(StmtKind::Expr(object), end);
                }
                self.stack.push(Expr::FnPtr(Self::token(insn)?));
            }
            Endfinally => return Ok(Some(Term::EndFinally)),
            Endfilter => {
                let v = self.pop(at)?;
                return Ok(Some(Term::EndFilter(v)));
            }
            Localloc => {
                let n = self.pop(at)?;
                self.stack.push(Expr::Unknown("stackalloc", vec![n]));
            }
            Arglist => self.stack.push(Expr::Unknown("arglist", Vec::new())),
            Ckfinite => {
                let a = self.pop(at)?;
                self.stack.push(Expr::Unknown("ckfinite", vec![a]));
            }
            Refanytype | Refanyval | Mkrefany => {
                let a = self.pop(at)?;
                self.stack.push(Expr::Unknown(insn.opcode.name(), vec![a]));
            }
            Cpblk | Initblk => {
                let args = self.pop_n(3, at)?;
                self.emit(StmtKind::Expr(Expr::Unknown(insn.opcode.name(), args)), end);
            }
            Cpobj => {
                let args = self.pop_n(2, at)?;
                self.emit(StmtKind::Expr(Expr::Unknown("cpobj", args)), end);
            }
            // Macro forms never reach here: `normalize` expands them.
            other => return Err(format!("unexpected {other}")),
        }
        Ok(None)
    }
}

/// `*&x` is `x`.
fn deref(a: Expr) -> Expr {
    match a {
        Expr::AddrOf(inner) => *inner,
        a => Expr::Deref(Box::new(a)),
    }
}

/// A field's target written without `&`: value-type fields are reached
/// through an address.
fn strip_addr(e: Expr) -> Expr {
    match e {
        Expr::AddrOf(inner) => *inner,
        e => e,
    }
}

struct BlockMap<'a> {
    cfg: &'a Cfg,
}

impl BlockMap<'_> {
    /// The block starting at instruction `insn`; an error past the end,
    /// where a conditional branch or `switch` ending the body falls through to.
    fn block_of(&self, insn: usize) -> Result<usize, String> {
        self.cfg
            .block_of
            .get(insn)
            .copied()
            .ok_or_else(|| format!("control falls off the end of the body at {insn}"))
    }
}

/// Lifts every reachable block of `body` (already normalized into `insns`).
pub(crate) fn lift(
    method: &Method,
    body: &MethodBody,
    insns: &[Instruction],
    cfg: &Cfg,
    offsets: &[u32],
) -> Result<Lifted, String> {
    let returns_value = !method.signature.ret.is_void();
    let (depths, exception_entry) = entry_depths(insns, body, cfg, returns_value)?;
    let max_depth = depths.iter().flatten().copied().max().unwrap_or(0);

    // Slot `i` of block `b` is key `b * width + i`; slots joined by an edge
    // (the successors of one block) share a temp.
    let width = max_depth + 1;
    let mut uf = UnionFind((0..cfg.blocks.len() * width).collect());
    for block in &cfg.blocks {
        let mut succs = block.succs.iter();
        let Some(&first) = succs.next() else { continue };
        let d = depths[first].unwrap_or(0);
        for &s in succs {
            for i in 0..d.min(depths[s].unwrap_or(0)) {
                uf.union(first * width + i, s * width + i);
            }
        }
    }
    let mut temp_ids: HashMap<usize, u32> = HashMap::new();
    let mut slot_temp = |uf: &mut UnionFind, b: usize, i: usize| -> u32 {
        let root = uf.find(b * width + i);
        let n = temp_ids.len() as u32;
        *temp_ids.entry(root).or_insert(n)
    };
    // Assign ids up front so spill temps can be numbered after them.
    let mut entry_temps: Vec<Vec<u32>> = Vec::with_capacity(cfg.blocks.len());
    for (b, d) in depths.iter().enumerate() {
        let d = d.unwrap_or(0);
        entry_temps.push((0..d).map(|i| slot_temp(&mut uf, b, i)).collect());
    }

    let mut lifter = Lifter {
        types: Types {
            method,
            locals: &body.locals,
            temps: HashMap::new(),
        },
        returns_value,
        offsets,
        stack: Vec::new(),
        stmts: Vec::new(),
        next_temp: temp_ids.len() as u32,
        stmt_start: 0,
        constrained: false,
    };
    let map = BlockMap { cfg };
    let mut blocks = Vec::with_capacity(cfg.blocks.len());
    for (b, block) in cfg.blocks.iter().enumerate() {
        if depths[b].is_none() {
            blocks.push(None);
            continue;
        }
        lifter.stack = if exception_entry[b] {
            vec![Expr::Exception]
        } else {
            entry_temps[b].iter().map(|&t| Expr::Temp(t)).collect()
        };
        lifter.stmts = Vec::new();
        lifter.stmt_start = offsets[block.start];
        lifter.constrained = false;
        let mut term = None;
        for (at, insn) in insns.iter().enumerate().take(block.end).skip(block.start) {
            if let Some(t) = lifter.step(insn, at, &map)? {
                term = Some(t);
            }
            let pushes = stack_effect(insn, returns_value).1 > 0;
            if pushes
                && lifter
                    .stack
                    .last()
                    .is_some_and(|e| !e.within_nesting_limit())
            {
                return Err(too_deep("expression", MAX_EXPRESSION_NESTING));
            }
        }
        let term = match term {
            Some(t) => t,
            None => match block.succs.first() {
                Some(&next) => Term::Goto(next),
                None => Term::End,
            },
        };
        let term_il = lifter.stmt_start..offsets[block.end];

        // Hand values still on the stack to the successors.
        if let Some(&first) = block.succs.first() {
            if !matches!(term, Term::Leave(_)) && !lifter.stack.is_empty() {
                let stack = std::mem::take(&mut lifter.stack);
                for (i, v) in stack.into_iter().enumerate() {
                    let Some(&t) = entry_temps[first].get(i) else {
                        break;
                    };
                    if v == Expr::Temp(t) {
                        continue;
                    }
                    if let Some(ty) = lifter.types.of(&v) {
                        lifter.types.temps.entry(t).or_insert(ty);
                    }
                    lifter.stmts.push(Stmt::new(
                        StmtKind::Expr(Expr::assign(Expr::Temp(t), v)),
                        Some(term_il.clone()),
                    ));
                }
            }
        }
        blocks.push(Some(BlockCode {
            stmts: std::mem::take(&mut lifter.stmts),
            term,
            term_il,
            offset: offsets[block.start],
        }));
    }
    Ok(Lifted {
        blocks,
        temp_types: lifter.types.temps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::{
        csharp::decompile::normalize::normalize,
        il::{instruction_offsets, Label},
        md::streams::tables_stream::MethodFlags,
        signature::MethodSig,
    };

    fn lift_body(method: &Method, body: &MethodBody) -> Lifted {
        let insns = normalize(&body.instructions);
        let cfg = Cfg::build(&insns, &body.exception_handlers).unwrap();
        let offsets = instruction_offsets(&body.instructions);
        lift(method, body, &insns, &cfg, &offsets).unwrap()
    }

    fn static_method(ret: TypeSig, params: Vec<TypeSig>) -> Method {
        Method::new(
            MethodFlags::Public | MethodFlags::Static,
            "M",
            MethodSig::new_static(ret, params),
        )
    }

    #[test]
    fn builds_expression_trees() {
        // return (a + b) * 2;
        let body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0),
                Instruction::ldarg(1),
                Instruction::simple(OpCode::Add),
                Instruction::ldc_i4(2),
                Instruction::simple(OpCode::Mul),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let m = static_method(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]);
        let lifted = lift_body(&m, &body);
        let block = lifted.blocks[0].as_ref().unwrap();
        assert!(block.stmts.is_empty());
        assert_eq!(
            block.term,
            Term::Return(Some(Expr::binary(
                BinOp::Mul,
                Expr::binary(BinOp::Add, Expr::Arg(0), Expr::Arg(1)),
                Expr::i4(2)
            )))
        );
    }

    #[test]
    fn spills_values_a_store_changes() {
        // push x; x = 5; return old x  (`return x++`-like order)
        let body = MethodBody {
            locals: vec![TypeSig::INT32],
            instructions: vec![
                Instruction::ldloc(0),
                Instruction::ldc_i4(5),
                Instruction::stloc(0),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let m = static_method(TypeSig::INT32, vec![]);
        let block = lift_body(&m, &body).blocks[0].clone().unwrap();
        let kinds: Vec<StmtKind> = block.stmts.into_iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                StmtKind::Expr(Expr::assign(Expr::Temp(0), Expr::Local(0))),
                StmtKind::Expr(Expr::assign(Expr::Local(0), Expr::i4(5))),
            ]
        );
        assert_eq!(block.term, Term::Return(Some(Expr::Temp(0))));
    }

    #[test]
    fn joins_stack_values_through_temps() {
        // return a ? 1 : 2;  as branches that leave a value on the stack
        let body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0),                                         // 0
                Instruction::new(OpCode::Brtrue_S, Operand::Target(Label(4))), // 1
                Instruction::ldc_i4(2),                                        // 2
                Instruction::new(OpCode::Br_S, Operand::Target(Label(5))),     // 3
                Instruction::ldc_i4(1),                                        // 4
                Instruction::ret(),                                            // 5
            ],
            ..Default::default()
        };
        let m = static_method(TypeSig::INT32, vec![TypeSig::BOOL]);
        let lifted = lift_body(&m, &body);
        let b0 = lifted.blocks[0].as_ref().unwrap();
        assert_eq!(b0.term, Term::Cond(Expr::Arg(0), 2, 1));
        let b1 = lifted.blocks[1].as_ref().unwrap();
        let b2 = lifted.blocks[2].as_ref().unwrap();
        let b3 = lifted.blocks[3].as_ref().unwrap();
        assert_eq!(
            b1.stmts[0].kind,
            StmtKind::Expr(Expr::assign(Expr::Temp(0), Expr::i4(2)))
        );
        assert_eq!(
            b2.stmts[0].kind,
            StmtKind::Expr(Expr::assign(Expr::Temp(0), Expr::i4(1)))
        );
        assert_eq!(b3.term, Term::Return(Some(Expr::Temp(0))));
    }

    #[test]
    fn types_literals_and_conditions() {
        // static bool M(object o) { if (o == null) return false; return true; }
        let body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0),
                Instruction::new(OpCode::Brtrue_S, Operand::Target(Label(4))),
                Instruction::ldc_i4(0),
                Instruction::ret(),
                Instruction::ldc_i4(1),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let m = static_method(TypeSig::BOOL, vec![TypeSig::OBJECT]);
        let lifted = lift_body(&m, &body);
        let b0 = lifted.blocks[0].as_ref().unwrap();
        assert_eq!(
            b0.term,
            Term::Cond(
                Expr::binary(BinOp::Ne, Expr::Arg(0), Expr::Const(Const::Null)),
                2,
                1
            )
        );
        let b1 = lifted.blocks[1].as_ref().unwrap();
        assert_eq!(b1.term, Term::Return(Some(Expr::Const(Const::Bool(false)))));
    }
}
