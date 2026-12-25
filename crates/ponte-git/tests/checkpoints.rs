//! Checkpoints work, and the user's own repository does not notice them.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ponte_git::{Checkpoints, NewText};

/// An empty folder that is removed again.
struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-git-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("project")).unwrap();
        Self(dir.canonicalize().unwrap())
    }

    fn root(&self) -> PathBuf {
        self.0.join("project")
    }

    fn open(&self) -> Checkpoints {
        Checkpoints::open(&self.root(), &self.0.join("store")).unwrap()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root().join(path)).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Every file below a folder with its content.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = BTreeMap::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(dir) = open.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else {
                all.insert(path.clone(), fs::read(path).unwrap());
            }
        }
    }
    all
}

#[test]
fn restores_changed_new_and_deleted_files() {
    let t = Temp::new("restore");
    t.write("design.ponte", "one\n");
    t.write("src/Card with ü.tsx", "old\n");
    t.write("other.txt", "mine\n");
    let c = t.open();
    assert!(c.list(10).unwrap().is_empty());
    assert!(!t.0.join("store").exists(), "looking must not create anything");

    let paths = ["design.ponte", "src/Card with ü.tsx", "src/new/File.tsx"];
    let (first, new) = c.create(&paths, "Before the agent\n\nwith details").unwrap();
    assert!(new);
    assert_eq!(first.message, "Before the agent\n\nwith details");
    assert_eq!(c.create(&paths, "again").unwrap(), (first.clone(), false));
    assert_eq!(c.diff(&first.id).unwrap(), "");
    let (saved, missing) = c.files(&first.id).unwrap();
    assert_eq!((saved.len(), missing), (2, vec!["src/new/File.tsx".to_string()]));

    t.write("design.ponte", "two\n");
    fs::remove_file(t.root().join("src/Card with ü.tsx")).unwrap();
    t.write("src/new/File.tsx", "created\n");
    t.write("other.txt", "still mine\n");
    let diff = c.diff(&first.id).unwrap();
    for line in ["-one", "+two", "-old", "+created", "+++ b/src/new/File.tsx"] {
        assert!(diff.lines().any(|l| l == line), "{line} in {diff}");
    }
    assert!(!diff.contains("other.txt"));

    let done = c.restore(&first.id[..8]).unwrap();
    assert_eq!(done.written, ["design.ponte", "src/Card with ü.tsx"]);
    assert_eq!(done.removed, ["src/new/File.tsx"]);
    assert_eq!((t.read("design.ponte"), t.read("src/Card with ü.tsx")), ("one\n".into(), "old\n".into()));
    assert!(!t.root().join("src/new/File.tsx").exists());
    assert_eq!(t.read("other.txt"), "still mine\n");

    // A restore can be undone.
    c.restore(&done.before.id).unwrap();
    assert_eq!((t.read("design.ponte"), t.read("src/new/File.tsx")), ("two\n".into(), "created\n".into()));
    assert!(!t.root().join("src/Card with ü.tsx").exists());

    // The history survives, newest first.
    let all = t.open().list(10).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all.last().unwrap(), &first);
    assert_eq!(t.open().list(1).unwrap().len(), 1);
    assert!(all[1].message.starts_with("Before restoring"));
}

#[test]
fn the_users_repository_is_not_touched() {
    let t = Temp::new("isolated");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=Me", "-c", "user.email=me@localhost"])
            // A commit starts maintenance in the background, which can still change `.git` later.
            .args(["-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(t.root())
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "--quiet"]);
    // Anything that git would run or convert if it looked at the project.
    t.write(".gitattributes", "*.txt text eol=crlf filter=evil\n");
    git(&["config", "filter.evil.clean", "touch evil"]);
    git(&["config", "filter.evil.smudge", "touch evil"]);
    git(&["config", "core.autocrlf", "true"]);
    t.write(".gitignore", "ignored.txt\n");
    t.write("ignored.txt", "a\r\nb\n");
    t.write("staged.md", "staged\n");
    git(&["add", ".gitignore", "staged.md"]);
    git(&["commit", "--quiet", "-m", "mine"]);
    t.write("staged.md", "changed\n");
    git(&["add", "staged.md"]);
    let before = snapshot(&t.root().join(".git"));

    let c = t.open();
    let (saved, _) = c.create(&["ignored.txt", "staged.md"], "").unwrap();
    t.write("ignored.txt", "x");
    c.diff(&saved.id).unwrap();
    c.restore(&saved.id).unwrap();

    assert_eq!(t.read("ignored.txt"), "a\r\nb\n");
    assert!(!t.root().join("evil").exists());
    assert_eq!(snapshot(&t.root().join(".git")), before);
}

#[test]
fn refuses_what_it_should_not_copy() {
    let t = Temp::new("refuse");
    t.write("a.txt", "a");
    t.write(".git/config", "");
    fs::write(t.0.join("outside.txt"), "secret").unwrap();
    let c = t.open();
    let outside = t.0.join("outside.txt");
    for bad in ["../outside.txt", ".git/config", ".GIT/config", ".", "a.txt/..", outside.to_str().unwrap()] {
        assert!(c.create(&[bad], "").is_err(), "{bad}");
    }
    assert!(c.create::<&str>(&[], "").is_err());
    let big = fs::File::create(t.root().join("big.fig")).unwrap();
    big.set_len(ponte_git::MAX_FILE_BYTES + 1).unwrap();
    assert!(c.create(&["big.fig"], "").is_err());
    assert!(!t.0.join("store").exists());

    // An absolute path inside the folder is fine.
    let (first, _) = c.create(&[t.root().join("a.txt")], "").unwrap();
    for bad in ["", "abc", "HEAD", "--all", "0000000000"] {
        assert!(c.restore(bad).is_err(), "{bad}");
    }
    assert!(c.restore(&first.id).unwrap().written.is_empty());
}

#[cfg(unix)]
#[test]
fn links_and_permissions() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let t = Temp::new("links");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    t.write("dir/run.sh", "one");
    let script = t.root().join("dir/run.sh");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o750)).unwrap();
    let c = t.open();
    let (saved, _) = c.create(&["dir/run.sh"], "").unwrap();
    fs::write(&script, "two").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o640)).unwrap();
    c.restore(&saved.id).unwrap();
    assert_eq!((t.read("dir/run.sh"), mode(&script)), ("one".into(), 0o750));
    let store = fs::read_dir(t.0.join("store")).unwrap().next().unwrap().unwrap().path();
    assert_eq!(mode(&store), 0o700);

    // A link must not lead a checkpoint or a restore out of the folder.
    fs::create_dir(t.0.join("elsewhere")).unwrap();
    fs::write(t.0.join("elsewhere/run.sh"), "theirs").unwrap();
    symlink(t.0.join("elsewhere/run.sh"), t.root().join("link.sh")).unwrap();
    assert!(c.create(&["link.sh"], "").is_err());
    fs::rename(t.root().join("dir"), t.root().join("moved")).unwrap();
    symlink(t.0.join("elsewhere"), t.root().join("dir")).unwrap();
    assert!(c.create(&["dir/run.sh"], "").is_err());
    assert!(c.restore(&saved.id).is_err());
    assert_eq!(fs::read_to_string(t.0.join("elsewhere/run.sh")).unwrap(), "theirs");
}

#[test]
fn writes_can_be_undone_one_by_one() {
    let temp = Temp::new("undo");
    let checkpoints = temp.open();
    assert!(checkpoints.undo().unwrap_err().to_string().contains("nothing to undo"));
    temp.write("src/a.css", "one\r\n");
    temp.write("src/b.css", "red\n");
    let write = |path, before, after, message| checkpoints.write(&[NewText { path, before, after }], message);
    write("src/a.css", "one\r\n", "two\r\n", "first").unwrap();
    write("src/b.css", "red\n", "blue\n", "second").unwrap();
    assert_eq!((temp.read("src/a.css"), temp.read("src/b.css")), ("two\r\n".into(), "blue\n".into()));

    let undone = checkpoints.undo().unwrap();
    assert_eq!((undone.message.as_str(), undone.restored.written), ("second", vec!["src/b.css".to_string()]));
    assert_eq!((temp.read("src/a.css"), temp.read("src/b.css")), ("two\r\n".into(), "red\n".into()));
    assert_eq!(checkpoints.undo().unwrap().message, "first");
    assert_eq!(temp.read("src/a.css"), "one\r\n");
    assert!(checkpoints.undo().is_err());
}

#[test]
fn nobodys_work_is_overwritten() {
    let temp = Temp::new("clash");
    let checkpoints = temp.open();
    temp.write("a.css", "one\n");
    temp.write("b.css", "red\n");
    // One file is not as expected, so none is written.
    let texts = [
        NewText { path: "a.css", before: "one\n", after: "two\n" },
        NewText { path: "b.css", before: "green\n", after: "blue\n" },
    ];
    assert!(checkpoints.write(&texts, "both").unwrap_err().to_string().contains("Nothing was written"));
    assert_eq!((temp.read("a.css"), temp.read("b.css")), ("one\n".into(), "red\n".into()));
    assert!(checkpoints.write(&[NewText { path: "../x", before: "", after: "" }], "outside").is_err());

    checkpoints.write(&texts[..1], "one").unwrap();
    temp.write("a.css", "two, and more by hand\n");
    let error = checkpoints.undo().unwrap_err().to_string();
    assert!(error.contains("changed since: a.css"), "{error}");
    assert_eq!(temp.read("a.css"), "two, and more by hand\n");
}

#[test]
fn an_undo_knows_what_it_has_taken_back() {
    let temp = Temp::new("again");
    let checkpoints = temp.open();
    temp.write("a.css", "0\n");
    let write = |before: &str, after: &str| {
        let text = NewText { path: "a.css", before: &format!("{before}\n"), after: &format!("{after}\n") };
        checkpoints.write(&[text], &format!("{before} to {after}")).unwrap()
    };
    // Every state can be reached again, also one that was there twice.
    let steps = ["0", "1", "2", "3", "2", "0", "1"];
    steps.windows(2).for_each(|pair| drop(write(pair[0], pair[1])));
    for pair in steps.windows(2).rev() {
        assert_eq!(checkpoints.undo().unwrap().message, format!("{} to {}", pair[0], pair[1]));
        assert_eq!(temp.read("a.css"), format!("{}\n", pair[0]));
    }
    assert!(checkpoints.undo().unwrap_err().to_string().contains("nothing to undo"));

    // Also after a new write, and for one that was put back by hand.
    write("0", "4");
    write("4", "5");
    checkpoints.undo().unwrap();
    write("4", "6");
    temp.write("a.css", "4\n");
    assert_eq!(checkpoints.undo().unwrap().message, "0 to 4");
    assert!(checkpoints.undo().is_err());
}

#[test]
fn one_write_can_be_undone_whatever_came_after_it() {
    let temp = Temp::new("one");
    let checkpoints = temp.open();
    temp.write("a.css", "a\n");
    temp.write("b.css", "b\n");
    let write = |path, before, after| checkpoints.write(&[NewText { path, before, after }], path).unwrap();
    let first = write("a.css", "a\n", "a2\n");
    write("b.css", "b\n", "b2\n");
    assert_eq!(checkpoints.undo_write(&first.id).unwrap().unwrap().restored.written, ["a.css"]);
    assert_eq!((temp.read("a.css"), temp.read("b.css")), ("a\n".into(), "b2\n".into()));
    assert!(checkpoints.undo_write(&first.id).unwrap().is_none());
    assert_eq!(checkpoints.undo().unwrap().message, "b.css");
    assert!(checkpoints.undo().is_err());
    let other = checkpoints.create(&["a.css"], "by hand").unwrap().0;
    assert!(checkpoints.undo_write(&other.id).unwrap_err().to_string().contains("not a write"));
}

/// The state that is left when Ponte is killed: the write is known, but only one file has it.
#[test]
fn a_write_that_was_stopped_halfway_is_undone_first() {
    let temp = Temp::new("halfway");
    let checkpoints = temp.open();
    ["a.css", "b.css", "c.css"].iter().for_each(|path| temp.write(path, "old\n"));
    checkpoints.write(&[NewText { path: "c.css", before: "old\n", after: "new\n" }], "earlier").unwrap();
    let both = ["a.css", "b.css"].map(|path| NewText { path, before: "old\n", after: "new\n" });
    checkpoints.write(&both, "both").unwrap();
    temp.write("b.css", "old\n");
    let undone = checkpoints.undo().unwrap();
    assert_eq!((undone.message.as_str(), undone.restored.written), ("both", vec!["a.css".to_string()]));
    assert_eq!((temp.read("a.css"), temp.read("c.css")), ("old\n".into(), "new\n".into()));
    assert_eq!(checkpoints.undo().unwrap().message, "earlier");
}

/// The second file cannot be written, so the first one gets its old text back.
#[cfg(unix)]
#[test]
fn a_write_that_fails_leaves_nothing_behind() {
    use std::os::unix::fs::PermissionsExt;

    let temp = Temp::new("fails");
    let checkpoints = temp.open();
    temp.write("a.css", "old\n");
    temp.write("locked/b.css", "old\n");
    let folder = temp.root().join("locked");
    let lock = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    lock(0o500);
    // The administrator may write everywhere.
    if fs::write(folder.join("test"), "").is_ok() {
        fs::remove_file(folder.join("test")).unwrap();
        // A folder with the name of the temporary file is in the way then.
        fs::create_dir(folder.join(format!(".b.css.ponte-{}.tmp", std::process::id()))).unwrap();
    }
    let both = ["a.css", "locked/b.css"].map(|path| NewText { path, before: "old\n", after: "new\n" });
    let result = checkpoints.write(&both, "both");
    lock(0o700);
    assert!(result.is_err());
    assert_eq!((temp.read("a.css"), temp.read("locked/b.css")), ("old\n".into(), "old\n".into()));
    // The same text, written by someone else later, stays.
    temp.write("a.css", "new\n");
    assert!(checkpoints.undo().unwrap_err().to_string().contains("nothing to undo"));
}

/// Only Ponte writes down what was written and undone.
#[test]
fn the_name_of_a_checkpoint_is_not_taken_for_a_note() {
    let temp = Temp::new("names");
    let checkpoints = temp.open();
    temp.write("a.css", "old\n");
    let old = checkpoints.create(&["a.css"], "mine").unwrap().0.id;
    let id = checkpoints.write(&[NewText { path: "a.css", before: "old\n", after: "new\n" }], "write").unwrap().id;
    temp.write("other.css", "text\n");
    for name in [format!("Undid: {id}"), format!("\n Undoing: {id}"), format!("Wrote: x\n\nBefore: {old}")] {
        let why = checkpoints.create(&["other.css"], &name).unwrap_err().to_string();
        assert!(why.contains("choose another"), "{why}");
    }
    checkpoints.create(&["other.css"], "What I Undid: a lot").unwrap();
    assert_eq!(checkpoints.undo().unwrap().message, "write");
    assert_eq!(temp.read("a.css"), "old\n");
}

/// The same text was written again after the undo.
#[test]
fn a_write_that_was_undone_is_not_undone_again() {
    let temp = Temp::new("undone-again");
    let checkpoints = temp.open();
    temp.write("a.css", "old\n");
    let new = [NewText { path: "a.css", before: "old\n", after: "new\n" }];
    let first = checkpoints.write(&new, "first").unwrap().id;
    assert!(checkpoints.undo_write(&first).unwrap().is_some());
    checkpoints.write(&new, "second").unwrap();
    assert!(checkpoints.undo_write(&first).unwrap().is_none());
    assert_eq!(temp.read("a.css"), "new\n");
    assert_eq!(checkpoints.undo().unwrap().message, "second");
}

#[cfg(unix)]
#[test]
fn an_undo_keeps_the_right_to_execute() {
    use std::os::unix::fs::PermissionsExt;
    let temp = Temp::new("execute");
    let checkpoints = temp.open();
    temp.write("run.sh", "old\n");
    checkpoints.write(&[NewText { path: "run.sh", before: "old\n", after: "new\n" }], "write").unwrap();
    fs::set_permissions(temp.root().join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    checkpoints.undo().unwrap();
    assert_eq!(temp.read("run.sh"), "old\n");
    assert_eq!(fs::metadata(temp.root().join("run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
}

#[cfg(unix)]
#[test]
fn a_write_does_not_follow_links_and_does_not_write_a_file_twice() {
    let temp = Temp::new("refused");
    let checkpoints = temp.open();
    temp.write("real/a.css", "old\n");
    std::os::unix::fs::symlink(temp.root().join("real"), temp.root().join("link")).unwrap();
    let new = |path, after| NewText { path, before: "old\n", after };
    assert!(checkpoints.write(&[new("link/a.css", "new\n")], "link").is_err());
    assert!(checkpoints.write(&[new("real/a.css", "one\n"), new("real/a.css", "two\n")], "twice").is_err());
    assert_eq!(temp.read("real/a.css"), "old\n");
    assert!(checkpoints.undo().is_err());
}

/// `Document::save` holds a lock on the folder from its check to its rename.
#[cfg(unix)]
#[test]
fn a_restore_waits_for_a_save_and_keeps_it() {
    let temp = Temp::new("saving");
    let checkpoints = temp.open();
    temp.write("a.ponte", "old\n");
    // One file is written by the restore, the other one removed.
    for path in ["a.ponte", "new.ponte"] {
        let id = checkpoints.create(&[path], "mine").unwrap().0.id;
        temp.write(path, "newer\n");
        let saving = fs::File::open(temp.root()).unwrap();
        saving.lock().unwrap();
        std::thread::scope(|threads| {
            let restoring = threads.spawn(|| temp.open().restore(&id));
            std::thread::sleep(std::time::Duration::from_millis(500));
            let is_waiting = !restoring.is_finished();
            temp.write(path, "saved in the meantime\n");
            drop(saving);
            let result = restoring.join().unwrap();
            assert!(is_waiting, "{path}: {result:?}");
            assert!(result.unwrap_err().to_string().contains("changed in the meantime"));
        });
        assert_eq!(temp.read(path), "saved in the meantime\n");
        let left = fs::read_dir(temp.root()).unwrap().filter(|e| e.as_ref().unwrap().path().extension().unwrap() == "tmp");
        assert_eq!(left.count(), 0);
        // Nobody saves now.
        let done = checkpoints.restore(&id).unwrap();
        assert_eq!(done.written.len() + done.removed.len(), 1);
    }
    assert_eq!(temp.read("a.ponte"), "old\n");
    assert!(!temp.root().join("new.ponte").exists());
}

#[test]
fn notes_of_writes_are_kept() {
    let t = Temp::new("notes");
    t.write("a.css", "0");
    let checkpoints = t.open();
    assert!(checkpoints.notes().unwrap().is_empty());
    let write = |before: &str, after: &str, note: Option<&str>| {
        checkpoints.write_with_note(&[NewText { path: "a.css", before, after }], "a", note).unwrap().id
    };
    write("0", "1", Some("first\nwith ü and a line\n"));
    write("1", "2", None);
    let third = write("2", "3", Some(""));
    write("3", "4", Some("fourth"));
    checkpoints.create(&["a.css"], "mine").unwrap();
    // The files of a write are the same with and without a note.
    assert_eq!(checkpoints.files(&third).unwrap().0, ["a.css"]);
    let notes = || -> Vec<_> { t.open().notes().unwrap().into_iter().map(|n| (n.text, n.is_undone)).collect() };
    let first = "first\nwith ü and a line\n".to_string();
    assert_eq!(notes(), [(first.clone(), false), (String::new(), false), ("fourth".into(), false)]);
    checkpoints.undo().unwrap();
    checkpoints.undo().unwrap();
    assert_eq!(notes(), [(first, false), (String::new(), true), ("fourth".into(), true)]);
}
