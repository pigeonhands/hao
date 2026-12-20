//! Structural traversal of the statement tree: which local a statement declares
//! and which nested blocks it owns. Passes walk through these instead of each
//! hand-rolling the recursion (and each missing a different statement form).

use syn::Ident;

use super::model::Stmt;
use crate::type_token::{Primitive, TypeToken};

impl Stmt {
    /// The local a `let` statement declares, visible to the statements after it
    /// in the same block. (A `for` loop's element is scoped to its body, so the
    /// loop itself declares nothing in the enclosing block.)
    pub(crate) fn declared_local(&self) -> Option<(&Ident, TypeToken)> {
        match self {
            Stmt::LetStr { dst, ty, .. }
            | Stmt::LetRecvCall { dst, ty, .. }
            | Stmt::LetCall { dst, ty, .. }
            | Stmt::LetRaw { dst, ty, .. }
            | Stmt::LetArrayIndex { dst, ty, .. }
            | Stmt::LetArrayAlloc { dst, ty, .. }
            | Stmt::LetBox { dst, ty, .. }
            | Stmt::LetCast { dst, ty, .. }
            | Stmt::LetTypeof { dst, ty, .. }
            | Stmt::LetBoxedParams { dst, ty }
            | Stmt::LetConst { dst, ty, .. }
            | Stmt::LetBinop { dst, ty, .. }
            | Stmt::LetField { dst, ty, .. }
            | Stmt::LetFieldAddr { dst, ty, .. }
            | Stmt::LetStaticField { dst, ty, .. }
            | Stmt::Construct { dst, ty, .. }
            | Stmt::LetNewObj { dst, ty, .. } => Some((dst, ty.clone())),
            Stmt::LetLen { dst, .. } => Some((dst, TypeToken::Primitive(Primitive::I32))),
            Stmt::InitArray { .. }
            | Stmt::StaticFieldStore { .. }
            | Stmt::StaticFieldStoreBinop { .. }
            | Stmt::FieldStore { .. }
            | Stmt::FieldStoreBinop { .. }
            | Stmt::SetResult(_)
            | Stmt::ReturnValue(_)
            | Stmt::DiscardRecvCall { .. }
            | Stmt::DiscardCall { .. }
            | Stmt::Return
            | Stmt::Continue
            | Stmt::Assign { .. }
            | Stmt::For { .. }
            | Stmt::Loop { .. }
            | Stmt::While { .. }
            | Stmt::Switch { .. }
            | Stmt::If { .. }
            | Stmt::Raw { .. }
            | Stmt::AssignRecvCall { .. }
            | Stmt::AssignCall { .. }
            | Stmt::AssignArrayIndex { .. }
            | Stmt::AssignBinop { .. }
            | Stmt::Compound { .. }
            | Stmt::ArrayStore { .. }
            | Stmt::VoidRecvCall { .. }
            | Stmt::VoidCall { .. } => None,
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
            Stmt::LetStr { .. }
            | Stmt::LetLen { .. }
            | Stmt::LetRecvCall { .. }
            | Stmt::LetCall { .. }
            | Stmt::LetRaw { .. }
            | Stmt::LetArrayIndex { .. }
            | Stmt::LetArrayAlloc { .. }
            | Stmt::LetBox { .. }
            | Stmt::LetCast { .. }
            | Stmt::LetTypeof { .. }
            | Stmt::LetBoxedParams { .. }
            | Stmt::InitArray { .. }
            | Stmt::LetConst { .. }
            | Stmt::LetBinop { .. }
            | Stmt::LetField { .. }
            | Stmt::LetFieldAddr { .. }
            | Stmt::LetStaticField { .. }
            | Stmt::StaticFieldStore { .. }
            | Stmt::StaticFieldStoreBinop { .. }
            | Stmt::FieldStore { .. }
            | Stmt::FieldStoreBinop { .. }
            | Stmt::Construct { .. }
            | Stmt::LetNewObj { .. }
            | Stmt::SetResult(_)
            | Stmt::ReturnValue(_)
            | Stmt::DiscardRecvCall { .. }
            | Stmt::DiscardCall { .. }
            | Stmt::Return
            | Stmt::Continue
            | Stmt::Assign { .. }
            | Stmt::Raw { .. }
            | Stmt::AssignRecvCall { .. }
            | Stmt::AssignCall { .. }
            | Stmt::AssignArrayIndex { .. }
            | Stmt::AssignBinop { .. }
            | Stmt::Compound { .. }
            | Stmt::ArrayStore { .. }
            | Stmt::VoidRecvCall { .. }
            | Stmt::VoidCall { .. } => Vec::new(),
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
