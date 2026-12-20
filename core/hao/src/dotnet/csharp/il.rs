use std::fmt::{self, Write};

use super::{CSharpWriter, ToCSharpWith, WriteCSharp};
use crate::dotnet::{
    entries::MemberRefParent,
    il::{instruction_offsets, MemberToken, MethodBody, Operand},
};

/// Lists the instructions as `// IL_0000: opcode operand` comment lines.
impl WriteCSharp for MethodBody {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        write_il(w, self)
    }
}

fn write_il<W: Write>(w: &mut CSharpWriter<'_, W>, body: &MethodBody) -> fmt::Result {
    let offsets = instruction_offsets(&body.instructions);
    let label = |index: usize| format!("IL_{:04x}", offsets.get(index).copied().unwrap_or(0));

    let mut lines = vec![format!("// maxstack {}", body.max_stack)];
    for (i, local) in body.locals.iter().enumerate() {
        lines.push(format!("// local {}: {}", i, local.to_csharp_with(w)));
    }
    for (index, instruction) in body.instructions.iter().enumerate() {
        let mut line = format!("// {}: {}", label(index), instruction.opcode);
        match &instruction.operand {
            Operand::None => {}
            Operand::Int32(v) => write!(line, " {}", v)?,
            Operand::Int64(v) => write!(line, " {}", v)?,
            Operand::Float32(v) => write!(line, " {}", v)?,
            Operand::Float64(v) => write!(line, " {}", v)?,
            Operand::Target(t) => write!(line, " {}", label(t.0))?,
            Operand::Switch(targets) => {
                let targets: Vec<String> = targets.iter().map(|t| label(t.0)).collect();
                write!(line, " ({})", targets.join(", "))?;
            }
            Operand::Local(i) => write!(line, " V_{}", i)?,
            Operand::Arg(i) => write!(line, " A_{}", i)?,
            Operand::String(s) => write!(line, " {:?}", s)?,
            Operand::RawString(units) => write!(line, " \"{}\"", escape_utf16(units))?,
            Operand::Sig(sig) => write!(line, " {}", sig.to_csharp_with(w))?,
            Operand::Token(token) => write!(line, " {}", token_name(w, token))?,
        }
        lines.push(line);
    }
    for handler in &body.exception_handlers {
        lines.push(format!(
            "// .try {} to {} {} handler {} to {}",
            label(handler.try_start.0),
            label(handler.try_end.0),
            handler.kind_name(),
            label(handler.handler_start.0),
            label(handler.handler_end.0),
        ));
    }
    for line in lines {
        w.comment(&line)?;
        w.newline()?;
    }
    Ok(())
}

/// Escapes UTF-16 `units` like a Rust debug string, writing each unpaired
/// surrogate as `\u{XXXX}`.
fn escape_utf16(units: &[u16]) -> String {
    let mut out = String::new();
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(c) => out.extend(c.escape_debug()),
            Err(e) => out.push_str(&format!("\\u{{{:04X}}}", e.unpaired_surrogate())),
        }
    }
    out
}

fn token_name<W: Write>(w: &CSharpWriter<'_, W>, token: &MemberToken) -> String {
    match token {
        MemberToken::TypeDef(t) => t.get().full_name(),
        MemberToken::TypeRef(t) => t.get().full_name(),
        MemberToken::TypeSpec(t) => t.get().signature.to_csharp_with(w),
        MemberToken::Field(f) => qualified(&f.get().declaring_type, &f.get().name),
        MemberToken::Method(m) => qualified(&m.get().declaring_type, &m.get().name),
        MemberToken::MemberRef(m) => {
            let m = m.get();
            let parent = match &m.parent {
                MemberRefParent::ModuleRef(r) => r.get().name.clone(),
                MemberRefParent::Method(r) => r.get().name.clone(),
                MemberRefParent::TypeSpec(t) => t.get().signature.to_csharp_with(w),
                p => p.as_type().map(|t| t.full_name()).unwrap_or_default(),
            };
            format!("{}::{}", parent, m.name)
        }
        MemberToken::MethodSpec(m) => {
            let m = m.get();
            let args: Vec<String> = m
                .instantiation
                .iter()
                .map(|a| a.to_csharp_with(w))
                .collect();
            let method = match &m.method {
                crate::dotnet::entries::MethodDefOrRef::Method(d) => {
                    token_name(w, &MemberToken::Method(d.clone()))
                }
                crate::dotnet::entries::MethodDefOrRef::MemberRef(r) => {
                    token_name(w, &MemberToken::MemberRef(r.clone()))
                }
            };
            format!("{}<{}>", method, args.join(", "))
        }
    }
}

fn qualified(
    declaring: &crate::dotnet::entries::WeakEntry<crate::dotnet::entries::TypeDef>,
    name: &str,
) -> String {
    match declaring.upgrade() {
        Some(t) => format!("{}::{}", t.get().full_name(), name),
        None => name.to_owned(),
    }
}
