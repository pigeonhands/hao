//! The `hao-deob` CLI flags, exercised against the built binary on a trivial
//! module written to a temp directory.

use std::path::{Path, PathBuf};
use std::process::Command;

use hao::dotnet::entries::well_known::SystemType;
use hao::dotnet::il::{Document, Emitter, OpCode, SourceSpan};
use hao::dotnet::module::ModuleLoadOptions;
use hao::dotnet::WriterOptions;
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

/// Runs the CLI with `args` and returns whether it succeeded, with what it
/// printed to stdout and stderr.
fn hao_deob(args: &[&std::ffi::OsStr]) -> (bool, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_hao-deob"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// A fresh directory under the test temp dir with the sample module in it.
fn sample_in(directory: &str) -> (PathBuf, PathBuf) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(directory);
    std::fs::create_dir_all(&dir).unwrap();
    let input = write_sample(&dir);
    (dir, input)
}

#[test]
fn list_names_the_deobfuscators_and_the_engine_steps() {
    let (ok, stdout, _) = hao_deob(&["--list".as_ref()]);
    assert!(ok);
    for name in ["ConfuserEx", "vm-devirt", "unpack", "cflow", "deadcode"] {
        assert!(
            stdout.lines().any(|line| line.trim() == name),
            "{name} is listed:\n{stdout}"
        );
    }
}

#[test]
fn only_selects_an_engine_step_and_rejects_an_unknown_name() {
    let (dir, input) = sample_in("cli-only");
    let out = dir.join("out.dll");

    let (ok, _, stderr) = hao_deob(&[
        input.as_ref(),
        "-o".as_ref(),
        out.as_ref(),
        "--only".as_ref(),
        "CFLOW".as_ref(),
        "--no-cleanup".as_ref(),
    ]);
    assert!(ok, "{stderr}");
    assert!(stderr.contains("ran: engine steps"), "{stderr}");
    assert!(out.exists());

    let (ok, _, stderr) = hao_deob(&[input.as_ref(), "--only".as_ref(), "nope".as_ref()]);
    assert!(!ok);
    assert!(
        stderr.contains("no deobfuscator named 'nope'"),
        "the error names the bad value: {stderr}"
    );
}

#[test]
fn force_runs_just_the_named_deobfuscator_on_an_undetected_module() {
    let (_dir, input) = sample_in("cli-force");

    let (ok, _, stderr) = hao_deob(&[input.as_ref(), "--dry-run".as_ref()]);
    assert!(ok, "{stderr}");
    assert!(stderr.contains("ran: nothing"), "{stderr}");

    let (ok, _, stderr) = hao_deob(&[
        input.as_ref(),
        "--dry-run".as_ref(),
        "--force".as_ref(),
        "confuserex".as_ref(),
    ]);
    assert!(ok, "{stderr}");
    assert!(stderr.contains("ran: ConfuserEx"), "{stderr}");
    assert!(
        !stderr.contains("Babel"),
        "nothing else is forced: {stderr}"
    );

    let (ok, _, stderr) = hao_deob(&[input.as_ref(), "--force".as_ref()]);
    assert!(!ok);
    assert!(
        stderr.contains("--force needs a deobfuscator name"),
        "{stderr}"
    );
}

#[test]
fn max_inflated_bytes_takes_a_number() {
    let (_dir, input) = sample_in("cli-max-inflated");

    let (ok, _, stderr) = hao_deob(&[
        input.as_ref(),
        "--dry-run".as_ref(),
        "--max-inflated-bytes".as_ref(),
        "1048576".as_ref(),
    ]);
    assert!(ok, "{stderr}");

    let (ok, _, stderr) = hao_deob(&[
        input.as_ref(),
        "--max-inflated-bytes".as_ref(),
        "lots".as_ref(),
    ]);
    assert!(!ok);
    assert!(stderr.contains("'lots' is not a number"), "{stderr}");
}

#[test]
fn keep_debug_info_carries_the_pdb_over() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-keep-debug-info");
    std::fs::create_dir_all(&dir).unwrap();

    // `int Run() => 1 + 2;` with a sequence point, written with its PDB.
    let mut module = Module::new("Debuggable", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let program = module.add_static_class("", "Program").unwrap();
    program.add_method(
        Method::public_static("Run", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.set_document(Document::new("Program.cs"));
                e.sequence_point(SourceSpan {
                    start_line: 7,
                    start_column: 1,
                    end_line: 7,
                    end_column: 20,
                });
                e.ldc_i4(1).ldc_i4(2).op(OpCode::Add).ret();
            }),
        ),
    );
    let written = module
        .write_with_debug(WriterOptions::default().emit_pdb("Debuggable.pdb"))
        .unwrap();
    let input = dir.join("Debuggable.dll");
    std::fs::write(&input, written.pe).unwrap();
    std::fs::write(dir.join("Debuggable.pdb"), written.pdb.unwrap()).unwrap();

    let out = dir.join("Clean.dll");
    let out_pdb = dir.join("Clean.pdb");
    let _ = std::fs::remove_file(&out_pdb);
    let (ok, _, stderr) = hao_deob(&[
        input.as_ref(),
        "-o".as_ref(),
        out.as_ref(),
        "--keep-debug-info".as_ref(),
    ]);
    assert!(ok, "{stderr}");

    let clean = Module::from_bytes_with_pdb(
        &std::fs::read(&out).unwrap(),
        &std::fs::read(&out_pdb).expect("a PDB is written beside the output"),
        ModuleLoadOptions::default(),
    )
    .unwrap();
    let run = clean.find_method("Program", "Run").unwrap();
    let run = run.get();
    let body = run.body.as_ref().unwrap();
    assert_eq!(body.instructions.len(), 2, "1 + 2 was folded");
    let debug = body.debug.as_ref().expect("the method kept its debug info");
    assert_eq!(debug.sequence_points[0].span.unwrap().start_line, 7);
}
