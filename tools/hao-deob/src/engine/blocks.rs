//! The block graph a deobfuscation pass rewrites: a method body as a
//! [`BlockGraph`] plus what the passes know about the method it came from.
//!
//! Deobfuscation (control-flow restoration, dead-code removal, value recovery)
//! is far easier on a block graph than on a flat instruction list, so the engine
//! converts each [`MethodBody`] into [`Blocks`], rewrites it, and converts back.
//! The graph itself is hao's [`BlockGraph`]: blocks with explicit edges
//! (changed through [`set_targets`](BlockGraph::set_targets),
//! [`set_fall_through`](BlockGraph::set_fall_through) and
//! [`redirect_edge`](BlockGraph::redirect_edge), which keep predecessor lists
//! current), exception regions as block ranges, and branch operands recomputed
//! on [`to_body`](BlockGraph::to_body). [`Blocks`] dereferences to it and adds
//! the method context: the argument types, and which fixpoints over the method
//! stopped at their round limit.

use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use hao::dotnet::entries::{Method, TypeDefOrRef};
pub use hao::dotnet::il::cfg::{
    Block, BlockGraph, BlockId, CfgError, HandlerEntry, HandlerEntryStack, Terminator,
};
use hao::dotnet::il::MethodBody;
use hao::dotnet::signature::TypeSig;

use crate::engine::body_versions::BodyVersions;

/// A method body as a [`BlockGraph`] (which it dereferences to), with the
/// method context the deobfuscation passes read.
#[derive(Debug, Clone)]
pub struct Blocks {
    graph: BlockGraph,
    argument_types: Option<Vec<TypeSig>>,
    body_versions: Option<Rc<BodyVersions>>,
    /// The fixpoints over these blocks that stopped at their round limit.
    round_limits_hit: Vec<&'static str>,
}

/// How many rounds a fixpoint over one method's blocks may take before it
/// stops: far more than any real input needs, so reaching it means the
/// rewrites oscillate (or the input is built to make them), and the method
/// is left as the last round produced. Recorded with
/// [`Blocks::note_round_limit`].
pub const FIXPOINT_ROUND_LIMIT: usize = 64;

impl Blocks {
    /// Builds the block graph for a method body. Fails, like
    /// [`BlockGraph::from_body`], on an empty body, a branch past the end or a
    /// malformed exception handler; such a method is left alone.
    pub fn from_body(body: &MethodBody) -> Result<Self, CfgError> {
        Ok(Self {
            graph: BlockGraph::from_body(body)?,
            argument_types: None,
            body_versions: None,
            round_limits_hit: Vec::new(),
        })
    }

    /// The underlying graph.
    pub fn graph(&self) -> &BlockGraph {
        &self.graph
    }

    /// Records that the fixpoint named `fixpoint` stopped at
    /// [`FIXPOINT_ROUND_LIMIT`] rather than settling.
    pub fn note_round_limit(&mut self, fixpoint: &'static str) {
        if !self.round_limits_hit.contains(&fixpoint) {
            self.round_limits_hit.push(fixpoint);
        }
    }

    /// The fixpoints over these blocks that stopped at their round limit (see
    /// [`note_round_limit`](Self::note_round_limit)).
    pub fn round_limits_hit(&self) -> &[&'static str] {
        &self.round_limits_hit
    }

    /// Records the argument types of the method these blocks belong to (see
    /// [`method_argument_types`]), so block hooks can type its arguments.
    pub fn with_argument_types(mut self, argument_types: Vec<TypeSig>) -> Self {
        self.argument_types = Some(argument_types);
        self
    }

    /// The argument types in `ldarg` numbering (`this` first, for an instance
    /// method), when the method is known: [`from_body`](Self::from_body)
    /// leaves them unknown and
    /// [`with_argument_types`](Self::with_argument_types) records them. A
    /// block hook that needs an argument's type treats `None` as unknown.
    ///
    /// ```
    /// use hao::dotnet::il::Emitter;
    /// use hao::dotnet::signature::TypeSig;
    /// use hao_deob::engine::blocks::Blocks;
    ///
    /// let body = Emitter::build(|e| {
    ///     e.ldarg(0).ret();
    /// });
    /// let blocks = Blocks::from_body(&body).unwrap();
    /// assert!(blocks.argument_types().is_none());
    /// let blocks = blocks.with_argument_types(vec![TypeSig::INT32]);
    /// assert_eq!(blocks.argument_types(), Some(&[TypeSig::INT32][..]));
    /// ```
    pub fn argument_types(&self) -> Option<&[TypeSig]> {
        self.argument_types.as_deref()
    }

    /// Records the count of body rewrites kept by whoever is rewriting the
    /// module these blocks belong to, so a block hook can tell cheaply
    /// whether a result it computed from other methods' bodies still holds.
    pub fn with_body_versions(mut self, body_versions: Rc<BodyVersions>) -> Self {
        self.body_versions = Some(body_versions);
        self
    }

    /// The count of body rewrites recorded with
    /// [`with_body_versions`](Self::with_body_versions), if one was.
    pub fn body_versions(&self) -> Option<&Rc<BodyVersions>> {
        self.body_versions.as_ref()
    }
}

impl Deref for Blocks {
    type Target = BlockGraph;

    fn deref(&self) -> &BlockGraph {
        &self.graph
    }
}

impl DerefMut for Blocks {
    fn deref_mut(&mut self) -> &mut BlockGraph {
        &mut self.graph
    }
}
/// The types of `method`'s arguments in `ldarg` numbering: `this` (a
/// reference to its declaring type, by-ref for a value type) for an instance
/// method, then the declared parameters.
pub fn method_argument_types(method: &Method) -> Vec<TypeSig> {
    let mut types = Vec::with_capacity(method.signature.params.len() + 1);
    if method.signature.has_this() {
        let this = match method.declaring_type.upgrade() {
            Some(owner) => {
                let is_value_type = owner.get().is_value_type();
                let owner = TypeDefOrRef::TypeDef(owner);
                if is_value_type {
                    TypeSig::ByRef(Box::new(TypeSig::ValueType(owner)))
                } else {
                    TypeSig::Class(owner)
                }
            }
            None => TypeSig::OBJECT,
        };
        types.push(this);
    }
    types.extend(method.signature.params.iter().cloned());
    types
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Emitter, MethodBody};

    #[test]
    fn carries_method_context_beside_the_graph() {
        let body = Emitter::build(|e| {
            e.ldarg(0).ret();
        });
        let mut blocks = Blocks::from_body(&body)
            .unwrap()
            .with_argument_types(vec![TypeSig::INT32]);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks.argument_types(), Some(&[TypeSig::INT32][..]));
        blocks.note_round_limit("cflow");
        blocks.note_round_limit("cflow");
        assert_eq!(blocks.round_limits_hit(), ["cflow"]);
        assert_eq!(blocks.to_body().instructions, body.instructions);
    }

    #[test]
    fn an_empty_body_has_no_graph() {
        assert!(Blocks::from_body(&MethodBody::default()).is_err());
    }
}
