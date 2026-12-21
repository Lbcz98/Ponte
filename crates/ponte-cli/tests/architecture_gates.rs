use std::fs;
use std::path::Path;

fn workspace_deps_of(crate_dir: &str) -> Vec<String> {
    let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("crates")
        .join(crate_dir)
        .join("Cargo.toml");
    let text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", manifest_path.display()));
    let mut deps = Vec::new();
    let mut in_deps = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_deps = trimmed == "[dependencies]" || trimmed == "[dev-dependencies]";
            continue;
        }
        if in_deps
            && let Some((key, _)) = trimmed.split_once('=')
        {
            let name = key.trim().strip_suffix(".workspace").unwrap_or(key.trim());
            if name.starts_with("ponte-") {
                deps.push(name.to_string());
            }
        }
    }
    deps.sort();
    deps
}

#[test]
fn crate_dependency_dag_is_strictly_layered() {
    let core = workspace_deps_of("ponte-core");
    assert!(core.is_empty(), "ponte-core must have 0 workspace deps, found {core:?}");

    assert_eq!(workspace_deps_of("ponte-fig"), vec!["ponte-core"]);
    assert_eq!(workspace_deps_of("ponte-code"), vec!["ponte-core"]);
    assert_eq!(
        workspace_deps_of("ponte-render"),
        vec!["ponte-core", "ponte-fig"]
    );
    assert_eq!(
        workspace_deps_of("ponte-mcp"),
        vec!["ponte-code", "ponte-core", "ponte-fig", "ponte-render"]
    );
    assert_eq!(
        workspace_deps_of("ponte-cli"),
        vec![
            "ponte-code",
            "ponte-core",
            "ponte-fig",
            "ponte-mcp",
            "ponte-render"
        ]
    );
    assert_eq!(
        workspace_deps_of("ponte-app"),
        vec!["ponte-code", "ponte-core", "ponte-fig", "ponte-render"]
    );
}
