//! A picture or export never takes the place of what was read, or of another file of the user.

use std::fs;
use std::process::Command;

#[test]
fn no_command_replaces_a_design_or_source_code() {
    let dir = std::env::temp_dir().join(format!("ponte-cli-output-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let files = ["design.fig", "library.fig", "other.ponte", "links.json", "App.tsx"];
    files.iter().for_each(|file| fs::write(dir.join(file), file).unwrap());
    fs::hard_link(dir.join("design.fig"), dir.join("same.png")).unwrap();

    let live = "--node 1:1 --lib library.fig --code-connect links.json --from http://127.0.0.1:9";
    let commands = [
        ("code places design.fig --repo . --node 1:1 --code-connect links.json".to_string(), files.as_slice()),
        (format!("live variants design.fig {live}"), &files),
        (format!("live picture design.fig {live}"), &files),
        ("fig render design.fig 1:1".to_string(), &files),
        ("fig export-svg design.fig 1:1".to_string(), &files),
        ("fig export-evidence design.fig".to_string(), &files),
    ];
    for (command, protected) in commands {
        for out in protected.iter().chain(&["same.png"]) {
            let run = Command::new(env!("CARGO_BIN_EXE_ponte"))
                .args(command.split(' ').chain(["--out", out]))
                .current_dir(&dir)
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&run.stderr);
            assert!(!run.status.success() && error.contains(&format!("{out}: ")), "{command} --out {out}: {error}");
        }
    }
    files.iter().for_each(|file| assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), *file));
    fs::remove_dir_all(&dir).unwrap();
}
