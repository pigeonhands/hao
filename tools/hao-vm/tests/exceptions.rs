//! Exception handling: `throw`, `catch` by type, `finally` on every exit,
//! filters, `rethrow`, exceptions crossing calls, runtime faults that throw,
//! and an exception no handler catches.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{Emitter, ExceptionHandler, HandlerKind, Label, MemberToken, OpCode};
use hao::prelude::well_known::{
    ArgumentExceptionMethod, ExceptionMethod, InvalidOperationExceptionMethod, SystemType,
};
use hao::prelude::*;
use hao_vm::{run_method, run_method_explained, Value, VmError};

fn module() -> Module {
    Module::new("Eh", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `static <ret> name(int arg) { <body> }`.
fn method(
    module: &mut Module,
    name: &str,
    ret: TypeSig,
    body: impl FnOnce(&mut Emitter) + 'static,
) -> Entry<Method> {
    let holder = module.add_static_class("Eh", name).unwrap();
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(ret, vec![TypeSig::INT32]))
            .with_body(Emitter::build(body)),
    )
}

/// `try { body } finally { finally }`.
fn try_finally(
    e: &mut Emitter,
    body: impl FnOnce(&mut Emitter),
    finally: impl FnOnce(&mut Emitter),
) {
    let (start, handler, end) = (e.label(), e.label(), e.label());
    e.mark(start);
    body(e);
    e.branch(OpCode::Leave, end);
    e.mark(handler);
    finally(e);
    e.op(OpCode::Endfinally);
    e.mark(end);
    e.exception_handler(None, start, handler, handler, end);
}

/// The BCL types and members the tests throw and catch.
struct Bcl {
    exception: TypeDefOrRef,
    invalid_operation: TypeDefOrRef,
    argument: TypeDefOrRef,
    new_invalid_operation: MemberToken,
    new_argument: MemberToken,
    message: MemberToken,
}

fn bcl(module: &mut Module) -> Bcl {
    Bcl {
        exception: module.corlib_type(SystemType::Exception).unwrap(),
        invalid_operation: module
            .corlib_type(SystemType::InvalidOperationException)
            .unwrap(),
        argument: module.corlib_type(SystemType::ArgumentException).unwrap(),
        new_invalid_operation: module
            .import_well_known_method(InvalidOperationExceptionMethod::NewMessage)
            .unwrap(),
        new_argument: module
            .import_well_known_method(ArgumentExceptionMethod::NewMessage)
            .unwrap(),
        message: module
            .import_well_known_method(ExceptionMethod::GetMessage)
            .unwrap(),
    }
}

#[test]
fn a_catch_takes_a_matching_exception_with_its_message() {
    // try {
    //     try { throw new InvalidOperationException("boom"); }
    //     catch (ArgumentException) { return "argument"; }
    // } catch (InvalidOperationException e) { return e.Message; }
    let mut module = module();
    let b = bcl(&mut module);
    let m = method(&mut module, "Catch", TypeSig::STRING, move |e| {
        let result = e.declare_local(TypeSig::STRING);
        let outer_body = |e: &mut Emitter| {
            e.try_catch(
                b.argument.clone(),
                |e| {
                    e.ldstr("boom").newobj(b.new_invalid_operation.clone());
                    e.op(OpCode::Throw);
                },
                |e| {
                    e.pop().ldstr("argument").stloc(result);
                },
            );
        };
        e.try_catch(b.invalid_operation.clone(), outer_body, |e| {
            e.callvirt(b.message.clone()).stloc(result);
        });
        e.ldloc(result).ret();
    });
    assert_eq!(
        run_method(&m, &[Value::I32(0)]),
        Some(Value::Str("boom".into()))
    );
}

#[test]
fn finally_runs_on_leave_and_before_an_outer_catch() {
    // int x = 1; try { x *= 10; } finally { x += 2; } return x;   // 12
    let mut module = module();
    let leave = method(&mut module, "Leave", TypeSig::INT32, |e| {
        let x = e.declare_local(TypeSig::INT32);
        e.ldc_i4(1).stloc(x);
        try_finally(
            e,
            |e| {
                e.ldloc(x).ldc_i4(10).op(OpCode::Mul).stloc(x);
            },
            |e| {
                e.ldloc(x).ldc_i4(2).op(OpCode::Add).stloc(x);
            },
        );
        e.ldloc(x).ret();
    });
    assert_eq!(run_method(&leave, &[Value::I32(0)]), Some(Value::I32(12)));

    // int x = 1;
    // try { try { throw new ArgumentException("a"); } finally { x += 2; } }
    // catch (Exception) { x *= 10; }
    // return x;   // 30: the finally ran first
    let b = bcl(&mut module);
    let unwind = method(&mut module, "Unwind", TypeSig::INT32, move |e| {
        let x = e.declare_local(TypeSig::INT32);
        e.ldc_i4(1).stloc(x);
        e.try_catch(
            b.exception.clone(),
            |e| {
                try_finally(
                    e,
                    |e| {
                        e.ldstr("a").newobj(b.new_argument.clone());
                        e.op(OpCode::Throw);
                    },
                    |e| {
                        e.ldloc(x).ldc_i4(2).op(OpCode::Add).stloc(x);
                    },
                );
            },
            |e| {
                e.pop().ldloc(x).ldc_i4(10).op(OpCode::Mul).stloc(x);
            },
        );
        e.ldloc(x).ret();
    });
    assert_eq!(run_method(&unwind, &[Value::I32(0)]), Some(Value::I32(30)));
}

#[test]
fn an_exception_crosses_calls_and_in_module_types_derive_from_bcl_ones() {
    // class MyError : Exception { MyError(string m) : base(m) {} }
    // static void Fail() { throw new MyError("mine"); }
    // try { try { Fail(); } catch (InvalidOperationException) { return "wrong"; } }
    // catch (Exception e) { return e.Message; }
    let mut module = module();
    let b = bcl(&mut module);
    let base_ctor = module
        .import_well_known_method(ExceptionMethod::NewMessage)
        .unwrap();
    let my_error = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Eh",
        "MyError",
        Some(b.exception.clone()),
    ));
    let ctor = my_error.add_method(Method::new_ctor(vec![TypeSig::STRING]).with_body(
        Emitter::build(move |e| {
            e.ldarg(0).ldarg(1).call(base_ctor).ret();
        }),
    ));
    let fail = method(&mut module, "Fail", TypeSig::VOID, move |e| {
        e.ldstr("mine").newobj(ctor).op(OpCode::Throw);
    });
    let m = method(&mut module, "Caller", TypeSig::STRING, move |e| {
        let result = e.declare_local(TypeSig::STRING);
        let inner = |e: &mut Emitter| {
            e.try_catch(
                b.invalid_operation.clone(),
                |e| {
                    e.ldc_i4(0).call(fail);
                },
                |e| {
                    e.pop().ldstr("wrong").stloc(result);
                },
            );
        };
        e.try_catch(b.exception.clone(), inner, |e| {
            e.callvirt(b.message.clone()).stloc(result);
        });
        e.ldloc(result).ret();
    });
    assert_eq!(
        run_method(&m, &[Value::I32(0)]),
        Some(Value::Str("mine".into()))
    );
}

#[test]
fn runtime_faults_throw_catchable_exceptions() {
    // try { return 10 / d; } catch (ArithmeticException) { return -1; }
    let mut module = module();
    let arithmetic = module.corlib_type(SystemType::ArithmeticException).unwrap();
    let divide = method(&mut module, "Divide", TypeSig::INT32, move |e| {
        let result = e.declare_local(TypeSig::INT32);
        e.try_catch(
            arithmetic,
            |e| {
                e.ldc_i4(10).ldarg(0).op(OpCode::Div).stloc(result);
            },
            |e| {
                e.pop().ldc_i4(-1).stloc(result);
            },
        );
        e.ldloc(result).ret();
    });
    assert_eq!(run_method(&divide, &[Value::I32(2)]), Some(Value::I32(5)));
    assert_eq!(run_method(&divide, &[Value::I32(0)]), Some(Value::I32(-1)));

    // try { (string)(object)new int[1]; return 0; } catch (InvalidCastException) { return 1; }
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let string = module.corlib_type(SystemType::String).unwrap();
    let invalid_cast = module
        .corlib_type(SystemType::InvalidCastException)
        .unwrap();
    let cast = method(&mut module, "Cast", TypeSig::INT32, move |e| {
        let result = e.declare_local(TypeSig::INT32);
        e.try_catch(
            invalid_cast,
            |e| {
                e.ldc_i4(1).newarr(int).castclass(string).pop();
                e.ldc_i4(0).stloc(result);
            },
            |e| {
                e.pop().ldc_i4(1).stloc(result);
            },
        );
        e.ldloc(result).ret();
    });
    assert_eq!(run_method(&cast, &[Value::I32(0)]), Some(Value::I32(1)));
}

#[test]
fn rethrow_reaches_the_outer_handler() {
    // int x = 0;
    // try { try { throw new ArgumentException("a"); } catch (Exception) { x = 1; throw; } }
    // catch (ArgumentException) { x += 10; }
    // return x;   // 11
    let mut module = module();
    let b = bcl(&mut module);
    let m = method(&mut module, "Rethrow", TypeSig::INT32, move |e| {
        let x = e.declare_local(TypeSig::INT32);
        let inner = |e: &mut Emitter| {
            e.try_catch(
                b.exception.clone(),
                |e| {
                    e.ldstr("a").newobj(b.new_argument.clone());
                    e.op(OpCode::Throw);
                },
                |e| {
                    e.pop().ldc_i4(1).stloc(x).op(OpCode::Rethrow);
                },
            );
        };
        e.try_catch(b.argument.clone(), inner, |e| {
            e.pop().ldloc(x).ldc_i4(10).op(OpCode::Add).stloc(x);
        });
        e.ldloc(x).ret();
    });
    assert_eq!(run_method(&m, &[Value::I32(0)]), Some(Value::I32(11)));
}

#[test]
fn a_filter_decides_whether_its_handler_runs() {
    // try { throw new InvalidOperationException("x"); }
    // catch when (arg != 0) { return 1; }
    // catch (Exception) { return 2; }
    let mut module = module();
    let b = bcl(&mut module);
    let exception = b.exception.clone();
    let holder = module.add_static_class("Eh", "Filter").unwrap();
    let mut body = Emitter::build(move |e| {
        let (result, end) = (e.declare_local(TypeSig::INT32), e.label());
        // 0..3: the protected block.
        e.ldstr("x").newobj(b.new_invalid_operation.clone());
        e.op(OpCode::Throw);
        // 3..6: the filter.
        e.pop().ldarg(0).op(OpCode::Endfilter);
        // 6..10: the filtered handler.
        e.pop().ldc_i4(1).stloc(result).branch(OpCode::Leave, end);
        // 10..14: the catch.
        e.pop().ldc_i4(2).stloc(result).branch(OpCode::Leave, end);
        e.mark(end);
        e.ldloc(result).ret();
    });
    let region = |kind, handler_start, handler_end| ExceptionHandler {
        kind,
        try_start: Label(0),
        try_end: Label(3),
        handler_start: Label(handler_start),
        handler_end: Label(handler_end),
    };
    body.exception_handlers = vec![
        region(HandlerKind::Filter(Label(3)), 6, 10),
        region(HandlerKind::Catch(exception), 10, 14),
    ];
    let m = holder.add_method(
        Method::public_static(
            "Filter",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(body),
    );
    assert_eq!(run_method(&m, &[Value::I32(1)]), Some(Value::I32(1)));
    assert_eq!(run_method(&m, &[Value::I32(0)]), Some(Value::I32(2)));
}

#[test]
fn an_uncaught_exception_is_reported() {
    let mut module = module();
    let b = bcl(&mut module);
    let m = method(&mut module, "Throws", TypeSig::INT32, move |e| {
        e.ldstr("boom").newobj(b.new_invalid_operation.clone());
        e.op(OpCode::Throw);
    });
    match run_method_explained(&m, &[Value::I32(0)]) {
        Err(VmError::Threw {
            description: exception,
            ..
        }) => {
            assert_eq!(exception, "System.InvalidOperationException: boom")
        }
        other => panic!("expected an uncaught exception, got {other:?}"),
    }
}

#[test]
fn a_callers_filter_runs_before_a_callees_finally_blocks() {
    // static int state, log;   (each step appends a digit to log)
    // Inner()  { try { state = 1; throw new InvalidOperationException("x"); }
    //            finally { state = 2; log = log * 10 + 1; } }
    // Middle() { try { Inner(); } finally { log = log * 10 + 2; } }
    // Outer(bool accept) {
    //     try { Middle(); }
    //     catch when (Note(3 + state) && accept) { Note(5 + state); }
    //     catch (Exception) { Note(6 + state); }
    //     return log;
    // }
    // As .NET runs it: the filter sees state 1 (4), then the inner and middle
    // finally blocks run (1, 2), then the handler sees state 2.
    let mut module = module();
    let b = bcl(&mut module);
    let holder = module.add_static_class("Eh", "TwoPass").unwrap();
    let static_int = |name: &str| {
        MemberToken::Field(holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig { ty: TypeSig::INT32 },
        )))
    };
    let (state, log) = (static_int("state"), static_int("log"));
    // log = log * 10 + <the int on the stack>
    let note = {
        let log = log.clone();
        move |e: &mut Emitter| {
            e.ldsfld(log.clone())
                .ldc_i4(10)
                .op(OpCode::Mul)
                .op(OpCode::Add);
            e.stsfld(log.clone());
        }
    };
    let add = |name: &str, params: Vec<TypeSig>, body: MethodBody| {
        holder.add_method(
            Method::public_static(name, MethodSig::new_static(TypeSig::INT32, params))
                .with_body(body),
        )
    };
    let inner = add(
        "Inner",
        vec![],
        Emitter::build({
            let (state, note) = (state.clone(), note.clone());
            move |e| {
                try_finally(
                    e,
                    |e| {
                        e.ldc_i4(1).stsfld(state.clone());
                        e.ldstr("x").newobj(b.new_invalid_operation.clone());
                        e.op(OpCode::Throw);
                    },
                    |e| {
                        e.ldc_i4(2).stsfld(state.clone());
                        e.ldc_i4(1);
                        note(e);
                    },
                );
                e.ldc_i4(0).ret();
            }
        }),
    );
    let middle = add(
        "Middle",
        vec![],
        Emitter::build({
            let note = note.clone();
            move |e| {
                try_finally(
                    e,
                    |e| {
                        e.call(inner).op(OpCode::Pop);
                    },
                    |e| {
                        e.ldc_i4(2);
                        note(e);
                    },
                );
                e.ldc_i4(0).ret();
            }
        }),
    );
    let exception = b.exception.clone();
    let outer = add(
        "Outer",
        vec![TypeSig::INT32],
        Emitter::build(move |e| {
            let [start, filter, filtered, catch, end] = [(); 5].map(|_| e.label());
            // The run doesn't initialize types, so the statics start unknown.
            e.ldc_i4(0).stsfld(state.clone());
            e.ldc_i4(0).stsfld(log.clone());
            e.mark(start);
            e.call(middle).op(OpCode::Pop).branch(OpCode::Leave, end);
            e.mark(filter);
            e.pop().ldc_i4(3).ldsfld(state.clone()).op(OpCode::Add);
            note(e);
            e.ldarg(0).op(OpCode::Endfilter);
            e.mark(filtered);
            e.pop().ldc_i4(5).ldsfld(state.clone()).op(OpCode::Add);
            note(e);
            e.branch(OpCode::Leave, end);
            e.mark(catch);
            e.pop().ldc_i4(6).ldsfld(state.clone()).op(OpCode::Add);
            note(e);
            e.branch(OpCode::Leave, end);
            e.mark(end);
            e.ldsfld(log).ret();
            e.exception_filter(start, filter, filter, filtered, catch);
            e.exception_handler(Some(exception), start, filter, catch, end);
        }),
    );
    // The filter accepts: its handler runs.
    assert_eq!(run_method(&outer, &[Value::I32(1)]), Some(Value::I32(4127)));
    // The filter declines: the catch after it takes the exception.
    assert_eq!(run_method(&outer, &[Value::I32(0)]), Some(Value::I32(4128)));
}

#[test]
fn a_ref_argument_survives_a_throw_unless_a_finally_is_pending() {
    // Set(ref int x) { [try {] x = 5; throw new InvalidOperationException("x"); [} finally {}] }
    // Caller() { int x = 0; try { Set(ref x); } catch (Exception) {} return x; }
    let mut module = module();
    let b = bcl(&mut module);
    let holder = module.add_static_class("Eh", "Ref").unwrap();
    let sig = MethodSig::new_static(
        TypeSig::INT32,
        vec![TypeSig::ByRef(Box::new(TypeSig::INT32))],
    );
    let caller = |name: &str, with_finally: bool| {
        let throw_ctor = b.new_invalid_operation.clone();
        let set = holder.add_method(
            Method::public_static(format!("Set{name}"), sig.clone()).with_body(Emitter::build(
                move |e| {
                    let body = |e: &mut Emitter| {
                        e.ldarg(0).ldc_i4(5).op(OpCode::Stind_I4);
                        e.ldstr("x").newobj(throw_ctor).op(OpCode::Throw);
                    };
                    if with_finally {
                        try_finally(e, body, |_| {});
                    } else {
                        body(e);
                    }
                    e.ldc_i4(0).ret();
                },
            )),
        );
        let exception = b.exception.clone();
        holder.add_method(
            Method::public_static(name, MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(move |e| {
                    let x = e.declare_local(TypeSig::INT32);
                    let [start, catch, end] = [(); 3].map(|_| e.label());
                    e.ldc_i4(0).stloc(x);
                    e.mark(start);
                    e.ldloca(x)
                        .call(set)
                        .op(OpCode::Pop)
                        .branch(OpCode::Leave, end);
                    e.mark(catch);
                    e.pop().branch(OpCode::Leave, end);
                    e.mark(end);
                    e.ldloc(x).ret();
                    e.exception_handler(Some(exception), start, catch, catch, end);
                }),
            ),
        )
    };
    let plain = caller("Plain", false);
    let pending = caller("Pending", true);
    assert_eq!(run_method(&plain, &[]), Some(Value::I32(5)));
    // The callee's finally would run after the copy back to `x`.
    assert_eq!(run_method(&pending, &[]), None);
}

#[test]
fn argument_exceptions_with_a_parameter_name_are_thrown_as_their_type() {
    use hao::prelude::well_known::{
        ArgumentNullExceptionMethod, ArgumentOutOfRangeExceptionMethod,
        ObjectDisposedExceptionMethod, WellKnownMethod,
    };
    // `new ArgumentOutOfRangeException("index", actual, "too big")` and the
    // other name-taking overloads, each caught by its base type.
    let constructors: [(WellKnownMethod, SystemType, usize); 5] = [
        (
            ArgumentExceptionMethod::NewMessageParamName.into(),
            SystemType::ArgumentException,
            2,
        ),
        (
            ArgumentNullExceptionMethod::NewParamNameMessage.into(),
            SystemType::ArgumentException,
            2,
        ),
        (
            ArgumentOutOfRangeExceptionMethod::NewParamNameMessage.into(),
            SystemType::ArgumentException,
            2,
        ),
        (
            ArgumentOutOfRangeExceptionMethod::NewParamNameValueMessage.into(),
            SystemType::ArgumentException,
            3,
        ),
        (
            ObjectDisposedExceptionMethod::NewParamNameMessage.into(),
            SystemType::InvalidOperationException,
            2,
        ),
    ];
    for (constructor, caught_as, arity) in constructors {
        let mut module = module();
        let new_exception = module.import_well_known_method(constructor).unwrap();
        let catch_type = module.corlib_type(caught_as).unwrap();
        let throw = new_exception.clone();
        let m = method(&mut module, "Throws", TypeSig::INT32, move |e| {
            let result = e.declare_local(TypeSig::INT32);
            e.try_catch(
                catch_type,
                |e| {
                    for argument in 0..arity {
                        e.ldstr(format!("argument {argument}"));
                    }
                    e.newobj(throw);
                    e.op(OpCode::Throw);
                },
                |e| {
                    e.pop().ldc_i4(1).stloc(result);
                },
            );
            e.ldloc(result).ret();
        });
        assert_eq!(
            run_method(&m, &[Value::I32(0)]),
            Some(Value::I32(1)),
            "{constructor:?} caught as {caught_as:?}"
        );
    }
}

#[test]
fn exceptions_outside_system_are_caught_by_their_bases() {
    use hao::prelude::well_known::{
        FileNotFoundExceptionMethod, KeyNotFoundExceptionMethod, SwitchExpressionExceptionMethod,
        SystemIoType, TaskCanceledExceptionMethod, WellKnown, WellKnownMethod,
    };
    // `throw new KeyNotFoundException("…")` and its kind, each caught by a base.
    let cases: [(WellKnownMethod, WellKnown); 4] = [
        (
            KeyNotFoundExceptionMethod::NewMessage.into(),
            SystemType::SystemException.into(),
        ),
        (
            TaskCanceledExceptionMethod::NewMessage.into(),
            SystemType::OperationCanceledException.into(),
        ),
        (
            FileNotFoundExceptionMethod::NewMessage.into(),
            SystemIoType::IOException.into(),
        ),
        (
            SwitchExpressionExceptionMethod::NewUnmatchedValue.into(),
            SystemType::InvalidOperationException.into(),
        ),
    ];
    for (constructor, caught_as) in cases {
        let mut module = module();
        let new_exception = module.import_well_known_method(constructor).unwrap();
        let catch_type = module.import_well_known_type(caught_as).unwrap();
        let m = method(&mut module, "Throws", TypeSig::INT32, move |e| {
            let result = e.declare_local(TypeSig::INT32);
            e.try_catch(
                catch_type,
                |e| {
                    e.ldstr("missing").newobj(new_exception);
                    e.op(OpCode::Throw);
                },
                |e| {
                    e.pop().ldc_i4(1).stloc(result);
                },
            );
            e.ldloc(result).ret();
        });
        assert_eq!(
            run_method(&m, &[Value::I32(0)]),
            Some(Value::I32(1)),
            "{constructor:?} caught as {caught_as:?}"
        );
    }
}

#[test]
fn a_missing_dictionary_key_throws_key_not_found() {
    use hao::prelude::well_known::{DictionaryTMethod, SystemCollectionsGenericType};
    // try { return new Dictionary<string, int>()["nope"]; }
    // catch (KeyNotFoundException) { return -1; }
    let mut module = module();
    let args = [TypeSig::STRING, TypeSig::INT32];
    let new_dictionary = module
        .import_well_known_method_generic(DictionaryTMethod::New, &args, &[])
        .unwrap();
    let get_item = module
        .import_well_known_method_generic(DictionaryTMethod::GetItem, &args, &[])
        .unwrap();
    let key_not_found = module
        .import_well_known_type(SystemCollectionsGenericType::KeyNotFoundException)
        .unwrap();
    let m = method(&mut module, "Lookup", TypeSig::INT32, move |e| {
        let result = e.declare_local(TypeSig::INT32);
        e.try_catch(
            key_not_found,
            |e| {
                e.newobj(new_dictionary)
                    .ldstr("nope")
                    .callvirt(get_item)
                    .stloc(result);
            },
            |e| {
                e.pop().ldc_i4(-1).stloc(result);
            },
        );
        e.ldloc(result).ret();
    });
    assert_eq!(run_method(&m, &[Value::I32(0)]), Some(Value::I32(-1)));
}
