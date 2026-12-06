//! End-to-end on a real compiled C# assembly: obfuscate the hao `Sample`
//! fixture with every protection and assert it still produces identical output.
//! Skips when the dotnet SDK (or the fixture) is unavailable.

use std::path::PathBuf;
use std::process::Command;

use hao::prelude::*;
use hao_obf::Obfuscator;

fn has(cmd: &str) -> bool {
    Command::new(cmd)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn run_dll(dir: &std::path::Path, name: &str, bytes: &[u8], config: &str) -> Option<String> {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(format!("{name}.dll")), bytes).unwrap();
    std::fs::write(dir.join(format!("{name}.runtimeconfig.json")), config).unwrap();
    let out = Command::new("dotnet")
        .arg(dir.join(format!("{name}.dll")))
        .output()
        .ok()?;
    assert!(
        out.status.success(),
        "{name} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn obfuscated_sample_matches_original() {
    if !has("dotnet") {
        eprintln!("skipping: dotnet not installed");
        return;
    }
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../hao/tests/fixtures");
    let build = fixtures.join("build.sh");
    if !build.exists() {
        eprintln!("skipping: fixture build script not found");
        return;
    }
    let status = Command::new("bash").arg(&build).status();
    if !status.map(|s| s.success()).unwrap_or(false) {
        eprintln!("skipping: fixture build failed");
        return;
    }
    let dll = fixtures.join("out/Sample.dll");
    let config = std::fs::read_to_string(fixtures.join("out/Sample.runtimeconfig.json"))
        .expect("sample runtimeconfig");
    let bytes = std::fs::read(&dll).expect("sample dll");

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("real_sample");
    let original = run_dll(&tmp.join("orig"), "Sample", &bytes, &config).unwrap();

    let mut module = Module::from_bytes(&bytes).expect("load sample");
    // The Sample has `int[] Primes = {...}`, which compiles to an
    // InitializeArray — so array-initializer encryption should fire.
    let has_init_array = module.all_methods().iter().any(|m| {
        m.get().body.as_ref().is_some_and(|b| {
            b.instructions.iter().any(|i| {
                matches!(&i.operand, Operand::Token(MemberToken::MemberRef(r))
                    if r.get().name == "InitializeArray")
            })
        })
    });
    assert!(has_init_array, "sample should use InitializeArray");

    Obfuscator::all().obfuscate(&mut module).expect("obfuscate");

    assert!(
        module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoStrings"
                && t.get()
                    .methods
                    .iter()
                    .any(|m| m.get().name == "DecodeArray")),
        "array-initializer encryption should inject DecodeArray"
    );

    let obf = module.write().expect("write");

    let obfuscated = run_dll(&tmp.join("obf"), "Sample", &obf, &config).unwrap();
    assert_eq!(
        original, obfuscated,
        "obfuscated output must match original"
    );
}
