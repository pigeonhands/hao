//! `Array` helpers and `Buffer`'s byte view of primitive arrays.

use hao::dotnet::il::{Emitter, Instruction, MemberToken, MethodBody, OpCode, Operand};
use hao::prelude::well_known::{ArrayMethod as A, BufferMethod as B, SystemType, WellKnownMethod};
use hao::prelude::*;
use hao_vm::interp::eval;
use hao_vm::value::Value;

const INT: TypeSig = TypeSig::INT32;

struct Imports(Module);

impl Imports {
    fn new() -> Self {
        Imports(Module::new("A", ModuleKind::Dll, TargetRuntime::NetCore(9)))
    }

    fn method(&mut self, m: impl Into<WellKnownMethod>) -> MemberToken {
        self.0.import_well_known_method(m).unwrap()
    }

    fn generic(&mut self, m: impl Into<WellKnownMethod>, method_args: &[TypeSig]) -> MemberToken {
        self.0
            .import_well_known_method_generic(m, &[], method_args)
            .unwrap()
    }

    fn ty(&mut self, t: SystemType) -> Operand {
        Operand::Token(self.0.corlib_type(t).unwrap().into())
    }
}

fn run(body: MethodBody) -> Option<Value> {
    eval(&body, &[])
}

#[test]
fn block_copy_reads_and_writes_little_endian_element_bytes() {
    // int[] src = { 0x04030201, -1 }; byte[] dst = new byte[8];
    // Buffer.BlockCopy(src, 0, dst, 0, 8);
    // return dst[0] + dst[3] * 10 + dst[4] * 1000;   // 1 + 40 + 255000
    let mut m = Imports::new();
    let (int, byte) = (m.ty(SystemType::Int32), m.ty(SystemType::Byte));
    let block_copy = m.method(B::BlockCopy);
    let body = Emitter::build(|e| {
        let (src, dst) = (
            e.declare_local(TypeSig::OBJECT),
            e.declare_local(TypeSig::OBJECT),
        );
        e.ldc_i4(2)
            .emit(Instruction::new(OpCode::Newarr, int))
            .stloc(src);
        e.ldloc(src)
            .ldc_i4(0)
            .ldc_i4(0x04030201)
            .op(OpCode::Stelem_I4);
        e.ldloc(src).ldc_i4(1).ldc_i4(-1).op(OpCode::Stelem_I4);
        e.ldc_i4(8)
            .emit(Instruction::new(OpCode::Newarr, byte))
            .stloc(dst);
        e.ldloc(src)
            .ldc_i4(0)
            .ldloc(dst)
            .ldc_i4(0)
            .ldc_i4(8)
            .call(block_copy);
        e.ldloc(dst).ldc_i4(0).op(OpCode::Ldelem_U1);
        e.ldloc(dst)
            .ldc_i4(3)
            .op(OpCode::Ldelem_U1)
            .ldc_i4(10)
            .op(OpCode::Mul)
            .op(OpCode::Add);
        e.ldloc(dst)
            .ldc_i4(4)
            .op(OpCode::Ldelem_U1)
            .ldc_i4(1000)
            .op(OpCode::Mul)
            .op(OpCode::Add);
        e.ret();
    });
    assert_eq!(run(body), Some(Value::I32(255_041)));
}

#[test]
fn byte_length_get_byte_and_set_byte() {
    // long[] l = new long[3];  int[] a = new int[1];
    // Buffer.SetByte(a, 1, 0xAB);
    // return Buffer.ByteLength(l) * 1_000_000 + a[0] + Buffer.GetByte(a, 1);  // 24e6 + 0xAB00 + 0xAB
    let mut m = Imports::new();
    let (long, int) = (m.ty(SystemType::Int64), m.ty(SystemType::Int32));
    let (byte_length, get_byte, set_byte) = (
        m.method(B::ByteLength),
        m.method(B::GetByte),
        m.method(B::SetByte),
    );
    let body = Emitter::build(|e| {
        let a = e.declare_local(TypeSig::OBJECT);
        e.ldc_i4(1)
            .emit(Instruction::new(OpCode::Newarr, int))
            .stloc(a);
        e.ldloc(a).ldc_i4(1).ldc_i4(0xAB).call(set_byte);
        e.ldc_i4(3)
            .emit(Instruction::new(OpCode::Newarr, long))
            .call(byte_length);
        e.ldc_i4(1_000_000).op(OpCode::Mul);
        e.ldloc(a).ldc_i4(0).op(OpCode::Ldelem_I4).op(OpCode::Add);
        e.ldloc(a).ldc_i4(1).call(get_byte).op(OpCode::Add);
        e.ret();
    });
    assert_eq!(run(body), Some(Value::I32(24_000_000 + 0xAB00 + 0xAB)));
}

#[test]
fn copy_reverse_index_of_and_clone() {
    // int[] a = {1,2,3,4}; int[] b = new int[4];
    // Array.Copy(a, 1, b, 0, 3);        // b = {2,3,4,0}
    // Array.Reverse(b);                 // b = {0,4,3,2}
    // int[] c = (int[])b.Clone(); c[0] = 9;
    // return Array.IndexOf(b, 3) * 100 + b[0] * 10 + c[0];   // 2*100 + 0 + 9
    let mut m = Imports::new();
    let int = m.ty(SystemType::Int32);
    let (copy, reverse, clone) = (
        m.method(A::CopyRange),
        m.method(A::Reverse),
        m.method(A::Clone),
    );
    let index_of = m.generic(A::IndexOf, &[INT]);
    let body = Emitter::build(|e| {
        let (a, b, c) = (
            e.declare_local(TypeSig::OBJECT),
            e.declare_local(TypeSig::OBJECT),
            e.declare_local(TypeSig::OBJECT),
        );
        e.ldc_i4(4)
            .emit(Instruction::new(OpCode::Newarr, int.clone()))
            .stloc(a);
        for i in 0..4 {
            e.ldloc(a).ldc_i4(i).ldc_i4(i + 1).op(OpCode::Stelem_I4);
        }
        e.ldc_i4(4)
            .emit(Instruction::new(OpCode::Newarr, int))
            .stloc(b);
        e.ldloc(a).ldc_i4(1).ldloc(b).ldc_i4(0).ldc_i4(3).call(copy);
        e.ldloc(b).call(reverse);
        e.ldloc(b).callvirt(clone).stloc(c);
        e.ldloc(c).ldc_i4(0).ldc_i4(9).op(OpCode::Stelem_I4);
        e.ldloc(b)
            .ldc_i4(3)
            .call(index_of)
            .ldc_i4(100)
            .op(OpCode::Mul);
        e.ldloc(b)
            .ldc_i4(0)
            .op(OpCode::Ldelem_I4)
            .ldc_i4(10)
            .op(OpCode::Mul)
            .op(OpCode::Add);
        e.ldloc(c).ldc_i4(0).op(OpCode::Ldelem_I4).op(OpCode::Add);
        e.ret();
    });
    assert_eq!(run(body), Some(Value::I32(209)));
}

#[test]
fn resize_through_a_ref_local_and_empty() {
    // int[] a = new int[2]; a[1] = 7;
    // Array.Resize(ref a, 4);
    // return a.Length * 100 + a[1] * 10 + a[3] + Array.Empty<int>().Length;  // 400 + 70 + 0 + 0
    let mut m = Imports::new();
    let int = m.ty(SystemType::Int32);
    let (resize, empty) = (m.generic(A::Resize, &[INT]), m.generic(A::Empty, &[INT]));
    let body = Emitter::build(|e| {
        let a = e.declare_local(TypeSig::sz_array(INT));
        e.ldc_i4(2)
            .emit(Instruction::new(OpCode::Newarr, int))
            .stloc(a);
        e.ldloc(a).ldc_i4(1).ldc_i4(7).op(OpCode::Stelem_I4);
        e.ldloca(a).ldc_i4(4).call(resize);
        e.ldloc(a)
            .op(OpCode::Ldlen)
            .op(OpCode::Conv_I4)
            .ldc_i4(100)
            .op(OpCode::Mul);
        e.ldloc(a)
            .ldc_i4(1)
            .op(OpCode::Ldelem_I4)
            .ldc_i4(10)
            .op(OpCode::Mul)
            .op(OpCode::Add);
        e.ldloc(a).ldc_i4(3).op(OpCode::Ldelem_I4).op(OpCode::Add);
        e.call(empty)
            .op(OpCode::Ldlen)
            .op(OpCode::Conv_I4)
            .op(OpCode::Add);
        e.ret();
    });
    assert_eq!(run(body), Some(Value::I32(470)));
}

#[test]
fn out_of_range_copy_abandons_the_run() {
    let mut m = Imports::new();
    let int = m.ty(SystemType::Int32);
    let copy = m.method(A::Copy);
    let body = Emitter::build(|e| {
        e.ldc_i4(2)
            .emit(Instruction::new(OpCode::Newarr, int.clone()));
        e.ldc_i4(1).emit(Instruction::new(OpCode::Newarr, int));
        e.ldc_i4(2).call(copy);
        e.ldc_i4(0).ret();
    });
    assert_eq!(run(body), None);
}
