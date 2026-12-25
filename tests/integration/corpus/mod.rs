mod bench_scripts;
mod disassembly;
mod libm_symbols;
mod run_examples;
mod test_conventions;

/// A string list in a `[[check]]` entry, if the key is present.
fn check_list<'a>(check: &'a toml::Table, key: &str) -> Option<Vec<&'a str>> {
    check.get(key).map(|value| {
        value
            .as_array()
            .unwrap_or_else(|| panic!("brokkr.toml [[check]] {key} should be a list"))
            .iter()
            .map(|item| {
                item.as_str()
                    .unwrap_or_else(|| panic!("brokkr.toml [[check]] {key} should hold strings"))
            })
            .collect()
    })
}

/// Pin each lane independently. Equal sibling shapes can both be wrong.
/// brokkr check defaults to dev. The [test] debug key only affects brokkr test.
fn require_build(check: &toml::Table, profile: &str, features: &[&str]) {
    let name = check["name"].as_str().expect("each sweep has a name");
    assert!(
        !check.contains_key("exclude_tests"),
        "{name} must keep all selected targets"
    );
    let actual = check
        .get("profile")
        .and_then(toml::Value::as_str)
        .unwrap_or("dev");
    assert_eq!(actual, profile, "{name} profile");
    let mut enabled = check_list(check, "features").unwrap_or_default();
    enabled.sort_unstable();
    assert_eq!(enabled, features, "{name} features");
    assert_ne!(
        check
            .get("no_default_features")
            .and_then(toml::Value::as_bool),
        Some(true),
        "{name} needs default features"
    );
}
