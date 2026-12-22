//! Structural traversal of the statement tree: which local a statement declares
//! and which nested blocks it owns. Passes walk through these instead of each
//! hand-rolling the recursion (and each missing a different statement form).

use syn::Ident;

use super::model::{Stmt, Target};
use crate::type_token::TypeToken;

impl Stmt {
    /// The local a `let` statement declares, visible to the statements after it
    /// in the same block. (A `for` loop's element is scoped to its body, so the
    /// loop itself declares nothing in the enclosing block.)
    pub(crate) fn declared_local(&self) -> Option<(&Ident, TypeToken)> {
        match self {
            Stmt::Bind { target, .. } => match target {
                Target::Let { dst, ty } => Some((dst, (**ty).clone())),
                Target::Local(_)
                | Target::Field { .. }
                | Target::Static { .. }
                | Target::Elem { .. }
                | Target::Result
                | Target::Discard
                | Target::Effect => None,
            },
            Stmt::Construct { dst, ty, .. } => Some((dst, ty.clone())),
            Stmt::InitArray { .. }
            | Stmt::Return(_)
            | Stmt::Continue(_)
            | Stmt::For { .. }
            | Stmt::Loop { .. }
            | Stmt::While { .. }
            | Stmt::Switch { .. }
            | Stmt::If { .. }
            | Stmt::Raw { .. } => None,
        }
    }

    /// The nested statement blocks this statement owns, in source order. Each
    /// block is its own scope.
    pub(crate) fn blocks(&self) -> Vec<&[Stmt]> {
        match self {
            Stmt::For { body, .. } | Stmt::Loop { body } | Stmt::While { body, .. } => {
                vec![body]
            }
            Stmt::Switch { cases, default, .. } => cases
                .iter()
                .map(Vec::as_slice)
                .chain([default.as_slice()])
                .collect(),
            Stmt::If { then, els, .. } => {
                let mut blocks = vec![then.as_slice()];
                if let Some(els) = els {
                    blocks.push(els);
                }
                blocks
            }
            Stmt::Bind { .. }
            | Stmt::Construct { .. }
            | Stmt::InitArray { .. }
            | Stmt::Return(_)
            | Stmt::Continue(_)
            | Stmt::Raw { .. } => Vec::new(),
        }
    }

    /// Visit every statement of `stmts`, nested blocks included, outer first.
    pub(crate) fn walk<'a>(stmts: &'a [Stmt], visit: &mut impl FnMut(&'a Stmt)) {
        for s in stmts {
            visit(s);
            for block in s.blocks() {
                Stmt::walk(block, visit);
            }
        }
    }
}
