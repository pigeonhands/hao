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

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

use super::isa::{OperandCipher, TagPermutation, OPCODE_COUNT};
use crate::Result;

/// Operand-stack depth and local-slot count a virtualized method may use.
pub const STACK_SIZE: i32 = 1024;
/// Max locals a virtualized method may declare (the per-call `locals` array).
pub const MAX_LOCALS: i32 = 256;

/// `System.Reflection.BindingFlags.DoNotWrapExceptions`. Passed to
/// `MethodBase`/`ConstructorInfo` `Invoke` so an exception thrown by the
/// invoked method propagates as itself, rather than being wrapped in a
/// `TargetInvocationException` that the (virtualized) caller's `catch` would
/// miss.
const DO_NOT_WRAP_EXCEPTIONS: i32 = 0x0200_0000;

/// Multiplier of the LCG keystream that encrypts the bytecode blob. The blob is
/// stored xor'd with the keystream byte `(state >> 24)` — the LCG's high byte,
/// whose period is the full state rather than the short cycle of the low bits —
/// `state` advancing `state = state*A + C` (32-bit wrapping) per byte; the
/// `.cctor` decrypts it at VM startup. Shared by
/// the Rust-side encryption and the emitted decrypt loop so they stay in step.
///
/// `pub` so the compressor's loader-stub decrypt loop emits the *same* recurrence
/// over the same keystream rather than redefining the constants (see
/// [`crate::protections::compressor`]).
pub const LCG_A: i32 = 1_103_515_245;
/// Increment of the keystream LCG (see [`LCG_A`]).
pub const LCG_C: i32 = 12_345;

/// Encrypts `blob` with the LCG keystream seeded by `key` (the inverse of the
/// decrypt loop the `.cctor` emits).
///
/// The keystream is XORed byte-for-byte, so this function is its own inverse:
/// a devirtualizer recovers `key` from the emitted `.cctor` and calls this to
/// DECRYPT the blob before [`decode_all_with`](super::isa::decode_all_with).
/// It is `pub` for exactly that reuse — keeping the decrypt identical to the
/// encrypt so the two can never drift.
pub fn decrypt_blob(blob: &[u8], key: i32) -> Vec<u8> {
    encrypt_blob(blob, key)
}

/// Encrypts `blob` with the LCG keystream seeded by `key`.
///
/// Identical to [`decrypt_blob`] — the keystream is XORed byte-for-byte, so the
/// operation is its own inverse. Exposed under this name so an encrypting caller
/// (the compressor packing its payload, the VM packing its bytecode) reads as an
/// *encrypt* while sharing the single keystream definition with the decrypt side.
pub fn encrypt_blob(blob: &[u8], key: i32) -> Vec<u8> {
    let mut state = key as u32;
    blob.iter()
        .map(|&b| {
            let ks = (state >> 24) as u8;
            state = state.wrapping_mul(LCG_A as u32).wrapping_add(LCG_C as u32);
            b ^ ks
        })
        .collect()
}

/// Handles into the emitted VM that the call stub needs.
pub struct HaoVm {
    /// `object Run(int methodId, object[] args)` — what each stub calls.
    pub run: Entry<Method>,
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
    // Per-build operand keys, baked as `ldc` literals into the read helpers so
    // each inverts the cipher the compiler applied (XOR is self-inverse). A zero
    // key emits no XOR, so an identity cipher reproduces the pre-cipher IL.
    let (key_u16, key_i32, key_i64) = (cipher.u16_key, cipher.i32_key, cipher.i64_key);

    let object = module.corlib_type(SystemType::Object)?;
    let byte = module.corlib_type(SystemType::Byte)?;
    let int = module.corlib_type(SystemType::Int32)?;
    let long_t = module.corlib_type(SystemType::Int64)?;
    let single_t = module.corlib_type(SystemType::Single)?;
    let double_t = module.corlib_type(SystemType::Double)?;
    let string_type = module.corlib_type(SystemType::String)?;
    let byte_sig = TypeSig::value_type(byte.clone());

    // Reflection: resolve methods/fields by handle in the .cctor, then invoke
    // them (and read fields) at run time.
    let method_base = module.corlib_type(("System.Reflection", "MethodBase"))?;
    let ctor_info = module.corlib_type(("System.Reflection", "ConstructorInfo"))?;
    let field_info = module.corlib_type(("System.Reflection", "FieldInfo"))?;
    let rmh = TypeSig::value_type(module.corlib_type(("System", "RuntimeMethodHandle"))?);
    let rth = TypeSig::value_type(module.corlib_type(("System", "RuntimeTypeHandle"))?);
    let rfh = TypeSig::value_type(module.corlib_type(("System", "RuntimeFieldHandle"))?);
    let method_base_sig = TypeSig::class(method_base.clone());
    let field_info_sig = TypeSig::class(field_info.clone());
    let obj_array = TypeSig::sz_array(TypeSig::OBJECT);
    // The 5-/4-arg Invoke overloads take a `BindingFlags`, so the dispatcher can
    // pass `DoNotWrapExceptions` and let a thrown exception propagate unwrapped.
    let binding_flags =
        TypeSig::value_type(module.corlib_type(("System.Reflection", "BindingFlags"))?);
    let binder = TypeSig::class(module.corlib_type(("System.Reflection", "Binder"))?);
    let culture = TypeSig::class(module.corlib_type(("System.Globalization", "CultureInfo"))?);
    let mb_invoke = module.import_method(
        ("System.Reflection", "MethodBase"),
        "Invoke",
        MethodSig::new_instance(
            TypeSig::OBJECT,
            vec![
                TypeSig::OBJECT,
                binding_flags.clone(),
                binder.clone(),
                obj_array.clone(),
                culture.clone(),
            ],
        ),
    )?;
    let ctor_invoke = module.import_method(
        ("System.Reflection", "ConstructorInfo"),
        "Invoke",
        MethodSig::new_instance(
            TypeSig::OBJECT,
            vec![binding_flags, binder, obj_array.clone(), culture],
        ),
    )?;
    let field_get = module.import_method(
        ("System.Reflection", "FieldInfo"),
        "GetValue",
        MethodSig::new_instance(TypeSig::OBJECT, vec![TypeSig::OBJECT]),
    )?;
    let field_set = module.import_method(
        ("System.Reflection", "FieldInfo"),
        "SetValue",
        MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::OBJECT, TypeSig::OBJECT]),
    )?;
    let get_method = module.import_method(
        ("System.Reflection", "MethodBase"),
        "GetMethodFromHandle",
        MethodSig::new_static(method_base_sig.clone(), vec![rmh, rth.clone()]),
    )?;
    let get_field = module.import_method(
        ("System.Reflection", "FieldInfo"),
        "GetFieldFromHandle",
        MethodSig::new_static(field_info_sig.clone(), vec![rfh, rth]),
    )?;
    // Reinterpret the raw bits of a float literal (the compiler stores r4/r8 as
    // their IEEE bit pattern, carried through the `i32`/`i64` operand cipher).
    let bit_converter = module.corlib_type(("System", "BitConverter"))?;
    let bits_to_single = module.import_method_on(
        &bit_converter,
        "Int32BitsToSingle",
        MethodSig::new_static(TypeSig::FLOAT32, vec![TypeSig::INT32]),
    )?;
    let bits_to_double = module.import_method_on(
        &bit_converter,
        "Int64BitsToDouble",
        MethodSig::new_static(TypeSig::FLOAT64, vec![TypeSig::INT64]),
    )?;

    let holder = module.add_static_class("", "HaoVm")?;

    // `[ThreadStatic]`: the evaluation stack and its pointer are *per thread*, so
    // two threads running `Run` concurrently never share — and so never clobber —
    // the operand stack (#11a). Single-thread re-entry (a virtualized method
    // reflectively invoking another) still shares the one thread's stack, so the
    // `base`/`Sp` save-restore in `Run` keeps nested frames correct. The
    // devirtualizer keys only on the `.cctor` tables and `Run`, never on these
    // fields, so marking them thread-static is transparent to it.
    let thread_static = module.corlib_attribute(("System", "ThreadStaticAttribute"))?;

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

    // ── helper methods (short, raw) ──
    let helper = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        holder.add_method(
            Method::public_static(name, MethodSig::new_static(ret, params)).with_body(body),
        )
    };

    let int_tok = int.clone();
    let box_int = move |e: &mut Emitter| {
        e.emit(Instruction::new(
            OpCode::Box,
            Operand::Token(int_tok.clone().into()),
        ));
    };
    let int_tok2 = int.clone();
    let unbox_int = move |e: &mut Emitter| {
        e.emit(Instruction::new(
            OpCode::Unbox_Any,
            Operand::Token(int_tok2.clone().into()),
        ));
    };

    // return Sp
    let get_sp = helper(
        "GetSp",
        TypeSig::INT32,
        vec![],
        Emitter::build(|e| {
            e.ldsfld(sp.clone()).ret();
        }),
    );
    // Sp = v
    let set_sp = helper(
        "SetSp",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldarg(0).stsfld(sp.clone()).ret();
        }),
    );
    // return Entries[id]
    let entry_of = helper(
        "EntryOf",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(entries_f.clone())
                .ldarg(0)
                .op(OpCode::Ldelem_I4)
                .ret();
        }),
    );
    // return Code[ip]  (byte, zero-extended)
    let read_byte = helper(
        "ReadByte",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(code.clone()).ldarg(0).op(OpCode::Ldelem_U1).ret();
        }),
    );
    // return OpMap[tag]: the canonical opcode for a (permuted) tag byte.
    let map_op = helper(
        "MapOp",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(op_map.clone())
                .ldarg(0)
                .op(OpCode::Ldelem_U1)
                .ret();
        }),
    );
    // return (Code[ip] | Code[ip+1]<<8) ^ key_u16   (the cipher's inverse)
    let read_u16 = helper(
        "ReadU16",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(code.clone()).ldarg(0).op(OpCode::Ldelem_U1);
            e.ldsfld(code.clone())
                .ldarg(0)
                .ldc_i4(1)
                .op(OpCode::Add)
                .op(OpCode::Ldelem_U1)
                .ldc_i4(8)
                .op(OpCode::Shl);
            e.op(OpCode::Or);
            if key_u16 != 0 {
                e.ldc_i4(key_u16 as i32).op(OpCode::Xor);
            }
            e.ret();
        }),
    );
    // return (Code[ip] | Code[ip+1]<<8 | Code[ip+2]<<16 | Code[ip+3]<<24) ^ key_i32
    let read_i4 = helper(
        "ReadI4",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(code.clone()).ldarg(0).op(OpCode::Ldelem_U1);
            for k in 1..4i32 {
                e.ldsfld(code.clone())
                    .ldarg(0)
                    .ldc_i4(k)
                    .op(OpCode::Add)
                    .op(OpCode::Ldelem_U1)
                    .ldc_i4(8 * k)
                    .op(OpCode::Shl)
                    .op(OpCode::Or);
            }
            if key_i32 != 0 {
                e.ldc_i4(key_i32).op(OpCode::Xor);
            }
            e.ret();
        }),
    );
    // Stack[Sp] = v; Sp = Sp + 1;
    let push = helper(
        "Push",
        TypeSig::VOID,
        vec![TypeSig::OBJECT],
        Emitter::build(|e| {
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .ldarg(0)
                .op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // Sp = Sp - 1; return Stack[Sp];
    let pop = helper(
        "Pop",
        TypeSig::OBJECT,
        vec![],
        Emitter::build(|e| {
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Sub)
                .stsfld(sp.clone());
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .op(OpCode::Ldelem_Ref)
                .ret();
        }),
    );
    // Stack[Sp] = box v; Sp = Sp + 1;
    let box_int_push = box_int.clone();
    let push_i4 = helper(
        "PushI4",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(stack.clone()).ldsfld(sp.clone()).ldarg(0);
            box_int_push(e);
            e.op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // Sp = Sp - 1; return (int)Stack[Sp];
    let unbox_int_pop = unbox_int.clone();
    let pop_i4 = helper(
        "PopI4",
        TypeSig::INT32,
        vec![],
        Emitter::build(|e| {
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Sub)
                .stsfld(sp.clone());
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .op(OpCode::Ldelem_Ref);
            unbox_int_pop(e);
            e.ret();
        }),
    );

    // ── i64 support: a polymorphic (int32|int64) value model ──
    //
    // The operand stack boxes both `int` and `long`; these helpers pop their
    // operands as `object`, test the boxed runtime type with `isinst int64`, and
    // run the `int` or `long` form of the operation. One VM opcode therefore
    // serves both widths, so the compiler never has to track stack types.

    // ReadI8(ip): the little-endian int64 at Code[ip..ip+8], XORed by key_i64.
    let read_i8 = helper(
        "ReadI8",
        TypeSig::INT64,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(code.clone())
                .ldarg(0)
                .op(OpCode::Ldelem_U1)
                .op(OpCode::Conv_I8);
            for k in 1..8i32 {
                e.ldsfld(code.clone())
                    .ldarg(0)
                    .ldc_i4(k)
                    .op(OpCode::Add)
                    .op(OpCode::Ldelem_U1)
                    .op(OpCode::Conv_I8)
                    .ldc_i4(8 * k)
                    .op(OpCode::Shl)
                    .op(OpCode::Or);
            }
            if key_i64 != 0 {
                e.ldc_i8(key_i64).op(OpCode::Xor);
            }
            e.ret();
        }),
    );
    // PushI8(v): Stack[Sp] = box v; Sp = Sp + 1;
    let push_i8 = helper(
        "PushI8",
        TypeSig::VOID,
        vec![TypeSig::INT64],
        Emitter::build(|e| {
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .ldarg(0)
                .box_(long_t.clone())
                .op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // PushR4(bits): Stack[Sp] = box (Single)BitConverter.Int32BitsToSingle(bits); Sp++;
    let push_r4 = helper(
        "PushR4",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .ldarg(0)
                .call(bits_to_single.clone())
                .box_(single_t.clone())
                .op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // PushR8(bits): Stack[Sp] = box (Double)BitConverter.Int64BitsToDouble(bits); Sp++;
    let push_r8 = helper(
        "PushR8",
        TypeSig::VOID,
        vec![TypeSig::INT64],
        Emitter::build(|e| {
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .ldarg(0)
                .call(bits_to_double.clone())
                .box_(double_t.clone())
                .op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // PopBool(): pop a value and return 1 if "true" else 0. `brtrue`/`brfalse`
    // accept references as well as integers, so the popped value may be a boxed
    // `int`/`long`, a null reference (false), or any other non-null reference
    // (true). Unboxing a reference as `int` would throw, so references are
    // handled by a null test, never an unbox.
    let pop_bool = helper(
        "PopBool",
        TypeSig::INT32,
        vec![],
        Emitter::build(|e| {
            let v = e.declare_local(TypeSig::OBJECT);
            let is_long = e.label();
            let is_int = e.label();
            let truthy = e.label();
            let falsy = e.label();
            e.call(pop.clone()).stloc(v);
            // null reference → false.
            e.ldloc(v).branch(OpCode::Brfalse, falsy);
            e.ldloc(v)
                .isinst(long_t.clone())
                .branch(OpCode::Brtrue, is_long);
            e.ldloc(v)
                .isinst(int.clone())
                .branch(OpCode::Brtrue, is_int);
            // A non-null reference that is neither a boxed int nor long is true.
            e.ldc_i4(1).ret();
            e.mark(is_int);
            e.ldloc(v)
                .unbox_any(int.clone())
                .branch(OpCode::Brtrue, truthy);
            e.ldc_i4(0).ret();
            e.mark(is_long);
            e.ldloc(v)
                .unbox_any(long_t.clone())
                .branch(OpCode::Brtrue, truthy);
            e.mark(falsy);
            e.ldc_i4(0).ret();
            e.mark(truthy);
            e.ldc_i4(1).ret();
        }),
    );

    // Builders for the polymorphic value helpers. Each pops its operand(s) as
    // `object`, tests the boxed runtime type, and runs the int / long / double /
    // single form, so one VM opcode serves every width and the compiler never
    // tracks stack types. Bitwise/shift ops (`bin_body`, `un_body`) are
    // integer-only (2-way); arithmetic/compare/convert also handle floats.

    // A 2-way (int/long) binary helper for the integer-only opcodes (bitwise,
    // shifts, unsigned div/rem). For a shift the count stays `int32` on the long
    // path.
    let bin_body = |op: OpCode, shift: bool| -> MethodBody {
        let (int, long_t, push, pop) = (int.clone(), long_t.clone(), push.clone(), pop.clone());
        Emitter::build(move |e| {
            let a = e.declare_local(TypeSig::OBJECT);
            let b = e.declare_local(TypeSig::OBJECT);
            let long_path = e.label();
            let done = e.label();
            e.call(pop.clone()).stloc(b);
            e.call(pop.clone()).stloc(a);
            e.ldloc(a)
                .isinst(long_t.clone())
                .branch(OpCode::Brtrue, long_path);
            e.ldloc(a).unbox_any(int.clone());
            e.ldloc(b).unbox_any(int.clone());
            e.op(op).box_(int.clone()).call(push.clone());
            e.branch(OpCode::Br, done);
            e.mark(long_path);
            e.ldloc(a).unbox_any(long_t.clone());
            e.ldloc(b)
                .unbox_any(if shift { int.clone() } else { long_t.clone() });
            e.op(op).box_(long_t.clone()).call(push.clone());
            e.mark(done);
            e.ret();
        })
    };
    // A 2-way (int/long) unary helper — used for `not` (floats never reach it).
    let un_body = |op: OpCode| -> MethodBody {
        let (int, long_t, push, pop) = (int.clone(), long_t.clone(), push.clone(), pop.clone());
        Emitter::build(move |e| {
            let a = e.declare_local(TypeSig::OBJECT);
            let long_path = e.label();
            let done = e.label();
            e.call(pop.clone()).stloc(a);
            e.ldloc(a)
                .isinst(long_t.clone())
                .branch(OpCode::Brtrue, long_path);
            e.ldloc(a)
                .unbox_any(int.clone())
                .op(op)
                .box_(int.clone())
                .call(push.clone());
            e.branch(OpCode::Br, done);
            e.mark(long_path);
            e.ldloc(a)
                .unbox_any(long_t.clone())
                .op(op)
                .box_(long_t.clone())
                .call(push.clone());
            e.mark(done);
            e.ret();
        })
    };

    // 4-way dispatch on operand `a`'s boxed type (long / double / single / int),
    // emitting `path(e, kind)` for whichever matches and re-joining at `done`.
    // `path` emits the body for that element type (it must not itself branch to
    // `done`).
    #[derive(Clone, Copy)]
    enum Kind {
        Int,
        Long,
        Double,
        Single,
    }
    /// Emits the per-element-type body for one [`Kind`] arm of a `four_way`.
    type KindPath = Box<dyn FnMut(&mut Emitter, Kind)>;
    let four_way = {
        let (long_t, double_t, single_t) = (long_t.clone(), double_t.clone(), single_t.clone());
        move |e: &mut Emitter, a: u16, mut path: KindPath| {
            let long_p = e.label();
            let double_p = e.label();
            let single_p = e.label();
            let done = e.label();
            e.ldloc(a)
                .isinst(long_t.clone())
                .branch(OpCode::Brtrue, long_p);
            e.ldloc(a)
                .isinst(double_t.clone())
                .branch(OpCode::Brtrue, double_p);
            e.ldloc(a)
                .isinst(single_t.clone())
                .branch(OpCode::Brtrue, single_p);
            path(e, Kind::Int);
            e.branch(OpCode::Br, done);
            e.mark(long_p);
            path(e, Kind::Long);
            e.branch(OpCode::Br, done);
            e.mark(double_p);
            path(e, Kind::Double);
            e.branch(OpCode::Br, done);
            e.mark(single_p);
            path(e, Kind::Single);
            e.mark(done);
        }
    };
    let type_of = {
        let (int, long_t, double_t, single_t) = (
            int.clone(),
            long_t.clone(),
            double_t.clone(),
            single_t.clone(),
        );
        move |kind: Kind| match kind {
            Kind::Int => int.clone(),
            Kind::Long => long_t.clone(),
            Kind::Double => double_t.clone(),
            Kind::Single => single_t.clone(),
        }
    };

    // Arithmetic (`add`/`sub`/`mul`/`div`/`rem`): 4-way, same CIL op per path
    // (float div is IEEE; float rem is `fmod`). Result boxed as the operand type.
    let arith_body = {
        let (push, pop, four_way, type_of) =
            (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
        move |op: OpCode| -> MethodBody {
            let (push, pop, four_way, type_of) =
                (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
            Emitter::build(move |e| {
                let a = e.declare_local(TypeSig::OBJECT);
                let b = e.declare_local(TypeSig::OBJECT);
                e.call(pop.clone()).stloc(b);
                e.call(pop.clone()).stloc(a);
                let (push, type_of) = (push.clone(), type_of.clone());
                four_way(
                    e,
                    a,
                    Box::new(move |e, kind| {
                        let t = type_of(kind);
                        e.ldloc(a).unbox_any(t.clone());
                        e.ldloc(b).unbox_any(t.clone());
                        e.op(op).box_(t).call(push.clone());
                    }),
                );
                e.ret();
            })
        }
    };
    // Negation: 4-way unary arithmetic.
    let neg_body = {
        let (push, pop, four_way, type_of) =
            (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
        move || -> MethodBody {
            let (push, pop, four_way, type_of) =
                (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
            Emitter::build(move |e| {
                let a = e.declare_local(TypeSig::OBJECT);
                e.call(pop.clone()).stloc(a);
                let (push, type_of) = (push.clone(), type_of.clone());
                four_way(
                    e,
                    a,
                    Box::new(move |e, kind| {
                        let t = type_of(kind);
                        e.ldloc(a)
                            .unbox_any(t.clone())
                            .op(OpCode::Neg)
                            .box_(t)
                            .call(push.clone());
                    }),
                );
                e.ret();
            })
        }
    };
    // A compare returning 0/1, applying `op` directly per type (the CIL compare
    // opcodes carry correct int/long/float semantics themselves). Used for
    // ceq/cgt/clt and their `.un` forms — which need no negation. Unlike the
    // numeric 4-way helpers this also has a reference path: `ceq`/`cgt.un`/
    // `clt.un` compare two object references (or null) directly, so
    // `x == null`, `x != null` and reference equality work. The operand `a` is
    // tested for each boxed numeric type in turn; anything else (a reference or
    // null) takes the reference path, which never unboxes.
    let cmp_body = {
        let (pop, int, long_t, double_t, single_t) = (
            pop.clone(),
            int.clone(),
            long_t.clone(),
            double_t.clone(),
            single_t.clone(),
        );
        move |op: OpCode| -> MethodBody {
            let (pop, int, long_t, double_t, single_t) = (
                pop.clone(),
                int.clone(),
                long_t.clone(),
                double_t.clone(),
                single_t.clone(),
            );
            Emitter::build(move |e| {
                let a = e.declare_local(TypeSig::OBJECT);
                let b = e.declare_local(TypeSig::OBJECT);
                let r = e.declare_local(TypeSig::INT32);
                e.call(pop.clone()).stloc(b);
                e.call(pop.clone()).stloc(a);
                let int_p = e.label();
                let long_p = e.label();
                let double_p = e.label();
                let single_p = e.label();
                let done = e.label();
                let cmp = |e: &mut Emitter, t: &TypeDefOrRef| {
                    e.ldloc(a).unbox_any(t.clone());
                    e.ldloc(b).unbox_any(t.clone());
                    e.op(op).stloc(r);
                };
                e.ldloc(a)
                    .isinst(long_t.clone())
                    .branch(OpCode::Brtrue, long_p);
                e.ldloc(a)
                    .isinst(double_t.clone())
                    .branch(OpCode::Brtrue, double_p);
                e.ldloc(a)
                    .isinst(single_t.clone())
                    .branch(OpCode::Brtrue, single_p);
                e.ldloc(a).isinst(int.clone()).branch(OpCode::Brtrue, int_p);
                // Reference / null operands: compare the references directly.
                e.ldloc(a).ldloc(b).op(op).stloc(r);
                e.branch(OpCode::Br, done);
                e.mark(int_p);
                cmp(e, &int);
                e.branch(OpCode::Br, done);
                e.mark(long_p);
                cmp(e, &long_t);
                e.branch(OpCode::Br, done);
                e.mark(double_p);
                cmp(e, &double_t);
                e.branch(OpCode::Br, done);
                e.mark(single_p);
                cmp(e, &single_t);
                e.mark(done);
                e.ldloc(r).ret();
            })
        }
    };
    // A negated compare for `bge`/`ble` (and their `.un` forms), which have no
    // direct CIL opcode. These fork by element kind: integers negate the
    // signedness-matched `int_op`, floats negate `float_op` (the opposite
    // un-ness — ordered `bge` is `!(a <un b)`, unordered `bge.un` is `!(a < b)`).
    let cmp_neg = {
        let (pop, four_way, type_of) = (pop.clone(), four_way.clone(), type_of.clone());
        move |int_op: OpCode, float_op: OpCode| -> MethodBody {
            let (pop, four_way, type_of) = (pop.clone(), four_way.clone(), type_of.clone());
            Emitter::build(move |e| {
                let a = e.declare_local(TypeSig::OBJECT);
                let b = e.declare_local(TypeSig::OBJECT);
                let r = e.declare_local(TypeSig::INT32);
                e.call(pop.clone()).stloc(b);
                e.call(pop.clone()).stloc(a);
                let type_of = type_of.clone();
                four_way(
                    e,
                    a,
                    Box::new(move |e, kind| {
                        let t = type_of(kind);
                        let op = match kind {
                            Kind::Double | Kind::Single => float_op,
                            _ => int_op,
                        };
                        e.ldloc(a).unbox_any(t.clone());
                        e.ldloc(b).unbox_any(t.clone());
                        // r = !(a op b)  ==  (a op b) == 0
                        e.op(op).ldc_i4(0).op(OpCode::Ceq).stloc(r);
                    }),
                );
                e.ldloc(r).ret();
            })
        }
    };
    // Conversion to a target type: pop one value, dispatch on its source type,
    // apply the CIL conversion opcode (polymorphic over the stack type), box the
    // declared target. Covers int/long targets and the float targets r4/r8.
    let conv_to = {
        let (push, pop, four_way, type_of) =
            (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
        move |conv_op: OpCode, target: TypeDefOrRef| -> MethodBody {
            let (push, pop, four_way, type_of) =
                (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
            Emitter::build(move |e| {
                let v = e.declare_local(TypeSig::OBJECT);
                e.call(pop.clone()).stloc(v);
                let (push, type_of, target) = (push.clone(), type_of.clone(), target.clone());
                four_way(
                    e,
                    v,
                    Box::new(move |e, kind| {
                        e.ldloc(v)
                            .unbox_any(type_of(kind))
                            .op(conv_op)
                            .box_(target.clone())
                            .call(push.clone());
                    }),
                );
                e.ret();
            })
        }
    };

    let add_op = helper("AddOp", TypeSig::VOID, vec![], arith_body(OpCode::Add));
    let sub_op = helper("SubOp", TypeSig::VOID, vec![], arith_body(OpCode::Sub));
    let mul_op = helper("MulOp", TypeSig::VOID, vec![], arith_body(OpCode::Mul));
    let div_op = helper("DivOp", TypeSig::VOID, vec![], arith_body(OpCode::Div));
    let div_un_op = helper(
        "DivUnOp",
        TypeSig::VOID,
        vec![],
        bin_body(OpCode::Div_Un, false),
    );
    let rem_op = helper("RemOp", TypeSig::VOID, vec![], arith_body(OpCode::Rem));
    let rem_un_op = helper(
        "RemUnOp",
        TypeSig::VOID,
        vec![],
        bin_body(OpCode::Rem_Un, false),
    );
    let and_op = helper("AndOp", TypeSig::VOID, vec![], bin_body(OpCode::And, false));
    let or_op = helper("OrOp", TypeSig::VOID, vec![], bin_body(OpCode::Or, false));
    let xor_op = helper("XorOp", TypeSig::VOID, vec![], bin_body(OpCode::Xor, false));
    let shl_op = helper("ShlOp", TypeSig::VOID, vec![], bin_body(OpCode::Shl, true));
    let shr_op = helper("ShrOp", TypeSig::VOID, vec![], bin_body(OpCode::Shr, true));
    let shr_un_op = helper(
        "ShrUnOp",
        TypeSig::VOID,
        vec![],
        bin_body(OpCode::Shr_Un, true),
    );
    let neg_op = helper("NegOp", TypeSig::VOID, vec![], neg_body());
    let not_op = helper("NotOp", TypeSig::VOID, vec![], un_body(OpCode::Not));
    let cmp_eq = helper("CmpEq", TypeSig::INT32, vec![], cmp_body(OpCode::Ceq));
    let cmp_gt = helper("CmpGt", TypeSig::INT32, vec![], cmp_body(OpCode::Cgt));
    let cmp_gt_un = helper("CmpGtUn", TypeSig::INT32, vec![], cmp_body(OpCode::Cgt_Un));
    let cmp_lt = helper("CmpLt", TypeSig::INT32, vec![], cmp_body(OpCode::Clt));
    let cmp_lt_un = helper("CmpLtUn", TypeSig::INT32, vec![], cmp_body(OpCode::Clt_Un));
    // bge = !(a <un b)[float] / !(a < b)[int];  bge.un = !(a < b)[float] / !(a <un b)[int].
    let cmp_ge = helper(
        "CmpGe",
        TypeSig::INT32,
        vec![],
        cmp_neg(OpCode::Clt, OpCode::Clt_Un),
    );
    let cmp_ge_un = helper(
        "CmpGeUn",
        TypeSig::INT32,
        vec![],
        cmp_neg(OpCode::Clt_Un, OpCode::Clt),
    );
    let cmp_le = helper(
        "CmpLe",
        TypeSig::INT32,
        vec![],
        cmp_neg(OpCode::Cgt, OpCode::Cgt_Un),
    );
    let cmp_le_un = helper(
        "CmpLeUn",
        TypeSig::INT32,
        vec![],
        cmp_neg(OpCode::Cgt_Un, OpCode::Cgt),
    );
    let conv_i4 = helper(
        "ConvI4",
        TypeSig::VOID,
        vec![],
        conv_to(OpCode::Conv_I4, int.clone()),
    );
    let conv_i8 = helper(
        "ConvI8",
        TypeSig::VOID,
        vec![],
        conv_to(OpCode::Conv_I8, long_t.clone()),
    );
    let conv_u4 = helper(
        "ConvU4",
        TypeSig::VOID,
        vec![],
        conv_to(OpCode::Conv_U4, int.clone()),
    );
    let conv_u8 = helper(
        "ConvU8",
        TypeSig::VOID,
        vec![],
        conv_to(OpCode::Conv_U8, long_t.clone()),
    );
    let conv_u1 = helper(
        "ConvU1",
        TypeSig::VOID,
        vec![],
        conv_to(OpCode::Conv_U1, int.clone()),
    );
    let conv_u2 = helper(
        "ConvU2",
        TypeSig::VOID,
        vec![],
        conv_to(OpCode::Conv_U2, int.clone()),
    );
    let conv_r4 = helper(
        "ConvR4",
        TypeSig::VOID,
        vec![],
        conv_to(OpCode::Conv_R4, single_t.clone()),
    );
    let conv_r8 = helper(
        "ConvR8",
        TypeSig::VOID,
        vec![],
        conv_to(OpCode::Conv_R8, double_t.clone()),
    );
    let conv_r_un = helper(
        "ConvRUn",
        TypeSig::VOID,
        vec![],
        conv_to(OpCode::Conv_R_Un, double_t.clone()),
    );

    // EnsureStack(): lazily allocate this thread's `[ThreadStatic]` stack. A
    // thread-static field can't be initialized by the `.cctor` (that only runs
    // for the thread that triggers it), so `Run` calls this on entry; it is a
    // no-op once the current thread's stack exists. `Sp` defaults to 0 per thread.
    let object_for_ensure = object.clone();
    let stack_for_ensure = stack.clone();
    let ensure_stack = helper(
        "EnsureStack",
        TypeSig::VOID,
        vec![],
        Emitter::build(move |e| {
            let alloc = e.label();
            e.ldsfld(stack_for_ensure.clone())
                .branch(OpCode::Brfalse, alloc);
            e.ret();
            e.mark(alloc);
            e.ldc_i4(STACK_SIZE)
                .newarr(object_for_ensure.clone())
                .stsfld(stack_for_ensure.clone())
                .ret();
        }),
    );

    // Invoke(idx, argc, flags): pop argc args (reverse) into object[], pop a
    // receiver when HAS_THIS, invoke Methods[idx] (ctor builds a new object),
    // push the result when PUSH_RESULT / a ctor.
    use super::isa::call_flags;
    let object_for_invoke = object.clone();
    let invoke = helper(
        "Invoke",
        TypeSig::VOID,
        vec![TypeSig::INT32, TypeSig::INT32, TypeSig::INT32],
        Emitter::build(|e| {
            let a = e.declare_local(TypeSig::sz_array(TypeSig::OBJECT));
            let i = e.declare_local(TypeSig::INT32);
            let recv = e.declare_local(TypeSig::OBJECT);
            let mb = e.declare_local(method_base_sig.clone());
            // a = new object[argc];
            e.ldarg(1).newarr(object_for_invoke.clone()).stloc(a);
            // for (i = argc - 1; i >= 0; i--) a[i] = Pop();
            e.ldarg(1).ldc_i4(1).op(OpCode::Sub).stloc(i);
            let top = e.label();
            let after = e.label();
            e.mark(top);
            e.ldloc(i).ldc_i4(0).branch(OpCode::Blt, after);
            e.ldloc(a).ldloc(i).call(pop.clone()).op(OpCode::Stelem_Ref);
            e.ldloc(i).ldc_i4(1).op(OpCode::Sub).stloc(i);
            e.branch(OpCode::Br, top);
            e.mark(after);
            // recv = (flags & HAS_THIS) ? Pop() : null;
            e.ldnull().stloc(recv);
            let no_this = e.label();
            e.ldarg(2)
                .ldc_i4(call_flags::HAS_THIS as i32)
                .op(OpCode::And)
                .branch(OpCode::Brfalse, no_this);
            e.call(pop.clone()).stloc(recv);
            e.mark(no_this);
            // mb = Methods[idx];
            e.ldsfld(methods_f.clone())
                .ldarg(0)
                .op(OpCode::Ldelem_Ref)
                .stloc(mb);
            let not_ctor = e.label();
            let done = e.label();
            e.ldarg(2)
                .ldc_i4(call_flags::IS_CTOR as i32)
                .op(OpCode::And)
                .branch(OpCode::Brfalse, not_ctor);
            // ((ConstructorInfo)mb).Invoke(DoNotWrapExceptions, null, a, null); push(result);
            e.ldloc(mb)
                .castclass(ctor_info.clone())
                .ldc_i4(DO_NOT_WRAP_EXCEPTIONS)
                .ldnull()
                .ldloc(a)
                .ldnull()
                .callvirt(ctor_invoke.clone())
                .call(push.clone());
            e.branch(OpCode::Br, done);
            e.mark(not_ctor);
            // r = mb.Invoke(recv, DoNotWrapExceptions, null, a, null);
            // if (flags & PUSH_RESULT) push(r);
            e.ldloc(mb)
                .ldloc(recv)
                .ldc_i4(DO_NOT_WRAP_EXCEPTIONS)
                .ldnull()
                .ldloc(a)
                .ldnull()
                .callvirt(mb_invoke.clone());
            let r = e.declare_local(TypeSig::OBJECT);
            e.stloc(r);
            let no_push = e.label();
            e.ldarg(2)
                .ldc_i4(call_flags::PUSH_RESULT as i32)
                .op(OpCode::And)
                .branch(OpCode::Brfalse, no_push);
            e.ldloc(r).call(push.clone());
            e.mark(no_push);
            e.mark(done);
            e.ret();
        }),
    );
    // LoadField(idx): obj = Pop(); Push(Fields[idx].GetValue(obj));
    let load_field = helper(
        "LoadField",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            let obj = e.declare_local(TypeSig::OBJECT);
            e.call(pop.clone()).stloc(obj);
            e.ldsfld(fields_f.clone()).ldarg(0).op(OpCode::Ldelem_Ref);
            e.ldloc(obj)
                .callvirt(field_get.clone())
                .call(push.clone())
                .ret();
        }),
    );
    // LoadStr(idx): Push(Strings[idx]);
    let load_str = helper(
        "LoadStr",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(strings_f.clone())
                .ldarg(0)
                .op(OpCode::Ldelem_Ref)
                .call(push.clone())
                .ret();
        }),
    );
    // LoadStaticField(idx): Push(Fields[idx].GetValue(null));  (static → null obj)
    let load_sfld = helper(
        "LoadStaticField",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(fields_f.clone()).ldarg(0).op(OpCode::Ldelem_Ref);
            e.ldnull()
                .callvirt(field_get.clone())
                .call(push.clone())
                .ret();
        }),
    );
    // StoreStaticField(idx): v = Pop(); Fields[idx].SetValue(null, v);
    let store_sfld = helper(
        "StoreStaticField",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            let v = e.declare_local(TypeSig::OBJECT);
            e.call(pop.clone()).stloc(v);
            e.ldsfld(fields_f.clone()).ldarg(0).op(OpCode::Ldelem_Ref);
            e.ldnull().ldloc(v).callvirt(field_set.clone()).ret();
        }),
    );
    // StoreField(idx): v = Pop(); obj = Pop(); Fields[idx].SetValue(obj, v);
    // CIL `stfld` pushes receiver then value, so the value is on top.
    let store_field = helper(
        "StoreField",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            let v = e.declare_local(TypeSig::OBJECT);
            let obj = e.declare_local(TypeSig::OBJECT);
            e.call(pop.clone()).stloc(v);
            e.call(pop.clone()).stloc(obj);
            e.ldsfld(fields_f.clone()).ldarg(0).op(OpCode::Ldelem_Ref);
            e.ldloc(obj).ldloc(v).callvirt(field_set.clone()).ret();
        }),
    );

    // ── the dispatcher worker, Exec(int methodId, object[] args) -> object ──
    // `Run` (below) brackets this with EnsureStack + a try/finally that restores
    // `Sp`, so an exception thrown out of a virtualized method (now unwrapped,
    // see DoNotWrapExceptions) cannot leave the per-thread stack pointer raised.
    let object_for_locals = object.clone();
    let exec_body = hao::managed_body! {
        methods {
            entry_of: static entry_of.clone(),
            read_byte: static read_byte.clone(),
            map_op: static map_op.clone(),
            read_u16: static read_u16.clone(),
            read_i4: static read_i4.clone(),
            read_i8: static read_i8.clone(),
            push: static push.clone(),
            pop: static pop.clone(),
            push_i4: static push_i4.clone(),
            pop_i4: static pop_i4.clone(),
            push_i8: static push_i8.clone(),
            pop_bool: static pop_bool.clone(),
            add_op: static add_op.clone(),
            sub_op: static sub_op.clone(),
            mul_op: static mul_op.clone(),
            div_op: static div_op.clone(),
            div_un_op: static div_un_op.clone(),
            rem_op: static rem_op.clone(),
            rem_un_op: static rem_un_op.clone(),
            and_op: static and_op.clone(),
            or_op: static or_op.clone(),
            xor_op: static xor_op.clone(),
            shl_op: static shl_op.clone(),
            shr_op: static shr_op.clone(),
            shr_un_op: static shr_un_op.clone(),
            neg_op: static neg_op.clone(),
            not_op: static not_op.clone(),
            cmp_eq: static cmp_eq.clone(),
            cmp_gt: static cmp_gt.clone(),
            cmp_gt_un: static cmp_gt_un.clone(),
            cmp_lt: static cmp_lt.clone(),
            cmp_lt_un: static cmp_lt_un.clone(),
            cmp_ge: static cmp_ge.clone(),
            cmp_ge_un: static cmp_ge_un.clone(),
            cmp_le: static cmp_le.clone(),
            cmp_le_un: static cmp_le_un.clone(),
            conv_i4: static conv_i4.clone(),
            conv_i8: static conv_i8.clone(),
            conv_u4: static conv_u4.clone(),
            conv_u8: static conv_u8.clone(),
            conv_u1: static conv_u1.clone(),
            conv_u2: static conv_u2.clone(),
            conv_r4: static conv_r4.clone(),
            conv_r8: static conv_r8.clone(),
            conv_r_un: static conv_r_un.clone(),
            push_r4: static push_r4.clone(),
            push_r8: static push_r8.clone(),
            invoke: static invoke.clone(),
            load_field: static load_field.clone(),
            load_str: static load_str.clone(),
            load_sfld: static load_sfld.clone(),
            store_sfld: static store_sfld.clone(),
            store_field: static store_field.clone(),
        },
        params(method_id: i32, args: [object]),
        result: object,
        body {
            let ip: i32 = entry_of(method_id);
            let locals: [object] = raw |e| {
                e.ldc_i4(MAX_LOCALS);
                e.newarr(object_for_locals.clone());
            };
            loop {
                let raw: i32 = read_byte(ip);
                ip += 1;
                let op: i32 = map_op(raw);
                switch (op) {
                    case { }                                                    // 0  Nop
                    case { _ = pop(); }                                         // 1  Pop
                    case { let v: object = pop(); push(v); push(v); }           // 2  Dup
                    case { let z: object = raw |e| { e.ldnull(); }; push(z); }  // 3  LdNull
                    case { let v: i32 = read_i4(ip); ip += 4; push_i4(v); }     // 4  LdcI4
                    case {                                                      // 5  Ldarg
                        let n: i32 = read_u16(ip); ip += 2;
                        let a: object = args[n]; push(a);
                    }
                    case {                                                      // 6  Starg
                        let n: i32 = read_u16(ip); ip += 2;
                        let v: object = pop(); args[n] = v;
                    }
                    case {                                                      // 7  Ldloc
                        let n: i32 = read_u16(ip); ip += 2;
                        let v: object = locals[n]; push(v);
                    }
                    case {                                                      // 8  Stloc
                        let n: i32 = read_u16(ip); ip += 2;
                        let v: object = pop(); locals[n] = v;
                    }
                    case { add_op(); }                                          // 9  Add
                    case { sub_op(); }                                          // 10 Sub
                    case { mul_op(); }                                          // 11 Mul
                    case { div_op(); }                                          // 12 Div
                    case { div_un_op(); }                                       // 13 DivUn
                    case { rem_op(); }                                          // 14 Rem
                    case { rem_un_op(); }                                       // 15 RemUn
                    case { and_op(); }                                          // 16 And
                    case { or_op(); }                                           // 17 Or
                    case { xor_op(); }                                          // 18 Xor
                    case { shl_op(); }                                          // 19 Shl
                    case { shr_op(); }                                          // 20 Shr
                    case { shr_un_op(); }                                       // 21 ShrUn
                    case { neg_op(); }                                          // 22 Neg
                    case { not_op(); }                                          // 23 Not
                    case { let s: i32 = cmp_eq(); push_i4(s); }                 // 24 Ceq
                    case { let s: i32 = cmp_gt(); push_i4(s); }                 // 25 Cgt
                    case { let s: i32 = cmp_gt_un(); push_i4(s); }              // 26 CgtUn
                    case { let s: i32 = cmp_lt(); push_i4(s); }                 // 27 Clt
                    case { let s: i32 = cmp_lt_un(); push_i4(s); }              // 28 CltUn
                    case { ip = read_i4(ip); }                                  // 29 Br
                    case {                                                      // 30 Brtrue
                        let c: i32 = pop_bool();
                        if c { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 31 Brfalse
                        let c: i32 = pop_bool();
                        if c { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 32 Beq
                        let eq: i32 = cmp_eq();
                        if eq { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 33 BneUn
                        let eq: i32 = cmp_eq();
                        if eq { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 34 Bge
                        let ge: i32 = cmp_ge();
                        if ge { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 35 BgeUn
                        let ge: i32 = cmp_ge_un();
                        if ge { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 36 Bgt
                        let gt: i32 = cmp_gt();
                        if gt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 37 BgtUn
                        let gt: i32 = cmp_gt_un();
                        if gt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 38 Ble
                        let le: i32 = cmp_le();
                        if le { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 39 BleUn
                        let le: i32 = cmp_le_un();
                        if le { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 40 Blt
                        let lt: i32 = cmp_lt();
                        if lt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 41 BltUn
                        let lt: i32 = cmp_lt_un();
                        if lt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 42 Switch
                        let count: i32 = read_i4(ip); ip += 4;
                        let idx: i32 = pop_i4();
                        let inrange: i32 = raw |e| { idx.load(e); count.load(e); e.op(OpCode::Clt_Un); };
                        if inrange {
                            let off: i32 = idx * 4;
                            let tip: i32 = ip + off;
                            ip = read_i4(tip);
                        } else {
                            let skip: i32 = count * 4;
                            ip += skip;
                        }
                    }
                    case {                                                      // 43 Ret
                        let r: object = pop();
                        return r;
                    }
                    case {                                                      // 44 Call
                        let m: i32 = read_u16(ip); ip += 2;
                        let ac: i32 = read_byte(ip); ip += 1;
                        let fl: i32 = read_byte(ip); ip += 1;
                        invoke(m, ac, fl);
                    }
                    case {                                                      // 45 Ldfld
                        let n: i32 = read_u16(ip); ip += 2;
                        load_field(n);
                    }
                    case {                                                      // 46 Ldstr
                        let n: i32 = read_u16(ip); ip += 2;
                        load_str(n);
                    }
                    case {                                                      // 47 Ldsfld
                        let n: i32 = read_u16(ip); ip += 2;
                        load_sfld(n);
                    }
                    case {                                                      // 48 Stsfld
                        let n: i32 = read_u16(ip); ip += 2;
                        store_sfld(n);
                    }
                    case {                                                      // 49 LdcI8
                        let v: i64 = read_i8(ip); ip += 8; push_i8(v);
                    }
                    case { conv_i4(); }                                         // 50 ConvI4
                    case { conv_i8(); }                                         // 51 ConvI8
                    case { conv_u4(); }                                         // 52 ConvU4
                    case { conv_u8(); }                                         // 53 ConvU8
                    case { conv_u1(); }                                         // 54 ConvU1
                    case { conv_u2(); }                                         // 55 ConvU2
                    case {                                                      // 56 Stfld
                        let n: i32 = read_u16(ip); ip += 2;
                        store_field(n);
                    }
                    case {                                                      // 57 LdcR4
                        let bits: i32 = read_i4(ip); ip += 4; push_r4(bits);
                    }
                    case {                                                      // 58 LdcR8
                        let bits: i64 = read_i8(ip); ip += 8; push_r8(bits);
                    }
                    case { conv_r4(); }                                         // 59 ConvR4
                    case { conv_r8(); }                                         // 60 ConvR8
                    case { conv_r_un(); }                                       // 61 ConvRUn
                    default { }                                                 // unreachable (supported gate)
                }
            }
        },
    };
    let run_sig = || {
        MethodSig::new_static(
            TypeSig::OBJECT,
            vec![TypeSig::INT32, TypeSig::sz_array(TypeSig::OBJECT)],
        )
    };
    let exec = holder.add_method(Method::public_static("Exec", run_sig()).with_body(exec_body));

    // Run(methodId, args): ensure this thread's stack, remember `Sp`, run the
    // dispatcher, and restore `Sp` in a finally so that an exception thrown out
    // of a virtualized method does not leak the per-thread stack pointer (which
    // would corrupt every later Run on the thread). On the normal path the
    // finally simply resets `Sp` to where this frame started.
    let run_body = Emitter::build(|e| {
        let result = e.declare_local(TypeSig::OBJECT);
        let base = e.declare_local(TypeSig::INT32);
        e.call(ensure_stack.clone());
        e.call(get_sp.clone()).stloc(base);
        let try_start = e.label();
        let finally_start = e.label();
        let end = e.label();
        e.mark(try_start);
        e.ldarg(0)
            .ldarg(1)
            .call(exec.clone())
            .stloc(result)
            .branch(OpCode::Leave, end);
        e.mark(finally_start);
        e.ldloc(base).call(set_sp.clone()).op(OpCode::Endfinally);
        e.mark(end);
        e.ldloc(result).ret();
        e.exception_handler(None, try_start, finally_start, finally_start, end);
    });
    let run = holder.add_method(Method::public_static("Run", run_sig()).with_body(run_body));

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

    Ok(HaoVm { run })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The emitted `.cctor` decrypt loop is the exact inverse of
    /// [`encrypt_blob`]; mirror it in Rust to confirm it recovers the plaintext,
    /// and that the stored bytes are not the plaintext.
    #[test]
    fn encrypt_blob_round_trips() {
        let blob: Vec<u8> = (0u8..=200).cycle().take(777).collect();
        let key = 0x1234_5678;
        let enc = encrypt_blob(&blob, key);
        assert_ne!(enc, blob, "stored bytes are encrypted");

        // The decrypt the cctor emits: Code[i] ^= state >> 24; state = state*A + C.
        let mut state = key as u32;
        let dec: Vec<u8> = enc
            .iter()
            .map(|&b| {
                let out = b ^ (state >> 24) as u8;
                state = state.wrapping_mul(LCG_A as u32).wrapping_add(LCG_C as u32);
                out
            })
            .collect();
        assert_eq!(dec, blob);
    }
}
