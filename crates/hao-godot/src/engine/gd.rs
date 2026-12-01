//! `Godot.GD` — print, push error/warning.

use hao_runtime::{Result, Runtime};

// Each of these has two one-parameter overloads, `(string)` and
// `(params object[])`; the first parameter's type picks the `string` one.
crate::bindings! {
    PRINT:        "Godot.GD" "Print"       1 ("System.String");
    PRINT_ERR:    "Godot.GD" "PrintErr"    1 ("System.String");
    PUSH_ERROR:   "Godot.GD" "PushError"   1 ("System.String");
    PUSH_WARNING: "Godot.GD" "PushWarning" 1 ("System.String");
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
