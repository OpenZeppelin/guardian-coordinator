//! Families are listed by hand outside `KNOWN_FAMILIES`: in the server's
//! `compile_error!`, the image build script, the Dockerfile, the image smoke
//! test, the CI matrix, the npm publish workflow and Terraform. Each list must name the same families,
//! in the same order, so a new family cannot be left out of one of them
//! (docs/ADDING_A_NETWORK.md).

use std::path::Path;

use coordinator_server::KNOWN_FAMILIES;

fn read(relative: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(relative),
    )
    .unwrap()
}

fn known() -> Vec<&'static str> {
    KNOWN_FAMILIES.iter().map(|(family, _)| *family).collect()
}

fn joined(separator: &str, quote: bool) -> String {
    known()
        .iter()
        .map(|f| {
            if quote {
                format!("\"{f}\"")
            } else {
                (*f).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(separator)
}

fn assert_contains(relative: &str, expected: &str) {
    let text = read(relative);
    assert!(
        text.contains(expected),
        "{relative} must contain `{expected}` (the families of KNOWN_FAMILIES)"
    );
}

#[test]
fn the_image_script_knows_the_same_families() {
    assert_contains(
        "scripts/image-families.sh",
        &format!("KNOWN=({})", joined(" ", false)),
    );
}

#[test]
fn the_dockerfile_builds_every_family_by_default() {
    let dockerfile = read("Dockerfile");
    let defaults: Vec<&str> = dockerfile
        .lines()
        .filter_map(|line| line.strip_prefix("ARG FAMILIES="))
        .collect();
    assert_eq!(
        defaults,
        vec![joined(",", false); 2],
        "builder and runtime stages"
    );
}

#[test]
fn the_build_fails_without_a_family() {
    let features = known()
        .iter()
        .map(|f| format!("feature = \"{f}\""))
        .collect::<Vec<_>>()
        .join(", ");
    assert_contains(
        "crates/server/src/lib.rs",
        &format!("#[cfg(not(any({features})))]"),
    );
}

#[test]
fn the_smoke_test_checks_every_absent_family() {
    assert_contains(
        "scripts/test-image.sh",
        &format!("for absent in {}; do", joined(" ", false)),
    );
}

#[test]
fn ci_builds_each_family_alone() {
    assert_contains(
        ".github/workflows/ci.yml",
        &format!("family: [{}]", joined(", ", false)),
    );
}

#[test]
fn the_npm_release_publishes_every_family_client() {
    let clients = known()
        .iter()
        .map(|f| format!("{f}-client"))
        .collect::<Vec<_>>();
    let workflow = ".github/workflows/publish-npm.yml";
    assert_contains(workflow, &format!("packages=({})", clients.join(" ")));
    for client in &clients {
        // The manual run's input and its selection.
        assert_contains(workflow, &format!("\n      {client}:\n"));
        assert_contains(workflow, &format!("packages+=({client})"));
    }
}

#[test]
fn terraform_knows_the_same_families() {
    assert_contains(
        "infra/variables.tf",
        &format!("contains([{}], f)", joined(", ", true)),
    );
    assert_contains(
        "infra/main.tf",
        &format!("known_families = [{}]", joined(", ", true)),
    );
}
