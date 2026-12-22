//! Links that point out of a repository are not read.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;

use ponte_code::{load_chroma, load_generic_repo, load_storybook, DesignSystemWorkspace};

#[test]
fn links_leaving_the_repository_are_ignored() {
    let base = std::env::temp_dir().join(format!("ponte-links-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (repo, outside) = (base.join("repo"), base.join("outside"));
    fs::create_dir_all(repo.join("brand")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.css"), ":root { --secret: #123456; }").unwrap();
    fs::write(
        outside.join("Secret.stories.tsx"),
        "export default { title: 'Secret' };\nexport const A = {};",
    )
    .unwrap();
    fs::write(outside.join("chroma.config.json"), "{}").unwrap();
    fs::write(outside.join("code-connect.json"), "{}").unwrap();
    symlink(outside.join("secret.css"), repo.join("file.css")).unwrap();
    symlink(&outside, repo.join("folder")).unwrap();

    let mut ws = DesignSystemWorkspace::new();
    load_generic_repo(&repo, &mut ws).unwrap();
    load_storybook(&repo, &mut ws).unwrap();
    assert!(ws.tokens.is_empty() && ws.components.is_empty());

    symlink(&outside, repo.join(".ponte")).unwrap();
    assert!(load_generic_repo(&repo, &mut ws).is_err(), "linked .ponte folder");

    symlink(outside.join("chroma.config.json"), repo.join("brand/chroma.config.json")).unwrap();
    assert!(load_chroma(&repo, &mut ws).is_err());
    fs::remove_dir_all(&base).unwrap();
}
