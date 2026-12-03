//! docs/CONFIGURATION.md lists exactly the GUARDIAN_* variables the server
//! reads: a setting added to the code without documentation, or documented
//! after the code stopped reading it, fails here.
//!
//! What it sees: quoted `"GUARDIAN_*"` literals in this workspace's
//! `crates/*/src` and in the guardian-commons crates the workspace builds,
//! found through `cargo metadata` at the commit `Cargo.lock` pins (where
//! `GUARDIAN_LOG_FORMAT` is read). What it does not: names built at run time,
//! names that only appear in test code (they count as read), defaults and
//! ranges, and non-GUARDIAN variables (`RUST_LOG`, `PG*`, `AWS_*`), which the
//! page documents by hand.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// GUARDIAN_* strings that are not environment variables: error codes the
/// API returns.
const NOT_VARIABLES: &[&str] = &["GUARDIAN_ACCOUNT_PAUSED"];

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The source directories of the guardian-commons packages the workspace
/// depends on, as cargo resolves them (git dependencies at the pinned rev, or
/// a local `[patch]`).
fn commons_sources() -> Vec<PathBuf> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = std::process::Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(workspace())
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let members: BTreeSet<&str> = metadata["workspace_members"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|id| id.as_str())
        .collect();
    metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|package| {
            package["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("guardian-"))
                && !package["id"]
                    .as_str()
                    .is_some_and(|id| members.contains(id))
        })
        .map(|package| {
            Path::new(package["manifest_path"].as_str().unwrap())
                .parent()
                .unwrap()
                .join("src")
        })
        .collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Every `"GUARDIAN_X"` string literal in `text`.
fn quoted_names(text: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (start, _) in text.match_indices("\"GUARDIAN_") {
        let rest = &text[start + 1..];
        let end = rest
            .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(rest.len());
        if rest[end..].starts_with('"') {
            names.insert(rest[..end].to_string());
        }
    }
    names
}

/// Every `` `GUARDIAN_X` `` in a table row of the reference.
fn documented_names(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter(|line| line.starts_with("| `GUARDIAN_"))
        .map(|line| line[3..].split('`').next().unwrap().to_string())
        .collect()
}

#[test]
fn every_variable_the_server_reads_is_documented_and_nothing_else() {
    let root = workspace();
    let mut files = Vec::new();
    for krate in std::fs::read_dir(root.join("crates")).unwrap() {
        let src = krate.unwrap().path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    let commons = commons_sources();
    assert!(
        commons
            .iter()
            .any(|src| src.ends_with("crates/logging/src")),
        "guardian-logging (which reads GUARDIAN_LOG_FORMAT) is not among the commons packages: {commons:?}"
    );
    for src in commons {
        rust_files(&src, &mut files);
    }
    let mut read: BTreeSet<String> = BTreeSet::new();
    for file in files {
        read.extend(quoted_names(&std::fs::read_to_string(file).unwrap()));
    }
    read.retain(|name| {
        !name.starts_with("GUARDIAN_TEST_") && !NOT_VARIABLES.contains(&name.as_str())
    });

    let doc = std::fs::read_to_string(root.join("docs/CONFIGURATION.md")).unwrap();
    let documented = documented_names(&doc);

    let undocumented: Vec<_> = read.difference(&documented).collect();
    let stale: Vec<_> = documented.difference(&read).collect();
    assert!(
        undocumented.is_empty() && stale.is_empty(),
        "docs/CONFIGURATION.md is out of date: not documented {undocumented:?}, no longer read {stale:?}"
    );
    assert!(read.len() > 30, "the scan found only {read:?}");
}
