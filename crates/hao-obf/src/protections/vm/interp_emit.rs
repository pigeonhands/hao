//! Emit the `HaoVm` interpreter class: a static type with the bytecode blob, a
//! boxed `object[]` operand stack, and a `Run(int methodId, object[] args)`
//! dispatcher that fetch-decodes the blob one [`VmInstr`](super::isa) at a time.
//!
//! The dispatcher is written with the extended
//! [`managed_body!`](hao::managed_body) — a `loop` over a `switch (op)` whose
//! cases are the handlers — calling small helper methods for the operand-stack
//! and blob reads. For the call-free v1 the stack and its pointer are **static**
//! fields, so there is no VM re-entry to clobber them and the push/pop helpers
//! can be ordinary methods (the box/unbox lives in their short raw bodies).
//!
//! Scope matches [`compiler`](super::compiler): the 32-bit integer core. The
//! operand stack holds boxed `int`s; `int`-typed args/locals move as `object`.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

use crate::Result;

/// Operand-stack depth and local-slot count a virtualized method may use.
pub const STACK_SIZE: i32 = 256;
/// Max locals a virtualized method may declare (the per-call `locals` array).
pub const MAX_LOCALS: i32 = 256;

/// Handles into the emitted VM that the call stub needs.
pub struct HaoVm {
    /// `object Run(int methodId, object[] args)` — what each stub calls.
    pub run: Entry<Method>,
}

/// Emits the `HaoVm` type into `module`: the `blob` (all virtualized methods'
/// bytecode) and `entries` (methodId → entry offset) go into fields built by
/// the type's `.cctor`. Returns the `Run` handle for the stubs.
pub fn emit(module: &mut Module, blob: &[u8], entries: &[u32]) -> Result<HaoVm> {
    let object = module.corlib_type(SystemType::Object)?;
    let byte = module.corlib_type(SystemType::Byte)?;
    let int = module.corlib_type(SystemType::Int32)?;
    let byte_sig = TypeSig::value_type(byte.clone());

    let holder = module.add_static_class("", "HaoVm")?;

    // ── fields ──
    let field = |name: &str, ty: TypeSig| {
        holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig { ty },
        ))
    };
    let code = field("Code", TypeSig::sz_array(byte_sig));
    let entries_f = field("Entries", TypeSig::sz_array(TypeSig::INT32));
    let stack = field("Stack", TypeSig::sz_array(TypeSig::OBJECT));
    let sp = field("Sp", TypeSig::INT32);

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

    // Sp = 0
    let reset = helper(
        "Reset",
        TypeSig::VOID,
        vec![],
        Emitter::build(|e| {
            e.ldc_i4(0).stsfld(sp.clone()).ret();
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
    // return Code[ip] | Code[ip+1]<<8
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
            e.op(OpCode::Or).ret();
        }),
    );
    // return Code[ip] | Code[ip+1]<<8 | Code[ip+2]<<16 | Code[ip+3]<<24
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

    // ── the dispatcher, Run(int methodId, object[] args) -> object ──
    let object_for_locals = object.clone();
    let run_body = hao::managed_body! {
        methods {
            reset: static reset.clone(),
            entry_of: static entry_of.clone(),
            read_byte: static read_byte.clone(),
            read_u16: static read_u16.clone(),
            read_i4: static read_i4.clone(),
            push: static push.clone(),
            pop: static pop.clone(),
            push_i4: static push_i4.clone(),
            pop_i4: static pop_i4.clone(),
        },
        params(method_id: i32, args: [object]),
        result: object,
        body {
            reset();
            let ip: i32 = entry_of(method_id);
            let locals: [object] = raw |e| {
                e.ldc_i4(MAX_LOCALS);
                e.newarr(object_for_locals.clone());
            };
            loop {
                let op: i32 = read_byte(ip);
                ip += 1;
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
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a + b; push_i4(s); } // 9  Add
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a - b; push_i4(s); } // 10 Sub
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a * b; push_i4(s); } // 11 Mul
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a / b; push_i4(s); } // 12 Div
                    case {                                                      // 13 DivUn
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let s: i32 = raw |e| { a.load(e); b.load(e); e.op(OpCode::Div_Un); };
                        push_i4(s);
                    }
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a % b; push_i4(s); } // 14 Rem
                    case {                                                      // 15 RemUn
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let s: i32 = raw |e| { a.load(e); b.load(e); e.op(OpCode::Rem_Un); };
                        push_i4(s);
                    }
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a & b; push_i4(s); } // 16 And
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a | b; push_i4(s); } // 17 Or
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a ^ b; push_i4(s); } // 18 Xor
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a << b; push_i4(s); } // 19 Shl
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a >> b; push_i4(s); } // 20 Shr
                    case {                                                      // 21 ShrUn
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let s: i32 = raw |e| { a.load(e); b.load(e); e.op(OpCode::Shr_Un); };
                        push_i4(s);
                    }
                    case {                                                      // 22 Neg
                        let a: i32 = pop_i4();
                        let s: i32 = raw |e| { a.load(e); e.op(OpCode::Neg); };
                        push_i4(s);
                    }
                    case {                                                      // 23 Not
                        let a: i32 = pop_i4();
                        let s: i32 = raw |e| { a.load(e); e.op(OpCode::Not); };
                        push_i4(s);
                    }
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a == b; push_i4(s); } // 24 Ceq
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a > b; push_i4(s); }  // 25 Cgt
                    case {                                                      // 26 CgtUn
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let s: i32 = raw |e| { a.load(e); b.load(e); e.op(OpCode::Cgt_Un); };
                        push_i4(s);
                    }
                    case { let b: i32 = pop_i4(); let a: i32 = pop_i4(); let s: i32 = a < b; push_i4(s); }  // 27 Clt
                    case {                                                      // 28 CltUn
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let s: i32 = raw |e| { a.load(e); b.load(e); e.op(OpCode::Clt_Un); };
                        push_i4(s);
                    }
                    case { ip = read_i4(ip); }                                  // 29 Br
                    case {                                                      // 30 Brtrue
                        let c: i32 = pop_i4();
                        if c { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 31 Brfalse
                        let c: i32 = pop_i4();
                        if c { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 32 Beq
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let eq: i32 = a == b;
                        if eq { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 33 BneUn
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let eq: i32 = a == b;
                        if eq { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 34 Bge  (!(a < b))
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let lt: i32 = a < b;
                        if lt { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 35 BgeUn (!(a <un b))
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let lt: i32 = raw |e| { a.load(e); b.load(e); e.op(OpCode::Clt_Un); };
                        if lt { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 36 Bgt
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let gt: i32 = a > b;
                        if gt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 37 BgtUn
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let gt: i32 = raw |e| { a.load(e); b.load(e); e.op(OpCode::Cgt_Un); };
                        if gt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 38 Ble  (!(a > b))
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let gt: i32 = a > b;
                        if gt { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 39 BleUn (!(a >un b))
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let gt: i32 = raw |e| { a.load(e); b.load(e); e.op(OpCode::Cgt_Un); };
                        if gt { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 40 Blt
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let lt: i32 = a < b;
                        if lt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 41 BltUn
                        let b: i32 = pop_i4(); let a: i32 = pop_i4();
                        let lt: i32 = raw |e| { a.load(e); b.load(e); e.op(OpCode::Clt_Un); };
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
                    case { let r: object = pop(); result = r; return; }         // 43 Ret
                    default { }                                                 // unreachable (supported gate)
                }
            }
        },
    };
    let run = holder.add_method(
        Method::public_static(
            "Run",
            MethodSig::new_static(
                TypeSig::OBJECT,
                vec![TypeSig::INT32, TypeSig::sz_array(TypeSig::OBJECT)],
            ),
        )
        .with_body(run_body),
    );

    // ── the type's .cctor: build Code, Entries, allocate Stack ──
    let blob = blob.to_vec();
    let entries = entries.to_vec();
    let cctor_body = Emitter::build(|e| {
        // Code = new byte[blob.len()]; Code[i] = blob[i];
        e.ldc_i4(blob.len() as i32);
        e.newarr(byte.clone());
        for (i, &b) in blob.iter().enumerate() {
            e.dup()
                .ldc_i4(i as i32)
                .ldc_i4(b as i32)
                .op(OpCode::Stelem_I1);
        }
        e.stsfld(code.clone());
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
        // Stack = new object[STACK_SIZE];
        e.ldc_i4(STACK_SIZE)
            .newarr(object.clone())
            .stsfld(stack.clone());
        e.ret();
    });
    holder.add_method(
        Method::new(
            MethodFlags::Static
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".cctor",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(cctor_body),
    );

    Ok(HaoVm { run })
}
