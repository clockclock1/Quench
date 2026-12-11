use std::cmp::Ordering;

use eval_task_02::Version;

fn version(raw: &str) -> Version {
    Version::parse(raw).unwrap_or_else(|err| panic!("`{raw}` must parse: {err}"))
}

#[test]
fn hidden_prerelease_chains_order() {
    let ordered = [
        "1.0.0-alpha",
        "1.0.0-alpha.1",
        "1.0.0-alpha.2",
        "1.0.0-alpha.10",
        "1.0.0-beta",
        "1.0.0-beta.2",
        "1.0.0-rc.1",
        "1.0.0",
    ];
    for pair in ordered.windows(2) {
        assert_eq!(
            version(pair[0]).cmp(&version(pair[1])),
            Ordering::Less,
            "{} should be lower than {}",
            pair[0],
            pair[1]
        );
    }
}

#[test]
fn hidden_numeric_identifiers_rank_below_alphanumeric() {
    assert_eq!(
        version("1.0.0-1").cmp(&version("1.0.0-alpha")),
        Ordering::Less
    );
}

#[test]
fn hidden_build_metadata_never_changes_precedence() {
    assert_eq!(
        version("2.1.0-rc.1+sha.abc").cmp(&version("2.1.0-rc.1+sha.def")),
        Ordering::Equal
    );
    assert_eq!(
        version("2.1.0+1").cmp(&version("2.1.0")),
        Ordering::Equal
    );
}

#[test]
fn hidden_rejects_leading_zero_variants() {
    assert!(Version::parse("00.0.0").is_err());
    assert!(Version::parse("1.0.00").is_err());
    assert!(Version::parse("1.0.0-alpha.01").is_ok());
}

#[test]
fn hidden_parses_large_components() {
    let parsed = version("4294967296.0.1");
    assert_eq!(parsed.major, 4_294_967_296);
}
