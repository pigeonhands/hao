//! Optional external metadata verification with Mono's `peverify` (a `pedump`
//! front-end).
//!
//! Mono predates .NET Core and cannot resolve modern framework references, so it
//! reports failures even on untouched originals (unresolvable `System.Runtime`
//! types, pedantry about the legal `0x200` file alignment, …). Absolute
//! verification is therefore not meaningful here. Instead we compare an original
//! against its hao round-trip: the rewrite must not *introduce* any error the
//! original did not already have.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

/// Whether a `peverify` binary is on `PATH`.
pub fn available() -> bool {
    Command::new("peverify")
        .arg("--help")
        .output()
        .is_ok_and(|o| o.status.success() || !o.stdout.is_empty() || !o.stderr.is_empty())
}

/// The set of metadata-verification failures `peverify` reports for `path`, with
/// volatile details (tokens, row indices, versions, public-key tokens) masked so
/// the set depends on the *kind* of failure, not on metadata offsets that
/// legitimately change when an assembly is rewritten.
pub fn metadata_errors(path: &Path) -> BTreeSet<String> {
    let output = Command::new("peverify")
        .arg("--verify")
        .arg("metadata")
        .arg(path)
        .output();
    let Ok(output) = output else {
        return BTreeSet::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .filter(|line| line.starts_with("FAIL:"))
        .map(normalize)
        .collect()
}

/// Mask every whitespace-delimited word that contains a digit (tokens, row
/// numbers, versions, public-key tokens) with `#`, leaving the error's wording.
fn normalize(line: &str) -> String {
    line.split_whitespace()
        .map(|word| {
            if word.chars().any(|c| c.is_ascii_digit()) {
                "#"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Metadata errors in `rewritten` that are absent from `original` — i.e. failures
/// the rewrite introduced. Empty means the rewrite is at least as valid as the
/// input, as far as `peverify` can tell.
pub fn introduced_errors(original: &Path, rewritten: &Path) -> Vec<String> {
    let before = metadata_errors(original);
    metadata_errors(rewritten)
        .into_iter()
        .filter(|e| !before.contains(e))
        .collect()
}
