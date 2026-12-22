//! The `Hao.Godot.Names` helper assembly: reads a node's name as a `string`
//! inside one managed method.
//!
//! `Node.Name` is a `StringName` object whose text takes a second call
//! (`ToString`) to get. Made as two calls from native code, the `StringName`'s
//! address would sit in native memory between them, where the collector can
//! move the object. `NodeName` makes both calls in managed code, where the
//! reference is tracked, and returns the `string` for
//! [`Runtime::call_returning_string`] to copy out.

use std::sync::OnceLock;

use hao::{
    dotnet::{
        entries::Method,
        il::{Emitter, OpCode},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{Error, Result, Runtime};

const ASSEMBLY: &str = "Hao.Godot.Names";
const TYPE: &str = "Hao.Godot.Names";

static NODE_NAME: OnceLock<usize> = OnceLock::new();

/// The entry point of `static string NodeName(object node)`, building and
/// loading the helper assembly the first time.
pub(crate) fn node_name_entry(rt: &Runtime) -> Result<usize> {
    if let Some(&entry) = NODE_NAME.get() {
        return Ok(entry);
    }
    let major = rt
        .dotnet_major()
        .ok_or_else(|| Error::Other("reading a node's name is CoreCLR-only".into()))?;
    let get_name = super::node::GET_NAME.resolve(rt)?;
    let to_string = super::string_name::TO_STRING.resolve(rt)?;
    let module = build_assembly(major, get_name, to_string)?;
    rt.load_module(&module)?;
    let entry = rt.method_pointer(ASSEMBLY, TYPE, "NodeName")? as usize;
    Ok(*NODE_NAME.get_or_init(|| entry))
}

/// ```csharp
/// public static class Hao.Godot.Names {
///     public static string NodeName(object node) {
///         object name = ((delegate*<object, object>)get_Name)(node);
///         return name == null ? null : ((delegate*<object, string>)ToString)(name);
///     }
/// }
/// ```
/// with both methods called as instance methods through their entry points.
fn build_assembly(major: u16, get_name: usize, to_string: usize) -> Result<Module> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(major),
    );
    let names = module
        .add_static_class("Hao.Godot", "Names")
        .map_err(|e| Error::Other(format!("could not build {ASSEMBLY}: {e}")))?;
    names.add_method(
        Method::public_static(
            "NodeName",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::OBJECT]),
        )
        .with_body(Emitter::build(|e| {
            let name = e.declare_local(TypeSig::OBJECT);
            e.ldarg(0).ldc_i8(get_name as i64).op(OpCode::Conv_I);
            e.calli(MethodSig::new_instance(TypeSig::OBJECT, vec![]));
            e.stloc(name).ldloc(name).if_else(
                |e| {
                    e.ldloc(name).ldc_i8(to_string as i64).op(OpCode::Conv_I);
                    e.calli(MethodSig::new_instance(TypeSig::STRING, vec![]));
                },
                |e| {
                    e.ldnull();
                },
            );
            e.ret();
        })),
    );
    Ok(module)
}
