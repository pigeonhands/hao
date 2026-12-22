//! The README's tables name exactly what the crate registers.

const README: &str = include_str!("../README.md");

/// The first cell of every table row whose first cell is a code span.
fn names_in_tables() -> Vec<&'static str> {
    README
        .lines()
        .filter_map(|line| line.strip_prefix("| `")?.split_once('`'))
        .map(|(name, _)| name)
        .collect()
}

#[test]
fn the_tables_list_the_built_in_deobfuscators_and_the_engine_steps() {
    let registered: Vec<String> = hao_deob::builtins()
        .iter()
        .chain(hao_deob::generic_leaves().iter())
        .map(|deobfuscator| deobfuscator.name().to_owned())
        .collect();
    assert_eq!(names_in_tables(), registered);
}
