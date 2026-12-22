//! What a run reports: the [`VmReport`] of what it ran into, and the
//! [`VmError`] that says why it gave no value.

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::WellKnownMethod;

#[cfg(doc)]
use super::{run_method_explained, Host, Run, VmLimits};
use super::{Limit, StaticsUsed};
use crate::purity::Impurity;
use crate::value::Value;
#[cfg(doc)]
use crate::{Intrinsic, OnMissing, Purity, Vm};

/// What the interpreter collected about why a run produced no foldable value.
#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct VmReport {
    /// BCL methods called that no intrinsics handler took, each once, in the
    /// order first encountered, and at most [`MAX_UNMODELED_CALLS`] of them.
    /// The first is usually the thing to implement next.
    pub unmodeled_calls: Vec<UnmodeledCall>,
    /// A debugger stopped the run.
    pub stopped: bool,
    /// Total instructions executed so far — cumulative across nested calls, so
    /// this is what the step budget ([`VmLimits::steps`]) is checked against.
    pub steps: usize,
    /// Heap bytes allocated so far, cumulative across nested calls: what the
    /// heap budget ([`VmLimits::heap_bytes`]) is checked against.
    pub heap_bytes: usize,
    /// Set when the run bailed on a resource limit (see [`VmError::LimitExceeded`]).
    pub limit_hit: Option<Limit>,
    /// Set when the run reached an opcode the installed [`Vm`] disables (no
    /// registered handle) — recorded whatever the [`OnMissing`] policy, so even a
    /// silent bail says which opcode stopped it.
    pub missing: Option<OpCode>,
    /// Set when the run reached an opcode the VM doesn't model, which stops
    /// it. Every opcode of ECMA-335 is modeled, so this is only for one a
    /// newer decoder knows. Only a callee's body can hold one: an entry body
    /// with one isn't interpretable.
    pub not_modeled: Option<OpCode>,
    /// Set when an exception left the method no handler caught, described as
    /// `System.FormatException: bad input`.
    pub thrown: Option<String>,
    /// The exception [`thrown`](Self::thrown) describes, as a `catch` in the
    /// run would have received it: a modeled BCL exception, or an instance of
    /// an in-module exception class.
    #[cfg_attr(feature = "reflect", facet(opaque))]
    pub exception: Option<Value>,
    /// Things the run did that are allowed but likely mistakes, in the order
    /// encountered. They don't stop the run.
    pub warnings: Vec<VmWarning>,
    /// Where the run stopped: the first instruction that couldn't be
    /// interpreted, in the innermost frame (its callers stop because it did).
    pub stop: Option<Box<StopSite>>,
    /// Set when the run was refused something its [`Purity`] rules out, or
    /// wrote a static with no [static store](Run::statics) to keep it.
    pub impurity: Option<Box<Impurity>>,
    /// The static fields the run read and the types it used, when it was
    /// asked to keep them ([`VmOptions::record_statics`](super::VmOptions::record_statics)); `None` otherwise.
    #[cfg_attr(feature = "reflect", facet(opaque))]
    pub statics: Option<Box<StaticsUsed>>,
}

/// The most distinct calls [`VmReport::unmodeled_calls`] records: a run that
/// makes more is reporting the same gap many ways.
pub const MAX_UNMODELED_CALLS: usize = 64;

impl VmReport {
    /// Records a call no handler took, unless it is already recorded or the
    /// list is full.
    pub(crate) fn record_unmodeled(&mut self, callee: UnmodeledCall) {
        if self.unmodeled_calls.len() < MAX_UNMODELED_CALLS
            && !self.unmodeled_calls.contains(&callee)
        {
            self.unmodeled_calls.push(callee);
        }
    }
}

/// The instruction a run stopped on (see [`VmReport::stop`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct StopSite {
    /// The method it is in, as `Namespace.Type::Name`; empty for a body run
    /// without a method.
    pub method: String,
    /// Its index in the method body's instructions.
    pub index: usize,
    /// Its opcode.
    pub opcode: OpCode,
    /// For an instruction that names a member (`call`, `newobj`, `ldfld`,
    /// `ldsfld`, …), that member as `Namespace.Type::Name`: the call that
    /// couldn't be run, or the field that couldn't be read.
    pub callee: Option<String>,
}

impl StopSite {
    pub(super) fn at(method: Option<&Entry<Method>>, index: usize, insn: &Instruction) -> Self {
        let callee = match &insn.operand {
            Operand::Token(token) => Some(token.display_name()),
            _ => None,
        };
        StopSite {
            method: method.map_or_else(String::new, |m| {
                MemberToken::Method(m.clone()).display_name()
            }),
            index,
            opcode: insn.opcode,
            callee,
        }
    }
}

impl std::fmt::Display for StopSite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} [{}] {:?}", self.method, self.index, self.opcode)?;
        match &self.callee {
            Some(callee) => write!(f, " {callee}"),
            None => Ok(()),
        }
    }
}

/// A BCL call the run had no model for (see [`VmReport::unmodeled_calls`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
#[non_exhaustive]
pub enum UnmodeledCall {
    /// A catalog method the intrinsics handler answered
    /// [`Unhandled`](crate::Intrinsic::Unhandled) for.
    WellKnown(WellKnownMethod),
    /// A method outside the catalog, as `Namespace.Type::Name`.
    Other(String),
}

impl std::fmt::Display for UnmodeledCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnmodeledCall::WellKnown(method) => write_method(f, method),
            UnmodeledCall::Other(name) => f.write_str(name),
        }
    }
}

/// Writes a catalog method as `Namespace.Type::Name`.
fn write_method(f: &mut std::fmt::Formatter<'_>, method: &WellKnownMethod) -> std::fmt::Result {
    let (namespace, name) = method.declaring().full_name();
    write!(f, "{namespace}.{name}::{}", method.method_name())
}

/// Something a run did that is allowed but likely a mistake (see
/// [`VmReport::warnings`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[non_exhaustive]
pub enum VmWarning {
    /// An intrinsics handler left the stack at a depth the call's signature
    /// doesn't account for: it popped more or fewer values than the call's
    /// arguments, or pushed when it answered with a value. The run carried on
    /// with the stack as the handler left it.
    IntrinsicStackDepth {
        /// The called method.
        method: WellKnownMethod,
        /// The depth the answer should have left.
        expected: usize,
        /// The depth it left.
        actual: usize,
    },
    /// An intrinsics handler answered [`Intrinsic::Unhandled`] after calling
    /// back into the run (a delegate, an override), whose effects can't be
    /// undone: the call then ran as unmodeled on top of them.
    UnhandledAfterCallback {
        /// The called method.
        method: WellKnownMethod,
    },
}

impl std::fmt::Display for VmWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VmWarning::IntrinsicStackDepth {
                method,
                expected,
                actual,
            } => {
                f.write_str("intrinsic for ")?;
                write_method(f, method)?;
                write!(f, " left the stack at depth {actual}, expected {expected}")
            }
            VmWarning::UnhandledAfterCallback { method } => {
                f.write_str("intrinsic for ")?;
                write_method(f, method)?;
                f.write_str(" declined the call after calling back into the run")
            }
        }
    }
}

/// Why [`run_method_explained`] could not fold a concrete value.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum VmError {
    /// The body uses IL outside the interpretable subset.
    NotInterpretable,
    /// Interpretation bailed or left only an `Unknown` value; `report` lists the
    /// unmodeled calls encountered along the way.
    Unresolved(Box<VmReport>),
    /// A debugger ([`Host::debug`]) stopped the run.
    Stopped,
    /// The run exceeded a resource limit (non-terminating loop, runaway
    /// recursion, or an oversized allocation) — bounded work on hostile input.
    LimitExceeded(Limit),
    /// The run reached an opcode the installed [`Vm`] disables, under the
    /// [`OnMissing::Error`] policy. Carries the offending opcode.
    MissingCapability(OpCode),
    /// The run reached an opcode the VM doesn't model (see
    /// [`VmReport::not_modeled`]).
    NotModeled(OpCode),
    /// The method threw an exception it doesn't catch.
    Threw {
        /// The exception as `System.FormatException: bad input`.
        description: String,
        /// The exception itself (see [`VmReport::exception`]).
        exception: Value,
    },
    /// The run was refused something its [`Purity`] rules out, or wrote a
    /// static with no store to keep it (see [`VmReport::impurity`]).
    Impure(Impurity),
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VmError::NotInterpretable => f.write_str("method is not interpretable"),
            VmError::Stopped => f.write_str("stopped by the debugger"),
            VmError::LimitExceeded(limit) => match limit {
                Limit::Steps => f.write_str("exceeded the step budget"),
                Limit::CallDepth => f.write_str("exceeded the call-depth limit"),
                Limit::ArrayLen => f.write_str("exceeded the array-length limit"),
                Limit::HeapBytes => f.write_str("exceeded the heap budget"),
            },
            VmError::Threw { description, .. } => write!(f, "threw {description}"),
            VmError::Impure(impurity) => write!(f, "not pure: {impurity}"),
            VmError::MissingCapability(op) => {
                write!(f, "opcode `{op}` is not enabled in this VM")
            }
            VmError::NotModeled(op) => write!(f, "opcode `{op}` is not modeled"),
            VmError::Unresolved(r) if r.unmodeled_calls.is_empty() => {
                f.write_str("could not fold a concrete value")
            }
            VmError::Unresolved(r) => {
                write!(
                    f,
                    "unimplemented intrinsic(s): {}",
                    r.unmodeled_calls
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        }
    }
}

impl std::error::Error for VmError {}

/// The callee of a call no handler models, as [`VmReport::unmodeled_calls`]
/// records it.
pub(crate) fn unmodeled_callee(token: &MemberToken) -> UnmodeledCall {
    unmodeled_callee_of(token, token.well_known_method())
}

/// [`unmodeled_callee`] of a token already looked up in the catalog.
pub(crate) fn unmodeled_callee_of(
    token: &MemberToken,
    well_known: Option<WellKnownMethod>,
) -> UnmodeledCall {
    match well_known {
        Some(method) => UnmodeledCall::WellKnown(method),
        None => UnmodeledCall::Other(token.display_name()),
    }
}
