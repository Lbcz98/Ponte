//! `packaging/macos/build.sh`, with stand-ins for Cargo and the tools of macOS.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn script(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_app_gets_the_programs_that_cargo_just_built() {
    let dir = std::env::temp_dir().join(format!("ponte-package-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in ["packaging/macos/build.sh", "packaging/macos/Info.plist"] {
        fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
        fs::copy(repo.join(file), dir.join(file)).unwrap();
    }
    // `build.target` in a Cargo config file puts the programs in a folder that no variable names.
    // What an earlier build left in target/release is not them.
    let built = dir.join("target/some-target/release");
    for name in ["ponte", "ponte-app"] {
        script(&dir.join("target/release").join(name), "echo ponte 0.0.1");
    }
    let tools = dir.join("tools");
    let cargo = format!(
        r#"case "$1" in
build)
    mkdir -p "{built}"
    for name in ponte ponte-app; do
        printf '#!/bin/sh\necho ponte 9.9.9\n' > "{built}/$name"
        chmod +x "{built}/$name"
        case "$*" in *json*) echo "{{\"reason\":\"compiler-artifact\",\"executable\":\"{built}/$name\",\"fresh\":false}}" ;; esac
    done ;;
metadata) echo '{{"target_directory":"{target}","version":1}}' ;;
esac"#,
        built = built.display(),
        target = dir.join("target").display(),
    );
    script(&tools.join("cargo"), &cargo);
    for name in ["sips", "iconutil", "codesign", "ditto", "plutil"] {
        script(&tools.join(name), "exit 0");
    }
    let path = format!("{}:{}", tools.display(), std::env::var("PATH").unwrap());
    let output = Command::new("sh")
        .arg(dir.join("packaging/macos/build.sh"))
        .env("PATH", path)
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("PONTE_SIGN_IDENTITY")
        .env_remove("PONTE_NOTARY_PROFILE")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(said.trim_end().ends_with("Ponte.app 9.9.9"), "{said}");
    for name in ["ponte", "ponte-app"] {
        let packaged = fs::read_to_string(dir.join("target/macos/Ponte.app/Contents/MacOS").join(name)).unwrap();
        assert!(packaged.contains("9.9.9"), "{name}: {packaged}");
    }
    fs::remove_dir_all(&dir).unwrap();
}
