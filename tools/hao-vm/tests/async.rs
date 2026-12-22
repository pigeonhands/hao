//! Async methods, compiled as C# compiles them in Release: a struct state
//! machine whose `MoveNext` awaits one task, and a stub that `Start`s it
//! and returns the builder's task. The orders and results are what .NET 9
//! gives with no synchronization context:
//!
//! ```csharp
//! static int log;
//! static async Task<int> F() { log = log * 10 + 1; var v = await <awaited>; log = log * 10 + 2; return v + 1; }
//! ```

use hao::dotnet::entries::InterfaceImpl;
use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::prelude::well_known::{
    AsyncTaskMethodBuilderTMethod as Builder, InvalidOperationExceptionMethod,
    SystemRuntimeCompilerServicesType as Rcs, SystemThreadingTasksType as Tasks, SystemType,
    TaskAwaiterMethod, TaskAwaiterTMethod, TaskCompletionSourceTMethod as Source, TaskMethod,
    TaskTMethod,
};
use hao::prelude::*;
use hao_vm::{Run, StaticStore, Value, VmError, VmOptions};

/// What an async method awaits.
#[derive(Clone, Copy)]
enum Awaited {
    /// A `Task<int>`, whose result the method adds one to.
    Int,
    /// A `Task`; the method returns 1.
    Void,
}

struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    log: Entry<Field>,
    /// `static object source`: a `TaskCompletionSource<int>`.
    source: Entry<Field>,
    count: usize,
}

impl Fixture {
    fn new() -> Self {
        let mut module = Module::new("Async", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Async", "Holder").unwrap();
        let log = holder.add_field(Field::public_static("log", FieldSig::new(TypeSig::INT32)));
        let source = holder.add_field(Field::public_static(
            "source",
            FieldSig::new(TypeSig::OBJECT),
        ));
        Fixture {
            module,
            holder,
            log,
            source,
            count: 0,
        }
    }

    fn generic(&mut self, ty: impl Into<WellKnown>, value_type: bool) -> TypeSig {
        let token = self.module.import_well_known_type(ty).unwrap();
        let generic = if value_type {
            TypeSig::ValueType(token)
        } else {
            TypeSig::Class(token)
        };
        TypeSig::GenericInst {
            generic: Box::new(generic),
            args: vec![TypeSig::INT32],
        }
    }

    fn task_of_int(&mut self) -> TypeSig {
        self.generic(Tasks::Task_1, false)
    }

    fn of_int(
        &mut self,
        method: impl Into<hao::prelude::well_known::WellKnownMethod>,
    ) -> MemberToken {
        self.module
            .import_well_known_method_generic(method, &[TypeSig::INT32], &[])
            .unwrap()
    }

    fn method(
        &mut self,
        method: impl Into<hao::prelude::well_known::WellKnownMethod>,
    ) -> MemberToken {
        self.module.import_well_known_method(method).unwrap()
    }

    /// `log = log * 10 + mark`.
    fn mark(&self, e: &mut Emitter, mark: i32) {
        e.ldsfld(self.log.clone())
            .ldc_i4(10)
            .op(OpCode::Mul)
            .ldc_i4(mark)
            .op(OpCode::Add);
        e.stsfld(self.log.clone());
    }

    /// Pushes `((TaskCompletionSource<int>)source).Task`.
    fn source_task(&mut self, e: &mut Emitter) {
        let get_task = self.of_int(Source::get_Task);
        e.ldsfld(self.source.clone()).callvirt(get_task);
    }

    /// Adds `static async Task<int> <name>()`: marks `start`, awaits what
    /// `awaited` pushes, marks `end`, and returns its result plus one (1 for
    /// a `Task`).
    fn async_method(
        &mut self,
        awaited_kind: Awaited,
        start: i32,
        end: i32,
        awaited: impl FnOnce(&mut Self, &mut Emitter),
    ) -> Entry<Method> {
        self.count += 1;
        let name = format!("F{}", self.count);
        let value_type = self.module.corlib_type(SystemType::ValueType).unwrap();
        let machine_interface = self
            .module
            .import_well_known_type(Rcs::IAsyncStateMachine)
            .unwrap();
        let machine = self.holder.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPrivate | TypeAttributes::Sealed,
            "",
            format!("<{name}>d__0"),
            Some(value_type),
        ));
        machine.get_mut().interfaces.push(InterfaceImpl {
            interface: machine_interface,
            custom_attributes: Vec::new(),
        });
        let machine_sig = TypeSig::ValueType(TypeDefOrRef::TypeDef(machine.clone()));
        let builder_sig = self.generic(Rcs::AsyncTaskMethodBuilder_1, true);
        let (awaiter_sig, get_awaiter, is_completed, get_result) = match awaited_kind {
            Awaited::Int => (
                self.generic(Rcs::TaskAwaiter_1, true),
                self.of_int(TaskTMethod::GetAwaiter),
                self.of_int(TaskAwaiterTMethod::get_IsCompleted),
                self.of_int(TaskAwaiterTMethod::GetResult),
            ),
            Awaited::Void => (
                TypeSig::ValueType(
                    self.module
                        .import_well_known_type(Rcs::TaskAwaiter)
                        .unwrap(),
                ),
                self.method(TaskMethod::GetAwaiter),
                self.method(TaskAwaiterMethod::get_IsCompleted),
                self.method(TaskAwaiterMethod::GetResult),
            ),
        };
        let state = machine.add_field(Field::new(
            FieldFlags::Public,
            "<>1__state",
            FieldSig::new(TypeSig::INT32),
        ));
        let builder = machine.add_field(Field::new(
            FieldFlags::Public,
            "<>t__builder",
            FieldSig::new(builder_sig),
        ));
        let saved = machine.add_field(Field::new(
            FieldFlags::Private,
            "<>u__1",
            FieldSig::new(awaiter_sig.clone()),
        ));
        let module = &mut self.module;
        let generic_builder = |module: &mut Module, method: Builder, method_args: &[TypeSig]| {
            module
                .import_well_known_method_generic(method, &[TypeSig::INT32], method_args)
                .unwrap()
        };
        let create = generic_builder(module, Builder::Create, &[]);
        let start_machine =
            generic_builder(module, Builder::Start, std::slice::from_ref(&machine_sig));
        let get_task = generic_builder(module, Builder::get_Task, &[]);
        let set_result = generic_builder(module, Builder::SetResult, &[]);
        let set_exception = generic_builder(module, Builder::SetException, &[]);
        let await_unsafe = generic_builder(
            module,
            Builder::AwaitUnsafeOnCompleted,
            &[awaiter_sig.clone(), machine_sig.clone()],
        );
        let exception = module.corlib_type(SystemType::Exception).unwrap();
        let awaiter_token = match &awaiter_sig {
            TypeSig::ValueType(token) => token.clone(),
            other => TypeDefOrRef::TypeSpec(Entry::new(hao::dotnet::entries::TypeSpec {
                signature: other.clone(),
                custom_attributes: Vec::new(),
            })),
        };

        let mut e = Emitter::new();
        let current = e.declare_local(TypeSig::INT32);
        let result = e.declare_local(TypeSig::INT32);
        let awaiter = e.declare_local(awaiter_sig);
        let caught = e.declare_local(TypeSig::Class(exception.clone()));
        let (resume, ready, set, done) = (e.label(), e.label(), e.label(), e.label());
        e.ldarg(0).ldfld(state.clone()).stloc(current);
        e.try_catch(
            exception,
            |e| {
                e.ldloc(current).branch(OpCode::Brfalse, resume);
                self.mark(e, start);
                awaited(self, e);
                e.callvirt(get_awaiter).stloc(awaiter);
                e.ldloca(awaiter)
                    .call(is_completed)
                    .branch(OpCode::Brtrue, ready);
                e.ldarg(0)
                    .ldc_i4(0)
                    .op(OpCode::Dup)
                    .stloc(current)
                    .stfld(state.clone());
                e.ldarg(0).ldloc(awaiter).stfld(saved.clone());
                e.ldarg(0)
                    .ldflda(builder.clone())
                    .ldloca(awaiter)
                    .ldarg(0)
                    .call(await_unsafe);
                e.branch(OpCode::Leave, done);
                e.mark(resume);
                e.ldarg(0).ldfld(saved.clone()).stloc(awaiter);
                e.ldarg(0).ldflda(saved).initobj(awaiter_token);
                e.ldarg(0)
                    .ldc_i4(-1)
                    .op(OpCode::Dup)
                    .stloc(current)
                    .stfld(state.clone());
                e.mark(ready);
                e.ldloca(awaiter).call(get_result);
                match awaited_kind {
                    Awaited::Int => {}
                    Awaited::Void => {
                        e.ldc_i4(0);
                    }
                }
                self.mark(e, end);
                e.ldc_i4(1).op(OpCode::Add).stloc(result);
                e.branch(OpCode::Leave, set);
            },
            |e| {
                e.stloc(caught);
                e.ldarg(0).ldc_i4(-2).stfld(state.clone());
                e.ldarg(0)
                    .ldflda(builder.clone())
                    .ldloc(caught)
                    .call(set_exception);
                e.branch(OpCode::Leave, done);
            },
        );
        e.mark(set);
        e.ldarg(0).ldc_i4(-2).stfld(state.clone());
        e.ldarg(0)
            .ldflda(builder.clone())
            .ldloc(result)
            .call(set_result);
        e.mark(done);
        e.op(OpCode::Ret);
        machine.add_method(
            Method::new(
                MethodFlags::Private
                    | MethodFlags::HideBySig
                    | MethodFlags::Virtual
                    | MethodFlags::Final,
                "MoveNext",
                MethodSig::new_instance(TypeSig::VOID, vec![]),
            )
            .with_body(e.finish()),
        );

        let task_sig = self.task_of_int();
        self.holder.add_method(
            Method::public_static(&name, MethodSig::new_static(task_sig, vec![])).with_body(
                Emitter::build(|e| {
                    let machine_local = e.declare_local(machine_sig);
                    e.ldloca(machine_local).call(create).stfld(builder.clone());
                    e.ldloca(machine_local).ldc_i4(-1).stfld(state);
                    e.ldloca(machine_local)
                        .ldflda(builder.clone())
                        .ldloca(machine_local)
                        .call(start_machine);
                    e.ldloca(machine_local).ldflda(builder).call(get_task).ret();
                }),
            ),
        )
    }

    /// Runs `static <ret> Entry() { log = 0; <body> }`.
    fn run(
        &mut self,
        ret: TypeSig,
        body: impl FnOnce(&mut Self, &mut Emitter),
    ) -> Result<Value, VmError> {
        let mut e = Emitter::new();
        e.ldc_i4(0).stsfld(self.log.clone());
        body(self, &mut e);
        let entry = self.holder.add_method(
            Method::public_static("Entry", MethodSig::new_static(ret, vec![]))
                .with_body(e.finish()),
        );
        Run::method(&entry)
            .statics(&mut StaticStore::new())
            .options(VmOptions::default())
            .explained()
    }

    /// `source = new TaskCompletionSource<int>()`.
    fn new_source(&mut self, e: &mut Emitter) {
        let ctor = self.of_int(Source::Ctor);
        e.newobj(ctor).stsfld(self.source.clone());
    }

    /// Pushes `log * 100 + <int on the stack>`.
    fn log_and(&self, e: &mut Emitter) {
        let value = e.declare_local(TypeSig::INT32);
        e.stloc(value)
            .ldsfld(self.log.clone())
            .ldc_i4(100)
            .op(OpCode::Mul)
            .ldloc(value)
            .op(OpCode::Add);
    }
}

#[test]
fn a_method_that_completes_synchronously_returns_a_finished_task() {
    // F awaits Task.FromResult(41): it runs to the end inside the call.
    let mut f = Fixture::new();
    let from_result = f
        .module
        .import_well_known_method_generic(TaskMethod::FromResult, &[], &[TypeSig::INT32])
        .unwrap();
    let method = f.async_method(Awaited::Int, 1, 2, |_, e| {
        e.ldc_i4(41).call(from_result);
    });
    let value = f.run(TypeSig::INT32, |f, e| {
        let result = f.of_int(TaskTMethod::GetResult);
        e.call(MemberToken::Method(method)).callvirt(result);
        f.log_and(e);
        e.ret();
    });
    // log 12, result 42.
    assert_eq!(value.ok(), Some(Value::I32(1242)));
}

#[test]
fn an_await_chain_completes_through_both_methods() {
    // G awaits FromResult(5); F awaits G: F1 G1 G2 F2, 5 + 1 + 1.
    let mut f = Fixture::new();
    let from_result = f
        .module
        .import_well_known_method_generic(TaskMethod::FromResult, &[], &[TypeSig::INT32])
        .unwrap();
    let inner = f.async_method(Awaited::Int, 3, 4, |_, e| {
        e.ldc_i4(5).call(from_result);
    });
    let outer = f.async_method(Awaited::Int, 1, 2, |_, e| {
        e.call(MemberToken::Method(inner));
    });
    let value = f.run(TypeSig::INT32, |f, e| {
        let result = f.of_int(TaskTMethod::GetResult);
        e.call(MemberToken::Method(outer)).callvirt(result);
        f.log_and(e);
        e.ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(134207)));
}

#[test]
fn completing_a_source_resumes_the_suspended_chain_inline() {
    // G awaits source.Task; F awaits G. Both suspend (log 13, F's task
    // WaitingForActivation = 1). source.SetResult(9) resumes G, whose
    // completion resumes F, before SetResult returns: log 1342, F gives 11.
    let mut f = Fixture::new();
    let inner = f.async_method(Awaited::Int, 3, 4, |f, e| f.source_task(e));
    let outer = f.async_method(Awaited::Int, 1, 2, |_, e| {
        e.call(MemberToken::Method(inner));
    });
    let value = f.run(TypeSig::INT32, |f, e| {
        let status = f.method(TaskMethod::get_Status);
        let set_result = f.of_int(Source::SetResult);
        let result = f.of_int(TaskTMethod::GetResult);
        f.new_source(e);
        let task = e.declare_local(TypeSig::OBJECT);
        let before = e.declare_local(TypeSig::INT32);
        e.call(MemberToken::Method(outer)).stloc(task);
        // status * 100 + log, before the source completes: 113.
        e.ldloc(task)
            .callvirt(status)
            .ldc_i4(100)
            .op(OpCode::Mul)
            .ldsfld(f.log.clone())
            .op(OpCode::Add);
        e.stloc(before);
        e.ldsfld(f.source.clone()).ldc_i4(9).callvirt(set_result);
        // log * 100 + result, read right after SetResult: 134211.
        e.ldloc(task).callvirt(result);
        f.log_and(e);
        e.ldloc(before)
            .ldc_i4(1_000_000)
            .op(OpCode::Mul)
            .op(OpCode::Add)
            .ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(113_134_211)));
}

#[test]
fn a_delay_leaves_the_method_suspended() {
    // F awaits Task.Delay(100): it returns its unfinished task (status 1,
    // log 1), and the run goes on.
    let mut f = Fixture::new();
    let delay = f.method(TaskMethod::Delay);
    let method = f.async_method(Awaited::Void, 1, 2, |_, e| {
        e.ldc_i4(100).call(delay);
    });
    let status = f.method(TaskMethod::get_Status);
    let value = f.run(TypeSig::INT32, |f, e| {
        e.call(MemberToken::Method(method.clone())).callvirt(status);
        f.log_and(e);
        e.ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(101)));
    // Blocking on it would wait forever: the run stops.
    let value = f.run(TypeSig::INT32, |f, e| {
        let result = f.of_int(TaskTMethod::GetResult);
        e.call(MemberToken::Method(method)).callvirt(result).ret();
    });
    assert!(value.is_err(), "{value:?}");
}

#[test]
fn a_faulted_await_reaches_the_awaiting_caller() {
    // source.SetException(new InvalidOperationException()); F awaits it:
    // F's task is faulted. GetResult rethrows the exception itself, Result
    // wraps it in an AggregateException.
    let mut f = Fixture::new();
    let method = f.async_method(Awaited::Int, 1, 2, |f, e| f.source_task(e));
    let invalid = f
        .module
        .corlib_type(SystemType::InvalidOperationException)
        .unwrap();
    let aggregate = f
        .module
        .corlib_type(SystemType::AggregateException)
        .unwrap();
    for (blocking, catch_type, want) in [(false, invalid.clone(), -1), (true, aggregate, -2)] {
        let value = f.run(TypeSig::INT32, |f, e| {
            let set_exception = f.of_int(Source::SetException);
            let new_invalid = f.method(InvalidOperationExceptionMethod::New);
            let get_awaiter = f.of_int(TaskTMethod::GetAwaiter);
            let awaiter_result = f.of_int(TaskAwaiterTMethod::GetResult);
            let result = f.of_int(TaskTMethod::GetResult);
            let awaiter_sig = f.generic(Rcs::TaskAwaiter_1, true);
            f.new_source(e);
            e.ldsfld(f.source.clone())
                .newobj(new_invalid)
                .callvirt(set_exception);
            let answer = e.declare_local(TypeSig::INT32);
            let awaiter = e.declare_local(awaiter_sig);
            e.try_catch(
                catch_type,
                |e| {
                    e.call(MemberToken::Method(method.clone()));
                    if blocking {
                        e.callvirt(result);
                    } else {
                        e.callvirt(get_awaiter)
                            .stloc(awaiter)
                            .ldloca(awaiter)
                            .call(awaiter_result);
                    }
                    e.stloc(answer);
                },
                |e| {
                    e.op(OpCode::Pop).ldc_i4(want).stloc(answer);
                },
            );
            e.ldloc(answer).ret();
        });
        assert_eq!(value.ok(), Some(Value::I32(want)), "blocking {blocking}");
    }
}

#[test]
fn a_default_builder_makes_its_task_when_first_needed() {
    // The state machine's MoveNext run on its own, its builder `default`:
    // SetResult makes the task and completes it, as .NET's builder does.
    let mut f = Fixture::new();
    let from_result = f
        .module
        .import_well_known_method_generic(TaskMethod::FromResult, &[], &[TypeSig::INT32])
        .unwrap();
    f.async_method(Awaited::Int, 1, 2, |_, e| {
        e.ldc_i4(41).call(from_result);
    });
    let machine = f.holder.get().nested_types[0].clone();
    let move_next = machine
        .get()
        .methods
        .iter()
        .find(|m| m.get().name == "MoveNext")
        .unwrap()
        .clone();
    let field = |name: &str| {
        machine
            .get()
            .fields
            .iter()
            .find(|x| x.get().name == name)
            .unwrap()
            .clone()
    };
    let (builder, state) = (field("<>t__builder"), field("<>1__state"));
    let machine_sig = TypeSig::ValueType(TypeDefOrRef::TypeDef(machine.clone()));
    let value = f.run(TypeSig::INT32, |f, e| {
        let get_task = f.of_int(Builder::get_Task);
        let result = f.of_int(TaskTMethod::GetResult);
        let local = e.declare_local(machine_sig);
        // A machine not yet started is in state -1.
        e.ldloca(local).ldc_i4(-1).stfld(state);
        e.ldloca(local).call(MemberToken::Method(move_next));
        e.ldloca(local)
            .ldflda(builder)
            .call(get_task)
            .callvirt(result);
        f.log_and(e);
        e.ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(1242)));
}

#[test]
fn a_canceled_await_cancels_the_awaiting_method() {
    // source.SetCanceled(); F awaits it. GetResult throws a new
    // TaskCanceledException, F's catch hands it to SetException, and F's task
    // ends Canceled (6), not Faulted: awaiting it throws TaskCanceledException.
    let mut f = Fixture::new();
    let method = f.async_method(Awaited::Int, 1, 2, |f, e| f.source_task(e));
    let canceled = f
        .module
        .import_well_known_type(Tasks::TaskCanceledException)
        .unwrap();
    let value = f.run(TypeSig::INT32, |f, e| {
        let set_canceled = f.of_int(Source::SetCanceled);
        let get_status = f.method(TaskMethod::get_Status);
        let get_awaiter = f.of_int(TaskTMethod::GetAwaiter);
        let awaiter_result = f.of_int(TaskAwaiterTMethod::GetResult);
        let awaiter_sig = f.generic(Rcs::TaskAwaiter_1, true);
        let task_sig = f.task_of_int();
        f.new_source(e);
        e.ldsfld(f.source.clone()).callvirt(set_canceled);
        let (task, awaiter, answer) = (
            e.declare_local(task_sig),
            e.declare_local(awaiter_sig),
            e.declare_local(TypeSig::INT32),
        );
        e.call(MemberToken::Method(method.clone())).stloc(task);
        e.ldloc(task)
            .callvirt(get_status)
            .ldc_i4(10)
            .op(OpCode::Mul)
            .stloc(answer);
        e.try_catch(
            canceled,
            |e| {
                e.ldloc(task)
                    .callvirt(get_awaiter)
                    .stloc(awaiter)
                    .ldloca(awaiter)
                    .call(awaiter_result)
                    .op(OpCode::Pop);
            },
            |e| {
                e.op(OpCode::Pop)
                    .ldloc(answer)
                    .ldc_i4(1)
                    .op(OpCode::Add)
                    .stloc(answer);
            },
        );
        e.ldloc(answer).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(61)));
}

#[test]
fn an_operation_canceled_exception_cancels_and_is_rethrown_itself() {
    // F awaits a source faulted with `oce`, an OperationCanceledException,
    // and rethrows it: F's task ends Canceled (6), and awaiting it rethrows
    // that same object.
    use hao::prelude::well_known::OperationCanceledExceptionMethod;
    let mut f = Fixture::new();
    let stored = f
        .holder
        .add_field(Field::public_static("oce", FieldSig::new(TypeSig::OBJECT)));
    let method = f.async_method(Awaited::Int, 1, 2, |f, e| f.source_task(e));
    let operation_canceled = f
        .module
        .corlib_type(SystemType::OperationCanceledException)
        .unwrap();
    let value = f.run(TypeSig::INT32, |f, e| {
        let new_oce = f.method(OperationCanceledExceptionMethod::New);
        let set_exception = f.of_int(Source::SetException);
        let get_status = f.method(TaskMethod::get_Status);
        let get_awaiter = f.of_int(TaskTMethod::GetAwaiter);
        let awaiter_result = f.of_int(TaskAwaiterTMethod::GetResult);
        let awaiter_sig = f.generic(Rcs::TaskAwaiter_1, true);
        let task_sig = f.task_of_int();
        e.newobj(new_oce).stsfld(stored.clone());
        f.new_source(e);
        e.ldsfld(f.source.clone())
            .ldsfld(stored.clone())
            .callvirt(set_exception);
        let (task, awaiter, answer) = (
            e.declare_local(task_sig),
            e.declare_local(awaiter_sig),
            e.declare_local(TypeSig::INT32),
        );
        e.call(MemberToken::Method(method.clone())).stloc(task);
        e.ldloc(task)
            .callvirt(get_status)
            .ldc_i4(10)
            .op(OpCode::Mul)
            .stloc(answer);
        e.try_catch(
            operation_canceled,
            |e| {
                e.ldloc(task)
                    .callvirt(get_awaiter)
                    .stloc(awaiter)
                    .ldloca(awaiter)
                    .call(awaiter_result)
                    .op(OpCode::Pop);
            },
            |e| {
                // answer += (caught == oce)
                e.ldsfld(stored)
                    .op(OpCode::Ceq)
                    .ldloc(answer)
                    .op(OpCode::Add)
                    .stloc(answer);
            },
        );
        e.ldloc(answer).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(61)));
}
