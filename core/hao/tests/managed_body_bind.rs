//! `managed_body!` assignments proven by execution: any right-hand side can be
//! stored into any destination. Each test runs a console module under `dotnet`
//! (skipped when the runtime is absent) and checks its exit code.

use hao::dotnet::bind::DotnetObject;
use hao::dotnet::il::MemberToken;
use hao::dotnet::md::streams::tables_stream::FieldFlags;
use hao::dotnet::signature::{FieldSig, TypeSig};
use hao::prelude::*;
use hao::testing::run_under_dotnet;

fn assert_exit_code(mut module: Module, main: &MemberToken, name: &str, expected: i32) {
    let MemberToken::Method(main) = main else {
        panic!("Main is not a method definition");
    };
    module.entry_point = Some(main.clone());
    let bytes = module.write().expect("write module");
    let Ok(output) = run_under_dotnet(&bytes, name) else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.stderr.is_empty(),
        "{name} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(expected), "{name}");
}

fn console(name: &str) -> Module {
    Module::new(name, ModuleKind::Console, TargetRuntime::NetCore(9))
}

#[derive(DotnetObject)]
#[dotnet(name = "App.Cell")]
struct Cell {
    #[dotnet(rename = "Value")]
    value: i32,
}

#[test]
fn calls_elements_and_fields_store_into_every_destination() {
    let mut module = console("BindTargets");
    hao::dotnet_class! { &mut module =>
        class "App".Cell {
            field Value: i32;
        }
    }
    .unwrap();
    let holder = module.add_static_class("App", "Holder").unwrap();
    holder.add_field(Field::new(
        FieldFlags::Static | FieldFlags::Public,
        "Count",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let holder = TypeDefOrRef::TypeDef(holder);
    let math = hao::dotnet_class! { &mut module =>
        static class "App".MathUtil {
            fn AddOne(a: i32) -> i32 = managed {
                body { return a + 1; },
            };
        }
    }
    .unwrap();
    let add_one = math.AddOne.clone();
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                types { Holder: class(holder.clone()) },
                methods { add_one: static add_one },
                body {
                    let cell: bind(Cell) = new(Cell { value: 0 });
                    let copy: bind(Cell) = new(Cell { value: 0 });
                    let xs: [i32] = array(2);
                    cell.Value = add_one(const 4);  // field <- call: 5
                    xs[0] = add_one(const 6);       // element <- call: 7
                    Holder::Count = xs[0];          // static <- element: 7
                    copy.Value = cell.Value;        // field <- another object's field: 5
                    xs[1] = Holder::Count;          // element <- static: 7
                    let sum: i32 = 0;
                    sum = copy.Value;               // local <- field: 5
                    let last: i32 = xs[1];
                    sum += last;
                    return sum + 30;                // result <- operation: 42
                },
            };
        }
    }
    .unwrap();
    assert_exit_code(module, &program.Main, "BindTargets", 42);
}

/// `_ = new T();` runs the constructor for its effect and drops the object.
#[test]
fn a_discarded_object_still_runs_its_constructor() {
    use hao::prelude::well_known::{ListTMethod, SystemCollectionsGenericType};

    let mut module = console("DiscardNew");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            import {
                class List<i32> = SystemCollectionsGenericType::List_1 {
                    ListTMethod::New, ListTMethod::Add, ListTMethod::GetCount,
                }
            }
            fn Main() -> i32 = managed {
                body {
                    _ = new List<i32>();
                    let list: List<i32> = new List<i32>();
                    list = new List<i32>();
                    list.Add(const 1);
                    list.Add(const 2);
                    let xs: [i32] = array(1);
                    xs[0] = list.GetCount();
                    return xs[0];
                },
            };
        }
    }
    .unwrap();
    assert_exit_code(module, &program.Main, "DiscardNew", 2);
}

/// A value whose type the macro knows is boxed into an `[object]` array, and an
/// operation narrower than the result type is widened on return.
#[test]
fn values_convert_to_their_destination() {
    let mut module = console("BindConversions");
    let util = hao::dotnet_class! { &mut module =>
        static class "App".Util {
            fn Wide(a: i32) -> i64 = managed {
                body { return a + 1; },
            };
            fn Big() -> i64 = managed {
                body { return 5000000000; },
            };
        }
    }
    .unwrap();
    let (wide, big) = (util.Wide.clone(), util.Big.clone());
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                methods { wide: static wide, big: static big },
                body {
                    let objs: [object] = array(2);
                    let three: i32 = 3;
                    objs[0] = three * 4;            // boxed int32: 12
                    objs[1] = objs[0];
                    let boxed: object = null;
                    boxed = objs[1];
                    let total: i32 = 0;
                    total = boxed as i32;
                    let w: i64 = wide(const 4);     // 5
                    let b: i64 = big();
                    let five: i64 = 5;
                    let billion: i64 = 1000000000;
                    let same: i64 = b / billion;    // 5
                    if w == five && same == five {
                        total += 20;
                    }
                    return total;
                },
            };
        }
    }
    .unwrap();
    assert_exit_code(module, &program.Main, "BindConversions", 32);
}
