//! High-level, static analysis over a [`MethodBody`]: recovering the arguments a
//! call is made with, and a few convenience queries over a body's instructions.
//!
//! These read the IL as it stands — no evaluation, no CFG — so they are
//! best-effort over straight-line code and say so in their return types
//! (`Option`/empty iterator) rather than guessing.

use crate::dotnet::entries::well_known::WellKnownMethod;
use crate::error::Result;

use super::{
    compute_max_stack, CallKind, Const, FlowControl, HandlerKind, Instruction, MemberToken,
    MethodBody, OpCode, Operand, SlotAccess,
};

/// One argument a call is made with, as recovered by
/// [`MethodBody::call_arguments`].
///
/// A constant argument is returned *as its value* (IL is static, so a
/// `ldstr`/`ldc` operand is the value); a parameter or local reference is
/// returned as its slot; anything else is the [`Compute`](CallArg::Compute) run
/// of instructions that produces it.
#[derive(Debug, Clone, PartialEq)]
pub enum CallArg<'a> {
    /// A compile-time constant (a single literal push).
    Static(Const),
    /// A parameter of the enclosing method — `ldarg.N`. In an instance method,
    /// `Arg(0)` is the receiver (`this`).
    Arg(u16),
    /// A local slot — `ldloc.N`.
    Local(u16),
    /// A computed argument: the contiguous run of instructions that produces it,
    /// and the index of the first one in [`MethodBody::instructions`].
    Compute {
        /// Index of the run's first instruction in the body.
        start: usize,
        /// The producing instructions, in order.
        instructions: &'a [Instruction],
    },
}

/// One resolved call site of a method body, as [`MethodBody::callees`] gives
/// it: a call instruction together with the target it names.
#[derive(Debug, Clone)]
pub struct Callee {
    /// The call instruction's index in [`MethodBody::instructions`].
    pub index: usize,
    /// How the call dispatches (`None` only if the opcode is somehow not a
    /// call, which [`MethodBody::callees`] never yields).
    pub call_kind: Option<CallKind>,
    /// The target's simple name (just the method name); empty for `calli`.
    pub name: String,
    /// The full name of the type that declares the target, if it resolves.
    /// `None` for `calli` and for an unresolved declaring type.
    pub declaring_type: Option<String>,
    /// A qualified, human-readable name (`Namespace.Type::Method`); empty for
    /// `calli`.
    pub display_name: String,
    /// The argument values the call consumes from the stack (declared
    /// parameters plus the receiver for an instance `call`/`callvirt`); `None`
    /// if the signature could not be read.
    pub arg_count: Option<usize>,
    /// Whether the target is a constructor (`.ctor`).
    pub is_ctor: bool,
    /// The well-known BCL method the target is, if it is one.
    pub well_known: Option<WellKnownMethod>,
}

impl Callee {
    /// Resolves the call `instruction` at `index` into a [`Callee`].
    fn of(index: usize, instruction: &Instruction) -> Self {
        let token = instruction.callee();
        Self {
            index,
            call_kind: instruction.call_kind(),
            name: token.map(MemberToken::name).unwrap_or_default(),
            declaring_type: token
                .and_then(MemberToken::declaring_type)
                .map(|ty| ty.full_name()),
            display_name: token.map(MemberToken::display_name).unwrap_or_default(),
            arg_count: instruction.arg_count(),
            is_ctor: token.is_some_and(MemberToken::is_ctor),
            well_known: token.and_then(MemberToken::well_known_method),
        }
    }
}

impl MethodBody {
    /// The arguments the call at `call_index` is made with, recovered by walking
    /// the stack backwards from the call.
    ///
    /// Returns one [`CallArg`] per argument in call order — the receiver first
    /// for an instance `call`/`callvirt` (a `newobj`'s object is produced, not an
    /// argument, so it is excluded). A constant argument comes back as
    /// [`CallArg::Static`] with its value, a bare `ldarg`/`ldloc` as
    /// [`CallArg::Arg`]/[`CallArg::Local`], and anything else as
    /// [`CallArg::Compute`].
    ///
    /// A `calli`'s function pointer, pushed after the arguments, is not one of them.
    ///
    /// `None` if `call_index` is not a call, or if the argument-producing prefix
    /// cannot be balanced statically — a branch or join reaches into it, or the
    /// stack underflows (not straight-line code).
    pub fn call_arguments(&self, call_index: usize) -> Option<Vec<CallArg<'_>>> {
        self.call_arguments_between(call_index, &self.join_points())
    }

    /// Every call site in the body with the arguments it is made with: each
    /// `(index, instruction)` of [`calls`](Self::calls) paired with what
    /// [`call_arguments`](Self::call_arguments) gives for it. The body's jump
    /// targets are worked out once for all the calls, where calling
    /// `call_arguments` per call scans the body each time.
    ///
    /// ```
    /// use hao::dotnet::il::{CallArg, Const, Instruction, MethodBody, OpCode, Operand};
    /// use hao::dotnet::signature::{MethodSig, TypeSig};
    ///
    /// let takes_int = MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]);
    /// let body = MethodBody {
    ///     instructions: vec![
    ///         Instruction::ldc_i4(7),
    ///         Instruction::simple(OpCode::Ldnull),
    ///         Instruction::new(OpCode::Calli, Operand::Sig(Box::new(takes_int))),
    ///         Instruction::ret(),
    ///     ],
    ///     ..Default::default()
    /// };
    /// let calls = body.calls_with_arguments();
    /// assert_eq!(calls.len(), 1);
    /// let (index, _, arguments) = &calls[0];
    /// assert_eq!(*index, 2);
    /// assert_eq!(arguments.as_deref(), Some(&[CallArg::Static(Const::I4(7))][..]));
    /// ```
    pub fn calls_with_arguments(&self) -> Vec<(usize, &Instruction, Option<Vec<CallArg<'_>>>)> {
        let join_points = self.join_points();
        self.calls()
            .map(|(index, call)| {
                (
                    index,
                    call,
                    self.call_arguments_between(index, &join_points),
                )
            })
            .collect()
    }

    /// [`call_arguments`](Self::call_arguments) given the body's
    /// [`join_points`](Self::join_points).
    fn call_arguments_between(
        &self,
        call_index: usize,
        join_points: &[usize],
    ) -> Option<Vec<CallArg<'_>>> {
        let call = self.instructions.get(call_index)?;
        let argc = call.arg_count()?;

        let mut end = call_index; // exclusive upper bound of the run being built
        if call.opcode == OpCode::Calli {
            end = self.arg_run_start(end)?;
        }
        let mut args = Vec::with_capacity(argc);
        for _ in 0..argc {
            let start = self.arg_run_start(end)?;
            args.push(classify(&self.instructions[start..end], start));
            end = start;
        }
        // A jump into the run (past its first instruction) means some values on
        // the stack at the call may come from another path.
        let first_after_start = join_points.partition_point(|&index| index <= end);
        if join_points
            .get(first_after_start)
            .is_some_and(|&index| index <= call_index)
        {
            return None;
        }
        args.reverse(); // collected top-of-stack first; return in call order
        Some(args)
    }

    /// Every instruction index control can reach other than by falling through:
    /// branch and switch targets, handler starts and filter starts. Sorted.
    fn join_points(&self) -> Vec<usize> {
        let branch_targets = self
            .instructions
            .iter()
            .flat_map(Instruction::branch_targets)
            .map(|target| target.0);
        let handler_entries = self.exception_handlers.iter().flat_map(|handler| {
            let filter_start = match handler.kind {
                HandlerKind::Filter(start) => Some(start.0),
                HandlerKind::Catch(_) | HandlerKind::Finally | HandlerKind::Fault => None,
            };
            std::iter::once(handler.handler_start.0).chain(filter_start)
        });
        let mut join_points: Vec<usize> = branch_targets.chain(handler_entries).collect();
        join_points.sort_unstable();
        join_points
    }

    /// The start index of the single argument-producing run ending just before
    /// `end`: the shortest suffix whose net stack effect is exactly `+1`. `None`
    /// if the walk hits control flow or underflows.
    fn arg_run_start(&self, end: usize) -> Option<usize> {
        let mut net = 0i32;
        let mut start = end;
        while start > 0 {
            start -= 1;
            let insn = &self.instructions[start];
            // Reconstruction is only sound over straight-line code; a branch,
            // return or throw inside the run means we cannot trust the arithmetic.
            match insn.opcode.flow_control() {
                FlowControl::Branch
                | FlowControl::CondBranch
                | FlowControl::Return
                | FlowControl::Throw => return None,
                _ => {}
            }
            let (pop, push) = insn.stack_delta(false);
            net += push - pop;
            if net == 1 {
                return Some(start);
            }
            if net > 1 {
                return None; // cannot cleanly segment this value
            }
        }
        None
    }

    /// Every call site in the body, as `(index, instruction)`.
    pub fn calls(&self) -> impl Iterator<Item = (usize, &Instruction)> {
        self.instructions
            .iter()
            .enumerate()
            .filter(|(_, insn)| insn.is_call())
    }

    /// Every call site in the body, resolved to its target: the static call
    /// graph of the method, in body order. `call`/`callvirt`/`newobj` carry a
    /// resolved [`MemberToken`]; `calli` is an indirect call with no token, so
    /// its [`Callee`] has an empty name and no declaring type.
    ///
    /// ```text
    /// for callee in body.callees() {
    ///     println!("{} ({:?})", callee.display_name, callee.call_kind);
    /// }
    /// ```
    pub fn callees(&self) -> Vec<Callee> {
        self.calls()
            .map(|(index, instruction)| Callee::of(index, instruction))
            .collect()
    }

    /// Every string literal loaded by a `ldstr`.
    pub fn string_literals(&self) -> impl Iterator<Item = &str> {
        self.instructions
            .iter()
            .filter_map(|insn| match &insn.operand {
                Operand::String(s) => Some(s.as_str()),
                _ => None,
            })
    }

    /// Every type/field/method token referenced by the body's instructions.
    pub fn referenced_members(&self) -> impl Iterator<Item = &MemberToken> {
        self.instructions
            .iter()
            .filter_map(|insn| match &insn.operand {
                Operand::Token(token) => Some(token),
                _ => None,
            })
    }

    /// Recomputes and stores [`max_stack`](MethodBody::max_stack) from the current
    /// instructions. `returns_value` is whether the enclosing method returns a
    /// value (from its signature).
    pub fn recompute_max_stack(&mut self, returns_value: bool) -> Result<()> {
        self.max_stack =
            compute_max_stack(&self.instructions, &self.exception_handlers, returns_value)?;
        Ok(())
    }
}

/// Classifies a single argument's producing run into a [`CallArg`].
fn classify(run: &[Instruction], start: usize) -> CallArg<'_> {
    if let [insn] = run {
        if let Some(constant) = insn.const_value() {
            return CallArg::Static(constant);
        }
        if let Some((SlotAccess::Load, n)) = insn.arg_access() {
            return CallArg::Arg(n);
        }
        if let Some((SlotAccess::Load, n)) = insn.local_access() {
            return CallArg::Local(n);
        }
    }
    CallArg::Compute {
        start,
        instructions: run,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::{Method, TypeDef};
    use crate::dotnet::il::Emitter;
    use crate::dotnet::module::{Module, ModuleKind, TargetRuntime};
    use crate::dotnet::signature::{MethodSig, TypeSig};
    use crate::prelude::well_known::SystemType;
    use crate::prelude::TypeAttributes;

    /// A module with a `Program` type; returns the module so callers can add
    /// methods and an `object` base handle.
    fn program() -> (Module, crate::dotnet::entries::TypeDefOrRef) {
        let mut m = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = m.corlib_type(SystemType::Object).unwrap();
        (m, object)
    }

    #[test]
    fn recovers_constant_and_arg_and_computed_arguments() {
        let (mut m, object) = program();
        let prog = m.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "Program",
            Some(object),
        ));
        // static void Sink(string, int, int)
        let sink = prog.add_method(Method::public_static(
            "Sink",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![TypeSig::STRING, TypeSig::INT32, TypeSig::INT32],
            ),
        ));
        // static void Caller(int p) => Sink("hi", 5, p + 1);
        let body = Emitter::build(|e| {
            e.ldstr("hi");
            e.ldc_i4(5);
            e.ldarg(0);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.emit(Instruction::call(sink.clone()));
            e.ret();
        });
        let call_index = body
            .calls()
            .find(|(_, i)| i.opcode == OpCode::Call)
            .unwrap()
            .0;
        let args = body.call_arguments(call_index).unwrap();
        assert_eq!(args.len(), 3);
        assert_eq!(args[0], CallArg::Static(Const::Str("hi".into())));
        assert_eq!(args[1], CallArg::Static(Const::I4(5)));
        // p + 1 is computed: a 3-instruction run (ldarg.0, ldc.i4.1, add).
        match &args[2] {
            CallArg::Compute { instructions, .. } => {
                assert_eq!(instructions.len(), 3);
                assert_eq!(instructions.last().unwrap().opcode, OpCode::Add);
            }
            other => panic!("expected Compute, got {other:?}"),
        }
    }

    #[test]
    fn instance_call_puts_receiver_first() {
        let (mut m, object) = program();
        let prog = m.add_type(TypeDef::new(
            TypeAttributes::Public,
            "",
            "Widget",
            Some(object),
        ));
        // instance void Add(int)
        let add = prog.add_method(Method::new(
            crate::prelude::MethodFlags::Public,
            "Add",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::INT32]),
        ));
        // this.Add(7)  ->  ldarg.0 (this); ldc.i4.7; callvirt Add
        let body = Emitter::build(|e| {
            e.ldarg(0);
            e.ldc_i4(7);
            e.emit(Instruction::callvirt(add.clone()));
            e.ret();
        });
        let call_index = body.calls().next().unwrap().0;
        let args = body.call_arguments(call_index).unwrap();
        assert_eq!(args, vec![CallArg::Arg(0), CallArg::Static(Const::I4(7))]);
    }

    #[test]
    fn newobj_excludes_the_constructed_object() {
        let (mut m, object) = program();
        let prog = m.add_type(TypeDef::new(
            TypeAttributes::Public,
            "",
            "Point",
            Some(object),
        ));
        // .ctor(int, int)
        let ctor = prog.add_method(Method::new_ctor(vec![TypeSig::INT32, TypeSig::INT32]));
        let body = Emitter::build(|e| {
            e.ldc_i4(1);
            e.ldc_i4(2);
            e.newobj(ctor.clone());
            e.ret();
        });
        let call_index = body.calls().next().unwrap().0;
        let args = body.call_arguments(call_index).unwrap();
        // Two ctor args; the new object is not among them.
        assert_eq!(
            args,
            vec![CallArg::Static(Const::I4(1)), CallArg::Static(Const::I4(2))]
        );
    }

    #[test]
    fn callees_resolve_each_call_site_to_its_target() {
        let (mut m, object) = program();
        let prog = m.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "App.Core",
            "Program",
            Some(object.clone()),
        ));
        // static void Sink(string)
        let sink = prog.add_method(Method::public_static(
            "Sink",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        ));
        let point = m.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App.Core",
            "Point",
            Some(object),
        ));
        let ctor = point.add_method(Method::new_ctor(vec![TypeSig::INT32, TypeSig::INT32]));
        // Sink("hi"); new Point(1, 2); (the object is left on the stack, popped).
        let body = Emitter::build(|e| {
            e.ldstr("hi");
            e.emit(Instruction::call(sink.clone()));
            e.ldc_i4(1);
            e.ldc_i4(2);
            e.newobj(ctor.clone());
            e.op(OpCode::Pop);
            e.ret();
        });

        let callees = body.callees();
        // Same count as the raw call sites, and in body order.
        assert_eq!(callees.len(), body.calls().count());
        assert_eq!(callees.len(), 2);

        assert_eq!(callees[0].name, "Sink");
        assert_eq!(callees[0].call_kind, Some(CallKind::Static));
        assert_eq!(
            callees[0].declaring_type.as_deref(),
            Some("App.Core.Program")
        );
        assert_eq!(callees[0].display_name, "App.Core.Program::Sink");
        assert_eq!(callees[0].arg_count, Some(1));
        assert!(!callees[0].is_ctor);

        assert_eq!(callees[1].call_kind, Some(CallKind::Ctor));
        assert!(callees[1].is_ctor);
        assert_eq!(callees[1].declaring_type.as_deref(), Some("App.Core.Point"));
        assert_eq!(callees[1].arg_count, Some(2));
    }

    #[test]
    fn calli_function_pointer_is_not_an_argument() {
        // calli int32(int32, string) with the function pointer pushed last.
        let signature =
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::STRING]);
        let body = Emitter::build(|e| {
            e.ldc_i4(5);
            e.ldstr("s");
            e.ldarg(0);
            e.calli(signature);
            e.ret();
        });
        let call_index = body.calls().next().unwrap().0;
        assert_eq!(body.instructions[call_index].arg_count(), Some(2));
        let args = body.call_arguments(call_index).unwrap();
        assert_eq!(
            args,
            vec![
                CallArg::Static(Const::I4(5)),
                CallArg::Static(Const::Str("s".into()))
            ]
        );
    }

    #[test]
    fn explicit_this_is_counted_once() {
        use crate::dotnet::signature::SignatureFlags;
        // instance explicit void(object this, int32): `this` is the first parameter.
        let mut signature =
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::OBJECT, TypeSig::INT32]);
        signature.flags |= SignatureFlags::EXPLICIT_THIS;
        let calli = Instruction::new(OpCode::Calli, Operand::Sig(Box::new(signature)));
        assert_eq!(calli.arg_count(), Some(2));
        // Two arguments plus the function pointer.
        assert_eq!(calli.stack_delta(false), (3, 0));
    }

    #[test]
    fn branch_into_the_argument_run_is_rejected() {
        let (mut m, object) = program();
        let prog = m.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "P",
            Some(object),
        ));
        let sink = prog.add_method(Method::public_static(
            "Sink",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32, TypeSig::INT32]),
        ));
        // The first argument is 1 on the way in, but 7 when control jumps back
        // to `join`: it cannot be recovered statically.
        let body = Emitter::build(|e| {
            let join = e.label();
            e.ldc_i4(1);
            e.mark(join);
            e.ldc_i4(2);
            e.emit(Instruction::call(sink.clone()));
            e.ldc_i4(7);
            e.branch(OpCode::Br, join);
        });
        assert_eq!(body.call_arguments(2), None);

        // A jump to the first instruction of the run is fine: every argument is
        // produced after it.
        let body = Emitter::build(|e| {
            let top = e.label();
            e.mark(top);
            e.ldc_i4(1);
            e.ldc_i4(2);
            e.emit(Instruction::call(sink.clone()));
            e.branch(OpCode::Br, top);
        });
        assert_eq!(
            body.call_arguments(2),
            Some(vec![
                CallArg::Static(Const::I4(1)),
                CallArg::Static(Const::I4(2))
            ])
        );
    }

    #[test]
    fn body_queries() {
        let (mut m, object) = program();
        let prog = m.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "P",
            Some(object),
        ));
        let sink = prog.add_method(Method::public_static(
            "Sink",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        ));
        let body = Emitter::build(|e| {
            e.ldstr("a");
            e.emit(Instruction::call(sink.clone()));
            e.ret();
        });
        assert_eq!(body.calls().count(), 1);
        assert_eq!(body.string_literals().collect::<Vec<_>>(), ["a"]);
        assert_eq!(body.referenced_members().count(), 1);
    }
}
