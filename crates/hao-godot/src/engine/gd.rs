//! `Godot.GD` — print, push error/warning.

use hao_runtime::{Result, Runtime};

use super::GodotType;

/// `Godot.GD`'s static methods as a [`MethodRegistry`](hao::MethodRegistry). The one
/// declaration serves both consumers: it names the native bindings below (runtime,
/// via `method_name()`/`param_count()`/`declaring()`) and resolves/imports against
/// parsed GodotSharp metadata (static analysis, via `RegistryImport` — the full
/// `MethodSig` is built from these signatures). `param_count` is derived from the
/// signature rather than hand-written.
///
/// Each method has `(string)` and `(params object[])` overloads; the binding's
/// first-parameter hint (below) picks the `(string)` one at resolution time.
#[allow(clippy::enum_variant_names)]
#[derive(hao::MethodRegistry)]
#[registry(on = GodotType::GD)]
enum GdMethod {
    #[sig(static "Print" (string) -> void)]
    Print,
    #[sig(static "PrintErr" (string) -> void)]
    PrintErr,
    #[sig(static "PushError" (string) -> void)]
    PushError,
    #[sig(static "PushWarning" (string) -> void)]
    PushWarning,
}

crate::bindings! {
    PRINT:        GdMethod::Print,       "System.String";
    PRINT_ERR:    GdMethod::PrintErr,    "System.String";
    PUSH_ERROR:   GdMethod::PushError,   "System.String";
    PUSH_WARNING: GdMethod::PushWarning, "System.String";
}

/// Print a line to Godot's output; `msg` is a managed `string`.
pub fn print(rt: &Runtime, msg: usize) -> Result<()> {
    PRINT.call1(rt, msg as u64)?;
    Ok(())
}

/// Print a line to Godot's error output; `msg` is a managed `string`.
pub fn print_err(rt: &Runtime, msg: usize) -> Result<()> {
    PRINT_ERR.call1(rt, msg as u64)?;
    Ok(())
}

/// Report an error to Godot's debugger and log; `msg` is a managed
/// `string`.
pub fn push_error(rt: &Runtime, msg: usize) -> Result<()> {
    PUSH_ERROR.call1(rt, msg as u64)?;
    Ok(())
}

/// Report a warning to Godot's debugger and log; `msg` is a managed
/// `string`.
pub fn push_warning(rt: &Runtime, msg: usize) -> Result<()> {
    PUSH_WARNING.call1(rt, msg as u64)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::GdMethod;
    use hao::dotnet::entries::well_known::RegistryImport;
    use hao::prelude::*;

    /// One `GdMethod` declaration drives both consumers.
    #[test]
    fn gd_method_registry_dual_use() {
        // Runtime path — the native-lookup fields, arity derived from the signature
        // (not hand-written), and the declaring type from the TypeRegistry.
        assert_eq!(GdMethod::Print.method_name(), "Print");
        assert_eq!(GdMethod::Print.param_count(), 1);
        assert_eq!(GdMethod::Print.declaring().full_name(), "Godot.GD");
        assert_eq!(GdMethod::Print.declaring().module(), "GodotSharp");

        // Static path — the SAME declarations resolve/import against a parsed module,
        // building the full MethodSig from each signature (no real GodotSharp needed;
        // the references are added by name, like any custom-assembly registry).
        let mut module = Module::new(
            "GdRegistryTest",
            ModuleKind::Dll,
            TargetRuntime::NetCoreImplementation(9),
        );
        for m in [
            GdMethod::Print,
            GdMethod::PrintErr,
            GdMethod::PushError,
            GdMethod::PushWarning,
        ] {
            RegistryImport::import_into(m, &mut module).expect("import GD method");
        }
    }
}
