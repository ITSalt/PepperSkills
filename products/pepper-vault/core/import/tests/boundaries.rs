//! What this crate depends on, as Cargo resolves it.
use std::collections::BTreeSet;
use std::process::Command;

#[test]
fn it_depends_on_the_contract_without_the_codec() {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--locked", "--offline", "--prefix", "none"])
        .args(["--format", "{p}|{f}", "--edges", "normal,build"])
        .args(["--package", "pepper-vault-import", "--all-features"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let packages: BTreeSet<_> = text
        .lines()
        .filter_map(|line| line.split_once('|'))
        .map(|(package, features)| {
            // A repeated package can end with a mark.
            let features = features.trim_end_matches("(*)").trim();
            (package.split(' ').next().unwrap(), features)
        })
        .collect();
    assert_eq!(
        packages,
        BTreeSet::from([
            ("pepper-vault-import", ""),
            ("pepper-vault-codec", ""),
            ("zeroize", "alloc"),
        ])
    );
}
