//! Unit tests: constant folding, declined and reported faults, conversions and the array cap.

use super::*;

#[test]
fn moving_a_byte_pointer_by_the_smallest_integer_doesnt_overflow() {
    use hao::dotnet::il::{Instruction, OpCode};
    let block = crate::raw::allocate(4);
    for opcode in [OpCode::Sub, OpCode::Add] {
        let mut emulator = Emulator::new(0, 0);
        emulator.push(block.clone());
        emulator.push(Value::I64(i64::MIN));
        emulator.emulate(&Instruction::simple(opcode));
        assert_eq!(emulator.pop(), Value::Unknown);
    }
    // A pointer past `usize`'s signed range still moves without a panic.
    let Value::BytePtr(array, _) = block else {
        unreachable!()
    };
    let far = Value::BytePtr(array, usize::MAX);
    assert_eq!(crate::raw::offset(&far, i64::MAX), None);
}
use hao::dotnet::il::{Emitter, OpCode};

#[test]
fn pop_many_returns_values_in_push_order_and_pads_past_the_bottom() {
    let mut emu = Emulator::new(0, 0);
    for n in 1..=3 {
        emu.push(Value::I32(n));
    }
    assert_eq!(emu.pop_many(2), [Value::I32(2), Value::I32(3)]);
    assert_eq!(
        emu.pop_many(3),
        [Value::Unknown, Value::Unknown, Value::I32(1)]
    );
    assert!(emu.stack.is_empty());
}

/// Emulate a straight-line body (no branches) and return the final stack top.
fn eval(args: &[Value], build: impl FnOnce(&mut Emitter)) -> Value {
    let body = Emitter::build(build);
    let mut e = Emulator::with_max_stack(args.len(), body.locals.len(), body.max_stack as usize);
    for (i, a) in args.iter().enumerate() {
        e.set_arg(i, a.clone());
    }
    for insn in &body.instructions {
        e.emulate(insn);
    }
    e.peek()
}

#[test]
fn folds_integer_arithmetic() {
    // (3 + 4) * 2 ^ 1
    let top = eval(&[], |e| {
        e.ldc_i4(3);
        e.ldc_i4(4);
        e.op(OpCode::Add);
        e.ldc_i4(2);
        e.op(OpCode::Mul);
        e.ldc_i4(1);
        e.op(OpCode::Xor);
    });
    assert_eq!(top, Value::I32(((3 + 4) * 2) ^ 1));
}

#[test]
fn unknown_arg_poisons_result() {
    // arg0 + 1 with arg0 unknown -> unknown
    let top = eval(&[Value::Unknown], |e| {
        e.ldarg(0);
        e.ldc_i4(1);
        e.op(OpCode::Add);
    });
    assert_eq!(top, Value::Unknown);
}

#[test]
fn known_arg_folds() {
    // arg0 * 10 with arg0 = 5 -> 50
    let top = eval(&[Value::I32(5)], |e| {
        e.ldarg(0);
        e.ldc_i4(10);
        e.op(OpCode::Mul);
    });
    assert_eq!(top, Value::I32(50));
}

#[test]
fn compare_yields_bool() {
    let top = eval(&[], |e| {
        e.ldc_i4(7);
        e.ldc_i4(7);
        e.op(OpCode::Ceq);
    });
    assert_eq!(top, Value::I32(1));
}

#[test]
fn add_ovf_declines_on_overflow_but_folds_in_range() {
    // i32::MAX + 1 overflows -> .NET throws, so we must not fold.
    let overflow = eval(&[], |e| {
        e.ldc_i4(i32::MAX);
        e.ldc_i4(1);
        e.op(OpCode::Add_Ovf);
    });
    assert_eq!(overflow, Value::Unknown);
    // In range still folds normally.
    let ok = eval(&[], |e| {
        e.ldc_i4(2);
        e.ldc_i4(3);
        e.op(OpCode::Add_Ovf);
    });
    assert_eq!(ok, Value::I32(5));
}

#[test]
fn newarr_caps_outsized_length() {
    // `ldc.i4 0x7FFFFFFF; newarr` must not try to allocate ~gigabytes of
    // elements from attacker-controlled IL; over the cap it folds to Unknown.
    let huge = eval(&[], |e| {
        e.ldc_i4(i32::MAX);
        e.op(OpCode::Newarr);
    });
    assert_eq!(huge, Value::Unknown);

    // Exactly at the cap still allocates (and has that length).
    let at_cap = eval(&[], |e| {
        e.ldc_i4(MAX_MODELED_ARRAY_LEN);
        e.op(OpCode::Newarr);
    });
    assert!(matches!(
        at_cap,
        Value::Array(a) if a.borrow().len() == MAX_MODELED_ARRAY_LEN as usize
    ));

    // One past the cap declines.
    let over_cap = eval(&[], |e| {
        e.ldc_i4(MAX_MODELED_ARRAY_LEN + 1);
        e.op(OpCode::Newarr);
    });
    assert_eq!(over_cap, Value::Unknown);

    // A small, ordinary length is unaffected.
    let small = eval(&[], |e| {
        e.ldc_i4(4);
        e.op(OpCode::Newarr);
    });
    assert!(matches!(small, Value::Array(a) if a.borrow().len() == 4));
}

#[test]
fn conv_u8_zero_extends_negative_int() {
    // conv.u8 of int32 -1 is 0x0000_0000_FFFF_FFFF, not -1 (that is conv.i8).
    let top = eval(&[], |e| {
        e.ldc_i4(-1);
        e.op(OpCode::Conv_U8);
    });
    assert_eq!(top, Value::I64(0xFFFF_FFFF));
}

#[test]
fn div_declines_on_min_over_minus_one_but_folds_normally() {
    // i32::MIN / -1 overflows -> .NET throws OverflowException, so decline.
    let overflow = eval(&[], |e| {
        e.ldc_i4(i32::MIN);
        e.ldc_i4(-1);
        e.op(OpCode::Div);
    });
    assert_eq!(overflow, Value::Unknown);
    // i64::MIN / -1 likewise.
    let overflow64 = eval(&[], |e| {
        e.ldc_i8(i64::MIN);
        e.ldc_i8(-1);
        e.op(OpCode::Div);
    });
    assert_eq!(overflow64, Value::Unknown);
    // Division by zero still declines.
    let by_zero = eval(&[], |e| {
        e.ldc_i4(10);
        e.ldc_i4(0);
        e.op(OpCode::Div);
    });
    assert_eq!(by_zero, Value::Unknown);
    // Normal division still folds.
    let ok = eval(&[], |e| {
        e.ldc_i4(20);
        e.ldc_i4(4);
        e.op(OpCode::Div);
    });
    assert_eq!(ok, Value::I32(5));
}

#[test]
fn rem_declines_on_min_over_minus_one_but_folds_normally() {
    // i32::MIN % -1 overflows in .NET (same trap as div), so decline.
    let overflow = eval(&[], |e| {
        e.ldc_i4(i32::MIN);
        e.ldc_i4(-1);
        e.op(OpCode::Rem);
    });
    assert_eq!(overflow, Value::Unknown);
    // i64::MIN % -1 likewise.
    let overflow64 = eval(&[], |e| {
        e.ldc_i8(i64::MIN);
        e.ldc_i8(-1);
        e.op(OpCode::Rem);
    });
    assert_eq!(overflow64, Value::Unknown);
    // Remainder by zero still declines.
    let by_zero = eval(&[], |e| {
        e.ldc_i4(10);
        e.ldc_i4(0);
        e.op(OpCode::Rem);
    });
    assert_eq!(by_zero, Value::Unknown);
    // Normal remainder still folds.
    let ok = eval(&[], |e| {
        e.ldc_i4(23);
        e.ldc_i4(5);
        e.op(OpCode::Rem);
    });
    assert_eq!(ok, Value::I32(3));
}

#[test]
fn float_unordered_compare_with_nan() {
    // `cgt.un`/`clt.un` are unordered: a NaN operand makes them true, while the
    // ordered `cgt`/`clt` stay false on NaN.
    let nan = f64::NAN;
    let cmp = |a: f64, b: f64, op: OpCode| {
        let mut em = Emulator::new(0, 0);
        em.push(Value::F64(a, FloatWidth::R8));
        em.push(Value::F64(b, FloatWidth::R8));
        em.emulate(&Instruction::simple(op));
        em.peek()
    };
    assert_eq!(cmp(nan, 1.0, OpCode::Cgt_Un), Value::I32(1));
    assert_eq!(cmp(nan, 1.0, OpCode::Cgt), Value::I32(0));
    assert_eq!(cmp(1.0, nan, OpCode::Clt_Un), Value::I32(1));
    assert_eq!(cmp(1.0, nan, OpCode::Clt), Value::I32(0));
    // Non-NaN operands are unaffected by the unordered form.
    assert_eq!(cmp(2.0, 1.0, OpCode::Cgt_Un), Value::I32(1));
    assert_eq!(cmp(1.0, 2.0, OpCode::Cgt_Un), Value::I32(0));
}

#[test]
fn conv_r_un_reads_source_as_unsigned() {
    // conv.r.un of int32 -1 reads the bits as unsigned -> 4294967295.0, not the
    // sign-extended -1.0 that the ordinary conv.r (conv.r8) produces.
    let un = eval(&[], |e| {
        e.ldc_i4(-1);
        e.op(OpCode::Conv_R_Un);
    });
    assert_eq!(un, Value::F64(4294967295.0, FloatWidth::R8));

    // The signed form still sign-extends.
    let signed = eval(&[], |e| {
        e.ldc_i4(-1);
        e.op(OpCode::Conv_R8);
    });
    assert_eq!(signed, Value::F64(-1.0, FloatWidth::R8));

    // An int64 source reads as u64 (seeded directly; there is no i64 emitter
    // helper on the test harness).
    let un64 = {
        let mut em = Emulator::new(0, 0);
        em.push(Value::I64(-1));
        em.emulate(&Instruction::simple(OpCode::Conv_R_Un));
        em.peek()
    };
    assert_eq!(un64, Value::F64(18446744073709551615.0, FloatWidth::R8));
}

#[test]
fn conv_ovf_range_checks() {
    // 300 does not fit a signed byte -> would throw -> decline.
    let overflow = eval(&[], |e| {
        e.ldc_i4(300);
        e.op(OpCode::Conv_Ovf_I1);
    });
    assert_eq!(overflow, Value::Unknown);
    // 100 fits -> folds.
    let ok = eval(&[], |e| {
        e.ldc_i4(100);
        e.op(OpCode::Conv_Ovf_I1);
    });
    assert_eq!(ok, Value::I32(100));
}

#[test]
fn float_literals_round_trip_with_their_width() {
    // An `ldc.r4` literal must re-emit as `ldc.r4` (not widen to `ldc.r8`),
    // and `ldc.r8` must stay `ldc.r8`.
    let r4 = eval(&[], |e| {
        e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(1.5)));
    });
    assert_eq!(r4, Value::F64(1.5, FloatWidth::R4));
    assert_eq!(
        r4.load_instruction().unwrap(),
        Instruction::new(OpCode::Ldc_R4, Operand::Float32(1.5))
    );

    let r8 = eval(&[], |e| {
        e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(1.5)));
    });
    assert_eq!(r8, Value::F64(1.5, FloatWidth::R8));
    assert_eq!(
        r8.load_instruction().unwrap(),
        Instruction::new(OpCode::Ldc_R8, Operand::Float64(1.5))
    );
}

#[test]
fn float_arithmetic_preserves_r4_only_when_both_are_r4() {
    // r4 + r4 stays r4 (re-emits as `ldc.r4`)...
    let r4_sum = eval(&[], |e| {
        e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(1.5)));
        e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(2.0)));
        e.op(OpCode::Add);
    });
    assert_eq!(r4_sum, Value::F64(3.5, FloatWidth::R4));
    assert_eq!(r4_sum.load_instruction().unwrap().opcode, OpCode::Ldc_R4);

    // ...but any r8 operand widens the result to r8.
    let mixed = eval(&[], |e| {
        e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(1.5)));
        e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(2.0)));
        e.op(OpCode::Add);
    });
    assert_eq!(mixed, Value::F64(3.5, FloatWidth::R8));
    assert_eq!(mixed.load_instruction().unwrap().opcode, OpCode::Ldc_R8);
}

#[test]
fn conv_truncates_known_float_toward_zero() {
    // `(int)3.9 == 3` and `(int)-3.9 == -3` — truncation toward zero, not
    // rounding or flooring.
    let pos = eval(&[], |e| {
        e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(3.9)));
        e.op(OpCode::Conv_I4);
    });
    assert_eq!(pos, Value::I32(3));

    let neg = eval(&[], |e| {
        e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(-3.9)));
        e.op(OpCode::Conv_I4);
    });
    assert_eq!(neg, Value::I32(-3));
}

#[test]
fn conv_u1_of_float_masks_like_the_integer_path() {
    // 300.0 truncates to 300 (in the int32 intermediate), then `conv.u1`
    // narrows to a byte: `300 & 0xFF == 44`, as the integer-source path does.
    let top = eval(&[], |e| {
        e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(300.0)));
        e.op(OpCode::Conv_U1);
    });
    assert_eq!(top, Value::I32(44));
}

#[test]
fn conv_of_nan_declines() {
    // NaN -> int is unspecified in .NET `conv.*`, so decline.
    let top = eval(&[], |e| {
        e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(f64::NAN)));
        e.op(OpCode::Conv_I4);
    });
    assert_eq!(top, Value::Unknown);
}

#[test]
fn conv_of_out_of_range_float_declines() {
    // A double far outside int32 doesn't fit the intermediate -> unspecified
    // in .NET, so decline rather than emit a wrapped constant.
    let top = eval(&[], |e| {
        e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(1e30)));
        e.op(OpCode::Conv_I4);
    });
    assert_eq!(top, Value::Unknown);
}

/// Runs a straight-line body with `try_emulate`, stopping at the first fault.
fn try_eval(build: impl FnOnce(&mut Emitter)) -> Result<Value, Fault> {
    let body = Emitter::build(build);
    let mut e = Emulator::new(0, body.locals.len());
    for insn in &body.instructions {
        e.try_emulate(insn)?;
    }
    Ok(e.peek())
}

fn r8(e: &mut Emitter, v: f64) {
    e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(v)));
}

#[test]
fn integer_faults_are_reported_by_kind() {
    let div_zero = try_eval(|e| {
        e.ldc_i4(1).ldc_i4(0).op(OpCode::Div);
    });
    assert_eq!(div_zero, Err(Fault::DivideByZero));
    let rem_zero = try_eval(|e| {
        e.ldc_i8(1).ldc_i8(0).op(OpCode::Rem_Un);
    });
    assert_eq!(rem_zero, Err(Fault::DivideByZero));
    let min_over_minus_one = try_eval(|e| {
        e.ldc_i4(i32::MIN).ldc_i4(-1).op(OpCode::Div);
    });
    assert_eq!(min_over_minus_one, Err(Fault::Overflow));
    let checked = try_eval(|e| {
        e.ldc_i4(i32::MAX).ldc_i4(1).op(OpCode::Add_Ovf);
    });
    assert_eq!(checked, Err(Fault::Overflow));
    // A float division by zero is infinity, not a fault.
    let float = try_eval(|e| {
        r8(e, 1.0);
        r8(e, 0.0);
        e.op(OpCode::Div);
    });
    assert_eq!(float, Ok(Value::F64(f64::INFINITY, FloatWidth::R8)));
}

#[test]
fn checked_float_conversions_range_check() {
    let conv = |v: f64, op: OpCode| {
        try_eval(|e| {
            r8(e, v);
            e.op(op);
        })
    };
    assert_eq!(conv(3.9, OpCode::Conv_Ovf_I4), Ok(Value::I32(3)));
    assert_eq!(conv(-3.9, OpCode::Conv_Ovf_I1), Ok(Value::I32(-3)));
    assert_eq!(conv(255.5, OpCode::Conv_Ovf_U1_Un), Ok(Value::I32(255)));
    assert_eq!(conv(-0.5, OpCode::Conv_Ovf_U8), Ok(Value::I64(0)));
    assert_eq!(
        conv(4e9, OpCode::Conv_Ovf_U4),
        Ok(Value::I32(4e9 as u32 as i32))
    );
    assert_eq!(conv(3e9, OpCode::Conv_Ovf_I4), Err(Fault::Overflow));
    assert_eq!(conv(-1.0, OpCode::Conv_Ovf_U1), Err(Fault::Overflow));
    assert_eq!(conv(f64::NAN, OpCode::Conv_Ovf_I8), Err(Fault::Overflow));
    assert_eq!(
        conv(f64::INFINITY, OpCode::Conv_Ovf_U),
        Err(Fault::Overflow)
    );
    assert_eq!(conv(1e30, OpCode::Conv_I4), Err(Fault::Unspecified));
}

#[test]
fn unchecked_float_to_unsigned_conversions_use_the_unsigned_range() {
    let conv = |v: f64, op: OpCode| {
        try_eval(|e| {
            r8(e, v);
            e.op(op);
        })
    };
    assert_eq!(
        conv(3e9, OpCode::Conv_U4),
        Ok(Value::I32(3e9 as u32 as i32))
    );
    assert_eq!(
        conv(1e19, OpCode::Conv_U8),
        Ok(Value::I64(1e19 as u64 as i64))
    );
    assert_eq!(
        conv(1e19, OpCode::Conv_U),
        Ok(Value::I64(1e19 as u64 as i64))
    );
    assert_eq!(conv(-1.0, OpCode::Conv_U4), Err(Fault::Unspecified));
    assert_eq!(
        conv(5e18, OpCode::Conv_I),
        Ok(Value::I64(5_000_000_000_000_000_000))
    );
}

#[test]
fn native_integers_are_64_bit_and_mix_with_int32() {
    // (nint)5 + 3
    let sum = try_eval(|e| {
        e.ldc_i4(5).op(OpCode::Conv_I).ldc_i4(3).op(OpCode::Add);
    });
    assert_eq!(sum, Ok(Value::I64(8)));
    // (nuint)(-1) zero-extends the 32 bits.
    let unsigned = try_eval(|e| {
        e.ldc_i4(-1).op(OpCode::Conv_U);
    });
    assert_eq!(unsigned, Ok(Value::I64(0xFFFF_FFFF)));
    // A checked add of an int32 and a native int doesn't overflow.
    let checked = try_eval(|e| {
        e.ldc_i4(1).op(OpCode::Conv_I).ldc_i4(2).op(OpCode::Add_Ovf);
    });
    assert_eq!(checked, Ok(Value::I64(3)));
    // The unsigned forms zero-extend the int32: 0xFFFFFFFF + 1 fits.
    let unsigned_checked = try_eval(|e| {
        e.ldc_i4(1)
            .op(OpCode::Conv_U)
            .ldc_i4(-1)
            .op(OpCode::Add_Ovf_Un);
    });
    assert_eq!(unsigned_checked, Ok(Value::I64(0x1_0000_0000)));
    let compare = try_eval(|e| {
        e.ldc_i4(-1).ldc_i4(0).op(OpCode::Conv_I).op(OpCode::Clt);
    });
    assert_eq!(compare, Ok(Value::I32(1)));
    // conv.ovf.i of a value that needs 64 bits fits a native int.
    let wide = try_eval(|e| {
        e.ldc_i8(1 << 40).op(OpCode::Conv_Ovf_I);
    });
    assert_eq!(wide, Ok(Value::I64(1 << 40)));
}

#[test]
fn float32_results_are_rounded_to_float32() {
    let r4 = |e: &mut Emitter, v: f32| {
        e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(v)));
    };
    let sum = try_eval(|e| {
        r4(e, 0.1);
        r4(e, 0.2);
        e.op(OpCode::Add);
    });
    assert_eq!(
        sum,
        Ok(Value::F64((0.1f32 + 0.2f32) as f64, FloatWidth::R4))
    );
    let from_int = try_eval(|e| {
        e.ldc_i4(16_777_217).op(OpCode::Conv_R4);
    });
    assert_eq!(from_int, Ok(Value::F64(16_777_216.0, FloatWidth::R4)));
    let narrowed = try_eval(|e| {
        r8(e, 0.1);
        e.op(OpCode::Conv_R4);
    });
    assert_eq!(narrowed, Ok(Value::F64(0.1f32 as f64, FloatWidth::R4)));
}

#[test]
fn a_default_emulator_can_allocate() {
    use hao::dotnet::il::{Instruction, OpCode, Operand};
    use hao::prelude::*;
    let mut module = Module::new("E", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let byte = module
        .corlib_type(hao::prelude::well_known::SystemType::Byte)
        .unwrap();
    let mut emulator = Emulator::default();
    emulator.push(Value::I32(4));
    emulator.emulate(&Instruction::new(
        OpCode::Newarr,
        Operand::Token(byte.into()),
    ));
    assert!(matches!(emulator.pop(), Value::Array(_)));
}
