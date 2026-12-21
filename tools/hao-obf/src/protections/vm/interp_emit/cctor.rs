//! The type initializer: decrypts the bytecode blob, builds the tag-inverse
//! `OpMap`, the entry table, and the reflection member and string tables.

use hao::dotnet::il::OpCode;
use hao::prelude::*;

use super::cipher::{emit_decrypt_in_place, DecryptLocals};
use super::{encrypt_blob, HaoVmType, Imports, VmFields};
use crate::protections::array_data;
use crate::protections::vm::compiler::Tables;
use crate::protections::vm::isa::TagPermutation;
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
        value_type,
        initialize_array,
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

    // The blob is stored xor-encrypted (LCG keystream) and the tag bytes are
    // already permuted by the compiler; the cctor decrypts Code in place and
    // builds the tag-inverse `OpMap` the dispatcher reads.
    let data_field = |name: &str, bytes: Vec<u8>| {
        let data_type = holder.add_nested_type(array_data::sized_value_type(
            TypeAttributes::NestedPrivate,
            &format!("{name}Bytes"),
            value_type.clone(),
            bytes.len(),
        ));
        holder.add_field(array_data::data_field(
            &format!("{name}Data"),
            data_type,
            bytes,
        ))
    };
    let code_data = &data_field("Code", encrypt_blob(blob, key));
    let op_map_data = &data_field("OpMap", perm.inverse_table().to_vec());
    let entries_data = data_field(
        "Entries",
        entries
            .iter()
            .flat_map(|entry| entry.to_le_bytes())
            .collect(),
    );
    let cctor_body = Emitter::build(|e| {
        for (table, data) in [(code, code_data), (op_map, op_map_data)] {
            let length = data.get().initial_value.as_ref().map_or(0, Vec::len);
            array_data::emit_initialized_array(
                e,
                byte.clone(),
                length,
                data.clone(),
                initialize_array.clone(),
            );
            e.stsfld(table.clone());
        }
        array_data::emit_initialized_array(
            e,
            int.clone(),
            entries.len(),
            entries_data,
            initialize_array.clone(),
        );
        e.stsfld(entries_f.clone());
        let locals = DecryptLocals::declare(e);
        emit_decrypt_in_place(
            e,
            locals,
            |e| {
                e.ldsfld(code.clone());
            },
            |e| {
                e.ldc_i4(key);
            },
        );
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
