use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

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
        ("ponte-render", &["ponte-core", "ponte-fig"][..]),
        (
            "ponte-mcp",
            &["ponte-code", "ponte-core", "ponte-fig", "ponte-render"][..],
        ),
        (
            "ponte-cli",
            &[
                "ponte-code",
                "ponte-core",
                "ponte-fig",
                "ponte-mcp",
                "ponte-render",
            ][..],
        ),
        (
            "ponte-app",
            &["ponte-code", "ponte-core", "ponte-fig", "ponte-render"][..],
        ),
    ]);

    let workspace_member_ids: BTreeSet<&str> = meta["workspace_members"]
        .as_array()
        .expect("missing workspace_members")
        .iter()
        .filter_map(Value::as_str)
        .collect();

    for pkg in packages {
        let pkg_id = pkg["id"].as_str().unwrap_or("");
        if !workspace_member_ids.contains(pkg_id) {
            continue;
        }
        let name = pkg["name"].as_str().expect("package missing name");
        let allowed = allowed_workspace_deps.get(name).unwrap_or_else(|| {
            panic!(
                "Workspace crate '{name}' is not registered in architecture_gates.rs allowed_workspace_deps"
            )
        });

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
            if dep_name == "skia-safe" {
                assert_eq!(
                    name, "ponte-render",
                    "skia-safe is only allowed in ponte-render, found in {name}"
                );
            }
            if matches!(dep_name, "eframe" | "egui") {
                assert_eq!(
                    name, "ponte-app",
                    "{dep_name} is only allowed in ponte-app, found in {name}"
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
            if dep_name.starts_with("oxc_") {
                assert_eq!(
                    name, "ponte-code",
                    "{dep_name} is only allowed in ponte-code, found in {name}"
                );
            }
            if dep_name == "zip" {
                assert_eq!(
                    name, "ponte-fig",
                    "zip is only allowed in ponte-fig, found in {name}"
                );
            }
        }

        let expected_ws_deps: BTreeSet<&str> = allowed.iter().copied().collect();
        assert_eq!(
            actual_ws_deps, expected_ws_deps,
            "workspace dependencies mismatch for crate '{name}'"
        );
    }
}
