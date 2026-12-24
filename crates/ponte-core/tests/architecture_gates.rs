use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// The settings under a `[header]` of a manifest, without comments and blank lines.
fn section<'a>(manifest: &'a str, header: &str) -> Vec<&'a str> {
    manifest
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != header)
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
}

#[test]
fn workspace_forbids_unsafe_code() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let manifest = std::fs::read_to_string(path).expect("failed to read workspace Cargo.toml");
    assert!(
        section(&manifest, "[workspace.lints.rust]").contains(&r#"unsafe_code = "forbid""#),
        "the workspace must keep unsafe_code = \"forbid\""
    );
}

#[test]
fn crate_dependency_dag_and_third_party_boundaries() {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(&workspace_root)
        .output()
        .expect("failed to execute cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let meta: Value =
        serde_json::from_slice(&output.stdout).expect("invalid cargo metadata JSON");
    let packages = meta["packages"]
        .as_array()
        .expect("cargo metadata missing packages array");

    let allowed_workspace_deps: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("ponte-core", &[][..]),
        ("ponte-fig", &["ponte-core"][..]),
        ("ponte-code", &["ponte-core"][..]),
        ("ponte-git", &["ponte-core"][..]),
        ("ponte-sync", &["ponte-code", "ponte-core", "ponte-git"][..]),
        ("ponte-layout", &["ponte-core"][..]),
        ("ponte-verify", &["ponte-core", "ponte-layout"][..]),
        (
            "ponte-agent",
            &[
                "ponte-code",
                "ponte-core",
                "ponte-doc",
                "ponte-fig", // tests only
                "ponte-git",
                "ponte-layout", // tests only
                "ponte-lint",
                "ponte-shader",
            ][..],
        ),
        ("ponte-live", &["ponte-code", "ponte-core", "ponte-fig", "ponte-verify"][..]),
        ("ponte-lint", &["ponte-code", "ponte-core", "ponte-layout"][..]),
        (
            "ponte-doc",
            &["ponte-core", "ponte-fig", "ponte-layout"][..],
        ),
        (
            "ponte-render",
            &["ponte-core", "ponte-fig", "ponte-layout", "ponte-shader"][..],
        ),
        ("ponte-plugin", &["ponte-core"][..]),
        ("ponte-shader", &["ponte-core"][..]),
        (
            "ponte-mcp",
            &[
                "ponte-agent",
                "ponte-code",
                "ponte-core",
                "ponte-doc",
                "ponte-fig",
                "ponte-layout", // tests only
                "ponte-render",
                "ponte-sync",
            ][..],
        ),
        (
            "ponte-cli",
            &[
                "ponte-code",
                "ponte-core",
                "ponte-doc", // tests only
                "ponte-fig",
                "ponte-git",
                "ponte-layout",
                "ponte-lint",
                "ponte-live",
                "ponte-mcp",
                "ponte-plugin",
                "ponte-render",
                "ponte-sync",
                "ponte-verify",
            ][..],
        ),
        (
            "ponte-app",
            &[
                "ponte-agent",
                "ponte-code",
                "ponte-core",
                "ponte-doc",
                "ponte-fig",
                "ponte-lint",
                "ponte-live",
                "ponte-plugin",
                "ponte-render",
                "ponte-sync",
            ][..],
        ),
    ]);

    let workspace_member_ids: BTreeSet<&str> = meta["workspace_members"]
        .as_array()
        .expect("missing workspace_members")
        .iter()
        .filter_map(Value::as_str)
        .collect();

    let mut actual_ws_crates = BTreeSet::new();
    for pkg in packages {
        let pkg_id = pkg["id"].as_str().unwrap_or("");
        if !workspace_member_ids.contains(pkg_id) {
            continue;
        }
        let name = pkg["name"].as_str().expect("package missing name");
        actual_ws_crates.insert(name);
        let allowed = allowed_workspace_deps.get(name).unwrap_or_else(|| {
            panic!(
                "Workspace crate '{name}' is not registered in architecture_gates.rs allowed_workspace_deps"
            )
        });

        // Verify workspace lint inheritance (`unsafe_code = "forbid"`).
        let manifest_path = Path::new(pkg["manifest_path"].as_str().expect("missing manifest_path"));
        let manifest_text =
            std::fs::read_to_string(manifest_path).expect("failed to read crate Cargo.toml");
        assert_eq!(
            section(&manifest_text, "[lints]"),
            ["workspace = true"],
            "crate '{name}' must inherit workspace lints, and set none of its own, in {}",
            manifest_path.display()
        );

        let deps = pkg["dependencies"]
            .as_array()
            .expect("package missing dependencies");

        let mut actual_ws_deps = BTreeSet::new();
        for dep in deps {
            let dep_name = dep["name"].as_str().expect("dep missing name");
            if dep_name.starts_with("ponte-") || dep.get("path").and_then(Value::as_str).is_some() {
                actual_ws_deps.insert(dep_name);
            }

            // Third-party ownership boundaries.
            if matches!(dep_name, "skia-safe" | "skia-bindings") {
                assert_eq!(
                    name, "ponte-render",
                    "{dep_name} is only allowed in ponte-render, found in {name}"
                );
            }
            if matches!(dep_name, "eframe" | "egui" | "egui_extras" | "rfd") {
                assert_eq!(
                    name, "ponte-app",
                    "{dep_name} is only allowed in ponte-app, found in {name}"
                );
            }
            if matches!(dep_name, "wgpu" | "naga") {
                assert_eq!(
                    name, "ponte-shader",
                    "{dep_name} is only allowed in ponte-shader, found in {name}"
                );
            }
            if dep_name == "wasmi" {
                assert_eq!(
                    name, "ponte-plugin",
                    "wasmi is only allowed in ponte-plugin, found in {name}"
                );
            }
            if dep_name == "axum" {
                assert_eq!(
                    name, "ponte-mcp",
                    "axum is only allowed in ponte-mcp, found in {name}"
                );
            }
            if dep_name == "tokio" {
                assert!(
                    matches!(name, "ponte-mcp" | "ponte-cli"),
                    "tokio is only allowed in ponte-mcp/ponte-cli, found in {name}"
                );
            }
            if dep_name == "tungstenite" {
                assert_eq!(
                    name, "ponte-verify",
                    "tungstenite is only allowed in ponte-verify, found in {name}"
                );
            }
            if dep_name == "data-encoding" {
                assert_eq!(
                    name, "ponte-verify",
                    "data-encoding is only allowed in ponte-verify, found in {name}"
                );
            }
            if dep_name.starts_with("oxc_") {
                assert_eq!(
                    name, "ponte-code",
                    "{dep_name} is only allowed in ponte-code, found in {name}"
                );
            }
            if dep_name == "taffy" {
                assert_eq!(
                    name, "ponte-layout",
                    "taffy is only allowed in ponte-layout, found in {name}"
                );
            }
            if dep_name == "zip" {
                assert_eq!(
                    name, "ponte-fig",
                    "zip is only allowed in ponte-fig, found in {name}"
                );
            }
            assert!(
                !matches!(dep_name, "reqwest" | "ureq" | "hyper-util"),
                "outbound HTTP client '{dep_name}' is not allowed in offline crate '{name}'"
            );
        }

        let expected_ws_deps: BTreeSet<&str> = allowed.iter().copied().collect();
        assert_eq!(
            actual_ws_deps, expected_ws_deps,
            "workspace dependencies mismatch for crate '{name}'"
        );
    }

    let expected_ws_crates: BTreeSet<&str> = allowed_workspace_deps.keys().copied().collect();
    assert_eq!(
        actual_ws_crates, expected_ws_crates,
        "workspace crate set must match the registered crates exactly"
    );
}
