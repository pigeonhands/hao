//! The `hao-deob` CLI flags `--dry-run` and `--max-rounds`, exercised against
//! the built binary on a trivial module written to a temp directory.

use std::path::{Path, PathBuf};
use std::process::Command;

use hao::dotnet::entries::well_known::SystemType;
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::*;

/// Write a minimal valid assembly (one `Program` type with an empty method) to
/// `dir/Sample.dll` and return its path. It need not run; the deobfuscator only
/// loads and rewrites it.
fn write_sample(dir: &Path) -> PathBuf {
    let mut module = Module::new("Sample", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let method = program.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static,
        "Run",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));
    method.get_mut().body = Some(Emitter::build(|e| {
        e.op(OpCode::Ret);
    }));
    let input = dir.join("Sample.dll");
    module.write_to_path(&input).unwrap();
    input
}

#[test]
fn dry_run_reports_without_writing() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-dry-run");
    std::fs::create_dir_all(&dir).unwrap();
    let input = write_sample(&dir);
    let default_out = dir.join("Sample.clean.dll");
    let _ = std::fs::remove_file(&default_out);

    let status = Command::new(env!("CARGO_BIN_EXE_hao-deob"))
        .arg(&input)
        .arg("--dry-run")
        .status()
        .unwrap();

    assert!(status.success(), "dry run should succeed");
    assert!(
        !default_out.exists(),
        "dry run must not write the output file"
    );
}

#[test]
fn max_rounds_is_accepted_and_bad_values_rejected() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-max-rounds");
    std::fs::create_dir_all(&dir).unwrap();
    let input = write_sample(&dir);
    let out = dir.join("out.dll");

    let ok = Command::new(env!("CARGO_BIN_EXE_hao-deob"))
        .arg(&input)
        .arg("-o")
        .arg(&out)
        .arg("--max-rounds")
        .arg("2")
        .status()
        .unwrap();
    assert!(ok.success(), "--max-rounds 2 should succeed");
    assert!(out.exists(), "a non-dry run writes the output");

    let bad = Command::new(env!("CARGO_BIN_EXE_hao-deob"))
        .arg(&input)
        .arg("--max-rounds")
        .arg("not-a-number")
        .output()
        .unwrap();
    assert!(!bad.status.success(), "a non-numeric --max-rounds fails");
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("not a number"),
        "the error names the bad value"
    );
}
