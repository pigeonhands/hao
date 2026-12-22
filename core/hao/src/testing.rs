//! Running written assemblies under the installed .NET runtime, for tests
//! that prove emitted IL by executing it.
//!
//! Enabled by the `testing` feature, meant for dev-dependencies:
//!
//! ```toml
//! [dev-dependencies]
//! hao = { version = "...", features = ["testing"] }
//! ```
//!
//! A test writes its module and runs it with [`run_under_dotnet`]. When the
//! `dotnet` host isn't installed the run fails with
//! [`io::ErrorKind::NotFound`], so a test can skip rather than fail on a
//! machine without .NET (or check [`dotnet_available`] first):
//!
//! ```no_run
//! use hao::prelude::{well_known::ConsoleMethod, *};
//! use hao::testing::run_under_dotnet;
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let mut module = Module::new("Hello", ModuleKind::Console, TargetRuntime::NetCore(9));
//!     let write_line = module.import_well_known_method(ConsoleMethod::WriteLineStr)?;
//!     let program = module.add_static_class("Hello", "Program")?;
//!     let main = program.add_method(
//!         Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![]))
//!             .with_body(Emitter::build(|e| {
//!                 e.ldstr("hi").call(write_line).ret();
//!             })),
//!     );
//!     module.entry_point = Some(main);
//!
//!     match run_under_dotnet(&module.write()?, "Hello") {
//!         Ok(output) => assert_eq!(String::from_utf8_lossy(&output.stdout), "hi\n"),
//!         Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
//!             eprintln!("skipping: dotnet not installed");
//!         }
//!         Err(error) => panic!("{error}"),
//!     }
//!     Ok(())
//! }
//! ```

use std::io;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// The `runtimeconfig.json` that makes `dotnet <assembly>` run it on the
/// shared `Microsoft.NETCore.App` framework of version `major` (`9` for
/// .NET 9). It rolls forward to a newer major version when that one isn't
/// installed.
///
/// ```
/// let config = hao::testing::runtimeconfig_json(9);
/// assert!(config.contains(r#""tfm":"net9.0""#));
/// assert!(config.contains(r#""version":"9.0.0""#));
/// ```
pub fn runtimeconfig_json(major: u32) -> String {
    format!(
        r#"{{"runtimeOptions":{{"tfm":"net{major}.0","rollForward":"Major","framework":{{"name":"Microsoft.NETCore.App","version":"{major}.0.0"}}}}}}"#
    )
}

/// Whether the `dotnet` host can run assemblies here: it is on the `PATH`
/// and has a `Microsoft.NETCore.App` runtime. Checked once per process.
pub fn dotnet_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        Command::new("dotnet")
            .arg("--list-runtimes")
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("Microsoft.NETCore.App")
            })
    })
}

/// A fresh directory for one run, under the system temporary directory
/// (`TMPDIR` on Unix).
fn run_directory(name: &str) -> io::Result<PathBuf> {
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir()
        .join("hao-testing")
        .join(format!("{name}-{}-{run}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Writes `assembly_bytes` as `<name>.dll` with a [`runtimeconfig_json`]
/// for .NET 9 beside it, in a fresh directory under the system temporary
/// directory, runs `dotnet <name>.dll` there and returns its output (exit
/// status, stdout and stderr). The directory is removed afterwards.
///
/// Fails with [`io::ErrorKind::NotFound`] when the `dotnet` host isn't
/// installed. A run that starts but fails (a bad image, an exception) is an
/// `Ok` output with a failing status: check
/// [`status`](std::process::Output::status) and stderr.
pub fn run_under_dotnet(assembly_bytes: &[u8], name: &str) -> io::Result<Output> {
    run_under_dotnet_with_args(assembly_bytes, name, &[])
}

/// Like [`run_under_dotnet`], but passes `args` to the assembly as its
/// command-line arguments (the `string[]` an `int Main(string[])` receives),
/// for exercising a program that reads `argv`.
pub fn run_under_dotnet_with_args(
    assembly_bytes: &[u8],
    name: &str,
    args: &[&str],
) -> io::Result<Output> {
    let dir = run_directory(name)?;
    let assembly = dir.join(format!("{name}.dll"));
    std::fs::write(&assembly, assembly_bytes)?;
    std::fs::write(
        dir.join(format!("{name}.runtimeconfig.json")),
        runtimeconfig_json(9),
    )?;
    let output = Command::new("dotnet")
        .arg(&assembly)
        .args(args)
        .current_dir(&dir)
        .output();
    // Best effort: a leftover directory only costs space in the temp dir.
    let _ = std::fs::remove_dir_all(&dir);
    output
}
