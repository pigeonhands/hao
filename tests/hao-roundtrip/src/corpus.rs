//! Sources of real-world assemblies to round-trip.
//!
//! Nothing here is committed to the repository: the shared framework comes from
//! the installed SDK, and NuGet packages are fetched on demand into a cache under
//! the build's `target/` directory.

use std::path::{Path, PathBuf};

/// Popular NuGet packages pinned to specific versions, chosen to span a range of
/// target frameworks (old `net20`/`net40` through `net9.0`) and compilers.
pub const POPULAR_PACKAGES: &[(&str, &str)] = &[
    ("Newtonsoft.Json", "13.0.3"),
    ("Serilog", "4.1.0"),
    ("Polly", "8.5.0"),
    ("AutoMapper", "13.0.1"),
    ("FluentValidation", "11.11.0"),
    ("Humanizer.Core", "2.14.1"),
    ("MediatR", "12.4.1"),
    ("CsvHelper", "33.0.1"),
    ("Dapper", "2.1.66"),
    ("NodaTime", "3.2.0"),
];

/// Every `.dll` in the newest installed shared framework, or an empty vec when no
/// framework is installed. Honours `DOTNET_ROOT` and the usual install locations.
pub fn framework_assemblies() -> Vec<PathBuf> {
    match hao::resolver::PathAssemblyResolver::find_framework_dir() {
        Some(dir) => dlls_in(&dir),
        None => Vec::new(),
    }
}

/// Restore the given `(id, version)` packages into `cache_dir` with the `dotnet`
/// SDK and return every `lib/**/*.dll` they contain.
///
/// Returns an empty vec (never an error) when `dotnet` is unavailable or the
/// restore fails — e.g. offline with a cold cache — so callers can skip instead
/// of failing. After a successful restore the packages stay cached, so later runs
/// need no network.
pub fn nuget_assemblies(cache_dir: &Path, packages: &[(&str, &str)]) -> Vec<PathBuf> {
    if std::fs::create_dir_all(cache_dir).is_err() {
        return Vec::new();
    }
    let packages_dir = cache_dir.join("packages");
    let project = cache_dir.join("Probe.csproj");
    if std::fs::write(&project, csproj(packages)).is_err() {
        return Vec::new();
    }

    let restored = std::process::Command::new("dotnet")
        .arg("restore")
        .arg(&project)
        .arg("--packages")
        .arg(&packages_dir)
        .output();
    match restored {
        Ok(out) if out.status.success() => {}
        _ => return Vec::new(),
    }

    collect_lib_dlls(&packages_dir)
}

/// A minimal restore-only project referencing each package.
fn csproj(packages: &[(&str, &str)]) -> String {
    let refs: String = packages
        .iter()
        .map(|(id, version)| {
            format!("    <PackageReference Include=\"{id}\" Version=\"{version}\" />\n")
        })
        .collect();
    format!(
        "<Project Sdk=\"Microsoft.NET.Sdk\">\n\
         \x20 <PropertyGroup>\n\
         \x20   <TargetFramework>net9.0</TargetFramework>\n\
         \x20 </PropertyGroup>\n\
         \x20 <ItemGroup>\n{refs}  </ItemGroup>\n\
         </Project>\n"
    )
}

/// `.dll` files directly inside `dir` (the framework is a flat directory).
fn dlls_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "dll") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// Every `.dll` found under a `lib/` directory anywhere beneath `root`. A restored
/// package tree is `<id>/<version>/lib/<tfm>/<name>.dll`; `ref/` and `runtimes/`
/// assemblies are skipped because `lib/` holds the real implementation.
fn collect_lib_dlls(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, &mut |path| {
        let is_lib_dll = path.extension().is_some_and(|e| e == "dll")
            && path
                .components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case("lib"));
        if is_lib_dll {
            out.push(path.to_path_buf());
        }
    });
    out.sort();
    out
}

fn walk(dir: &Path, visit: &mut impl FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, visit);
        } else {
            visit(&path);
        }
    }
}
