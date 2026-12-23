//! Textual IL: [`Instruction`]'s [`Display`](fmt::Display) form and
//! [`MethodBody::disassemble`], in the style of ILAsm.
//!
//! The text is for reading and diffing, not for assembling back: type names
//! carry no assembly scope.
//!
//! ```
//! use hao::dotnet::il::{Emitter, OpCode};
//!
//! // return arg0 ? 1 : 100;
//! let body = Emitter::build(|e| {
//!     let otherwise = e.label();
//!     e.ldarg(0).branch(OpCode::Brfalse_S, otherwise);
//!     e.ldc_i4(1).ret();
//!     e.mark(otherwise);
//!     e.ldc_i4(100).ret();
//! });
//! assert_eq!(
//!     body.disassemble(),
//!     "\
//! .maxstack 0
//! IL_0000: ldarg.0
//! IL_0001: brfalse.s IL_0005
//! IL_0003: ldc.i4.1
//! IL_0004: ret
//! IL_0005: ldc.i4.s 100
//! IL_0007: ret
//! "
//! );
//! ```

use std::fmt::{self, Write};

use super::{
    ExceptionHandler, HandlerKind, Instruction, InstructionFormat, Label, MemberToken, MethodBody,
    Operand,
};
use crate::dotnet::{
    entries::{MemberRefParent, MethodDefOrRef, TypeDefOrRef},
    signature::{CallingConvention, MemberRefSig, MethodSig, PrimitiveType, TypeSig},
};

/// The instruction as ILAsm would write it: the mnemonic, then the operand.
/// A branch target is an instruction index, written `@index`, since a lone
/// instruction has no byte offsets; [`MethodBody::disassemble`] writes
/// `IL_xxxx` labels instead, and [`MethodBody::format_instruction`] writes
/// either for one instruction of a body.
///
/// ```
/// use hao::dotnet::il::{Instruction, Label, OpCode};
///
/// assert_eq!(Instruction::ldc_i4(100).to_string(), "ldc.i4.s 100");
/// assert_eq!(Instruction::ldstr("a\"b").to_string(), r#"ldstr "a\"b""#);
/// assert_eq!(Instruction::branch(OpCode::Brtrue, Label(7)).to_string(), "brtrue @7");
/// assert_eq!(Instruction::ldloc(9).to_string(), "ldloc.s V_9");
/// assert_eq!(Instruction::ret().to_string(), "ret");
/// ```
impl fmt::Display for Instruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_instruction(f, self, &|label| format!("@{}", label.0))
    }
}

impl MethodBody {
    /// The body as text, one line per instruction, in the style of ILAsm:
    /// `.maxstack`, the `.locals`, each instruction as
    /// `IL_xxxx: mnemonic operand` with `xxxx` its byte offset in hex and
    /// branch targets written as the label of their instruction, then one
    /// `.try` line per exception handler.
    ///
    /// The listing is of the code as it is written to a module: a short form
    /// whose operand doesn't fit (a `br.s` over more than 127 bytes, an
    /// `ldloc.s` of local 300) appears in its long form, and the offsets are
    /// the written ones. A label that names no instruction is written
    /// `IL_????`.
    ///
    /// Each instruction line is `label: instruction`, with the label and the
    /// instruction as [`instruction_formatter`](Self::instruction_formatter)
    /// gives them in the default [`InstructionFormat`]; use that to lay a
    /// listing out differently.
    ///
    /// ```
    /// use hao::dotnet::{
    ///     il::{Emitter, OpCode},
    ///     signature::TypeSig,
    /// };
    ///
    /// let body = Emitter::build(|e| {
    ///     let total = e.declare_local(TypeSig::INT32);
    ///     e.try_finally(
    ///         |e| { e.ldarg(0).stloc(total); },
    ///         |e| { e.op(OpCode::Nop); },
    ///     );
    ///     e.ldloc(total).ret();
    /// });
    /// assert_eq!(
    ///     body.disassemble(),
    ///     "\
    /// .maxstack 0
    /// .locals init (
    ///     [0] int32
    /// )
    /// IL_0000: ldarg.0
    /// IL_0001: stloc.0
    /// IL_0002: leave IL_0009
    /// IL_0007: nop
    /// IL_0008: endfinally
    /// IL_0009: ldloc.0
    /// IL_000a: ret
    /// .try IL_0000 to IL_0007 finally handler IL_0007 to IL_0009
    /// "
    /// );
    /// ```
    pub fn disassemble(&self) -> String {
        let mut text = String::new();
        self.write_disassembly(&mut text)
            .expect("writing to a String cannot fail");
        text
    }

    fn write_disassembly(&self, out: &mut String) -> fmt::Result {
        let formatter = self.instruction_formatter(&InstructionFormat::default());
        let label = |label: Label| formatter.label(label);

        writeln!(out, ".maxstack {}", self.max_stack)?;
        if !self.locals.is_empty() {
            let init = if self.init_locals { " init" } else { "" };
            writeln!(out, ".locals{init} (")?;
            for (index, local) in self.locals.iter().enumerate() {
                let separator = if index + 1 == self.locals.len() {
                    ""
                } else {
                    ","
                };
                writeln!(out, "    [{index}] {}{separator}", type_name(local))?;
            }
            writeln!(out, ")")?;
        }
        for index in 0..formatter.instruction_count() {
            let instruction = formatter.instruction(index).unwrap_or_default();
            writeln!(out, "{}: {instruction}", label(Label(index)))?;
        }
        for handler in &self.exception_handlers {
            write_handler(out, handler, &label)?;
        }
        Ok(())
    }
}

fn write_handler(
    out: &mut impl Write,
    handler: &ExceptionHandler,
    label: &dyn Fn(Label) -> String,
) -> fmt::Result {
    write!(
        out,
        ".try {} to {} ",
        label(handler.try_start),
        label(handler.try_end)
    )?;
    match &handler.kind {
        HandlerKind::Catch(catch_type) => {
            write!(out, "catch {}", type_def_or_ref_name(catch_type))?
        }
        HandlerKind::Filter(filter_start) => write!(out, "filter {}", label(*filter_start))?,
        HandlerKind::Finally => write!(out, "finally")?,
        HandlerKind::Fault => write!(out, "fault")?,
    }
    writeln!(
        out,
        " handler {} to {}",
        label(handler.handler_start),
        label(handler.handler_end)
    )
}

/// Writes the instruction's mnemonic, then its operand if it has one, with
/// each branch target written as `label` gives it.
pub(super) fn write_instruction(
    out: &mut impl Write,
    instruction: &Instruction,
    label: &dyn Fn(Label) -> String,
) -> fmt::Result {
    out.write_str(instruction.opcode.name())?;
    if instruction.operand != Operand::None {
        out.write_char(' ')?;
        write_operand(out, &instruction.operand, label)?;
    }
    Ok(())
}

/// Writes an operand as it follows the mnemonic (nothing for no operand),
/// with each branch target written as `label` gives it.
pub(super) fn write_operand(
    out: &mut impl Write,
    operand: &Operand,
    label: &dyn Fn(Label) -> String,
) -> fmt::Result {
    match operand {
        Operand::None => Ok(()),
        Operand::Int32(value) => write!(out, "{value}"),
        Operand::Int64(value) => write!(out, "{value}"),
        Operand::Float32(value) => write!(out, "{value:?}"),
        Operand::Float64(value) => write!(out, "{value:?}"),
        Operand::Target(target) => out.write_str(&label(*target)),
        Operand::Switch(targets) => {
            let targets: Vec<String> = targets.iter().map(|target| label(*target)).collect();
            write!(out, "({})", targets.join(", "))
        }
        Operand::Local(index) => write!(out, "V_{index}"),
        Operand::Arg(index) => write!(out, "A_{index}"),
        Operand::Token(token) => out.write_str(&token_text(token)),
        Operand::String(value) => write!(out, "\"{}\"", value.escape_debug()),
        Operand::RawString(units) => write!(out, "\"{}\"", escape_utf16(units)),
        Operand::Sig(signature) => out.write_str(&method_sig_text(signature, "")),
    }
}

/// Escapes UTF-16 `units` like a Rust debug string, writing each unpaired
/// surrogate as `\u{XXXX}`.
pub(crate) fn escape_utf16(units: &[u16]) -> String {
    let mut out = String::new();
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(c) => out.extend(c.escape_debug()),
            Err(e) => out.push_str(&format!("\\u{{{:04X}}}", e.unpaired_surrogate())),
        }
    }
    out
}

/// A token operand: a type by name, a field as `type Declaring::Name`, a
/// method as `[instance] return Declaring::Name<type args>(parameters)`.
fn token_text(token: &MemberToken) -> String {
    match token {
        MemberToken::TypeDef(ty) => ty.get().full_name(),
        MemberToken::TypeRef(ty) => ty.get().full_name(),
        MemberToken::TypeSpec(ty) => type_name(&ty.get().signature),
        MemberToken::Field(field) => {
            let field = field.get();
            let declaring = field
                .declaring_type
                .upgrade()
                .map(|ty| ty.get().full_name())
                .unwrap_or_default();
            format!(
                "{} {declaring}::{}",
                type_name(&field.signature.ty),
                field.name
            )
        }
        MemberToken::Method(_) | MemberToken::MemberRef(_) => method_or_field_ref_text(token, ""),
        MemberToken::MethodSpec(spec) => {
            let spec = spec.get();
            let type_args: Vec<String> = spec.instantiation.iter().map(type_name).collect();
            let type_args = format!("<{}>", type_args.join(", "));
            let method = match &spec.method {
                MethodDefOrRef::Method(method) => MemberToken::Method(method.clone()),
                MethodDefOrRef::MemberRef(method) => MemberToken::MemberRef(method.clone()),
            };
            method_or_field_ref_text(&method, &type_args)
        }
    }
}

/// The text of a method definition or a member reference, with `type_args`
/// (`<int32>`, or nothing) after the method's name.
fn method_or_field_ref_text(token: &MemberToken, type_args: &str) -> String {
    match token {
        MemberToken::Method(method) => {
            let method = method.get();
            let declaring = method
                .declaring_type
                .upgrade()
                .map(|ty| ty.get().full_name())
                .unwrap_or_default();
            let name = format!("{declaring}::{}{type_args}", method.name);
            method_sig_text(&method.signature, &name)
        }
        MemberToken::MemberRef(member) => {
            let member = member.get();
            let declaring = match &member.parent {
                MemberRefParent::TypeDef(ty) => ty.get().full_name(),
                MemberRefParent::TypeRef(ty) => ty.get().full_name(),
                MemberRefParent::TypeSpec(ty) => type_name(&ty.get().signature),
                MemberRefParent::ModuleRef(module) => format!("[.module {}]", module.get().name),
                MemberRefParent::Method(method) => method
                    .get()
                    .declaring_type
                    .upgrade()
                    .map(|ty| ty.get().full_name())
                    .unwrap_or_default(),
            };
            let name = format!("{declaring}::{}{type_args}", member.name);
            match &member.signature {
                MemberRefSig::Method(signature) => method_sig_text(signature, &name),
                MemberRefSig::Field(field) => format!("{} {name}", type_name(&field.ty)),
            }
        }
        MemberToken::TypeDef(_)
        | MemberToken::TypeRef(_)
        | MemberToken::TypeSpec(_)
        | MemberToken::Field(_)
        | MemberToken::MethodSpec(_) => token_text(token),
    }
}

/// `[instance] [calling convention] return name(parameters)`; `name` is empty
/// for the stand-alone signature of a `calli`.
fn method_sig_text(signature: &MethodSig, name: &str) -> String {
    let mut text = String::new();
    if signature.has_this() {
        text.push_str("instance ");
    }
    let convention = match signature.calling_convention {
        CallingConvention::Default
        | CallingConvention::Field
        | CallingConvention::LocalSig
        | CallingConvention::Property
        | CallingConvention::GenericInst => "",
        CallingConvention::C => "unmanaged cdecl ",
        CallingConvention::StdCall => "unmanaged stdcall ",
        CallingConvention::ThisCall => "unmanaged thiscall ",
        CallingConvention::FastCall => "unmanaged fastcall ",
        CallingConvention::VarArg | CallingConvention::NativeVarArg => "vararg ",
        CallingConvention::Unmanaged => "unmanaged ",
    };
    text.push_str(convention);
    text.push_str(&type_name(&signature.ret));
    if !name.is_empty() {
        text.push(' ');
        text.push_str(name);
    }
    let mut params: Vec<String> = signature.params.iter().map(type_name).collect();
    if !signature.varargs.is_empty() {
        params.push("...".to_owned());
        params.extend(signature.varargs.iter().map(type_name));
    }
    text.push('(');
    text.push_str(&params.join(", "));
    text.push(')');
    text
}

fn type_def_or_ref_name(ty: &TypeDefOrRef) -> String {
    match ty {
        TypeDefOrRef::TypeDef(ty) => ty.get().full_name(),
        TypeDefOrRef::TypeRef(ty) => ty.get().full_name(),
        TypeDefOrRef::TypeSpec(ty) => type_name(&ty.get().signature),
    }
}

/// A type as ILAsm spells it: `int32`, `class System.Text.StringBuilder`,
/// `valuetype System.Guid`, `string[]`, `int32&`, `!0`.
fn type_name(ty: &TypeSig) -> String {
    match ty {
        TypeSig::Primitive(primitive) => primitive_name(*primitive).to_owned(),
        TypeSig::ValueType(ty) => format!("valuetype {}", type_def_or_ref_name(ty)),
        TypeSig::Class(ty) => format!("class {}", type_def_or_ref_name(ty)),
        TypeSig::Ptr(pointee) => format!("{}*", type_name(pointee)),
        TypeSig::ByRef(referent) => format!("{}&", type_name(referent)),
        TypeSig::Pinned(pinned) => format!("{} pinned", type_name(pinned)),
        TypeSig::SzArray(element) => format!("{}[]", type_name(element)),
        TypeSig::Array { element, shape } => {
            let dimensions: Vec<String> = (0..shape.rank as usize)
                .map(|dimension| {
                    match (shape.lo_bounds.get(dimension), shape.sizes.get(dimension)) {
                        (Some(low), Some(size)) => {
                            format!("{low}...{}", i64::from(*low) + i64::from(*size) - 1)
                        }
                        (Some(low), None) => format!("{low}..."),
                        (None, Some(size)) => size.to_string(),
                        (None, None) => String::new(),
                    }
                })
                .collect();
            format!("{}[{}]", type_name(element), dimensions.join(","))
        }
        TypeSig::GenericInst { generic, args } => {
            let args: Vec<String> = args.iter().map(type_name).collect();
            format!("{}<{}>", type_name(generic), args.join(", "))
        }
        TypeSig::Var(index) => format!("!{index}"),
        TypeSig::MVar(index) => format!("!!{index}"),
        TypeSig::FnPtr(signature) => format!("method {}", method_sig_text(signature, "*")),
        TypeSig::Modified {
            required,
            modifier,
            ty,
        } => {
            let keyword = if *required { "modreq" } else { "modopt" };
            format!(
                "{} {keyword}({})",
                type_name(ty),
                type_def_or_ref_name(modifier)
            )
        }
    }
}

fn primitive_name(primitive: PrimitiveType) -> &'static str {
    match primitive {
        PrimitiveType::Void => "void",
        PrimitiveType::Boolean => "bool",
        PrimitiveType::Char => "char",
        PrimitiveType::I1 => "int8",
        PrimitiveType::U1 => "uint8",
        PrimitiveType::I2 => "int16",
        PrimitiveType::U2 => "uint16",
        PrimitiveType::I4 => "int32",
        PrimitiveType::U4 => "uint32",
        PrimitiveType::I8 => "int64",
        PrimitiveType::U8 => "uint64",
        PrimitiveType::R4 => "float32",
        PrimitiveType::R8 => "float64",
        PrimitiveType::String => "string",
        PrimitiveType::TypedByRef => "typedref",
        PrimitiveType::I => "native int",
        PrimitiveType::U => "native uint",
        PrimitiveType::Object => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::well_known::{StringMethod, SystemType, WellKnownMethod};
    use crate::dotnet::il::{Emitter, OpCode};
    use crate::dotnet::module::{ModuleKind, TargetRuntime};
    use crate::Module;

    fn module() -> Module {
        Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    #[test]
    fn tokens_are_written_with_their_signatures() {
        let mut module = module();
        let concat = module
            .import_well_known_method(WellKnownMethod::String(StringMethod::Concat2))
            .unwrap();
        assert_eq!(
            Instruction::call(concat).to_string(),
            "call string System.String::Concat(string, string)"
        );
        let length = module
            .import_well_known_method(WellKnownMethod::String(StringMethod::GetLength))
            .unwrap();
        assert_eq!(
            Instruction::callvirt(length).to_string(),
            "callvirt instance int32 System.String::get_Length()"
        );
        let guid = module.corlib_type(SystemType::Guid).unwrap();
        assert_eq!(
            Instruction::newarr(guid.clone()).to_string(),
            "newarr System.Guid"
        );
        assert_eq!(
            type_name(&TypeSig::sz_array(TypeSig::value_type(guid))),
            "valuetype System.Guid[]"
        );
    }

    #[test]
    fn operands_of_every_kind_are_written() {
        let text = |instruction: Instruction| instruction.to_string();
        assert_eq!(text(Instruction::simple(OpCode::Add)), "add");
        assert_eq!(text(Instruction::ldc_i4(-1)), "ldc.i4.m1");
        assert_eq!(
            text(Instruction::new(OpCode::Ldc_I8, Operand::Int64(-5))),
            "ldc.i8 -5"
        );
        assert_eq!(
            text(Instruction::new(OpCode::Ldc_R8, Operand::Float64(1.0))),
            "ldc.r8 1.0"
        );
        assert_eq!(
            text(Instruction::new(OpCode::Ldc_R4, Operand::Float32(f32::NAN))),
            "ldc.r4 NaN"
        );
        assert_eq!(
            text(Instruction::new(
                OpCode::Switch,
                Operand::Switch(vec![Label(1), Label(4)])
            )),
            "switch (@1, @4)"
        );
        assert_eq!(
            text(Instruction::new(OpCode::Starg_S, Operand::Arg(2))),
            "starg.s A_2"
        );
        assert_eq!(
            text(Instruction::new(
                OpCode::Ldstr,
                Operand::RawString(vec![0x61, 0xD800])
            )),
            "ldstr \"a\\u{D800}\""
        );
        let native = MethodSig::new_static(TypeSig::VOID, vec![TypeSig::NATIVE_INT]);
        assert_eq!(
            text(Instruction::new(
                OpCode::Calli,
                Operand::Sig(Box::new(native))
            )),
            "calli void(native int)"
        );
    }

    #[test]
    fn listing_uses_the_written_offsets_and_forms() {
        // `br.s` over 200 bytes of `nop` is written as a 5-byte `br`.
        let body = Emitter::build(|e| {
            let end = e.label();
            e.branch(OpCode::Br_S, end);
            for _ in 0..200 {
                e.op(OpCode::Nop);
            }
            e.mark(end);
            e.ret();
        });
        let text = body.disassemble();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[1], "IL_0000: br IL_00cd");
        assert_eq!(lines[2], "IL_0005: nop");
        assert_eq!(lines.last(), Some(&"IL_00cd: ret"));
    }

    #[test]
    fn handlers_and_bad_labels_are_listed() {
        let mut module = module();
        let exception = module.corlib_type(SystemType::Exception).unwrap();
        let mut body = Emitter::build(|e| {
            e.try_catch(
                exception,
                |e| {
                    e.op(OpCode::Nop);
                },
                |e| {
                    e.pop();
                },
            );
            e.ret();
        });
        assert_eq!(
            body.disassemble().lines().last(),
            Some(".try IL_0000 to IL_0006 catch System.Exception handler IL_0006 to IL_000c")
        );
        body.exception_handlers[0].handler_end = Label(99);
        let text = body.disassemble();
        assert!(text.ends_with("handler IL_0006 to IL_????\n"), "{text}");
    }
}
