//! Execution correctness for the whole-assembly compressor/packer: pack the real
//! `Sample` fixture, run the packed stub under `dotnet`, and assert it produces
//! the same output as the original. This is the compressor's correctness source
//! of truth — the loader must reconstruct its (now non-plaintext) key, decrypt,
//! inflate, `Assembly.Load` and invoke the inner entry point correctly — and it
//! does not depend on any deobfuscator. Skips when the dotnet SDK (or the
//! fixture) is unavailable.

#![cfg(feature = "compressor")]

use std::path::PathBuf;
use std::process::Command;

use hao::prelude::*;
use hao_obf::protections::compressor::Compressor;
use hao_obf::Obfuscator;

fn has(cmd: &str) -> bool {
    Command::new(cmd)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn run_dll(dir: &std::path::Path, name: &str, bytes: &[u8], config: &str) -> String {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(format!("{name}.dll")), bytes).unwrap();
    std::fs::write(dir.join(format!("{name}.runtimeconfig.json")), config).unwrap();
    let out = Command::new("dotnet")
        .arg(dir.join(format!("{name}.dll")))
        .output()
        .expect("dotnet run");
    assert!(
        out.status.success(),
        "{name} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn packed_sample_runs_and_matches_original() {
    if !has("dotnet") {
        eprintln!("skipping: dotnet not installed");
        return;
    }
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../core/hao/tests/fixtures");
    let build = fixtures.join("build.sh");
    assert!(
        build.exists(),
        "fixture build script not found at {}",
        build.display()
    );
    let status = Command::new("bash").arg(&build).status();
    assert!(
        status.map(|s| s.success()).unwrap_or(false),
        "fixture build failed"
    );
    let dll = fixtures.join("out/Sample.dll");
    let config = std::fs::read_to_string(fixtures.join("out/Sample.runtimeconfig.json"))
        .expect("sample runtimeconfig");
    let bytes = std::fs::read(&dll).expect("sample dll");

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("compressor");
    let original = run_dll(&tmp.join("orig"), "Sample", &bytes, &config);

    // Pack the sample. The compressor replaces the module with a loader stub that
    // carries the encrypted payload and reconstructs its key at runtime.
    let mut module = Module::from_bytes(&bytes).expect("load sample");
    Obfuscator::new()
        .add_protection(Compressor::new())
        .obfuscate(&mut module)
        .expect("pack");
    let packed = module.write().expect("write packed stub");

    // The packed stub must run and print exactly what the original printed —
    // proving the runtime key reconstruction + decrypt + inflate + load are all
    // correct, with no deobfuscator involved.
    let packed_out = run_dll(&tmp.join("packed"), "Sample", &packed, &config);
    assert_eq!(
        original, packed_out,
        "packed stub output must match the original"
    );
}
