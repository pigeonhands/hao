//! Running test assemblies under the installed .NET runtime.

use std::io::ErrorKind;

#[allow(dead_code)]
pub mod program;

/// Runs `assembly_bytes` under `dotnet` as `<name>.dll` and returns what it
/// printed, or `None` when `dotnet` isn't installed (the caller skips).
/// Panics when the program fails.
pub fn run_stdout(assembly_bytes: &[u8], name: &str) -> Option<String> {
    match hao::testing::run_under_dotnet(assembly_bytes, name) {
        Ok(output) if output.status.success() => {
            Some(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        Ok(output) => panic!(
            "{name} failed under dotnet: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => panic!("running {name} under dotnet: {error}"),
    }
}
