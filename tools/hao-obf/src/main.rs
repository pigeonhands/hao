//! The `hao-obf` command-line obfuscator.
//!
//! ```text
//! hao-obf [OPTIONS] <input>
//! ```
//!
//! Run `hao-obf --help` for the full option list. The protection names come from
//! the reflected [`BuiltinProtection`](hao_obf::BuiltinProtection) catalog, and
//! the default set (when no `--only` is given) is its
//! [`default_set`](hao_obf::BuiltinProtection::default_set).

mod cli;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cli::Args;
use hao::Module;
use hao_obf::pipeline::{NoProgress, ProgressEvent};

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "-h" || a == "--help") {
        println!("{}", cli::help());
        return ExitCode::SUCCESS;
    }
    match cli::parse(raw).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hao-obf: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    let mut module =
        Module::from_path_no_resolve(&args.input).map_err(|e| format!("reading input: {e}"))?;

    let selected = cli::selected_protections(&args);
    cli::ensure_vm_scoped(&args, &selected)?;

    let obfuscator = cli::build(&args, &selected);

    let report = if args.verbose {
        let mut sink = |e: &ProgressEvent| match e {
            ProgressEvent::ProtectionBegin { name } => eprintln!("  {name}"),
            ProgressEvent::Report { count, detail } => eprintln!("    {count} {detail}"),
            _ => {}
        };
        obfuscator.obfuscate_with(&mut module, &mut sink)
    } else {
        obfuscator.obfuscate_with(&mut module, &mut NoProgress)
    }
    .map_err(|e| format!("obfuscating: {e}"))?;

    let output = args.output.unwrap_or_else(|| default_output(&args.input));
    let bytes = obfuscator
        .write(&module)
        .map_err(|e| format!("writing output: {e}"))?;
    std::fs::write(&output, bytes).map_err(|e| format!("writing output: {e}"))?;
    eprintln!("wrote {}", output.display());

    if let Some(path) = args.symbols {
        std::fs::write(&path, report.symbols_map()).map_err(|e| format!("writing symbols: {e}"))?;
        eprintln!("wrote {} ({} names)", path.display(), report.symbols.len());
    }
    Ok(())
}

/// `foo.dll` -> `foo.obf.dll`.
fn default_output(input: &Path) -> PathBuf {
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("out");
    let ext = input.extension().and_then(|s| s.to_str()).unwrap_or("dll");
    input.with_file_name(format!("{stem}.obf.{ext}"))
}
