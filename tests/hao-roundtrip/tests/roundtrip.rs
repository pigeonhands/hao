//! Corpus round-trip tests.
//!
//! The quick [`roundtrip_framework_smoke`] runs on a plain `cargo test` using a
//! handful of the smallest installed framework assemblies (offline). The full
//! sweeps are `#[ignore]`d — run them explicitly:
//!
//! ```text
//! cargo test -p hao-roundtrip -- --ignored --nocapture
//! ```

use std::path::PathBuf;

use hao_roundtrip::{corpus, sweep, verify};

/// Sort by file size ascending so the smoke test picks cheap assemblies.
fn by_size(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths.sort_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0));
    paths
}

#[test]
fn roundtrip_framework_smoke() {
    let paths = corpus::framework_assemblies();
    if paths.is_empty() {
        eprintln!("no shared framework installed; skipping");
        return;
    }
    // The smallest handful (cheap), plus a few type-forwarder facades that stress
    // entry-point and section-overlap handling. `netstandard.dll` in particular is
    // a regression guard: its tight layout once produced a non-idempotent write
    // because the entry point was bumped into `.rsrc` by a spurious overlap match.
    let mut sample: Vec<PathBuf> = by_size(paths.clone()).into_iter().take(15).collect();
    for facade in ["netstandard.dll", "mscorlib.dll", "System.dll"] {
        if let Some(path) = paths.iter().find(|p| p.ends_with(facade)) {
            if !sample.contains(path) {
                sample.push(path.clone());
            }
        }
    }
    let result = sweep(&sample);
    assert!(
        result.failures.is_empty(),
        "{} ok, failures:\n{}",
        result.ok,
        result.failures.join("\n")
    );
    assert!(result.ok > 0, "nothing round-tripped");
    eprintln!("smoke: round-tripped {} framework assemblies", result.ok);
}

#[test]
#[ignore = "large; run explicitly with --ignored"]
fn roundtrip_framework_all() {
    let paths = corpus::framework_assemblies();
    if paths.is_empty() {
        eprintln!("no shared framework installed; skipping");
        return;
    }
    let total = paths.len();
    let result = sweep(&paths);
    assert!(
        result.failures.is_empty(),
        "{}/{} ok ({} non-.NET skipped), failures:\n{}",
        result.ok,
        total,
        result.skipped,
        result.failures.join("\n")
    );
    println!(
        "round-tripped {}/{} shared-framework assemblies ({} non-.NET skipped)",
        result.ok, total, result.skipped
    );
}

/// Cross-checks hao's writer against Mono's metadata verifier: a round-trip must
/// not introduce any verification failure the original did not already have.
#[test]
#[ignore = "needs the Mono peverify tool; run explicitly with --ignored"]
fn peverify_introduces_no_errors() {
    if !verify::available() {
        eprintln!("peverify not installed; skipping");
        return;
    }
    let paths = corpus::framework_assemblies();
    if paths.is_empty() {
        eprintln!("no shared framework installed; skipping");
        return;
    }
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("peverify");
    std::fs::create_dir_all(&out).unwrap();

    let sample: Vec<PathBuf> = by_size(paths).into_iter().take(40).collect();
    let mut checked = 0;
    let mut failures = Vec::new();
    for path in &sample {
        let Ok(module) = hao::Module::from_bytes(&std::fs::read(path).unwrap()) else {
            continue;
        };
        let Ok(written) = module.write() else {
            continue;
        };
        let rewritten = out.join(path.file_name().unwrap());
        std::fs::write(&rewritten, &written).unwrap();
        let introduced = verify::introduced_errors(path, &rewritten);
        if introduced.is_empty() {
            checked += 1;
        } else {
            failures.push(format!("{}: {:?}", path.display(), introduced));
        }
    }
    assert!(
        failures.is_empty(),
        "{} clean, failures:\n{}",
        checked,
        failures.join("\n")
    );
    println!("peverify: {checked} assemblies rewrote with no new metadata errors");
}

#[test]
#[ignore = "fetches NuGet packages; needs the dotnet SDK and network on first run"]
fn roundtrip_nuget() {
    let cache = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("nuget");
    let paths = corpus::nuget_assemblies(&cache, corpus::POPULAR_PACKAGES);
    if paths.is_empty() {
        eprintln!("dotnet restore produced no assemblies (no SDK / offline); skipping");
        return;
    }
    let total = paths.len();
    let result = sweep(&paths);
    assert!(
        result.failures.is_empty(),
        "{}/{} ok ({} skipped), failures:\n{}",
        result.ok,
        total,
        result.skipped,
        result.failures.join("\n")
    );
    println!(
        "round-tripped {}/{} NuGet assemblies ({} skipped)",
        result.ok, total, result.skipped
    );
}
