use super::*;
use crate::dotnet::{
    entries::TypeDefOrRef,
    signature::{MethodSig, TypeSig},
};
use crate::error::{HaoError, Result};

/// Builds a method body with forward branch labels and try blocks.
///
/// ```
/// use hao::dotnet::il::{Emitter, OpCode};
///
/// let mut e = Emitter::new();
/// let done = e.label();
/// e.ldarg(0).branch(OpCode::Brtrue, done);
/// e.ldc_i4(1).pop();
/// e.mark(done);
/// e.ret();
/// let body = e.finish();
/// assert_eq!(body.instructions.len(), 5);
/// ```
///
/// Structured helpers emit the branches for you. This returns the larger of
/// two `int` arguments:
///
/// ```
/// use hao::dotnet::il::{Emitter, OpCode};
///
/// let body = Emitter::build(|e| {
///     e.ldarg(0).ldarg(1).op(OpCode::Cgt);
///     e.if_else(|e| { e.ldarg(0); }, |e| { e.ldarg(1); });
///     e.ret();
/// });
/// assert_eq!(body.instructions.last().unwrap().opcode, OpCode::Ret);
/// ```
///
/// Add the result to a method as its
/// [`body`](crate::dotnet::entries::Method::body).
#[derive(Debug, Default)]
pub struct Emitter {
    body: MethodBody,
    labels: Vec<Option<usize>>,
    pending: Vec<(usize, PendingTarget)>,
    handlers: Vec<PendingHandler>,
    document: Option<Document>,
    sequence_points: Vec<SequencePoint>,
    scopes: Vec<PendingScope>,
}

#[derive(Debug)]
struct PendingScope {
    start: EmitLabel,
    end: EmitLabel,
    locals: Vec<LocalVariable>,
}

/// A position in the code, usable before it is marked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmitLabel(usize);

#[derive(Debug)]
enum PendingTarget {
    Single(EmitLabel),
    Switch(Vec<EmitLabel>),
}

#[derive(Debug)]
/// What a recorded region's handler is.
enum PendingKind {
    Catch(TypeDefOrRef),
    Finally,
    Fault,
    /// A filter block starting at this label, running up to the handler.
    Filter(EmitLabel),
}

#[derive(Debug)]
struct PendingHandler {
    kind: PendingKind,
    try_start: EmitLabel,
    try_end: EmitLabel,
    handler_start: EmitLabel,
    handler_end: EmitLabel,
}

impl Emitter {
    /// An empty body.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a body in one expression:
    /// `Emitter::build(|e| { e.ldarg(0).ldarg(1).op(OpCode::Add).ret(); })`.
    pub fn build(f: impl FnOnce(&mut Self)) -> MethodBody {
        let mut e = Self::new();
        f(&mut e);
        e.finish()
    }

    /// An emitter whose locals already hold `existing`, so
    /// [`declare_local`](Self::declare_local) hands out indices after them.
    /// Used by [`MethodBody::insert_with`](MethodBody::insert_with) to emit a
    /// fragment whose new locals get slots past the body's own.
    pub(super) fn with_locals(existing: Vec<TypeSig>) -> Self {
        let mut e = Self::new();
        e.body.init_locals = !existing.is_empty();
        e.body.locals = existing;
        e
    }

    /// A new label, to branch to now and [`mark`](Self::mark) later (or earlier).
    pub fn label(&mut self) -> EmitLabel {
        self.labels.push(None);
        EmitLabel(self.labels.len() - 1)
    }

    /// Points `label` at the next emitted instruction.
    ///
    /// Panics if `label` is already marked: a label names one position.
    pub fn mark(&mut self, label: EmitLabel) {
        let position = &mut self.labels[label.0];
        assert!(position.is_none(), "label marked twice");
        *position = Some(self.body.instructions.len());
    }

    /// Appends any instruction. For branches use [`branch`](Self::branch), which
    /// takes a label.
    pub fn emit(&mut self, instruction: Instruction) -> &mut Self {
        self.body.instructions.push(instruction);
        self
    }

    /// Appends an instruction without an operand, e.g. `OpCode::Add`.
    pub fn op(&mut self, opcode: OpCode) -> &mut Self {
        self.emit(Instruction::simple(opcode))
    }

    /// Pushes argument `index` (0 is `this` in an instance method).
    pub fn ldarg(&mut self, index: u16) -> &mut Self {
        self.emit(Instruction::ldarg(index))
    }

    /// Pops into argument `index`.
    pub fn starg(&mut self, index: u16) -> &mut Self {
        self.emit(Instruction::starg(index))
    }

    /// Pushes local `index`, as returned by [`declare_local`](Self::declare_local).
    pub fn ldloc(&mut self, index: u16) -> &mut Self {
        self.emit(Instruction::ldloc(index))
    }

    /// Pops into local `index`, as returned by [`declare_local`](Self::declare_local).
    pub fn stloc(&mut self, index: u16) -> &mut Self {
        self.emit(Instruction::stloc(index))
    }

    /// The address of a local, e.g. to call a method on a struct.
    pub fn ldloca(&mut self, index: u16) -> &mut Self {
        self.emit(Instruction::ldloca(index))
    }

    /// The address of argument `index`, e.g. to write a struct parameter's field.
    pub fn ldarga(&mut self, index: u16) -> &mut Self {
        self.emit(Instruction::ldarga(index))
    }

    /// Pushes an `int32` constant, using the shortest encoding.
    pub fn ldc_i4(&mut self, value: i32) -> &mut Self {
        self.emit(Instruction::ldc_i4(value))
    }

    /// Pushes a string literal.
    pub fn ldstr(&mut self, value: impl Into<String>) -> &mut Self {
        self.emit(Instruction::ldstr(value))
    }

    /// Pushes `null`.
    pub fn ldnull(&mut self) -> &mut Self {
        self.op(OpCode::Ldnull)
    }

    /// Duplicates the top of the stack.
    pub fn dup(&mut self) -> &mut Self {
        self.op(OpCode::Dup)
    }

    /// Discards the top of the stack.
    pub fn pop(&mut self) -> &mut Self {
        self.op(OpCode::Pop)
    }

    /// Calls `method` without virtual dispatch: static methods, base calls,
    /// value-type methods.
    pub fn call(&mut self, method: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::call(method))
    }

    /// Calls instance `method` with virtual dispatch.
    pub fn callvirt(&mut self, method: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::callvirt(method))
    }

    /// Creates an object with `constructor` (a `.ctor`) and pushes it.
    pub fn newobj(&mut self, constructor: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::newobj(constructor))
    }

    /// Pops a length and pushes a new single-dimension array of `element_type`.
    pub fn newarr(&mut self, element_type: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::newarr(element_type))
    }

    /// Pushes a new single-dimension array of `element_type` with `len` elements
    /// (`ldc.i4 len; newarr element_type`), leaving it on the stack.
    pub fn new_array(&mut self, element_type: impl Into<MemberToken>, len: i32) -> &mut Self {
        self.ldc_i4(len).newarr(element_type)
    }

    /// Builds an `int[]` literal: allocates an array of `element_type` (the
    /// `System.Int32` type token) sized to `values`, then fills each slot with
    /// `dup; ldc.i4 <index>; ldc.i4 <value>; stelem.i4`. Leaves the array on the
    /// stack.
    pub fn int_array(&mut self, element_type: impl Into<MemberToken>, values: &[i32]) -> &mut Self {
        self.new_array(element_type, values.len() as i32);
        for (index, &value) in values.iter().enumerate() {
            self.dup()
                .ldc_i4(index as i32)
                .ldc_i4(value)
                .op(OpCode::Stelem_I4);
        }
        self
    }

    /// Pushes the runtime handle for a type, method, or field (`ldtoken`).
    pub fn ldtoken(&mut self, member: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::ldtoken(member))
    }

    /// Pushes a function pointer (`native int`) to `method` (`ldftn`), e.g. to
    /// pass to a delegate's `.ctor`.
    pub fn ldftn(&mut self, method: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::ldftn(method))
    }

    /// Pops an object and pushes a function pointer (`native int`) to the virtual
    /// `method` resolved on it (`ldvirtftn`).
    pub fn ldvirtftn(&mut self, method: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::ldvirtftn(method))
    }

    /// Pops an object and pushes the value of its instance `field` (`ldfld`).
    pub fn ldfld(&mut self, field: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::ldfld(field))
    }

    /// Pops an object and pushes the address of its instance `field` (`ldflda`).
    pub fn ldflda(&mut self, field: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::ldflda(field))
    }

    /// Pops an object and a value, storing the value into instance `field` (`stfld`).
    pub fn stfld(&mut self, field: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::stfld(field))
    }

    /// Pushes the value of static `field` (`ldsfld`).
    pub fn ldsfld(&mut self, field: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::ldsfld(field))
    }

    /// Pops a value and stores it into static `field` (`stsfld`).
    pub fn stsfld(&mut self, field: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::stsfld(field))
    }

    /// Pushes one constant (see [`Instruction::load_constant`]).
    pub fn load_constant(&mut self, value: &crate::dotnet::entries::ConstantValue) -> &mut Self {
        self.emit(Instruction::load_constant(value))
    }

    /// Pushes each constant in `values`, in order — one load instruction per
    /// value, so afterwards they sit on the stack left-to-right (the first
    /// deepest).
    pub fn load_constants(
        &mut self,
        values: &[crate::dotnet::entries::ConstantValue],
    ) -> &mut Self {
        for value in values {
            self.load_constant(value);
        }
        self
    }

    /// Casts the reference on the stack to `ty`, throwing `InvalidCastException`
    /// if it isn't one.
    pub fn castclass(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(
            OpCode::Castclass,
            Operand::Token(ty.into()),
        ))
    }

    /// Tests whether the reference on the stack is a `ty` (`isinst`), pushing it
    /// typed as `ty` or `null`.
    pub fn isinst(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(OpCode::Isinst, Operand::Token(ty.into())))
    }

    /// Boxes the value type `ty` on the stack into an object reference (`box`).
    pub fn box_(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(OpCode::Box, Operand::Token(ty.into())))
    }

    /// Unboxes the object on the stack to a value of type `ty` (`unbox.any`),
    /// which also works as a cast for reference types.
    pub fn unbox_any(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(
            OpCode::Unbox_Any,
            Operand::Token(ty.into()),
        ))
    }

    /// Pops the boxed value on the stack and pushes the address of the value type
    /// `ty` inside it (`unbox`).
    pub fn unbox(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(OpCode::Unbox, Operand::Token(ty.into())))
    }

    /// Pops an array and an index and pushes the element of type `ty`
    /// (`ldelem`). For reference elements use [`ldelem_ref`](Self::ldelem_ref).
    pub fn ldelem(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(OpCode::Ldelem, Operand::Token(ty.into())))
    }

    /// Pops an array and an index and pushes the address of the element of
    /// type `ty` (`ldelema`).
    pub fn ldelema(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(OpCode::Ldelema, Operand::Token(ty.into())))
    }

    /// Pops an array, an index and a value and stores the element of type `ty`
    /// (`stelem`). For reference elements use [`stelem_ref`](Self::stelem_ref).
    pub fn stelem(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(OpCode::Stelem, Operand::Token(ty.into())))
    }

    /// Pops an array and an index and pushes the reference element (`ldelem.ref`).
    pub fn ldelem_ref(&mut self) -> &mut Self {
        self.op(OpCode::Ldelem_Ref)
    }

    /// Pops an array, an index and a reference and stores it (`stelem.ref`).
    pub fn stelem_ref(&mut self) -> &mut Self {
        self.op(OpCode::Stelem_Ref)
    }

    /// Pops an address and zero-initializes the value type `ty` there (`initobj`).
    pub fn initobj(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(OpCode::Initobj, Operand::Token(ty.into())))
    }

    /// Pops an address and pushes the value type `ty` loaded from it (`ldobj`).
    pub fn ldobj(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(OpCode::Ldobj, Operand::Token(ty.into())))
    }

    /// Pops an address and a value and stores the value type `ty` there (`stobj`).
    pub fn stobj(&mut self, ty: impl Into<MemberToken>) -> &mut Self {
        self.emit(Instruction::new(OpCode::Stobj, Operand::Token(ty.into())))
    }

    /// Calls the native function at `address` with the arguments on the stack,
    /// e.g. a Rust `extern "C" fn` cast to `usize`.
    pub fn call_native(&mut self, address: usize, signature: MethodSig) -> &mut Self {
        for instruction in Instruction::call_native(address, signature) {
            self.emit(instruction);
        }
        self
    }

    /// Calls the function pointer on top of the stack (above the arguments)
    /// with the given signature, e.g. one built with
    /// [`MethodSig::unmanaged_suppress_gc`].
    pub fn calli(&mut self, signature: MethodSig) -> &mut Self {
        self.emit(Instruction::new(
            OpCode::Calli,
            Operand::Sig(Box::new(signature)),
        ))
    }

    /// Pushes an `int64` constant.
    pub fn ldc_i8(&mut self, value: i64) -> &mut Self {
        self.emit(Instruction::new(OpCode::Ldc_I8, Operand::Int64(value)))
    }

    /// Pushes a `float32` constant.
    pub fn ldc_r4(&mut self, value: f32) -> &mut Self {
        self.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(value)))
    }

    /// Pushes a `float64` constant.
    ///
    /// ```
    /// use hao::dotnet::il::{Emitter, OpCode, Operand};
    ///
    /// let body = Emitter::build(|e| {
    ///     e.ldc_r8(0.5).ret();
    /// });
    /// assert_eq!(body.instructions[0].operand, Operand::Float64(0.5));
    /// ```
    pub fn ldc_r8(&mut self, value: f64) -> &mut Self {
        self.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(value)))
    }

    /// Pushes a [`Const`] with the matching literal instruction (`bool`/`char`
    /// push as `int32`, since the IL has no separate encoding for them).
    pub fn load_const(&mut self, value: &Const) -> &mut Self {
        match value {
            Const::I4(v) => self.ldc_i4(*v),
            Const::I8(v) => self.ldc_i8(*v),
            Const::R4(v) => self.ldc_r4(*v),
            Const::R8(v) => self.ldc_r8(*v),
            Const::Str(v) => self.ldstr(v.clone()),
            Const::Null => self.ldnull(),
            Const::Bool(v) => self.ldc_i4(i32::from(*v)),
            Const::Char(v) => self.ldc_i4(i32::from(*v)),
        }
    }

    /// Returns, with the return value (if any) on the stack.
    pub fn ret(&mut self) -> &mut Self {
        self.emit(Instruction::ret())
    }

    /// Throws the exception object on the stack (`throw`).
    pub fn throw(&mut self) -> &mut Self {
        self.op(OpCode::Throw)
    }

    /// Exits the enclosing `try` block or `catch` handler to `target`
    /// (`leave`), running the `finally` handlers on the way and emptying the
    /// evaluation stack. The `try_*` helpers emit the `leave` that ends each
    /// of their blocks; use this for an early exit from inside one.
    ///
    /// ```
    /// use hao::dotnet::il::{Emitter, OpCode};
    ///
    /// // try { if (arg0) goto done; nop } finally { nop }  done: ret
    /// let body = Emitter::build(|e| {
    ///     let done = e.label();
    ///     e.try_finally(
    ///         |e| {
    ///             e.ldarg(0);
    ///             e.if_then(|e| { e.leave(done); });
    ///             e.op(OpCode::Nop);
    ///         },
    ///         |e| { e.op(OpCode::Nop); },
    ///     );
    ///     e.mark(done);
    ///     e.ret();
    /// });
    /// assert_eq!(body.instructions[2].opcode, OpCode::Leave);
    /// ```
    pub fn leave(&mut self, target: EmitLabel) -> &mut Self {
        self.branch(OpCode::Leave, target)
    }

    /// Emits `if (<value on the stack>) { then } else { otherwise }`. The value
    /// is a bool, integer or reference, and counts as true when non-zero/non-null.
    pub fn if_else(
        &mut self,
        then: impl FnOnce(&mut Self),
        otherwise: impl FnOnce(&mut Self),
    ) -> &mut Self {
        let (else_start, end) = (self.label(), self.label());
        self.branch(OpCode::Brfalse, else_start);
        then(self);
        self.branch(OpCode::Br, end);
        self.mark(else_start);
        otherwise(self);
        self.mark(end);
        self
    }

    /// Emits `if (<value on the stack>) { then }`.
    pub fn if_then(&mut self, then: impl FnOnce(&mut Self)) -> &mut Self {
        let end = self.label();
        self.branch(OpCode::Brfalse, end);
        then(self);
        self.mark(end);
        self
    }

    /// Emits `while (condition) { body }`, where `condition` pushes a bool.
    pub fn while_loop(
        &mut self,
        condition: impl FnOnce(&mut Self),
        body: impl FnOnce(&mut Self),
    ) -> &mut Self {
        let (top, end) = (self.label(), self.label());
        self.mark(top);
        condition(self);
        self.branch(OpCode::Brfalse, end);
        body(self);
        self.branch(OpCode::Br, top);
        self.mark(end);
        self
    }

    /// Emits `try { body } catch (catch_type) { handler }`. The exception is on
    /// the stack when `handler` starts, and both blocks continue after the catch.
    pub fn try_catch(
        &mut self,
        catch_type: TypeDefOrRef,
        body: impl FnOnce(&mut Self),
        handler: impl FnOnce(&mut Self),
    ) -> &mut Self {
        let (try_start, handler_start, end) = (self.label(), self.label(), self.label());
        self.mark(try_start);
        body(self);
        self.leave(end);
        self.mark(handler_start);
        handler(self);
        self.leave(end);
        self.mark(end);
        self.exception_handler(
            Some(catch_type),
            try_start,
            handler_start,
            handler_start,
            end,
        );
        self
    }

    /// Emits `try { body } finally { cleanup }`: `cleanup` always runs when the
    /// `try` block exits, whether normally or by an exception. Execution
    /// continues after the region either way.
    pub fn try_finally(
        &mut self,
        body: impl FnOnce(&mut Self),
        cleanup: impl FnOnce(&mut Self),
    ) -> &mut Self {
        let (try_start, handler_start, end) = (self.label(), self.label(), self.label());
        self.mark(try_start);
        body(self);
        self.leave(end);
        self.mark(handler_start);
        cleanup(self);
        self.op(OpCode::Endfinally);
        self.mark(end);
        self.exception_finally(try_start, handler_start, handler_start, end);
        self
    }

    /// Emits `try { body } fault { cleanup }`: `cleanup` runs only when the
    /// `try` block exits by an exception (there is no C# keyword for it). The
    /// fault handler ends by re-raising, so execution continues after the region
    /// only on the normal path.
    pub fn try_fault(
        &mut self,
        body: impl FnOnce(&mut Self),
        cleanup: impl FnOnce(&mut Self),
    ) -> &mut Self {
        let (try_start, handler_start, end) = (self.label(), self.label(), self.label());
        self.mark(try_start);
        body(self);
        self.leave(end);
        self.mark(handler_start);
        cleanup(self);
        self.op(OpCode::Endfinally); // `endfault` shares this opcode
        self.mark(end);
        self.exception_fault(try_start, handler_start, handler_start, end);
        self
    }

    /// Emits `try { body } catch when (filter) { handler }`. The exception is on
    /// the stack at the start of both `filter` and `handler`; `filter` must
    /// leave an `int` (non-zero to run the handler), and `endfilter` is emitted
    /// for it. Both blocks continue after the region.
    pub fn try_filter(
        &mut self,
        body: impl FnOnce(&mut Self),
        filter: impl FnOnce(&mut Self),
        handler: impl FnOnce(&mut Self),
    ) -> &mut Self {
        let (try_start, filter_start, handler_start, end) =
            (self.label(), self.label(), self.label(), self.label());
        self.mark(try_start);
        body(self);
        self.leave(end);
        self.mark(filter_start);
        filter(self);
        self.op(OpCode::Endfilter);
        self.mark(handler_start);
        handler(self);
        self.leave(end);
        self.mark(end);
        self.exception_filter(try_start, filter_start, filter_start, handler_start, end);
        self
    }

    /// Appends a branch (`br`, `brtrue`, `beq`, `leave`, ...) to `target`, which
    /// may be marked later.
    ///
    /// Short forms such as `br.s` are widened when the body is written if the
    /// target is out of range, so either form is fine.
    pub fn branch(&mut self, opcode: OpCode, target: EmitLabel) -> &mut Self {
        self.pending
            .push((self.body.instructions.len(), PendingTarget::Single(target)));
        self.emit(Instruction::new(opcode, Operand::Target(Label(0))))
    }

    /// Appends a `switch`: pops an index and jumps to `targets[index]`, or falls
    /// through if it is out of range.
    pub fn switch(&mut self, targets: Vec<EmitLabel>) -> &mut Self {
        self.pending
            .push((self.body.instructions.len(), PendingTarget::Switch(targets)));
        self.emit(Instruction::new(
            OpCode::Switch,
            Operand::Switch(Vec::new()),
        ))
    }

    /// Adds a local variable, returning its index.
    ///
    /// # Panics
    ///
    /// If the body already has 65534 locals, the most a body can declare.
    pub fn declare_local(&mut self, ty: TypeSig) -> u16 {
        let index = next_local_index(self.body.locals.len());
        self.body.locals.push(ty);
        self.body.init_locals = true;
        index
    }

    /// The type of a local declared with [`declare_local`](Self::declare_local).
    pub(crate) fn local_type(&self, index: u16) -> Option<&TypeSig> {
        self.body.locals.get(index as usize)
    }

    /// Records a `try`/`catch` region: the handler from `handler_start` to
    /// `handler_end` runs, with the exception on the stack, when the code
    /// from `try_start` to `try_end` throws a `catch_type`. A `catch_type` of
    /// `None` records a `finally` region instead, as
    /// [`exception_finally`](Self::exception_finally) does.
    pub fn exception_handler(
        &mut self,
        catch_type: Option<TypeDefOrRef>,
        try_start: EmitLabel,
        try_end: EmitLabel,
        handler_start: EmitLabel,
        handler_end: EmitLabel,
    ) {
        self.handlers.push(PendingHandler {
            kind: match catch_type {
                Some(ty) => PendingKind::Catch(ty),
                None => PendingKind::Finally,
            },
            try_start,
            try_end,
            handler_start,
            handler_end,
        });
    }

    /// Records a `try` region with a `finally` handler, which runs whenever
    /// the region is left, normally or by an exception, and ends with
    /// `endfinally`.
    ///
    /// ```
    /// use hao::dotnet::il::{Emitter, HandlerKind, OpCode};
    ///
    /// let body = Emitter::build(|e| {
    ///     let (try_start, handler_start, end) = (e.label(), e.label(), e.label());
    ///     e.mark(try_start);
    ///     e.op(OpCode::Nop).leave(end);
    ///     e.mark(handler_start);
    ///     e.op(OpCode::Endfinally);
    ///     e.mark(end);
    ///     e.ret();
    ///     e.exception_finally(try_start, handler_start, handler_start, end);
    /// });
    /// assert_eq!(body.exception_handlers[0].kind, HandlerKind::Finally);
    /// ```
    pub fn exception_finally(
        &mut self,
        try_start: EmitLabel,
        try_end: EmitLabel,
        handler_start: EmitLabel,
        handler_end: EmitLabel,
    ) {
        self.handlers.push(PendingHandler {
            kind: PendingKind::Finally,
            try_start,
            try_end,
            handler_start,
            handler_end,
        });
    }

    /// Records a `try` region with a filtered handler: the filter block runs
    /// from `filter_start` up to `handler_start` with the exception on the
    /// stack, and ends with `endfilter`; when it accepts, the handler runs
    /// from `handler_start` to `handler_end`.
    pub fn exception_filter(
        &mut self,
        try_start: EmitLabel,
        try_end: EmitLabel,
        filter_start: EmitLabel,
        handler_start: EmitLabel,
        handler_end: EmitLabel,
    ) {
        self.handlers.push(PendingHandler {
            kind: PendingKind::Filter(filter_start),
            try_start,
            try_end,
            handler_start,
            handler_end,
        });
    }

    /// Records a `try` region with a `fault` handler, which runs only when the
    /// region exits by an exception.
    pub fn exception_fault(
        &mut self,
        try_start: EmitLabel,
        try_end: EmitLabel,
        handler_start: EmitLabel,
        handler_end: EmitLabel,
    ) {
        self.handlers.push(PendingHandler {
            kind: PendingKind::Fault,
            try_start,
            try_end,
            handler_start,
            handler_end,
        });
    }

    /// Sets the source [`Document`] this body's sequence points and scopes refer
    /// to. Needed for the written debug info to point a debugger at source.
    pub fn set_document(&mut self, document: Document) -> &mut Self {
        self.document = Some(document);
        self
    }

    /// Records a [`SequencePoint`] at the next instruction, mapping it to `span`.
    /// Call it just before the instruction that begins a source statement.
    pub fn sequence_point(&mut self, span: SourceSpan) -> &mut Self {
        let at = self.body.instructions.len();
        self.sequence_points.push(SequencePoint::new(at, span));
        self
    }

    /// Records a hidden sequence point at the next instruction (the debugger
    /// steps over it with no source line).
    pub fn hidden_sequence_point(&mut self) -> &mut Self {
        let at = self.body.instructions.len();
        self.sequence_points.push(SequencePoint::hidden(at));
        self
    }

    /// Names the locals in scope between the `start` and `end` labels (`end`
    /// exclusive). Mark both labels like any other.
    pub fn local_scope(
        &mut self,
        start: EmitLabel,
        end: EmitLabel,
        locals: Vec<LocalVariable>,
    ) -> &mut Self {
        self.scopes.push(PendingScope { start, end, locals });
        self
    }

    /// Resolves labels and returns the body.
    ///
    /// # Panics
    ///
    /// If a label that is branched to, or that bounds an exception region or a
    /// local scope, was never [marked](Self::mark). [`try_finish`](Self::try_finish)
    /// reports that as an error instead.
    pub fn finish(self) -> MethodBody {
        match self.try_finish() {
            Ok(body) => body,
            Err(error) => panic!("{error}"),
        }
    }

    /// [`finish`](Self::finish) that fails instead of panicking when a used
    /// label was never [marked](Self::mark): the error is a
    /// [`HaoError::InvalidMethodBody`] carrying the label's number (in the
    /// order [`label`](Self::label) handed them out).
    ///
    /// ```
    /// use hao::dotnet::il::{Emitter, OpCode};
    ///
    /// let mut e = Emitter::new();
    /// let never_marked = e.label();
    /// e.branch(OpCode::Br, never_marked).ret();
    /// assert!(e.try_finish().is_err());
    /// ```
    pub fn try_finish(mut self) -> Result<MethodBody> {
        let labels = self.labels;
        let resolve = |label: EmitLabel| {
            labels[label.0].ok_or(HaoError::InvalidMethodBody(
                "label used but never marked",
                label.0,
            ))
        };
        let resolve_label = |label: EmitLabel| resolve(label).map(Label);
        for (index, target) in self.pending {
            self.body.instructions[index].operand = match target {
                PendingTarget::Single(label) => Operand::Target(resolve_label(label)?),
                PendingTarget::Switch(labels) => Operand::Switch(
                    labels
                        .into_iter()
                        .map(resolve_label)
                        .collect::<Result<_>>()?,
                ),
            };
        }
        for h in self.handlers {
            self.body.exception_handlers.push(ExceptionHandler {
                kind: match h.kind {
                    PendingKind::Catch(ty) => HandlerKind::Catch(ty),
                    PendingKind::Finally => HandlerKind::Finally,
                    PendingKind::Fault => HandlerKind::Fault,
                    PendingKind::Filter(start) => HandlerKind::Filter(resolve_label(start)?),
                },
                try_start: resolve_label(h.try_start)?,
                try_end: resolve_label(h.try_end)?,
                handler_start: resolve_label(h.handler_start)?,
                handler_end: resolve_label(h.handler_end)?,
            });
        }

        if self.document.is_some() || !self.sequence_points.is_empty() || !self.scopes.is_empty() {
            // Resolve each scope's labels to the instruction indices the debug
            // model is keyed by (the writer turns those into IL offsets).
            let scopes = self
                .scopes
                .into_iter()
                .map(|s| {
                    Ok(LocalScope {
                        start: resolve(s.start)?,
                        end: resolve(s.end)?,
                        locals: s.locals,
                    })
                })
                .collect::<Result<_>>()?;
            self.body.debug = Some(MethodDebug {
                document: self.document,
                sequence_points: self.sequence_points,
                scopes,
            });
        }
        Ok(self.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::well_known::SystemType;
    use crate::dotnet::entries::{ConstantValue, Entry, TypeRef};
    use crate::dotnet::module::{ModuleKind, TargetRuntime};
    use crate::Module;

    fn int_token() -> MemberToken {
        MemberToken::TypeRef(Entry::new(TypeRef {
            namespace: "System".into(),
            name: "Int32".into(),
            ..Default::default()
        }))
    }

    #[test]
    #[should_panic(expected = "at most 65534 locals")]
    fn declaring_too_many_locals_panics_instead_of_wrapping() {
        let mut e = Emitter::new();
        for index in 0..0xFFFE {
            assert_eq!(e.declare_local(TypeSig::INT32), index);
        }
        e.declare_local(TypeSig::INT32);
    }

    #[test]
    fn unmarked_labels_fail_try_finish() {
        let unmarked_branch = || {
            let mut e = Emitter::new();
            let never = e.label();
            let _unused = e.label();
            e.branch(OpCode::Br, never).ret();
            e
        };
        assert!(matches!(
            unmarked_branch().try_finish(),
            Err(HaoError::InvalidMethodBody(
                "label used but never marked",
                0
            ))
        ));
        let panic = std::panic::catch_unwind(|| unmarked_branch().finish());
        assert!(panic.is_err());

        // A label nothing uses may stay unmarked.
        let mut e = Emitter::new();
        let _unused = e.label();
        e.ret();
        assert_eq!(e.try_finish().unwrap().instructions.len(), 1);

        let mut e = Emitter::new();
        let (start, end) = (e.label(), e.label());
        e.mark(start);
        e.op(OpCode::Endfinally).ret();
        e.exception_finally(start, start, start, end);
        assert!(e.try_finish().is_err());
    }

    #[test]
    fn exception_filter_records_a_filtered_region() {
        // try { throw null; } catch when (true) { }
        let body = Emitter::build(|e| {
            let (start, filter, handler, end) = (e.label(), e.label(), e.label(), e.label());
            e.mark(start);
            e.op(OpCode::Ldnull).op(OpCode::Throw);
            e.mark(filter);
            e.pop().ldc_i4(1).op(OpCode::Endfilter);
            e.mark(handler);
            e.pop().branch(OpCode::Leave, end);
            e.mark(end);
            e.op(OpCode::Ret);
            e.exception_filter(start, filter, filter, handler, end);
        });
        let [h] = body.exception_handlers.as_slice() else {
            panic!("one region");
        };
        assert_eq!(h.kind, HandlerKind::Filter(Label(2)));
        assert_eq!((h.try_start, h.try_end), (Label(0), Label(2)));
        assert_eq!((h.handler_start, h.handler_end), (Label(5), Label(7)));
    }

    #[test]
    fn try_finally_records_a_finally_region() {
        let body = Emitter::build(|e| {
            e.try_finally(
                |e| {
                    e.op(OpCode::Nop);
                },
                |e| {
                    e.op(OpCode::Nop);
                },
            );
            e.op(OpCode::Ret);
        });
        let [h] = body.exception_handlers.as_slice() else {
            panic!("one region");
        };
        assert_eq!(h.kind, HandlerKind::Finally);
        // try is [start, handler_start); handler is [handler_start, end).
        assert_eq!(h.try_end, h.handler_start);
        assert!(h.try_start.0 < h.handler_start.0 && h.handler_start.0 < h.handler_end.0);
    }

    #[test]
    fn try_fault_records_a_fault_region() {
        let body = Emitter::build(|e| {
            e.try_fault(
                |e| {
                    e.op(OpCode::Nop);
                },
                |e| {
                    e.op(OpCode::Nop);
                },
            );
            e.op(OpCode::Ret);
        });
        let [h] = body.exception_handlers.as_slice() else {
            panic!("one region");
        };
        assert_eq!(h.kind, HandlerKind::Fault);
        assert_eq!(h.try_end, h.handler_start);
    }

    #[test]
    fn try_filter_records_a_filtered_region() {
        let body = Emitter::build(|e| {
            e.try_filter(
                |e| {
                    e.op(OpCode::Nop);
                },
                |e| {
                    e.pop().ldc_i4(1);
                },
                |e| {
                    e.pop();
                },
            );
            e.op(OpCode::Ret);
        });
        let [h] = body.exception_handlers.as_slice() else {
            panic!("one region");
        };
        // The filter starts where the try ends.
        assert_eq!(h.kind, HandlerKind::Filter(h.try_end));
        assert!(h.try_end.0 < h.handler_start.0);
    }

    #[test]
    #[should_panic(expected = "label marked twice")]
    fn marking_a_label_twice_panics() {
        let mut e = Emitter::new();
        let label = e.label();
        e.mark(label);
        e.op(OpCode::Nop);
        e.mark(label);
    }

    #[test]
    fn token_bearing_helpers_emit_opcode_and_operand() {
        let mut module = Module::new("E", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let int32 = module.corlib_type(SystemType::Int32).unwrap();
        let tok = |t: &TypeDefOrRef| MemberToken::from(t.clone());

        let body = Emitter::build(|e| {
            e.box_(tok(&int32))
                .unbox_any(tok(&int32))
                .unbox(tok(&int32))
                .isinst(tok(&object))
                .ldelem(tok(&int32))
                .stelem(tok(&int32))
                .ldelem_ref()
                .stelem_ref()
                .initobj(tok(&int32))
                .ldobj(tok(&int32))
                .stobj(tok(&int32))
                .ldtoken(tok(&object))
                .ret();
        });

        let opcodes: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
        assert_eq!(
            opcodes,
            [
                OpCode::Box,
                OpCode::Unbox_Any,
                OpCode::Unbox,
                OpCode::Isinst,
                OpCode::Ldelem,
                OpCode::Stelem,
                OpCode::Ldelem_Ref,
                OpCode::Stelem_Ref,
                OpCode::Initobj,
                OpCode::Ldobj,
                OpCode::Stobj,
                OpCode::Ldtoken,
                OpCode::Ret,
            ]
        );

        // The typed helpers carry the element/type token; the `.ref` forms don't.
        assert!(matches!(body.instructions[0].operand, Operand::Token(_)));
        assert_eq!(body.instructions[6].operand, Operand::None);
        assert_eq!(body.instructions[7].operand, Operand::None);
        match &body.instructions[4].operand {
            Operand::Token(t) => assert!(t.as_type().is_some()),
            other => panic!("ldelem operand should be a type token, got {other:?}"),
        }
    }

    #[test]
    fn int_array_emits_newarr_then_stelem_per_value() {
        let token = int_token();
        let body = Emitter::build(|e| {
            e.int_array(token, &[10, 20]).ret();
        });
        let opcodes: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
        assert_eq!(
            opcodes,
            [
                OpCode::Ldc_I4_2, // length
                OpCode::Newarr,
                OpCode::Dup,
                OpCode::Ldc_I4_0, // index 0
                OpCode::Ldc_I4_S, // value 10
                OpCode::Stelem_I4,
                OpCode::Dup,
                OpCode::Ldc_I4_1, // index 1
                OpCode::Ldc_I4_S, // value 20
                OpCode::Stelem_I4,
                OpCode::Ret,
            ]
        );
    }

    #[test]
    fn new_array_emits_length_then_newarr() {
        let token = int_token();
        let body = Emitter::build(|e| {
            e.new_array(token, 3).ret();
        });
        let opcodes: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
        assert_eq!(opcodes, [OpCode::Ldc_I4_3, OpCode::Newarr, OpCode::Ret]);
    }

    #[test]
    fn ldftn_and_ldvirtftn_carry_the_method_token() {
        let token = int_token();
        let body = Emitter::build(|e| {
            e.ldftn(token.clone()).ldvirtftn(token).ret();
        });
        assert_eq!(body.instructions[0].opcode, OpCode::Ldftn);
        assert_eq!(body.instructions[1].opcode, OpCode::Ldvirtftn);
        assert!(matches!(body.instructions[0].operand, Operand::Token(_)));
    }

    #[test]
    fn load_constants_emits_one_load_each() {
        let body = Emitter::build(|e| {
            e.load_constants(&[
                ConstantValue::I4(7),
                ConstantValue::String("hi".into()),
                ConstantValue::Null,
            ])
            .ret();
        });
        let opcodes: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
        assert_eq!(
            opcodes,
            [OpCode::Ldc_I4_7, OpCode::Ldstr, OpCode::Ldnull, OpCode::Ret]
        );
    }
}
