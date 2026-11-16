//! A family crate (every workspace crate other than core, network-api and
//! server) may use only `coordinator-network-api` among this workspace's
//! crates, so a family stays something the server mounts, not something core
//! knows about (docs/ADDING_A_NETWORK.md).

use std::process::Command;

const NOT_FAMILIES: &[&str] = &[
    "coordinator-core",
    "coordinator-network-api",
    "coordinator-server",
];

#[test]
fn family_crates_depend_only_on_network_api() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut families = 0;
    for package in metadata["packages"].as_array().unwrap() {
        let name = package["name"].as_str().unwrap();
        if NOT_FAMILIES.contains(&name) {
            continue;
        }
        families += 1;
        for dependency in package["dependencies"].as_array().unwrap() {
            let dep = dependency["name"].as_str().unwrap();
            if dep.starts_with("coordinator-") {
                assert_eq!(
                    dep, "coordinator-network-api",
                    "{name} depends on {dep}; a family crate may use only coordinator-network-api"
                );
            }
        }
    }
    assert!(families >= 2, "no family crates found");
}
