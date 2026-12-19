//! `Godot.GD` — print, push error/warning.

use hao_runtime::{Result, Runtime};

use super::GodotType;

crate::binding::binding_class! {
    GdMethod on GodotType::GD;
    static print        = "Print"       (string) -> void first "System.String";
    static print_err    = "PrintErr"    (string) -> void first "System.String";
    static push_error   = "PushError"   (string) -> void first "System.String";
    static push_warning = "PushWarning" (string) -> void first "System.String";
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
