//! `Array` helpers and `Buffer`'s byte view of primitive arrays.

use hao::dotnet::il::MethodBody;
use hao::prelude::well_known::{ArrayMethod, BufferMethod};
use hao::prelude::*;
use hao_vm::interp::eval;
use hao_vm::value::Value;

fn module() -> Module {
    Module::new("A", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn run(body: MethodBody) -> Option<Value> {
    eval(&body, &[])
}

#[test]
fn block_copy_reads_and_writes_little_endian_element_bytes() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { BlockCopy = BufferMethod::BlockCopy; }
        result: i32,
        body {
            let src: [i32] = array(2);
            let lo: i32 = 0x04030201;
            let hi: i32 = -1;
            src[0] = lo;
            src[1] = hi;
            let dst: [u8] = array(8);
            BlockCopy(src, const 0, dst, const 0, const 8);
            let b0: i32 = dst[0];
            let b3: i32 = dst[3];
            let b4: i32 = dst[4];
            let tens: i32 = b3 * 10;
            let thousands: i32 = b4 * 1000;
            let sum: i32 = b0 + tens;
            let total: i32 = sum + thousands;   // 1 + 40 + 255_000
            return total;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(255_041)));
}

#[test]
fn byte_length_get_byte_and_set_byte() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            ByteLength = BufferMethod::ByteLength;
            GetByte = BufferMethod::GetByte;
            SetByte = BufferMethod::SetByte;
        }
        result: i32,
        body {
            let longs: [i64] = array(3);
            let ints: [i32] = array(1);
            SetByte(ints, const 1, const 0xAB);
            let bytes: i32 = ByteLength(longs);
            let first: i32 = ints[0];
            let second_byte: i32 = GetByte(ints, const 1);
            let scaled: i32 = bytes * 1000000;
            let sum: i32 = scaled + first;
            let total: i32 = sum + second_byte;   // 24e6 + 0xAB00 + 0xAB
            return total;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(24_000_000 + 0xAB00 + 0xAB)));
}

#[test]
fn copy_reverse_index_of_and_clone() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            Copy = ArrayMethod::CopyRange;
            Reverse = ArrayMethod::Reverse;
            Clone = ArrayMethod::Clone;
            IndexOf<i32> = ArrayMethod::IndexOf;
        }
        result: i32,
        body {
            let a: [i32] = array(4);
            let i: i32 = 0;
            let four: i32 = 4;
            while i < four {
                let v: i32 = i + 1;
                a[i] = v;
                i += 1;
            }
            let b: [i32] = array(4);
            Copy(a, const 1, b, const 0, const 3);   // b = {2, 3, 4, 0}
            Reverse(b);                               // b = {0, 4, 3, 2}
            let c: [i32] = b.Clone();
            let nine: i32 = 9;
            c[0] = nine;                              // the clone is a copy
            let at: i32 = IndexOf(b, const 3);
            let b0: i32 = b[0];
            let c0: i32 = c[0];
            let hundreds: i32 = at * 100;
            let tens: i32 = b0 * 10;
            let sum: i32 = hundreds + tens;
            let total: i32 = sum + c0;                        // 200 + 0 + 9
            return total;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(209)));
}

#[test]
fn resize_through_a_ref_local_and_empty() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            Resize<i32> = ArrayMethod::Resize;
            Empty<i32> = ArrayMethod::Empty;
        }
        result: i32,
        body {
            let a: [i32] = array(2);
            let seven: i32 = 7;
            a[1] = seven;
            Resize(ref a, const 4);
            let n: i32 = len(a);
            let kept: i32 = a[1];
            let padded: i32 = a[3];
            let none: [i32] = Empty();
            let zero: i32 = len(none);
            let hundreds: i32 = n * 100;
            let tens: i32 = kept * 10;
            let sum: i32 = hundreds + tens;
            let sum: i32 = sum + padded;
            let total: i32 = sum + zero;                      // 400 + 70 + 0 + 0
            return total;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(470)));
}

#[test]
fn out_of_range_copy_abandons_the_run() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { Copy = ArrayMethod::Copy; }
        result: i32,
        body {
            let src: [i32] = array(2);
            let dst: [i32] = array(1);
            Copy(src, dst, const 2);
            result = const 0;
        },
    }
    .unwrap();
    assert_eq!(run(body), None);
}
