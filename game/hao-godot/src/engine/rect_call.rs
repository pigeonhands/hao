//! Calling an instance method that returns a `Rect2` on the object of a
//! handle.
//!
//! None of the runtime's calls on a handle returns a struct of floats, so this
//! generates the one method it takes: it calls the getter as managed code does
//! and writes the four floats to native memory.

use std::sync::OnceLock;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_runtime::{Error, ObjectHandle, Result, Runtime};

const ASSEMBLY: &str = "Hao.Godot.RectCall";
const NAMESPACE: &str = "Hao.Godot";
const CLASS: &str = "RectCall";
const METHOD: &str = "Call";

/// The entry point of the generated method, once it is loaded.
static CALL: OnceLock<usize> = OnceLock::new();

/// Generates and compiles the method, which a thread in cooperative GC mode
/// can't do.
pub(super) fn warm(rt: &Runtime) -> Result<()> {
    entry(rt).map(drop)
}

/// Calls `method` on the handle's object and returns the rectangle's
/// `[x, y, width, height]`.
///
/// # Safety
/// `method` is the compiled `Rect2 Method()` of a class the object is of.
pub(super) unsafe fn call_on_handle(
    rt: &Runtime,
    method: usize,
    object: &ObjectHandle,
) -> Result<[f32; 4]> {
    let entry = entry(rt)?;
    let mut rect = [0f32; 4];
    let arguments = [method as u64, rect.as_mut_ptr() as u64];
    // SAFETY: the generated method takes the object and these two, and writes
    // four floats through the second.
    unsafe { rt.call_on_handle(entry, object, &arguments) }?;
    Ok(rect)
}

fn entry(rt: &Runtime) -> Result<usize> {
    if let Some(&entry) = CALL.get() {
        return Ok(entry);
    }
    let major = rt.dotnet_major().ok_or(Error::UnsupportedOnBackend {
        backend: rt.backend(),
        op: "a call returning a Rect2",
    })?;
    let module = assembly(major)
        .map_err(|error| Error::Other(format!("could not build {ASSEMBLY}: {error}")))?;
    rt.load_module(&module)?;
    let entry = rt.method_pointer(ASSEMBLY, &format!("{NAMESPACE}.{CLASS}"), METHOD)? as usize;
    Ok(*CALL.get_or_init(|| entry))
}

/// ```csharp
/// // Laid out, and so returned, like `Godot.Rect2`.
/// public struct Hao.Godot.Rect { public float x, y, width, height; }
///
/// public static class Hao.Godot.RectCall {
///     public static long Call(object self, nint method, nint result) {
///         *(Rect*)result = self.method();   // `calli instance Rect()`
///         return 0;
///     }
/// }
/// ```
fn assembly(major: u16) -> hao::error::Result<Module> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(major),
    );
    let value_type = module.corlib_type(SystemType::ValueType)?;
    let rect = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
        NAMESPACE,
        "Rect",
        Some(value_type),
    ));
    for name in ["x", "y", "width", "height"] {
        rect.add_field(Field::new(
            FieldFlags::Public,
            name,
            FieldSig::new(TypeSig::FLOAT32),
        ));
    }
    let rect = TypeDefOrRef::TypeDef(rect);
    let class = module.add_static_class(NAMESPACE, CLASS)?;
    class.add_method(
        Method::public_static(
            METHOD,
            MethodSig::new_static(
                TypeSig::INT64,
                vec![TypeSig::OBJECT, TypeSig::NATIVE_INT, TypeSig::NATIVE_INT],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(2).ldarg(0).ldarg(1);
            e.calli(MethodSig::new_instance(
                TypeSig::ValueType(rect.clone()),
                vec![],
            ));
            e.stobj(rect.clone()).ldc_i8(0).ret();
        })),
    );
    Ok(module)
}
