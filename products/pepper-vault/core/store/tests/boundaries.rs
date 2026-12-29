//! The direction of the dependencies, as Cargo resolves them.
use std::collections::BTreeSet;
use std::process::Command;

/// Packages that `package` needs, itself included, with their features.
fn tree(package: &str, options: &[&str]) -> BTreeSet<(String, String)> {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--locked", "--offline", "--prefix", "none"])
        .args(["--format", "{p}|{f}", "--package", package])
        .args(options)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once('|'))
        .map(|(name, features)| {
            // A repeated package ends with a mark instead of its subtree.
            let features = features.trim_end_matches("(*)").trim();
            (name.split(' ').next().unwrap().into(), features.into())
        })
        .collect()
}

fn names(tree: &BTreeSet<(String, String)>) -> Vec<&str> {
    tree.iter().map(|(name, _)| name.as_str()).collect()
}

#[test]
fn codec_does_not_know_the_store() {
    let all = tree(
        "pepper-vault-codec",
        &["--all-features", "--edges", "normal,build,dev"],
    );
    assert!(names(&all).contains(&"pepper-vault-codec"));
    assert!(!names(&all).contains(&"pepper-vault-store"));
}

#[test]
fn store_gets_the_contract_only() {
    // Without features the codec crate is the contract and nothing else.
    let contract = tree("pepper-vault-codec", &["--edges", "normal,build"]);
    assert_eq!(names(&contract), ["pepper-vault-codec", "zeroize"]);
    // The store turns on none, not even through a feature of its own, so no
    // format reaches it.
    let store = tree(
        "pepper-vault-store",
        &["--all-features", "--edges", "normal,build"],
    );
    let codec: Vec<_> = store
        .iter()
        .filter(|(name, _)| name == "pepper-vault-codec")
        .collect();
    assert_eq!(codec, [&("pepper-vault-codec".into(), String::new())]);
}
