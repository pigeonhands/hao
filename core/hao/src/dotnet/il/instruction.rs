//! [`Instruction`]s and their [`Operand`]s: constructors, size, call and branch queries.

use super::*;
use crate::dotnet::signature::MethodSig;

/// Index of an instruction in [`MethodBody::instructions`].
/// Equal to `instructions.len()` for the end of the method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Label(pub usize);
/// An instruction's operand. Which variant an opcode takes is given by its
/// [`OpCode::operand_type`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum Operand {
    /// No operand (`add`, `ret`, `ldarg.0`, ...).
    None,
    /// An `int32` immediate: `ldc.i4`, `ldc.i4.s` (which must fit in `i8`).
    Int32(i32),
    /// An `int64` immediate, for `ldc.i8`.
    Int64(i64),
    /// A `float32` immediate, for `ldc.r4`.
    Float32(f32),
    /// A `float64` immediate, for `ldc.r8`.
    Float64(f64),
    /// A branch target: the instruction the branch jumps to.
    Target(Label),
    /// The jump table of `switch`, one target per case.
    Switch(Vec<Label>),
    /// A local variable index (`ldloc.s`, `stloc`, `ldloca`, ...).
    Local(u16),
    /// An argument index (`ldarg.s`, `starg`, `ldarga`, ...). Index 0 is `this` in
    /// instance methods.
    Arg(u16),
    /// A type, field or method (`call`, `newobj`, `ldfld`, `box`, `ldtoken`, ...).
    Token(MemberToken),
    /// A string literal, for `ldstr`.
    String(String),
    /// A `ldstr` literal that isn't valid UTF-16 (it holds an unpaired
    /// surrogate, as string-encrypting obfuscators often produce), kept as its
    /// raw UTF-16 code units so it round-trips exactly. The reader yields this
    /// only for such literals; every valid one is a [`String`](Self::String).
    RawString(Vec<u16>),
    /// The call-site signature of `calli`, boxed to keep [`Instruction`] small.
    Sig(Box<MethodSig>),
}

impl From<&str> for Operand {
    fn from(value: &str) -> Self {
        Self::String(value.into())
    }
}

impl From<String> for Operand {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<MemberToken> for Operand {
    fn from(value: MemberToken) -> Self {
        Self::Token(value)
    }
}

/// One IL instruction: an opcode and its operand.
///
/// Branch operands are instruction indices ([`Label`]), not byte offsets, so
/// instructions can be inserted and removed without re-encoding; offsets are
/// worked out when the body is written. The constructors pick the short form
/// where there is one.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Instruction {
    /// What the instruction does.
    pub opcode: OpCode,
    /// Its operand; [`Operand::None`] for opcodes that take none.
    pub operand: Operand,
}

impl Instruction {
    /// An instruction with any operand. Nothing checks that the operand fits the
    /// opcode.
    pub fn new(opcode: OpCode, operand: Operand) -> Self {
        Self { opcode, operand }
    }

    /// An instruction without an operand, e.g. `add` or `ldnull`.
    pub fn simple(opcode: OpCode) -> Self {
        Self::new(opcode, Operand::None)
    }

    /// `pop`: discards the top of the stack.
    pub fn pop() -> Self {
        Self::simple(OpCode::Pop)
    }

    /// `ret`: returns from the method, with the return value (if any) on the stack.
    pub fn ret() -> Self {
        Self::simple(OpCode::Ret)
    }

    /// `ldstr`: pushes a string literal.
    pub fn ldstr(value: impl Into<String>) -> Self {
        Self::new(OpCode::Ldstr, Operand::String(value.into()))
    }

    /// `call`: calls a method without virtual dispatch (static methods, base
    /// calls, value-type methods).
    pub fn call(method: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Call, Operand::Token(method.into()))
    }

    /// `callvirt`: calls an instance method with virtual dispatch and a null check.
    pub fn callvirt(method: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Callvirt, Operand::Token(method.into()))
    }

    /// A single-target branch: `opcode` (e.g. [`OpCode::Br`], [`OpCode::Brtrue`],
    /// [`OpCode::Beq`]) jumping to `target`. The writer keeps the form given,
    /// widening a short form whose offset doesn't fit a byte but never
    /// shrinking a long one, so pass the long opcode unless the short encoding
    /// is wanted, or call [`MethodBody::optimize_branches`] to pick the
    /// smallest form of every branch.
    pub fn branch(opcode: OpCode, target: Label) -> Self {
        Self::new(opcode, Operand::Target(target))
    }

    /// `br`: an unconditional branch to `target`.
    pub fn br(target: Label) -> Self {
        Self::branch(OpCode::Br, target)
    }

    /// Calls the native function at `address` with the arguments on the stack.
    /// `signature` is usually [`MethodSig::native`].
    pub fn call_native(address: usize, signature: MethodSig) -> [Self; 3] {
        [
            Self::new(OpCode::Ldc_I8, Operand::Int64(address as i64)),
            Self::simple(OpCode::Conv_I),
            Self::new(OpCode::Calli, Operand::Sig(Box::new(signature))),
        ]
    }

    /// `newobj`: creates an object by calling `constructor` (a `.ctor`) and pushes it.
    pub fn newobj(constructor: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Newobj, Operand::Token(constructor.into()))
    }

    /// `newarr`: pops a length and pushes a new single-dimension array whose
    /// elements have type `element_type`.
    pub fn newarr(element_type: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Newarr, Operand::Token(element_type.into()))
    }

    /// `ldtoken`: pushes the runtime handle for a type, method, or field.
    pub fn ldtoken(member: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldtoken, Operand::Token(member.into()))
    }

    /// `ldftn`: pushes a function pointer (`native int`) to `method`, e.g. to pass
    /// to a delegate's `.ctor`.
    pub fn ldftn(method: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldftn, Operand::Token(method.into()))
    }

    /// `ldvirtftn`: pops an object and pushes a function pointer (`native int`) to
    /// the virtual `method` as resolved on that object.
    pub fn ldvirtftn(method: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldvirtftn, Operand::Token(method.into()))
    }

    /// Retargets this instruction to a plain `call` of `method`: sets the opcode
    /// to `Call` and the operand to its token. Used to rewrite a call so it goes
    /// through a proxy method instead of the original target.
    pub fn retarget_call(&mut self, method: impl Into<MemberToken>) {
        self.opcode = OpCode::Call;
        self.operand = Operand::Token(method.into());
    }

    /// `ldfld`: pops an object and pushes the value of its instance `field`.
    pub fn ldfld(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldfld, Operand::Token(field.into()))
    }

    /// `ldflda`: pops an object and pushes the address of its instance `field`.
    pub fn ldflda(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldflda, Operand::Token(field.into()))
    }

    /// `stfld`: pops an object and a value and stores the value into instance `field`.
    pub fn stfld(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Stfld, Operand::Token(field.into()))
    }

    /// `ldsfld`: pushes the value of static `field`.
    pub fn ldsfld(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Ldsfld, Operand::Token(field.into()))
    }

    /// `stsfld`: pops a value and stores it into static `field`.
    pub fn stsfld(field: impl Into<MemberToken>) -> Self {
        Self::new(OpCode::Stsfld, Operand::Token(field.into()))
    }

    /// The single instruction that loads `value` onto the stack: an `ldc.i4`/
    /// `ldc.i8`/`ldc.r4`/`ldc.r8` for a numeric or boolean/char constant,
    /// `ldstr` for a string, or `ldnull` for
    /// [`ConstantValue::Null`](crate::dotnet::entries::ConstantValue::Null).
    pub fn load_constant(value: &crate::dotnet::entries::ConstantValue) -> Self {
        use crate::dotnet::entries::ConstantValue as C;
        match value {
            C::Bool(v) => Self::ldc_i4(i32::from(*v)),
            C::Char(v) => Self::ldc_i4(i32::from(*v)),
            C::I1(v) => Self::ldc_i4(i32::from(*v)),
            C::U1(v) => Self::ldc_i4(i32::from(*v)),
            C::I2(v) => Self::ldc_i4(i32::from(*v)),
            C::U2(v) => Self::ldc_i4(i32::from(*v)),
            C::I4(v) => Self::ldc_i4(*v),
            C::U4(v) => Self::ldc_i4(*v as i32),
            C::I8(v) => Self::new(OpCode::Ldc_I8, Operand::Int64(*v)),
            C::U8(v) => Self::new(OpCode::Ldc_I8, Operand::Int64(*v as i64)),
            C::R4(v) => Self::new(OpCode::Ldc_R4, Operand::Float32(*v)),
            C::R8(v) => Self::new(OpCode::Ldc_R8, Operand::Float64(*v)),
            C::String(s) => Self::ldstr(s.clone()),
            C::Null => Self::simple(OpCode::Ldnull),
        }
    }

    /// `opcode` (a general form: `ldarg`, `stloc`, `ldc.i4`, ...) with `operand`,
    /// in the smallest encoding that holds the operand.
    fn shortest_form(opcode: OpCode, operand: Operand) -> Self {
        let mut instruction = Self::new(opcode, operand);
        instruction.optimize_macro();
        instruction
    }

    /// `ldc.i4` using the shortest encoding for `value`.
    pub fn ldc_i4(value: i32) -> Self {
        Self::shortest_form(OpCode::Ldc_I4, Operand::Int32(value))
    }

    /// `ldarg` using the shortest encoding for `index`.
    pub fn ldarg(index: u16) -> Self {
        Self::shortest_form(OpCode::Ldarg, Operand::Arg(index))
    }

    /// `ldarga` (the address of an argument) using the shortest encoding for
    /// `index`.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, OpCode};
    ///
    /// assert_eq!(Instruction::ldarga(2).opcode, OpCode::Ldarga_S);
    /// assert_eq!(Instruction::ldarga(300).opcode, OpCode::Ldarga);
    /// ```
    pub fn ldarga(index: u16) -> Self {
        Self::shortest_form(OpCode::Ldarga, Operand::Arg(index))
    }

    /// `starg` (pop into an argument) using the shortest encoding for `index`.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, OpCode};
    ///
    /// assert_eq!(Instruction::starg(0).opcode, OpCode::Starg_S);
    /// assert_eq!(Instruction::starg(300).opcode, OpCode::Starg);
    /// ```
    pub fn starg(index: u16) -> Self {
        Self::shortest_form(OpCode::Starg, Operand::Arg(index))
    }

    /// `ldloc` using the shortest encoding for `index`.
    pub fn ldloc(index: u16) -> Self {
        Self::shortest_form(OpCode::Ldloc, Operand::Local(index))
    }

    /// `ldloca` (the address of a local) using the shortest encoding for
    /// `index`.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, OpCode};
    ///
    /// assert_eq!(Instruction::ldloca(1).opcode, OpCode::Ldloca_S);
    /// assert_eq!(Instruction::ldloca(300).opcode, OpCode::Ldloca);
    /// ```
    pub fn ldloca(index: u16) -> Self {
        Self::shortest_form(OpCode::Ldloca, Operand::Local(index))
    }

    /// `stloc` using the shortest encoding for `index`.
    pub fn stloc(index: u16) -> Self {
        Self::shortest_form(OpCode::Stloc, Operand::Local(index))
    }

    /// Encoded size in bytes.
    pub fn size(&self) -> usize {
        self.opcode.size()
            + match &self.operand {
                Operand::Switch(targets) => targets.len() * 4,
                _ => 0,
            }
    }

    /// Whether this is a method call: `call`, `callvirt`, `newobj` or `calli`.
    pub fn is_call(&self) -> bool {
        matches!(
            self.opcode,
            OpCode::Call | OpCode::Callvirt | OpCode::Newobj | OpCode::Calli
        )
    }

    /// Whether this is a managed method call naming a method token: `call` or
    /// `callvirt` only. Narrower than [`is_call`](Self::is_call), which also
    /// matches `newobj` (construction) and `calli` (indirect).
    pub fn is_managed_call(&self) -> bool {
        self.opcode.is_managed_call()
    }

    /// For a token-based call (`call`/`callvirt`/`newobj`), the method being
    /// called. `None` for non-calls and for `calli` (which carries a signature,
    /// not a token).
    pub fn callee(&self) -> Option<&MemberToken> {
        match &self.operand {
            Operand::Token(token) if self.is_call() => Some(token),
            _ => None,
        }
    }

    /// The signature of the method a call targets — from the callee token, or the
    /// inline signature of `calli`. `None` if this is not a call.
    pub fn call_sig(&self) -> Option<MethodSig> {
        self.with_call_sig(MethodSig::clone)
    }

    /// Runs `f` on the signature [`call_sig`](Self::call_sig) would clone,
    /// borrowed in place — no clone when you only need to read it (an arity, a
    /// return type). `None` if this is not a call.
    pub fn with_call_sig<R>(&self, f: impl FnOnce(&MethodSig) -> R) -> Option<R> {
        match &self.operand {
            Operand::Token(token) if self.is_call() => token.with_method_sig(f),
            Operand::Sig(sig) if self.opcode == OpCode::Calli => Some(f(sig)),
            _ => None,
        }
    }

    /// How a call dispatches: [`Ctor`](CallKind::Ctor) for `newobj`,
    /// [`Virtual`](CallKind::Virtual) for `callvirt`, and
    /// [`Instance`](CallKind::Instance)/[`Static`](CallKind::Static) for
    /// `call`/`calli` depending on whether the signature has a `this`. `None` for
    /// non-calls.
    pub fn call_kind(&self) -> Option<CallKind> {
        Some(match self.opcode {
            OpCode::Newobj => CallKind::Ctor,
            OpCode::Callvirt => CallKind::Virtual,
            OpCode::Call | OpCode::Calli => {
                if self.with_call_sig(MethodSig::has_this).unwrap_or(false) {
                    CallKind::Instance
                } else {
                    CallKind::Static
                }
            }
            _ => return None,
        })
    }

    /// The number of argument values a call consumes from the stack: the declared
    /// parameters and varargs, plus the receiver for an instance `call`/`callvirt`
    /// (but not for `newobj`, whose object is produced, not popped). `None` for
    /// non-calls — this is the count [`MethodBody::call_arguments`] recovers.
    /// The function pointer `calli` pops after its arguments is not an argument.
    ///
    /// [`MethodBody::call_arguments`]: MethodBody::call_arguments
    pub fn arg_count(&self) -> Option<usize> {
        let with_receiver = self.opcode != OpCode::Newobj;
        self.with_call_sig(|sig| sig.stack_argument_count(with_receiver))
    }

    /// How many values this instruction pops and pushes, as `(pop, push)`. `ret`
    /// pops one when `returns_value` (the enclosing method returns a value), so
    /// pass that through from the owning method's signature.
    pub fn stack_delta(&self, returns_value: bool) -> (i32, i32) {
        stack_effect(self, returns_value)
    }

    /// The constant this instruction pushes, if it is a literal push (`ldc.*`,
    /// `ldstr`, `ldnull`), including the short `ldc.i4.*` forms. `None` otherwise.
    ///
    /// An `ldstr` whose literal isn't valid UTF-16 ([`Operand::RawString`], an
    /// unpaired surrogate) is `None` too: [`Const::Str`] holds a `String`, which
    /// can't represent it, and a lossy conversion would hand back a different
    /// literal. Read the code units from the operand instead.
    pub fn const_value(&self) -> Option<Const> {
        Some(match (self.opcode, &self.operand) {
            (OpCode::Ldnull, _) => Const::Null,
            (OpCode::Ldstr, Operand::String(s)) => Const::Str(s.clone()),
            (OpCode::Ldc_I4 | OpCode::Ldc_I4_S, Operand::Int32(v)) => Const::I4(*v),
            (OpCode::Ldc_I4_M1, _) => Const::I4(-1),
            (OpCode::Ldc_I4_0, _) => Const::I4(0),
            (OpCode::Ldc_I4_1, _) => Const::I4(1),
            (OpCode::Ldc_I4_2, _) => Const::I4(2),
            (OpCode::Ldc_I4_3, _) => Const::I4(3),
            (OpCode::Ldc_I4_4, _) => Const::I4(4),
            (OpCode::Ldc_I4_5, _) => Const::I4(5),
            (OpCode::Ldc_I4_6, _) => Const::I4(6),
            (OpCode::Ldc_I4_7, _) => Const::I4(7),
            (OpCode::Ldc_I4_8, _) => Const::I4(8),
            (OpCode::Ldc_I8, Operand::Int64(v)) => Const::I8(*v),
            (OpCode::Ldc_R4, Operand::Float32(v)) => Const::R4(*v),
            (OpCode::Ldc_R8, Operand::Float64(v)) => Const::R8(*v),
            _ => return None,
        })
    }

    /// Whether this instruction is a single-target branch (`br`, `brtrue`, `beq`,
    /// …). `switch` is excluded; it has many targets.
    pub fn is_branch(&self) -> bool {
        matches!(self.operand, Operand::Target(_))
    }

    /// The target of a single-target branch, if any (not `switch`).
    pub fn branch_target(&self) -> Option<Label> {
        match self.operand {
            Operand::Target(label) => Some(label),
            _ => None,
        }
    }

    /// Every instruction this one can jump to: the target of a branch or
    /// `leave`, each case of a `switch` in order, and nothing for any other
    /// instruction.
    ///
    /// ```
    /// use hao::dotnet::il::{Instruction, Label, OpCode, Operand};
    ///
    /// let switch = Instruction::new(OpCode::Switch, Operand::Switch(vec![Label(4), Label(9)]));
    /// assert_eq!(switch.branch_targets(), [Label(4), Label(9)]);
    /// assert_eq!(Instruction::br(Label(2)).branch_targets(), [Label(2)]);
    /// assert!(Instruction::ret().branch_targets().is_empty());
    /// ```
    pub fn branch_targets(&self) -> &[Label] {
        match &self.operand {
            Operand::Target(target) => std::slice::from_ref(target),
            Operand::Switch(targets) => targets,
            Operand::None
            | Operand::Int32(_)
            | Operand::Int64(_)
            | Operand::Float32(_)
            | Operand::Float64(_)
            | Operand::Local(_)
            | Operand::Arg(_)
            | Operand::Token(_)
            | Operand::String(_)
            | Operand::RawString(_)
            | Operand::Sig(_) => &[],
        }
    }
}

/// Byte offset of every instruction, plus one extra for the end of the code:
/// `instructions.len() + 1` entries.
///
/// Each instruction is sized in the form it is stored in. A body is not
/// always written in that form: writing widens a short form whose operand
/// doesn't fit (a `br.s` over more than 127 bytes, an `ldloc.s` of local
/// 300), which moves everything after it. So these are the offsets of a body
/// as written only when nothing in it needs widening, as is the case for
/// instructions read from a module and not edited since. For the offsets a
/// body is written with, use
/// [`MethodBody::written_il_offsets`](super::MethodBody::written_il_offsets).
///
/// ```
/// use hao::dotnet::il::{instruction_offsets, Instruction, Label, MethodBody, OpCode};
///
/// // `br.s` over 200 one-byte `nop`s: 2 bytes as stored, 5 once written.
/// let mut instructions = vec![Instruction::branch(OpCode::Br_S, Label(201))];
/// instructions.extend((0..200).map(|_| Instruction::simple(OpCode::Nop)));
/// instructions.push(Instruction::ret());
///
/// let stored = instruction_offsets(&instructions);
/// assert_eq!((stored[1], stored[202]), (2, 203));
///
/// let body = MethodBody { instructions, ..Default::default() };
/// let written = body.written_il_offsets().unwrap();
/// assert_eq!((written.instruction_offsets[1], written.code_size), (5, 206));
/// ```
pub fn instruction_offsets(instructions: &[Instruction]) -> Vec<u32> {
    let mut offsets = Vec::with_capacity(instructions.len() + 1);
    let mut offset = 0;
    for instruction in instructions {
        offsets.push(offset);
        offset += instruction.size() as u32;
    }
    offsets.push(offset);
    offsets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn const_value_reads_literal_pushes() {
        assert_eq!(
            Instruction::ldstr("hi").const_value(),
            Some(Const::Str("hi".into()))
        );
        assert_eq!(
            Instruction::simple(OpCode::Ldnull).const_value(),
            Some(Const::Null)
        );
        assert_eq!(
            Instruction::simple(OpCode::Ldc_I4_1).const_value(),
            Some(Const::I4(1))
        );
        assert_eq!(
            Instruction::simple(OpCode::Ldc_I4_M1).const_value(),
            Some(Const::I4(-1))
        );
        assert_eq!(
            Instruction::ldc_i4(1000).const_value(),
            Some(Const::I4(1000))
        );
        assert_eq!(
            Instruction::new(OpCode::Ldc_I8, Operand::Int64(9)).const_value(),
            Some(Const::I8(9))
        );
        assert_eq!(Instruction::simple(OpCode::Add).const_value(), None);
    }

    #[test]
    fn ftn_and_retarget_helpers() {
        use crate::dotnet::entries::{Entry, TypeRef};
        let token = MemberToken::TypeRef(Entry::new(TypeRef {
            namespace: "System".into(),
            name: "Int32".into(),
            ..Default::default()
        }));

        let ldftn = Instruction::ldftn(token.clone());
        assert_eq!(ldftn.opcode, OpCode::Ldftn);
        assert_eq!(ldftn.operand, Operand::Token(token.clone()));

        let ldvirtftn = Instruction::ldvirtftn(token.clone());
        assert_eq!(ldvirtftn.opcode, OpCode::Ldvirtftn);

        // retarget_call rewrites an existing instruction to a plain `call`.
        let mut call = Instruction::callvirt(token.clone());
        call.retarget_call(token.clone());
        assert_eq!(call.opcode, OpCode::Call);
        assert_eq!(call.operand, Operand::Token(token));
        assert!(call.is_call());
    }

    #[test]
    fn branch_helpers() {
        let br = Instruction::new(OpCode::Br_S, Operand::Target(Label(3)));
        assert!(br.is_branch());
        assert_eq!(br.branch_target(), Some(Label(3)));
        let add = Instruction::simple(OpCode::Add);
        assert!(!add.is_branch());
        assert_eq!(add.branch_target(), None);
    }

    #[test]
    fn is_managed_call_excludes_newobj_and_calli() {
        use crate::dotnet::entries::{Entry, TypeRef};
        let token = MemberToken::TypeRef(Entry::new(TypeRef {
            namespace: "System".into(),
            name: "Object".into(),
            ..Default::default()
        }));

        for opcode in [OpCode::Call, OpCode::Callvirt] {
            assert!(opcode.is_managed_call());
            let instr = Instruction::new(opcode, Operand::Token(token.clone()));
            assert!(instr.is_managed_call());
            assert!(instr.is_call());
        }

        // newobj and calli are calls, but not managed-token calls.
        let newobj = Instruction::newobj(token.clone());
        assert!(newobj.is_call());
        assert!(!newobj.is_managed_call());
        assert!(!OpCode::Newobj.is_managed_call());

        let calli = Instruction::new(OpCode::Calli, Operand::Sig(Box::default()));
        assert!(calli.is_call());
        assert!(!calli.is_managed_call());
        assert!(!OpCode::Calli.is_managed_call());

        assert!(!Instruction::simple(OpCode::Add).is_managed_call());
    }

    #[test]
    fn branch_constructors() {
        let br = Instruction::br(Label(7));
        assert_eq!(br.opcode, OpCode::Br);
        assert_eq!(br.operand, Operand::Target(Label(7)));
        assert_eq!(br.branch_target(), Some(Label(7)));

        let brtrue = Instruction::branch(OpCode::Brtrue, Label(2));
        assert_eq!(brtrue.opcode, OpCode::Brtrue);
        assert_eq!(brtrue.operand, Operand::Target(Label(2)));
        assert!(brtrue.is_branch());
    }

    #[test]
    fn instructions_and_signatures_stay_small() {
        use crate::dotnet::signature::{MethodSig, TypeSig};
        eprintln!(
            "Instruction {} Operand {} TypeSig {} MethodSig {}",
            size_of::<Instruction>(),
            size_of::<Operand>(),
            size_of::<TypeSig>(),
            size_of::<MethodSig>()
        );
        // Bodies hold hundreds of thousands of instructions: large operands
        // (calli signatures, array shapes) are boxed so the common ones stay compact.
        assert!(size_of::<Instruction>() <= 40);
        assert!(size_of::<TypeSig>() <= 40);
    }
}
