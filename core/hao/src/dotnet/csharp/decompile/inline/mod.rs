//! Stage 4: tidies the structured statements.
//!
//! - Stack temps stored once and read once in the next statement are
//!   inlined, unless that would reorder side effects.
//! - Array initializers, `x++`/`++x` in expressions, and `x = e; return x;`
//!   collapse.
//! - `get_X()`/`set_X(v)` become properties, `add_X`/`remove_X` events,
//!   `op_*` calls operators and `string.Concat` `+`.
//! - `x = x op y` becomes `x op= y` or `x++`.
//! - Loops become `for`, `foreach` (arrays and enumerators) and `try/finally`
//!   around `Dispose` becomes `using`.

mod collapse;
mod loops;
mod returns;
mod sugar;
mod temps;

use collapse::{array_initializers, increments_in_expressions, return_locals};
use loops::loops;
use returns::{bool_returns, drop_trailing_return, invert_continues};
use sugar::{compound_assignments, sugar};
use temps::{inline_temps, retype};

use super::{ast::Stmt, types::Types};

/// Runs every pass over `stmts`.
pub(crate) fn run(stmts: &mut Vec<Stmt>, types: &Types) {
    for _ in 0..3 {
        retype(stmts, types);
        inline_temps(stmts);
        array_initializers(stmts);
        increments_in_expressions(stmts);
        return_locals(stmts);
    }
    sugar(stmts, types);
    inline_temps(stmts);
    compound_assignments(stmts);
    loops(stmts);
    bool_returns(stmts, types);
    invert_continues(stmts);
    drop_trailing_return(stmts);
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::ast::{BinOp, Expr, StmtKind};
    use super::*;
    use crate::dotnet::{
        csharp::decompile::structure::tests::structured,
        entries::Method,
        il::{Instruction, Label, MethodBody, OpCode, Operand},
        md::streams::tables_stream::MethodFlags,
        signature::{MethodSig, TypeSig},
    };

    fn run_on(body: &MethodBody, params: Vec<TypeSig>, ret: TypeSig) -> Vec<Stmt> {
        let mut stmts = structured(body, params.clone(), ret.clone());
        let m = Method::new(
            MethodFlags::Public | MethodFlags::Static,
            "M",
            MethodSig::new_static(ret, params),
        );
        let types = Types {
            method: &m,
            locals: &body.locals,
            temps: HashMap::new(),
        };
        run(&mut stmts, &types);
        stmts
    }

    fn br(op: OpCode, to: usize) -> Instruction {
        Instruction::new(op, Operand::Target(Label(to)))
    }

    #[test]
    fn for_loop_with_increment_and_compound_assignment() {
        // int s = 0; for (int i = 0; i < n; i++) s += i; return s;
        let body = MethodBody {
            locals: vec![TypeSig::INT32, TypeSig::INT32],
            instructions: vec![
                Instruction::ldc_i4(0),           // 0
                Instruction::stloc(0),            // 1
                Instruction::ldc_i4(0),           // 2
                Instruction::stloc(1),            // 3
                br(OpCode::Br, 13),               // 4
                Instruction::ldloc(0),            // 5
                Instruction::ldloc(1),            // 6
                Instruction::simple(OpCode::Add), // 7
                Instruction::stloc(0),            // 8
                Instruction::ldloc(1),            // 9
                Instruction::ldc_i4(1),           // 10
                Instruction::simple(OpCode::Add), // 11
                Instruction::stloc(1),            // 12
                Instruction::ldloc(1),            // 13
                Instruction::ldarg(0),            // 14
                br(OpCode::Blt, 5),               // 15
                Instruction::ldloc(0),            // 16
                Instruction::ret(),               // 17
            ],
            ..Default::default()
        };
        let stmts = run_on(&body, vec![TypeSig::INT32], TypeSig::INT32);
        let kinds: Vec<&StmtKind> = stmts.iter().map(|s| &s.kind).collect();
        assert_eq!(kinds.len(), 3, "{stmts:#?}");
        let StmtKind::For { step, body, .. } = kinds[1] else {
            panic!("{stmts:#?}")
        };
        assert_eq!(
            *step,
            Some(Expr::IncDec {
                pre: false,
                inc: true,
                target: Box::new(Expr::Local(1))
            })
        );
        assert_eq!(
            body[0].kind,
            StmtKind::Expr(Expr::Compound(
                BinOp::Add,
                Box::new(Expr::Local(0)),
                Box::new(Expr::Local(1))
            ))
        );
    }

    #[test]
    fn inlines_ternary_temp_and_return_local() {
        // int x = a ? 1 : 2; return x;
        let body = MethodBody {
            locals: vec![TypeSig::INT32],
            instructions: vec![
                Instruction::ldarg(0),
                br(OpCode::Brtrue, 4),
                Instruction::ldc_i4(2),
                br(OpCode::Br, 5),
                Instruction::ldc_i4(1),
                Instruction::stloc(0),
                Instruction::ldloc(0),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let stmts = run_on(&body, vec![TypeSig::BOOL], TypeSig::INT32);
        assert_eq!(stmts.len(), 1, "{stmts:#?}");
        assert_eq!(
            stmts[0].kind,
            StmtKind::Return(Some(Expr::Ternary(
                Box::new(Expr::Arg(0)),
                Box::new(Expr::i4(1)),
                Box::new(Expr::i4(2))
            )))
        );
    }

    #[test]
    fn bool_ternaries_become_logic() {
        // return a ? b : false;  =>  return a && b;
        let body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0),
                br(OpCode::Brfalse, 4),
                Instruction::ldarg(1),
                br(OpCode::Br, 5),
                Instruction::ldc_i4(0),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let stmts = run_on(&body, vec![TypeSig::BOOL, TypeSig::BOOL], TypeSig::BOOL);
        assert_eq!(
            stmts[0].kind,
            StmtKind::Return(Some(Expr::binary(
                BinOp::AndAlso,
                Expr::Arg(0),
                Expr::Arg(1)
            )))
        );
    }
}
