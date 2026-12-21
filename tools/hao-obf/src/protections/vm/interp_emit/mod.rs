//! Emit the `HaoVm` interpreter class: a static type with the bytecode blob, a
//! boxed `object[]` operand stack, and a `Run(int methodId, object[] args)`
//! dispatcher that fetch-decodes the blob one [`VmInstr`](super::isa) at a time.
//!
//! The dispatcher is written with the extended
//! [`managed_body!`](hao::managed_body) — a `loop` over a `switch (op)` whose
//! cases are the handlers — calling small helper methods for the operand-stack
//! and blob reads. The operand stack and its pointer are `[ThreadStatic]` fields
//! (`Stack`/`Sp`), so concurrent `Run` calls on different threads each get their
//! own stack and cannot corrupt one another; within a single thread the `base`/
//! `Sp` save-restore keeps a re-entrant (reflective) nested call correct. The
//! stack is allocated lazily per thread by `EnsureStack` (a `.cctor` can only
//! initialize a thread-static field for its own thread).
//!
//! Scope matches [`compiler`](super::compiler): the integer core, 32- and
//! 64-bit. The operand stack holds boxed `int`s and boxed `long`s; the
//! arithmetic/comparison/conversion handlers dispatch on each boxed operand's
//! runtime type (`isinst int64`), so one handler serves both widths. `int`- and
//! `long`-typed args/locals move as `object`.
//!
//! The blob is stored xor-encrypted (an LCG keystream, [`encrypt_blob`]) with
//! its opcode tags already permuted by the compiler; the `.cctor` decrypts
//! `Code` in place at VM startup and builds the tag-inverse `OpMap` the
//! dispatcher consults, so a static dump of the type shows neither the
//! plaintext bytecode nor the canonical opcode table.

mod cctor;
mod cipher;
mod dispatcher;
mod reflection;
mod stack;
mod value_ops;

use hao::prelude::well_known::{
    BitConverterMethod, ConstructorInfoMethod, FieldInfoMethod, MethodBaseMethod,
    SystemReflectionType, SystemType,
};
use hao::prelude::*;

use super::isa::{OperandCipher, TagPermutation};
use crate::Result;

pub use cipher::{decrypt_blob, encrypt_blob, LCG_A, LCG_C};

/// Operand-stack depth and local-slot count a virtualized method may use.
pub const STACK_SIZE: i32 = 1024;
/// Max locals a virtualized method may declare (the per-call `locals` array).
pub const MAX_LOCALS: i32 = 256;

/// Handles into the emitted VM that the call stub needs.
pub struct HaoVm {
    /// `object Run(int methodId, object[] args)` — what each stub calls.
    pub run: Entry<Method>,
}

/// Corlib and reflection references the interpreter's IL uses, imported into
/// the module once before the `HaoVm` type is built.
struct Imports {
    object: TypeDefOrRef,
    byte: TypeDefOrRef,
    int: TypeDefOrRef,
    long_t: TypeDefOrRef,
    single_t: TypeDefOrRef,
    double_t: TypeDefOrRef,
    string_type: TypeDefOrRef,
    method_base: TypeDefOrRef,
    ctor_info: TypeDefOrRef,
    field_info: TypeDefOrRef,
    method_base_sig: TypeSig,
    mb_invoke: MemberToken,
    ctor_invoke: MemberToken,
    field_get: MemberToken,
    field_set: MemberToken,
    get_method: MemberToken,
    get_field: MemberToken,
    bits_to_single: MemberToken,
    bits_to_double: MemberToken,
}

/// The static fields of the emitted `HaoVm` type.
struct VmFields {
    code: Entry<Field>,
    op_map: Entry<Field>,
    entries_f: Entry<Field>,
    stack: Entry<Field>,
    sp: Entry<Field>,
    methods_f: Entry<Field>,
    fields_f: Entry<Field>,
    strings_f: Entry<Field>,
}

/// The `HaoVm` type under construction: its `TypeDef`, the references its IL
/// uses, and its static fields. Each emitter submodule adds its methods to it.
struct HaoVmType {
    holder: Entry<TypeDef>,
    imports: Imports,
    fields: VmFields,
}

/// Emits the `HaoVm` type into `module`: the `blob` (all virtualized methods'
/// bytecode) and `entries` (methodId → entry offset) go into fields built by
/// the type's `.cctor`. Returns the `Run` handle for the stubs.
pub fn emit(
    module: &mut Module,
    blob: &[u8],
    entries: &[u32],
    tables: &super::compiler::Tables,
    perm: &TagPermutation,
    key: i32,
    cipher: &OperandCipher,
) -> Result<HaoVm> {
    let object = module.corlib_type(SystemType::Object)?;
    let byte = module.corlib_type(SystemType::Byte)?;
    let int = module.corlib_type(SystemType::Int32)?;
    let long_t = module.corlib_type(SystemType::Int64)?;
    let single_t = module.corlib_type(SystemType::Single)?;
    let double_t = module.corlib_type(SystemType::Double)?;
    let string_type = module.corlib_type(SystemType::String)?;
    let byte_sig = TypeSig::value_type(byte.clone());

    // Reflection: resolve methods/fields by handle in the .cctor, then invoke
    // them (and read fields) at run time. The 5-/4-arg Invoke overloads take a
    // `BindingFlags`, so the dispatcher can pass `DoNotWrapExceptions` and let a
    // thrown exception propagate unwrapped.
    let method_base = module.import_well_known_type(SystemReflectionType::MethodBase)?;
    let ctor_info = module.import_well_known_type(SystemReflectionType::ConstructorInfo)?;
    let field_info = module.import_well_known_type(SystemReflectionType::FieldInfo)?;
    let method_base_sig = TypeSig::class(method_base.clone());
    let field_info_sig = TypeSig::class(field_info.clone());
    let mb_invoke = module.import_well_known_method(MethodBaseMethod::InvokeWithBinder)?;
    let ctor_invoke = module.import_well_known_method(ConstructorInfoMethod::InvokeWithBinder)?;
    let field_get = module.import_well_known_method(FieldInfoMethod::GetValue)?;
    let field_set = module.import_well_known_method(FieldInfoMethod::SetValue)?;
    let get_method =
        module.import_well_known_method(MethodBaseMethod::GetMethodFromHandleGeneric)?;
    let get_field = module.import_well_known_method(FieldInfoMethod::GetFieldFromHandleGeneric)?;
    // Reinterpret the raw bits of a float literal (the compiler stores r4/r8 as
    // their IEEE bit pattern, carried through the `i32`/`i64` operand cipher).
    let bits_to_single = module.import_well_known_method(BitConverterMethod::Int32BitsToSingle)?;
    let bits_to_double = module.import_well_known_method(BitConverterMethod::Int64BitsToDouble)?;

    let holder = module.add_static_class("", "HaoVm")?;

    // `[ThreadStatic]`: the evaluation stack and its pointer are *per thread*, so
    // two threads running `Run` concurrently never share — and so never clobber —
    // the operand stack (#11a). Single-thread re-entry (a virtualized method
    // reflectively invoking another) still shares the one thread's stack, so the
    // `base`/`Sp` save-restore in `Run` keeps nested frames correct. The
    // devirtualizer keys only on the `.cctor` tables and `Run`, never on these
    // fields, so marking them thread-static is transparent to it.
    let thread_static = module.corlib_attribute(SystemType::ThreadStaticAttribute)?;

    // ── fields ──
    let field = |name: &str, ty: TypeSig| {
        holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig { ty },
        ))
    };
    let thread_static_field = |name: &str, ty: TypeSig| {
        let mut f = Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig { ty },
        );
        f.custom_attributes
            .push(CustomAttribute::without_arguments(thread_static.clone()));
        holder.add_field(f)
    };
    let code = field("Code", TypeSig::sz_array(byte_sig.clone()));
    let op_map = field("OpMap", TypeSig::sz_array(byte_sig));
    let entries_f = field("Entries", TypeSig::sz_array(TypeSig::INT32));
    let stack = thread_static_field("Stack", TypeSig::sz_array(TypeSig::OBJECT));
    let sp = thread_static_field("Sp", TypeSig::INT32);
    let methods_f = field("Methods", TypeSig::sz_array(method_base_sig.clone()));
    let fields_f = field("Fields", TypeSig::sz_array(field_info_sig.clone()));
    let strings_f = field("Strings", TypeSig::sz_array(TypeSig::STRING));

    let vm = HaoVmType {
        holder,
        imports: Imports {
            object,
            byte,
            int,
            long_t,
            single_t,
            double_t,
            string_type,
            method_base,
            ctor_info,
            field_info,
            method_base_sig,
            mb_invoke,
            ctor_invoke,
            field_get,
            field_set,
            get_method,
            get_field,
            bits_to_single,
            bits_to_double,
        },
        fields: VmFields {
            code,
            op_map,
            entries_f,
            stack,
            sp,
            methods_f,
            fields_f,
            strings_f,
        },
    };

    let stack_helpers = stack::emit_stack_helpers(&vm, cipher);
    let value_ops = value_ops::emit_value_ops(&vm, &stack_helpers);
    let ensure_stack = stack::emit_ensure_stack(&vm);
    let reflection = reflection::emit_reflection_helpers(&vm, &stack_helpers);
    let run =
        dispatcher::emit_dispatcher(&vm, &stack_helpers, &value_ops, &reflection, &ensure_stack);
    cctor::emit_cctor(&vm, blob, entries, tables, perm, key)?;

    Ok(HaoVm { run })
}

// ── helper methods (short, raw) ──
/// Adds a public static helper method `name(params) -> ret` with `body` to the
/// `HaoVm` type.
fn add_helper(
    holder: &Entry<TypeDef>,
    name: &str,
    ret: TypeSig,
    params: Vec<TypeSig>,
    body: MethodBody,
) -> Entry<Method> {
    holder
        .add_method(Method::public_static(name, MethodSig::new_static(ret, params)).with_body(body))
}
