//! The type initializer: decrypts the bytecode blob, builds the tag-inverse
//! `OpMap`, the entry table, and the reflection member and string tables.

use hao::dotnet::il::OpCode;
use hao::prelude::*;

use super::{encrypt_blob, HaoVmType, Imports, VmFields, LCG_A, LCG_C};
use crate::protections::vm::compiler::Tables;
use crate::protections::vm::isa::{TagPermutation, OPCODE_COUNT};
use crate::Result;

/// Emits the `HaoVm` `.cctor` that materializes `blob`, `entries` and `tables`.
pub(super) fn emit_cctor(
    vm: &HaoVmType,
    blob: &[u8],
    entries: &[u32],
    tables: &Tables,
    perm: &TagPermutation,
    key: i32,
) -> Result<()> {
    let HaoVmType {
        holder,
        imports,
        fields,
    } = vm;
    let Imports {
        byte,
        int,
        string_type,
        method_base,
        field_info,
        get_method,
        get_field,
        ..
    } = imports;
    let VmFields {
        code,
        op_map,
        entries_f,
        methods_f,
        fields_f,
        strings_f,
        ..
    } = fields;
    // The declaring-type token each method/field needs for GetXFromHandle.
    fn declaring(tok: &MemberToken) -> Result<MemberToken> {
        use hao::dotnet::entries::TypeDefOrRef;
        let ty = tok.declaring_type().ok_or_else(|| {
            crate::Error::Protection(format!("VM: no declaring type for {}", tok.display_name()))
        })?;
        Ok(match ty {
            TypeDefOrRef::TypeDef(t) => MemberToken::TypeDef(t),
            TypeDefOrRef::TypeRef(t) => MemberToken::TypeRef(t),
            TypeDefOrRef::TypeSpec(t) => MemberToken::TypeSpec(t),
        })
    }
    let methods_tbl: Vec<(MemberToken, MemberToken)> = tables
        .methods
        .iter()
        .map(|m| Ok((m.clone(), declaring(m)?)))
        .collect::<Result<_>>()?;
    let fields_tbl: Vec<(MemberToken, MemberToken)> = tables
        .fields
        .iter()
        .map(|f| Ok((f.clone(), declaring(f)?)))
        .collect::<Result<_>>()?;
    let strings_tbl = tables.strings.clone();

    // ── the type's .cctor: build Code, Entries, allocate Stack ──
    // The blob is stored xor-encrypted (LCG keystream) and the tag bytes are
    // already permuted by the compiler; the cctor decrypts Code in place and
    // builds the tag-inverse `OpMap` the dispatcher reads.
    let encrypted = encrypt_blob(blob, key);
    let inverse = *perm.inverse_table();
    let entries = entries.to_vec();
    let byte_for_map = byte.clone();
    let cctor_body = Emitter::build(|e| {
        // Code = new byte[len]; Code[i] = encrypted[i];
        e.ldc_i4(encrypted.len() as i32);
        e.newarr(byte.clone());
        for (i, &b) in encrypted.iter().enumerate() {
            e.dup()
                .ldc_i4(i as i32)
                .ldc_i4(b as i32)
                .op(OpCode::Stelem_I1);
        }
        e.stsfld(code.clone());
        // Decrypt Code in place: for (i=0; i<Code.Length; i++) {
        //   Code[i] ^= (byte)(state >> 24); state = state*A + C; }
        let state = e.declare_local(TypeSig::INT32);
        let di = e.declare_local(TypeSig::INT32);
        e.ldc_i4(key).stloc(state);
        e.ldc_i4(0).stloc(di);
        let top = e.label();
        let done = e.label();
        e.mark(top);
        e.ldloc(di)
            .ldsfld(code.clone())
            .op(OpCode::Ldlen)
            .op(OpCode::Conv_I4)
            .branch(OpCode::Bge, done);
        // Code[di] = (Code[di] ^ (state >> 24))
        e.ldsfld(code.clone()).ldloc(di); // array, index
        e.ldsfld(code.clone()).ldloc(di).op(OpCode::Ldelem_U1); // Code[di]
        e.ldloc(state).ldc_i4(24).op(OpCode::Shr_Un);
        e.op(OpCode::Xor).op(OpCode::Conv_U1).op(OpCode::Stelem_I1);
        // state = state * A + C
        e.ldloc(state)
            .ldc_i4(LCG_A)
            .op(OpCode::Mul)
            .ldc_i4(LCG_C)
            .op(OpCode::Add)
            .stloc(state);
        e.ldloc(di).ldc_i4(1).op(OpCode::Add).stloc(di);
        e.branch(OpCode::Br, top);
        e.mark(done);
        // OpMap = new byte[OPCODE_COUNT]; OpMap[i] = inverse[i];
        e.ldc_i4(OPCODE_COUNT as i32).newarr(byte_for_map.clone());
        for (i, &canonical) in inverse.iter().enumerate() {
            e.dup()
                .ldc_i4(i as i32)
                .ldc_i4(canonical as i32)
                .op(OpCode::Stelem_I1);
        }
        e.stsfld(op_map.clone());
        // Entries = new int[entries.len()]; Entries[i] = off;
        e.ldc_i4(entries.len() as i32);
        e.newarr(int.clone());
        for (i, &off) in entries.iter().enumerate() {
            e.dup()
                .ldc_i4(i as i32)
                .ldc_i4(off as i32)
                .op(OpCode::Stelem_I4);
        }
        e.stsfld(entries_f.clone());
        // `Stack` is `[ThreadStatic]` and allocated lazily per thread by
        // `EnsureStack` (a cctor can't initialize a thread-static field for every
        // thread), so it is intentionally not allocated here.
        // Methods = new MethodBase[n]; Methods[i] = GetMethodFromHandle(m, t);
        e.ldc_i4(methods_tbl.len() as i32)
            .newarr(method_base.clone());
        for (i, (m, t)) in methods_tbl.iter().enumerate() {
            e.dup().ldc_i4(i as i32);
            e.ldtoken(m.clone())
                .ldtoken(t.clone())
                .call(get_method.clone());
            e.op(OpCode::Stelem_Ref);
        }
        e.stsfld(methods_f.clone());
        // Fields = new FieldInfo[n]; Fields[i] = GetFieldFromHandle(f, t);
        e.ldc_i4(fields_tbl.len() as i32).newarr(field_info.clone());
        for (i, (f, t)) in fields_tbl.iter().enumerate() {
            e.dup().ldc_i4(i as i32);
            e.ldtoken(f.clone())
                .ldtoken(t.clone())
                .call(get_field.clone());
            e.op(OpCode::Stelem_Ref);
        }
        e.stsfld(fields_f.clone());
        // Strings = new string[n]; Strings[i] = "...";
        e.ldc_i4(strings_tbl.len() as i32)
            .newarr(string_type.clone());
        for (i, s) in strings_tbl.iter().enumerate() {
            e.dup().ldc_i4(i as i32).ldstr(s).op(OpCode::Stelem_Ref);
        }
        e.stsfld(strings_f.clone());
        e.ret();
    });
    holder.add_method(Method::new_cctor().with_body(cctor_body));
    Ok(())
}
