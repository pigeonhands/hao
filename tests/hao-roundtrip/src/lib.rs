//! Round-trip harness: read a real-world assembly, write it back, reload it, and
//! check that nothing was lost.
//!
//! Two invariants are checked per assembly:
//!
//! * **Semantic identity** — the reloaded module has the same [`signature`] (per
//!   type: full name, field count, method count, total instruction count) as the
//!   original.
//! * **Write idempotence** — writing the reloaded module reproduces the first
//!   write byte for byte. hao rebuilds metadata, so the output is not byte-equal
//!   to the *input* file; but the first write canonicalises it, and a correct
//!   writer is then a fixed point. This catches nondeterminism and lossy writes a
//!   signature comparison alone would miss.
//!
//! The corpus itself ([`corpus`]) is never committed — see that module.

pub mod corpus;
pub mod difficult;
pub mod fuzz;
pub mod oracle;
pub mod verify;

use std::path::Path;

use hao::Module;

/// A per-type structural fingerprint of a module. Equal fingerprints mean the two
/// modules describe the same types, fields, methods, and method lengths, even if
/// their bytes differ.
pub fn signature(module: &Module) -> Vec<(String, usize, usize, usize)> {
    module
        .all_types()
        .iter()
        .map(|t| {
            let t = t.get();
            let instructions = t
                .methods
                .iter()
                .map(|m| m.get().body.as_ref().map_or(0, |b| b.instructions.len()))
                .sum();
            (t.full_name(), t.fields.len(), t.methods.len(), instructions)
        })
        .collect()
}

/// What happened when round-tripping one assembly.
#[derive(Debug)]
pub enum Outcome {
    /// The input is not a .NET assembly (e.g. a native `.dll`). Not a failure.
    Skipped,
    /// Read → write → reload preserved the model and the write is a fixed point.
    Ok,
    /// Something was lost or errored; the string explains what.
    Failed(String),
}

/// Round-trip the assembly at `path`. See the crate docs for the invariants.
pub fn roundtrip(path: &Path) -> Outcome {
    match std::fs::read(path) {
        Ok(bytes) => roundtrip_bytes(&bytes),
        Err(e) => Outcome::Failed(format!("read: {e}")),
    }
}

/// Round-trip an in-memory assembly image. See the crate docs for the invariants.
pub fn roundtrip_bytes(bytes: &[u8]) -> Outcome {
    let original = match Module::from_bytes(bytes) {
        Ok(module) => module,
        Err(hao::error::HaoError::NotDotNetBinary) => return Outcome::Skipped,
        Err(e) => return Outcome::Failed(format!("load: {e}")),
    };

    let first = match original.write() {
        Ok(bytes) => bytes,
        Err(e) => return Outcome::Failed(format!("write: {e}")),
    };

    let reloaded = match Module::from_bytes(&first) {
        Ok(module) => module,
        Err(e) => return Outcome::Failed(format!("reload: {e}")),
    };

    if signature(&original) != signature(&reloaded) {
        return Outcome::Failed("model changed across the round-trip".to_string());
    }

    let second = match reloaded.write() {
        Ok(bytes) => bytes,
        Err(e) => return Outcome::Failed(format!("re-write: {e}")),
    };

    if first != second {
        return Outcome::Failed(format!(
            "write is not idempotent (first {} bytes, second {} bytes)",
            first.len(),
            second.len()
        ));
    }

    Outcome::Ok
}

/// Round-trip every path, returning `(ok, skipped, failures)`.
pub fn sweep<'a>(paths: impl IntoIterator<Item = &'a std::path::PathBuf>) -> SweepResult {
    let mut result = SweepResult::default();
    for path in paths {
        match roundtrip(path) {
            Outcome::Ok => result.ok += 1,
            Outcome::Skipped => result.skipped += 1,
            Outcome::Failed(why) => result.failures.push(format!("{}: {}", path.display(), why)),
        }
    }
    result
}

/// Aggregate of a [`sweep`].
#[derive(Debug, Default)]
pub struct SweepResult {
    /// Assemblies that round-tripped cleanly.
    pub ok: usize,
    /// Inputs that were not .NET assemblies.
    pub skipped: usize,
    /// One `"<path>: <reason>"` per failure.
    pub failures: Vec<String>,
}
