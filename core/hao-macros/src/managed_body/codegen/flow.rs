//! Where the statements being lowered sit in the body's control flow: which
//! jumps out of them are plain branches, which must `leave` a protected
//! region, and which are not allowed at all.

use proc_macro2::{Span, TokenStream};
use quote::quote;

use super::ctx::LowerCtx;

/// How a `break;`/`continue;` reaches the loop it belongs to.
#[derive(Clone, Copy)]
enum LoopReach {
    /// There is no enclosing loop.
    NoLoop,
    /// The loop is in the same protected region: a branch.
    Branch,
    /// A `try` or `catch` block lies between: a `leave`.
    Leave,
    /// A `finally` or `fault` block lies between, which a jump cannot leave.
    Blocked,
}

/// The control-flow position of a block of statements.
#[derive(Clone, Copy)]
pub(super) struct Flow {
    /// Whether the block is inside a `try` or a handler, which `return` exits
    /// with `leave`.
    protected: bool,
    enclosing_loop: LoopReach,
    /// Whether the block is inside a `catch` handler, where `throw;` rethrows.
    in_catch: bool,
    /// Whether the block is inside a `finally` or `fault` block, which
    /// `return` cannot leave.
    in_cleanup: bool,
}

impl Flow {
    /// The body's top-level statements; `protected` when the whole body is
    /// wrapped in a `try`.
    pub(super) fn body(protected: bool) -> Self {
        Self {
            protected,
            enclosing_loop: LoopReach::NoLoop,
            in_catch: false,
            in_cleanup: false,
        }
    }

    /// The body of a loop nested here.
    pub(super) fn loop_body(self) -> Self {
        Self {
            enclosing_loop: LoopReach::Branch,
            ..self
        }
    }

    /// The `try` block of a `try` statement nested here.
    pub(super) fn try_block(self) -> Self {
        Self {
            protected: true,
            enclosing_loop: match self.enclosing_loop {
                LoopReach::NoLoop => LoopReach::NoLoop,
                LoopReach::Branch | LoopReach::Leave => LoopReach::Leave,
                LoopReach::Blocked => LoopReach::Blocked,
            },
            ..self
        }
    }

    /// A `catch` block of a `try` statement nested here.
    pub(super) fn catch_block(self) -> Self {
        Self {
            in_catch: true,
            ..self.try_block()
        }
    }

    /// The `finally` or `fault` block of a `try` statement nested here.
    pub(super) fn cleanup_block(self) -> Self {
        Self {
            protected: true,
            enclosing_loop: match self.enclosing_loop {
                LoopReach::NoLoop => LoopReach::NoLoop,
                LoopReach::Branch | LoopReach::Leave | LoopReach::Blocked => LoopReach::Blocked,
            },
            in_catch: false,
            in_cleanup: true,
        }
    }

    /// Whether a bare `throw;` has an exception to rethrow here.
    pub(super) fn in_catch(self) -> bool {
        self.in_catch
    }

    /// The opcode a `return` at `span` jumps to the epilogue with, or `None`
    /// (with an error recorded) where it may not.
    pub(super) fn return_opcode(self, span: Span, ctx: &LowerCtx) -> Option<TokenStream> {
        if self.in_cleanup {
            ctx.error(span, "`return` cannot leave a `finally` or `fault` block");
            return None;
        }
        Some(if self.protected {
            quote!(::hao::dotnet::il::OpCode::Leave)
        } else {
            quote!(::hao::dotnet::il::OpCode::Br)
        })
    }

    /// The opcode the `break;`/`continue;` (`keyword`) at `span` jumps to its
    /// loop with, or `None` (with an error recorded) where it may not.
    pub(super) fn loop_opcode(
        self,
        keyword: &str,
        span: Span,
        ctx: &LowerCtx,
    ) -> Option<TokenStream> {
        match self.enclosing_loop {
            LoopReach::NoLoop => {
                ctx.error(span, format!("`{keyword};` is only valid inside a loop"));
                None
            }
            LoopReach::Blocked => {
                ctx.error(
                    span,
                    format!("`{keyword};` cannot leave a `finally` or `fault` block"),
                );
                None
            }
            LoopReach::Branch => Some(quote!(::hao::dotnet::il::OpCode::Br)),
            LoopReach::Leave => Some(quote!(::hao::dotnet::il::OpCode::Leave)),
        }
    }
}
