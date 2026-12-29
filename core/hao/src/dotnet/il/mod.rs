//! CIL method bodies (ECMA-335 II.25.4, III): reading, editing and building them.
//!
//! A method's code is a [`MethodBody`]: a list of [`Instruction`]s (an
//! [`OpCode`] plus an [`Operand`]), its local variable types and its exception
//! handlers. Branches target instruction indices ([`Label`]), so a body can be
//! edited freely; byte offsets, short/long branch forms and `max_stack` are
//! worked out when the module is written.
//!
//! [`Emitter`] builds a body, resolving forward branches and `try` blocks. This
//! one computes `x * x` through a local:
//!
//! ```
//! use hao::dotnet::{
//!     il::{Emitter, OpCode},
//!     signature::TypeSig,
//! };
//!
//! let mut e = Emitter::new();
//! let square = e.declare_local(TypeSig::INT32);
//! e.ldarg(0).ldarg(0).op(OpCode::Mul).stloc(square);
//! e.ldloc(square).ret();
//! let body = e.finish();
//!
//! assert_eq!(body.locals, [TypeSig::INT32]);
//! let code: Vec<String> = body.instructions.iter().map(|i| i.opcode.to_string()).collect();
//! assert_eq!(code, ["ldarg.0", "ldarg.0", "mul", "stloc.0", "ldloc.0", "ret"]);
//! ```
//!
//! Set it as a method's [`body`](crate::dotnet::entries::Method::body). The
//! [`callchain!`](crate::callchain) and [`managed_body!`](crate::managed_body)
//! macros build common shapes of body declaratively.

mod analysis;
mod body;
mod body_editor;
mod body_insert;
pub mod callchain;
pub mod cfg;
mod constant;
pub mod debug;
mod disassemble;
mod emit;
mod emitter;
mod format;
mod indirect;
mod instruction;
mod macros;
pub mod managed_body;
mod member_access;
mod member_resolve;
mod member_token;
mod opcodes;
mod purity;
mod reader;
mod slots;
mod stack;
mod writer;
mod written_offsets;

pub use crate::callchain;
pub use crate::il_emit;
pub use crate::managed_body;
pub use analysis::{CallArg, Callee};
use body::next_local_index;
pub use body::{ExceptionHandler, HandlerKind, MethodBody};
pub use body_editor::BodyEditor;
pub use callchain::ChainImports;
pub use cfg::BlockGraph;
pub use constant::Const;
pub use debug::{
    CustomDebugInformationKind, Document, DocumentHash, DocumentLanguage, HashAlgorithm,
    LocalScope, LocalVariable, MethodDebug, SequencePoint, SourceSpan,
};
pub(crate) use disassemble::escape_utf16;
pub use emit::{EmitCall, EmitType};
pub use emitter::{EmitLabel, Emitter};
pub use format::{BranchTargetStyle, InstructionFormat, InstructionFormatter};
pub use instruction::{instruction_offsets, Instruction, Label, Operand};
pub use managed_body::{CallKind, ElemKind, ManagedLocal, ManagedMethod};
pub use member_token::MemberToken;
pub use opcodes::*;
pub(crate) use reader::{BodyReader, BodyResolver};
pub use slots::SlotAccess;
pub(crate) use stack::stack_effect;
pub use stack::{compute_max_stack, stack_heights, StackError};
pub(crate) use writer::{body_il_offsets, encode_body, BodyEncoder};
pub use written_offsets::WrittenIlOffsets;
