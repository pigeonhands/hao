//! Stepping through a run: a [`DebugHook`] set in
//! [`Host::debug`](crate::Host::debug) sees every instruction before
//! it executes, with the frame it runs in, and can change the frame (its
//! arguments, locals, stack and instructions), move to another instruction, or
//! stop the run. A debugger pauses by not returning until it's told to go on.

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::MethodBody;

use crate::emul::Emulator;
use crate::interp::StaticStore;

/// The frame an instruction is about to execute in.
pub struct Frame<'a> {
    /// The method running, when the run started from one (not a bare body).
    pub method: Option<&'a Entry<Method>>,
    /// How deep in calls: 0 for the method the run started with.
    pub depth: usize,
    /// The index (in `body.instructions`) of the instruction about to run.
    pub pc: usize,
    /// The frame's arguments, locals and stack, to read or change.
    pub emu: &'a mut Emulator,
    /// The frame's own copy of the method body: an edit changes this run of
    /// this frame only, never the module.
    pub body: &'a mut MethodBody,
    /// Static fields, shared by every frame of the run.
    pub statics: &'a mut StaticStore,
}

/// What a [`DebugHook`] wants done next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugAction {
    /// Execute the instruction at `pc`.
    Continue,
    /// Go to instruction `pc` instead (the hook sees it before it runs).
    Jump(usize),
    /// End the run ([`VmError::Stopped`](crate::VmError::Stopped)).
    Stop,
}

/// Sees each instruction of a run before it executes.
pub trait DebugHook {
    /// Called with the frame of the instruction at `frame.pc`.
    fn step(&self, frame: &mut Frame<'_>) -> DebugAction;
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode};
    use hao::prelude::*;

    use super::*;
    use crate::interp::{eval_with_statics_options, Host, StaticStore, VmOptions};
    use crate::value::Value;

    /// A hook that runs `f` on each step and records (depth, pc, opcode).
    struct Recorder<F: Fn(&mut Frame<'_>) -> DebugAction> {
        seen: RefCell<Vec<(usize, usize, OpCode)>>,
        f: F,
    }

    impl<F: Fn(&mut Frame<'_>) -> DebugAction> DebugHook for Recorder<F> {
        fn step(&self, frame: &mut Frame<'_>) -> DebugAction {
            let op = frame.body.instructions[frame.pc].opcode;
            self.seen.borrow_mut().push((frame.depth, frame.pc, op));
            (self.f)(frame)
        }
    }

    fn run(body: &MethodBody, args: &[Value], hook: &dyn DebugHook) -> Option<Value> {
        let opts = VmOptions {
            host: Host {
                debug: Some(hook),
                ..Host::default()
            },
            ..VmOptions::default()
        };
        eval_with_statics_options(body, args, &mut StaticStore::new(), opts)
    }

    /// `return arg0 * arg1;`
    fn mul() -> MethodBody {
        Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Mul);
            e.ret();
        })
    }

    #[test]
    fn sees_every_instruction_and_steps_into_calls() {
        // caller: return Helper(10) + 2;  Helper(x) = x * 4
        let mut module = Module::new("Dbg", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Dbg", "Holder").unwrap();
        let helper = holder.add_method(
            Method::public_static(
                "Helper",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.ldc_i4(4);
                e.op(OpCode::Mul);
                e.ret();
            })),
        );
        let caller = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(10),
                Instruction::call(helper.clone()),
                Instruction::ldc_i4(2),
                Instruction::simple(OpCode::Add),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        let methods = RefCell::new(Vec::new());
        let hook = Recorder {
            seen: RefCell::new(Vec::new()),
            f: |frame: &mut Frame<'_>| {
                methods
                    .borrow_mut()
                    .push(frame.method.map(|m| m.get().name.clone()));
                DebugAction::Continue
            },
        };
        assert_eq!(run(&caller, &[], &hook), Some(Value::I32(42)));
        let depths: Vec<_> = hook.seen.borrow().iter().map(|s| s.0).collect();
        assert_eq!(depths, [0, 0, 1, 1, 1, 1, 0, 0, 0]);
        // The callee's frames name it; the caller is a bare body.
        assert_eq!(methods.borrow()[2].as_deref(), Some("Helper"));
        assert_eq!(methods.borrow()[0], None);
    }

    #[test]
    fn a_frame_can_be_changed_mid_run() {
        // Set arg 0 to 10 before the multiply: 10 * 3.
        let hook = Recorder {
            seen: RefCell::new(Vec::new()),
            f: |frame: &mut Frame<'_>| {
                if frame.pc == 2 {
                    frame.emu.stack[0] = Value::I32(10);
                }
                DebugAction::Continue
            },
        };
        assert_eq!(
            run(&mul(), &[Value::I32(7), Value::I32(3)], &hook),
            Some(Value::I32(30))
        );
        // Edit `mul` to `add` before it runs: 7 + 3, this run only.
        let body = mul();
        let hook = Recorder {
            seen: RefCell::new(Vec::new()),
            f: |frame: &mut Frame<'_>| {
                if frame.pc == 2 {
                    frame.body.instructions[2] = Instruction::simple(OpCode::Add);
                }
                DebugAction::Continue
            },
        };
        assert_eq!(
            run(&body, &[Value::I32(7), Value::I32(3)], &hook),
            Some(Value::I32(10))
        );
        assert_eq!(body.instructions[2].opcode, OpCode::Mul);
        // Locals and args can be read.
        let hook = Recorder {
            seen: RefCell::new(Vec::new()),
            f: |frame: &mut Frame<'_>| {
                assert_eq!(frame.emu.args(), &[Value::I32(7), Value::I32(3)]);
                DebugAction::Continue
            },
        };
        run(&mul(), &[Value::I32(7), Value::I32(3)], &hook);
    }

    #[test]
    fn jump_and_stop() {
        // Jump from the first instruction to `ldarg.1; ret`... via a body
        // `ldarg.0; ret; ldarg.1; ret`: jumping to 2 returns arg 1.
        let body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0),
                Instruction::simple(OpCode::Ret),
                Instruction::ldarg(1),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        let hook = Recorder {
            seen: RefCell::new(Vec::new()),
            f: |frame: &mut Frame<'_>| {
                if frame.pc == 0 {
                    DebugAction::Jump(2)
                } else {
                    DebugAction::Continue
                }
            },
        };
        assert_eq!(
            run(&body, &[Value::I32(1), Value::I32(2)], &hook),
            Some(Value::I32(2))
        );
        let pcs: Vec<_> = hook.seen.borrow().iter().map(|s| s.1).collect();
        assert_eq!(pcs, [0, 2, 3]);

        let stop = Recorder {
            seen: RefCell::new(Vec::new()),
            f: |_: &mut Frame<'_>| DebugAction::Stop,
        };
        assert_eq!(run(&mul(), &[Value::I32(7), Value::I32(3)], &stop), None);
        assert_eq!(stop.seen.borrow().len(), 1);
    }

    #[test]
    fn a_stopped_method_run_says_so() {
        let mut module = Module::new("Dbg", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Dbg", "Holder").unwrap();
        let method = holder.add_method(
            Method::public_static(
                "Mul",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
            )
            .with_body(mul()),
        );
        let stop = Recorder {
            seen: RefCell::new(Vec::new()),
            f: |_: &mut Frame<'_>| DebugAction::Stop,
        };
        let opts = VmOptions {
            host: Host {
                debug: Some(&stop),
                ..Host::default()
            },
            ..VmOptions::default()
        };
        let result = crate::interp::run_method_explained_with(
            &method,
            &[Value::I32(7), Value::I32(3)],
            &mut StaticStore::new(),
            opts,
        );
        assert_eq!(result.unwrap_err().to_string(), "stopped by the debugger");
    }
}
