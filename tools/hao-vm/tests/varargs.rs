//! Vararg calls (`__arglist`): the extra arguments reach the callee's
//! `arglist`, and an `ArgIterator` walks them as TypedReferences.

use hao::dotnet::entries::{MemberRef, MemberRefParent};
use hao::dotnet::il::{Emitter, Instruction, MemberToken, OpCode, Operand};
use hao::dotnet::signature::{CallingConvention, MemberRefSig};
use hao::prelude::well_known::{ArgIteratorMethod, SystemType};
use hao::prelude::*;
use hao_vm::{run_method, Value};

/// `static int Sum(int first, __arglist)` adds `first` and every extra `int`;
/// `Entry` calls `Sum(1, __arglist(2, 3, 4))`. `construct` picks how the
/// iterator is made: `newobj`, or a constructor call on a local's address.
fn sum(construct_with_newobj: bool) -> Option<Value> {
    let mut module = Module::new("Varargs", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let arg_iterator = module.corlib_type(SystemType::ArgIterator).unwrap();
    let ctor = module
        .import_well_known_method(ArgIteratorMethod::Ctor)
        .unwrap();
    let remaining = module
        .import_well_known_method(ArgIteratorMethod::GetRemainingCount)
        .unwrap();
    let next = module
        .import_well_known_method(ArgIteratorMethod::GetNextArg)
        .unwrap();
    let holder = module.add_static_class("Varargs", "Holder").unwrap();

    let mut declared = MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    declared.calling_convention = CallingConvention::VarArg;
    let iterator_sig = TypeSig::value_type(arg_iterator.clone());
    holder.add_method(
        Method::public_static("Sum", declared.clone()).with_body(Emitter::build(move |e| {
            let it = e.declare_local(iterator_sig);
            let total = e.declare_local(TypeSig::INT32);
            if construct_with_newobj {
                e.op(OpCode::Arglist).newobj(ctor).stloc(it);
            } else {
                e.ldloca(it).op(OpCode::Arglist).call(ctor);
            }
            e.ldarg(0).stloc(total);
            let top = e.label();
            let done = e.label();
            e.mark(top);
            e.ldloca(it).call(remaining.clone());
            e.branch(OpCode::Brfalse, done);
            e.ldloca(it).call(next.clone());
            e.emit(Instruction::new(
                OpCode::Refanyval,
                Operand::Token(int.into()),
            ));
            e.op(OpCode::Ldind_I4)
                .ldloc(total)
                .op(OpCode::Add)
                .stloc(total);
            e.branch(OpCode::Br, top);
            e.mark(done);
            e.ldloc(total).ret();
        })),
    );

    let mut call_site = declared;
    call_site.varargs = vec![TypeSig::INT32; 3];
    let sum_ref = Entry::new(MemberRef {
        parent: MemberRefParent::TypeDef(holder.clone()),
        name: "Sum".into(),
        signature: MemberRefSig::Method(call_site),
        custom_attributes: Vec::new(),
    });
    let entry = holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.ldc_i4(1).ldc_i4(2).ldc_i4(3).ldc_i4(4);
                e.call(MemberToken::MemberRef(sum_ref)).ret();
            }),
        ),
    );
    run_method(&entry, &[])
}

#[test]
fn an_arg_iterator_walks_the_extra_arguments() {
    assert_eq!(sum(false), Some(Value::I32(10)));
}

#[test]
fn an_arg_iterator_made_with_newobj() {
    assert_eq!(sum(true), Some(Value::I32(10)));
}
