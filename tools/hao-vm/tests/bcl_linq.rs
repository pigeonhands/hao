//! `System.Linq.Enumerable`'s operators that take no delegate, over arrays.

use hao::dotnet::il::MethodBody;
use hao::prelude::well_known::EnumerableMethod;
use hao::prelude::*;
use hao_vm::interp::eval;
use hao_vm::value::Value;

fn module() -> Module {
    Module::new("L", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn run(body: MethodBody) -> Option<Value> {
    eval(&body, &[])
}

#[test]
fn count_element_at_and_sum_over_an_array() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            Count<i32> = EnumerableMethod::Count;
            ElementAt<i32> = EnumerableMethod::ElementAt;
            Sum = EnumerableMethod::SumInt32;
        }
        result: i32,
        body {
            let xs: [i32] = array(4);
            xs[0] = 10;
            xs[1] = 20;
            xs[2] = 30;
            xs[3] = 40;
            let n: i32 = Count(xs);              // 4
            let third: i32 = ElementAt(xs, const 2); // 30
            let total: i32 = Sum(xs);            // 100
            let tens: i32 = n * 10;              // 40
            let sum: i32 = total + third;        // 130
            let result: i32 = sum + tens;        // 170
            return result;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(170)));
}

#[test]
fn first_last_reverse_and_min_max() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            First<i32> = EnumerableMethod::First;
            Reverse<i32> = EnumerableMethod::Reverse;
            Min<i32> = EnumerableMethod::Min;
            Max<i32> = EnumerableMethod::Max;
        }
        result: i32,
        body {
            let xs: [i32] = array(3);
            xs[0] = 7;
            xs[1] = 3;
            xs[2] = 9;
            let reversed: [i32] = Reverse(xs);   // 9, 3, 7
            let head: i32 = First(reversed);     // 9
            let lo: i32 = Min(xs);               // 3
            let hi: i32 = Max(xs);               // 9
            let span: i32 = hi - lo;             // 6
            let result: i32 = head + span;       // 15
            return result;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(15)));
}

#[test]
fn contains_reports_membership() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import { Contains<i32> = EnumerableMethod::Contains; }
        result: i32,
        body {
            let xs: [i32] = array(2);
            xs[0] = 1;
            xs[1] = 2;
            let has: i32 = Contains(xs, const 2);   // 1
            let hasnt: i32 = Contains(xs, const 5); // 0
            let result: i32 = has + hasnt;
            return result;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(1)));
}

#[test]
fn wide_sums_and_unsigned_extremes() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            SumLong = EnumerableMethod::SumInt64;
            LongCount<i64> = EnumerableMethod::LongCount;
        }
        result: i64,
        body {
            let xs: [i64] = array(3);
            xs[0] = 5000000000;
            xs[1] = 6000000000;
            xs[2] = -1;
            let total: i64 = SumLong(xs);         // 10999999999
            let n: i64 = LongCount(xs);           // 3
            let result: i64 = total + n;
            return result;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I64(11_000_000_002)));

    let doubles = hao::managed_body! {
        module: &mut module,
        import { SumDouble = EnumerableMethod::SumDouble; }
        result: f64,
        body {
            let xs: [f64] = array(2);
            xs[0] = 0.5;
            xs[1] = 0.25;
            return SumDouble(xs);
        },
    }
    .unwrap();
    assert_eq!(
        run(doubles),
        Some(Value::F64(0.75, hao_vm::value::FloatWidth::R8))
    );

    // `uint` elements compare unsigned.
    let unsigned = hao::managed_body! {
        module: &mut module,
        import { Max<u32> = EnumerableMethod::Max; }
        result: u32,
        body {
            let xs: [u32] = array(2);
            xs[0] = 5;
            xs[1] = 4000000000;
            return Max(xs);
        },
    }
    .unwrap();
    assert_eq!(run(unsigned), Some(Value::I32(4_000_000_000u32 as i32)));
}

#[test]
fn skip_take_and_the_defaults_past_the_end() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            Skip<i32> = EnumerableMethod::Skip;
            Take<i32> = EnumerableMethod::Take;
            Last<i32> = EnumerableMethod::Last;
            Count<i32> = EnumerableMethod::Count;
            ElementAtOrDefault<i32> = EnumerableMethod::ElementAtOrDefault;
            LastOrDefault<i32> = EnumerableMethod::LastOrDefault;
        }
        result: i32,
        body {
            let xs: [i32] = array(5);
            xs[0] = 1;
            xs[1] = 2;
            xs[2] = 3;
            xs[3] = 4;
            xs[4] = 5;
            let rest: [i32] = Skip(xs, const 1);       // 2 3 4 5
            let middle: [i32] = Take(rest, const 3);   // 2 3 4
            let last: i32 = Last(middle);              // 4
            let n: i32 = Count(middle);                // 3
            let past: i32 = ElementAtOrDefault(xs, const 9); // 0
            let none: [i32] = Take(xs, const -1);
            let empty: i32 = LastOrDefault(none);      // 0
            let tens: i32 = last * 10;
            let sum: i32 = tens + n;
            let sum: i32 = sum + past;
            let result: i32 = sum + empty;             // 43
            return result;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(43)));

    // `ElementAt` past the end throws ArgumentOutOfRangeException, which
    // nothing catches.
    let past_end = hao::managed_body! {
        module: &mut module,
        import { ElementAt<i32> = EnumerableMethod::ElementAt; }
        result: i32,
        body {
            let xs: [i32] = array(1);
            return ElementAt(xs, const 1);
        },
    }
    .unwrap();
    assert_eq!(run(past_end), None);
}
