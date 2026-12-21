//! The `run_under_dotnet_with_args` testing helper proven by execution: build a
//! console `int Main(string[] args)` that returns `args.Length`, pass three
//! arguments, and expect exit code 3.

use hao::dotnet::entries::well_known::SystemType;
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::*;
use hao::testing::run_under_dotnet_with_args;

#[test]
fn main_receives_its_command_line_args() {
    let mut module = Module::new("ArgsCount", ModuleKind::Console, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();

    // return args.Length;
    let body = Emitter::build(|e| {
        e.op(OpCode::Ldarg_0)
            .op(OpCode::Ldlen)
            .op(OpCode::Conv_I4)
            .op(OpCode::Ret);
    });

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let main = program.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static,
        "Main",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::sz_array(TypeSig::STRING)]),
    ));
    main.get_mut().body = Some(body);
    module.entry_point = Some(main);

    let bytes = module.write().expect("write module");
    Module::from_bytes(&bytes).expect("reload written module");
    let Ok(output) = run_under_dotnet_with_args(&bytes, "ArgsCount", &["a", "b", "c"]) else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.stderr.is_empty(),
        "run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(3));
}
