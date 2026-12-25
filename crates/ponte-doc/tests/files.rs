//! Saving and opening `.ponte` files next to a synthetic `.fig`.

mod common;
#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::fs;
use std::path::{Path, PathBuf};

use common::{assert_same, id, rect, state, Mono};
use fig::design::{write_fig, Node};
use ponte_core::{Color, LayerKind, NewLayer, Paint, PonteError};
use ponte_doc::{Document, Edit, Opened};
use ponte_fig::FIRST_PAGE;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-doc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("edits")).unwrap();
        write_fig(&dir.join("design.fig"), design(100.0));
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn design(width: f32) -> Vec<Node> {
    vec![
        Node::new(1, None, "CANVAS"),
        Node::new(2, Some(1), "FRAME")
            .pair("size", width, 40.0)
            .name("stackMode", "HORIZONTAL")
            .name("stackPrimarySizing", "RESIZE_TO_FIT"),
        Node::new(3, Some(2), "FRAME").pair("size", 60.0, 40.0),
        Node::new(4, Some(2), "FRAME").pair("size", 40.0, 40.0),
    ]
}

fn open(path: &Path) -> Result<Opened, PonteError> {
    Document::open(path, None, Box::new(Mono))
}

fn edited(path: &Path) -> Document {
    let mut doc = open(path).unwrap().document;
    let red = Paint::Solid {
        color: Color::new(0.9, 0.1, 0.123_456_79, 1.0),
        opacity: 0.3,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    };
    for edit in [
        Edit::Resize { guid: id(3), width: 81.3, height: 40.0 },
        Edit::Reorder { guid: id(3), index: 1 },
        Edit::Spacing { guid: id(2), spacing: 7.1 },
        Edit::Fills { guid: id(4), fills: vec![red] },
    ] {
        assert!(doc.edit(&edit).unwrap());
    }
    doc
}

#[test]
fn a_saved_document_opens_the_same() {
    let dir = Folder::new("roundtrip");
    let mut doc = edited(&dir.path("design.fig"));
    let original = fs::read(dir.path("design.fig")).unwrap();
    let path = dir.path("edits/mine.ponte");
    assert!(doc.has_unsaved_changes());
    doc.save(&path).unwrap();
    assert!(!doc.has_unsaved_changes());

    let mut again = open(&path).unwrap();
    assert!(again.missing.is_empty() && !again.document.has_unsaved_changes());
    assert_same(&state(&again.document), &state(&doc));

    // Saving again writes the same bytes, and neither save touches the design.
    let first = fs::read_to_string(&path).unwrap();
    again.document.save(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), first);
    assert_eq!(fs::read(dir.path("design.fig")).unwrap(), original);
    assert!(first.contains("\"../design.fig\""), "the path is relative: {first}");
    let files = fs::read_dir(dir.path("edits")).unwrap().count();
    assert_eq!(files, 1, "no temporary file is left behind");
}

#[test]
fn only_differences_are_written() {
    let dir = Folder::new("minimal");
    let mut doc = open(&dir.path("design.fig")).unwrap().document;
    doc.edit(&Edit::Opacity { guid: id(3), opacity: 0.5 }).unwrap();
    doc.edit(&Edit::Opacity { guid: id(4), opacity: 0.5 }).unwrap();
    doc.edit(&Edit::Opacity { guid: id(4), opacity: 1.0 }).unwrap();
    let path = doc.default_path().unwrap();
    assert_eq!(path.file_name().unwrap(), "design.ponte");
    doc.save(&path).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("\"1:3\"") && !saved.contains("\"1:4\"") && !saved.contains("width"));
}

#[test]
fn saving_never_replaces_an_unrelated_file() {
    let dir = Folder::new("overwrite");
    let mut doc = edited(&dir.path("design.fig"));
    fs::write(dir.path("design.ponte"), "mine").unwrap();
    assert!(doc.save(&dir.path("design.ponte")).is_err());
    assert!(doc.save(&dir.path("design.fig")).is_err());
    assert_eq!(fs::read_to_string(dir.path("design.ponte")).unwrap(), "mine");
    assert_eq!(doc.default_path().unwrap(), fs::canonicalize(&dir.0).unwrap().join("design-2.ponte"));
}

#[test]
fn saving_never_replaces_changes_made_elsewhere() {
    let dir = Folder::new("elsewhere");
    let path = dir.path("mine.ponte");
    edited(&dir.path("design.fig")).save(&path).unwrap();
    let mut doc = open(&path).unwrap().document;
    let theirs = fs::read_to_string(&path).unwrap() + "\n";
    fs::write(&path, &theirs).unwrap();
    assert!(doc.save(&path).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), theirs);
    // Once the other version is out of the way, saving works again.
    fs::remove_file(&path).unwrap();
    doc.save(&path).unwrap();
    doc.save(&path).unwrap();
}

#[test]
fn numbers_that_do_not_fit_are_refused() {
    let dir = Folder::new("range");
    let path = dir.path("mine.ponte");
    edited(&dir.path("design.fig")).save(&path).unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("81.3"));
    fs::write(&path, saved.replace("81.3", "1e39")).unwrap();
    let error = open(&path).err().unwrap();
    assert!(error.to_string().contains("out of range"), "{error}");
}

#[test]
fn a_changed_design_must_be_named_explicitly() {
    let dir = Folder::new("changed");
    let path = dir.path("mine.ponte");
    edited(&dir.path("design.fig")).save(&path).unwrap();

    // The new export lacks layer 4.
    let mut nodes = design(60.0);
    nodes.pop();
    write_fig(&dir.path("design.fig"), nodes);
    let error = open(&path).err().unwrap();
    assert!(matches!(error, PonteError::Document(_)), "{error}");
    assert!(error.hint().unwrap().contains("--fig"));

    let fig = dir.path("design.fig");
    let mut opened = Document::open(&path, Some(&fig), Box::new(Mono)).unwrap();
    assert_eq!(opened.missing, [id(4)]);
    assert_eq!(rect(&opened.document, 3)[2], 81.3);
    opened.document.save(&path).unwrap();
    assert!(fs::read_to_string(&path).unwrap().contains("\"1:4\""), "its edits are kept");
    assert_eq!(open(&path).unwrap().missing, [id(4)]);
}

#[test]
fn damaged_files_are_refused() {
    let dir = Folder::new("damaged");
    let path = dir.path("mine.ponte");
    edited(&dir.path("design.fig")).save(&path).unwrap();
    let good = fs::read_to_string(&path).unwrap();
    for bad in [
        String::new(),
        good[..good.len() / 2].to_string(),
        good.replace("\"version\": 1", "\"version\": 3"),
        good.replace("\"version\": 1", "\"version\": 6"),
        good.replace("\"format\": \"ponte\"", "\"format\": \"other\""),
        good.replace("\"width\"", "\"widht\""),
        good.replace("design.fig", "gone.fig"),
    ] {
        assert_ne!(bad, good);
        fs::write(&path, &bad).unwrap();
        let error = open(&path).err().unwrap();
        assert!(matches!(error, PonteError::Document(_)), "{error}");
    }
    // Values that cannot be drawn are corrected.
    fs::write(&path, good.replace("\"width\": 81.3", "\"width\": -5")).unwrap();
    assert_eq!(rect(&open(&path).unwrap().document, 3)[2], 0.0);
}

#[test]
fn a_design_can_start_from_an_empty_page() {
    let dir = Folder::new("blank");
    let path = dir.path("edits/Mine.ponte");
    let mut doc = Document::blank(None, Box::new(Mono));
    assert_eq!((doc.default_path(), doc.has_unsaved_changes()), (None, false));
    let (frame, text) = (doc.new_guid(), doc.new_guid());
    let layer = NewLayer { x: 5.0, y: 6.0, width: Some(300.0), height: Some(200.0), ..NewLayer::new(LayerKind::Frame) };
    doc.edit(&Edit::Create { guid: frame, parent: FIRST_PAGE, index: None, layer }).unwrap();
    let layer = NewLayer { text: Some("Hello".into()), ..NewLayer::new(LayerKind::Text) };
    doc.edit(&Edit::Create { guid: text, parent: frame, index: None, layer }).unwrap();
    doc.save(&path).unwrap();
    assert!(!doc.has_unsaved_changes());
    assert_eq!(doc.meta.file_name.as_deref(), Some("Mine"));

    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("\"version\": 3") && !saved.contains("source"), "{saved}");
    assert_eq!(Document::design_of(&path).unwrap(), None);
    let opened = open(&path).unwrap();
    assert!(opened.missing.is_empty() && !opened.new_export && opened.document.has_no_fig());
    assert_same(&state(&opened.document), &state(&doc));

    // Another program goes on with it, which names no .fig.
    let mut other = Document::open_with_edits(&path, &path, false, Box::new(Mono)).unwrap().document;
    other.edit(&Edit::Text { guid: text, text: "Bye".into() }).unwrap();
    other.save(&path).unwrap();
    assert!(doc.changed_on_disk().unwrap());
    doc.reload().unwrap();
    assert_same(&state(&doc), &state(&other));

    // No .fig can be given for it, and its file is not one for a .fig.
    assert!(Document::open(&path, Some(&dir.path("design.fig")), Box::new(Mono)).is_err());
    let saved = fs::read_to_string(&path).unwrap();
    for version in [1, 2] {
        fs::write(&path, saved.replace("\"version\": 3", &format!("\"version\": {version}"))).unwrap();
        assert!(open(&path).is_err());
    }
}

#[test]
fn a_new_design_waits_for_its_file() {
    let dir = Folder::new("blank-file");
    let path = dir.path("new.ponte");
    let mut doc = Document::blank(Some(&path), Box::new(Mono));
    assert_eq!(doc.default_path(), Some(path.clone()));
    assert!(!path.exists() && !doc.changed_on_disk().unwrap());
    doc.save(&path).unwrap();
    assert!(open(&path).unwrap().document.has_no_fig());
    // A file that somebody else made meanwhile stays.
    let mut late = Document::blank(Some(&path), Box::new(Mono));
    assert!(late.save(&path).is_err());
}

#[test]
fn a_document_says_itself_which_design_it_is_for() {
    let dir = Folder::new("itself");
    let path = dir.path("edits/mine.ponte");
    edited(&dir.path("design.fig")).save(&path).unwrap();
    let open = |accept| Document::open_with_edits(&path, &path, accept, Box::new(Mono));
    assert!(!open(false).unwrap().new_export);
    write_fig(&dir.path("design.fig"), design(140.0));
    assert!(ponte_doc::is_design_changed(&open(false).err().unwrap()));
    assert!(open(true).unwrap().new_export);
}

#[test]
fn edits_start_in_a_file_that_does_not_exist_yet() {
    let dir = Folder::new("with-edits");
    let (fig, path) = (dir.path("design.fig"), dir.path("edits/new.ponte"));
    let open = || Document::open_with_edits(&fig, &path, false, Box::new(Mono));
    let mut first = open().unwrap().document;
    assert_eq!(first.path(), Some(path.as_path()));
    assert!(!path.exists());
    first.edit(&Edit::Spacing { guid: id(2), spacing: 9.0 }).unwrap();
    first.save(&path).unwrap();
    assert_same(&state(&open().unwrap().document), &state(&first));

    assert!(Document::open_with_edits(&path, &fig, false, Box::new(Mono)).is_err());
}

/// The same place, starting from the folder that the tests run in.
fn from_here(path: &Path) -> PathBuf {
    let here = std::env::current_dir().unwrap();
    let up: PathBuf = here.ancestors().skip(1).map(|_| "..").collect();
    up.join(path.strip_prefix("/").unwrap())
}

#[cfg(unix)]
#[test]
fn a_document_is_the_same_however_its_path_is_written() {
    let dir = Folder::new("same");
    let path = dir.path("edits/mine.ponte");
    let mut doc = edited(&dir.path("design.fig"));
    doc.save(&path).unwrap();
    edited(&dir.path("design.fig")).save(&dir.path("edits/other.ponte")).unwrap();
    std::os::unix::fs::symlink(dir.path("edits"), dir.path("link")).unwrap();
    std::os::unix::fs::symlink(&path, dir.path("mine.ponte")).unwrap();
    let ways = [
        path.clone(),
        from_here(&path),
        dir.path("edits/../edits/./mine.ponte"),
        dir.path("link/mine.ponte"),
        dir.path("mine.ponte"),
    ];
    let open = |fig: &Path, path: &Path| Document::open_with_edits(fig, path, false, Box::new(Mono));
    for (fig, path) in ways.iter().flat_map(|fig| ways.iter().map(move |path| (fig, path))) {
        let opened = open(fig, path).unwrap_or_else(|e| panic!("{} and {}: {e}", fig.display(), path.display()));
        assert_same(&state(&opened.document), &state(&doc));
    }
    // Edits of another document, or one that is not there, are still refused.
    for name in ["edits/other.ponte", "edits/gone.ponte"] {
        assert!(open(&dir.path(name), &path).is_err() && open(&path, &dir.path(name)).is_err(), "{name}");
    }
    assert!(open(&dir.path("edits/gone.ponte"), &from_here(&dir.path("edits/gone.ponte"))).is_err());
}

#[test]
fn a_frame_keeps_its_height_when_the_file_has_no_padding_below() {
    let dir = Folder::new("no-padding-below");
    let fig = dir.path("list.fig");
    let row = |id, height| Node::new(id, Some(2), "FRAME").pair("size", 968.0, height).name("stackChildAlignSelf", "STRETCH");
    let list = Node::new(2, Some(1), "FRAME").pair("size", 1128.0, 222.0).name("stackMode", "VERTICAL");
    let list = list.float("stackSpacing", 64.0).padding(96.0, 80.0, 0.0, 80.0);
    write_fig(&fig, vec![Node::new(1, None, "CANVAS"), list, row(3, 60.0), row(4, 2.0)]);
    let mut doc = open(&fig).unwrap().document;
    for (spacing, height) in [(70.0, 228.0), (64.0, 222.0)] {
        doc.edit(&Edit::Spacing { guid: id(2), spacing }).unwrap();
        let list = doc.get_node(&id(2)).unwrap();
        assert_eq!([list.width, list.height], [1128.0, height]);
    }
    assert_eq!(rect(&doc, 4), [80.0, 220.0, 968.0, 2.0]);
}

#[test]
fn reloading_tells_when_a_component_changed() {
    let dir = Folder::new("reload-component");
    let (fig, path) = (dir.path("component.fig"), dir.path("edits/component.ponte"));
    write_fig(&fig, vec![
        Node::new(1, None, "CANVAS"),
        Node::new(2, Some(1), "SYMBOL").pair("size", 40.0, 40.0),
    ]);
    let open = || Document::open_with_edits(&fig, &path, false, Box::new(Mono)).unwrap().document;
    let (mut ours, mut theirs) = (open(), open());
    theirs.edit(&Edit::Opacity { guid: id(2), opacity: 0.5 }).unwrap();
    theirs.save(&path).unwrap();
    ours.reload().unwrap();
    let edited = ours.component_changes();
    assert_ne!(edited, 0);

    // Taken back.
    theirs.undo();
    theirs.save(&path).unwrap();
    ours.reload().unwrap();
    assert_ne!(ours.component_changes(), edited);
}

#[test]
fn reloading_follows_the_file() {
    let dir = Folder::new("reload");
    let (fig, path) = (dir.path("design.fig"), dir.path("edits/a.ponte"));
    let open = || Document::open_with_edits(&fig, &path, false, Box::new(Mono)).unwrap().document;
    let mut ours = open();
    let original = state(&ours);
    assert!(!ours.changed_on_disk().unwrap());

    // Someone else creates the file.
    let mut theirs = open();
    theirs.edit(&Edit::Resize { guid: id(3), width: 90.0, height: 40.0 }).unwrap();
    theirs.save(&path).unwrap();
    ours.edit(&Edit::Spacing { guid: id(2), spacing: 5.0 }).unwrap();
    assert!(ours.changed_on_disk().unwrap());
    assert!(ours.save(&path).is_err());
    assert_eq!(ours.reload().unwrap(), []);
    assert_same(&state(&ours), &state(&theirs));
    assert!(!ours.changed_on_disk().unwrap() && !ours.has_unsaved_changes() && !ours.can_undo());

    assert_eq!(ours.component_changes(), 0, "no component was edited");

    // A broken file changes nothing.
    let good = fs::read(&path).unwrap();
    fs::write(&path, "{").unwrap();
    assert!(ours.reload().is_err());
    assert_same(&state(&ours), &state(&theirs));
    fs::write(&path, good).unwrap();

    // Without the file, this may be the only copy: the edits stay, and saving writes it again.
    fs::remove_file(&path).unwrap();
    assert!(ours.changed_on_disk().unwrap());
    ours.reload().unwrap();
    assert_same(&state(&ours), &state(&theirs));
    assert!(ours.file_missing() && ours.has_unsaved_changes() && !ours.has_unsaved_edits());
    assert!(!ours.changed_on_disk().unwrap());
    ours.save(&path).unwrap();
    assert!(!ours.file_missing() && !ours.has_unsaved_changes());
    assert_same(&state(&open()), &state(&theirs));

    // A file that comes back as it was keeps the undo history.
    ours.edit(&Edit::Spacing { guid: id(2), spacing: 6.0 }).unwrap();
    ours.save(&path).unwrap();
    let aside = dir.path("edits/aside");
    fs::rename(&path, &aside).unwrap();
    ours.reload().unwrap();
    fs::rename(&aside, &path).unwrap();
    assert!(ours.changed_on_disk().unwrap());
    ours.reload().unwrap();
    assert!(!ours.file_missing() && !ours.has_unsaved_changes() && ours.can_undo());

    // One that comes back different is followed, here the original design.
    fs::remove_file(&path).unwrap();
    ours.reload().unwrap();
    let mut empty = Document::open_with_edits(&fig, &path, false, Box::new(Mono)).unwrap().document;
    empty.save(&path).unwrap();
    assert!(ours.changed_on_disk().unwrap());
    ours.reload().unwrap();
    assert!(!ours.file_missing() && !ours.can_undo());
    assert_same(&state(&ours), &original);
    ours.edit(&Edit::Spacing { guid: id(2), spacing: 5.0 }).unwrap();
    assert_eq!(ours.changed_layers(1).into_iter().collect::<Vec<_>>(), [id(2), id(4)]);
    ours.save(&path).unwrap();
    assert_same(&state(&open()), &state(&ours));
}

#[test]
fn edits_of_another_design_are_refused() {
    let (ours, theirs) = (Folder::new("ours"), Folder::new("theirs"));
    let path = ours.path("a.ponte");
    let open = |fig: &std::path::Path, accept| {
        Document::open_with_edits(fig, &path, accept, Box::new(Mono))
    };
    let mut first = open(&ours.path("design.fig"), false).unwrap().document;
    first.edit(&Edit::Spacing { guid: id(2), spacing: 9.0 }).unwrap();
    first.save(&path).unwrap();
    // Say that the edits were saved for other design data.
    let text = fs::read_to_string(&path).unwrap();
    let at = text.find("canvas_crc32").unwrap() + "canvas_crc32\": \"".len();
    let mut changed = text.clone();
    changed.replace_range(at..at + 8, if &text[at..at + 8] == "00000000" { "11111111" } else { "00000000" });
    fs::write(&path, changed).unwrap();

    let fig = theirs.path("design.fig");
    let refused = open(&fig, false).err().unwrap().to_string();
    assert!(refused.contains("changed since"), "{refused}");
    assert!(open(&fig, true).unwrap().new_export);
}

#[cfg(unix)]
#[test]
fn saving_waits_for_whoever_is_saving() {
    let dir = Folder::new("locked");
    let path = dir.path("a.ponte");
    let mut doc = Document::open_with_edits(&dir.path("design.fig"), &path, false, Box::new(Mono))
        .unwrap()
        .document;
    doc.edit(&Edit::Spacing { guid: id(2), spacing: 9.0 }).unwrap();
    let other = fs::File::open(path.parent().unwrap()).unwrap();
    other.lock().unwrap();
    let saving = std::thread::spawn({
        let path = path.clone();
        move || doc.save(&path)
    });
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(!saving.is_finished() && !path.exists());
    drop(other);
    saving.join().unwrap().unwrap();
    assert!(path.exists());
}

#[cfg(unix)]
#[test]
fn saving_keeps_links_and_permissions() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = Folder::new("links");
    let (fig, path) = (dir.path("design.fig"), dir.path("edits/a.ponte"));
    let open = |path: &std::path::Path| {
        Document::open_with_edits(&fig, path, false, Box::new(Mono)).unwrap().document
    };
    let mut doc = open(&path);
    doc.edit(&Edit::Spacing { guid: id(2), spacing: 9.0 }).unwrap();
    doc.save(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let link = dir.path("edits/link.ponte");
    symlink(&path, &link).unwrap();

    let mut doc = open(&link);
    assert_eq!(doc.path(), Some(fs::canonicalize(&path).unwrap().as_path()));
    doc.edit(&Edit::Spacing { guid: id(2), spacing: 5.0 }).unwrap();
    doc.save(&link).unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_same(&state(&open(&path)), &state(&doc));
}

#[test]
fn lengths_that_would_add_up_to_infinity_are_refused() {
    let dir = Folder::new("huge");
    let mut doc = Document::open_with_edits(&dir.path("design.fig"), &dir.path("a.ponte"), false, Box::new(Mono))
        .unwrap()
        .document;
    assert!(doc.edit(&Edit::Spacing { guid: id(2), spacing: 3.4e38 }).is_err());
    assert!(doc.edit(&Edit::Resize { guid: id(3), width: 2e6, height: 40.0 }).is_err());
    assert!(!doc.can_undo());
}

#[test]
fn a_conflict_and_a_new_export_can_be_told_apart() {
    let dir = Folder::new("conflict");
    let (fig, path) = (dir.path("design.fig"), dir.path("edits/a.ponte"));
    let mut doc = Document::open_with_edits(&fig, &path, false, Box::new(Mono)).unwrap().document;
    assert!(!doc.changed_by_another().unwrap());
    doc.edit(&Edit::Spacing { guid: id(2), spacing: 9.0 }).unwrap();
    doc.save(&path).unwrap();
    assert!(!doc.changed_by_another().unwrap());
    assert_eq!(fs::canonicalize(Document::design_of(&path).unwrap().unwrap()).unwrap(), fs::canonicalize(&fig).unwrap());

    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{text}\n")).unwrap();
    assert!(doc.changed_by_another().unwrap());
    fs::remove_file(&path).unwrap();
    assert!(!doc.changed_by_another().unwrap());

    doc.keep_new_export();
    assert!(doc.has_unsaved_changes() && !doc.has_unsaved_edits());
    doc.save(&path).unwrap();
    assert!(!doc.has_unsaved_changes());
}

#[test]
fn a_copy_with_a_size_of_its_own_is_told_apart_in_the_file() {
    let dir = Folder::new("own-size");
    let (fig, path) = (dir.path("design.fig"), dir.path("mine.ponte"));
    let design = |width| {
        vec![
            Node::new(1, None, "CANVAS"),
            Node::new(2, Some(1), "SYMBOL").pair("size", 100.0, 100.0),
            Node::new(10, Some(1), "INSTANCE").pair("size", width, 100.0).copy_of(2, &[]),
            Node::new(11, Some(1), "INSTANCE").pair("size", 100.0, 100.0).copy_of(2, &[]),
        ]
    };
    write_fig(&fig, design(200.0));
    let resize = |n, width| Edit::Resize { guid: id(n), width, height: 100.0 };
    let widths = |doc: &Document| [10, 11].map(|n| rect(doc, n)[2]);
    let mut doc = open(&fig).unwrap().document;
    doc.edit(&resize(2, 150.0)).unwrap();
    doc.save(&path).unwrap();
    let saved = || fs::read_to_string(&path).unwrap();
    assert!(saved().contains("\"version\": 1") && !saved().contains("own_size"), "{}", saved());
    doc.edit(&resize(2, 200.0)).unwrap();
    doc.save(&path).unwrap();
    assert!(saved().contains("\"version\": 5") && saved().matches("own_size").count() == 1, "{}", saved());

    let mut opened = open(&path).unwrap().document;
    opened.edit(&resize(2, 150.0)).unwrap();
    assert_eq!(widths(&opened), [200.0, 150.0]);
    // Reloading reads it again, and takes the edits back with what they said about it.
    opened.reload().unwrap();
    opened.edit(&resize(2, 160.0)).unwrap();
    assert_eq!(widths(&opened), [200.0, 160.0]);

    let whole = saved();
    fs::write(&path, whole.replace("\"version\": 5", "\"version\": 4")).unwrap();
    let error = open(&path).err().unwrap().to_string();
    assert!(error.contains("need version 5"), "{error}");

    // In another export the copy has another size, so there is nothing to remember.
    write_fig(&fig, design(300.0));
    fs::write(&path, whole).unwrap();
    let mut newer = Document::open(&path, Some(&fig), Box::new(Mono)).unwrap().document;
    assert_eq!(widths(&newer), [300.0, 200.0]);
    newer.save(&path).unwrap();
    assert!(!saved().contains("own_size"), "{}", saved());
}

#[test]
fn edits_reach_copies_of_another_size_and_are_saved_with_them() {
    let dir = Folder::new("resized-copies");
    let design = vec![
        Node::new(1, None, "CANVAS"),
        // Copies 10 and 11 are wider and scaled. The file does not say where their layer is.
        Node::new(2, Some(1), "SYMBOL").pair("size", 100.0, 100.0),
        Node::new(3, Some(2), "FRAME").pair("size", 40.0, 40.0).name("horizontalConstraint", "STRETCH"),
        Node::new(10, Some(1), "INSTANCE").pair("size", 200.0, 100.0).copy_of(2, &[]),
        Node::new(11, Some(1), "INSTANCE").pair("size", 50.0, 50.0).scaled_copy_of(2, 0.5),
        // Copy 12 hugs a box and a text of its own.
        Node::new(5, Some(1), "SYMBOL")
            .pair("size", 90.0, 20.0)
            .name("stackMode", "HORIZONTAL")
            .name("stackPrimarySizing", "RESIZE_TO_FIT"),
        Node::new(6, Some(5), "FRAME").pair("size", 40.0, 20.0),
        Node::new(7, Some(5), "TEXT").pair("size", 50.0, 20.0).text("Hello").name("textAutoResize", "WIDTH_AND_HEIGHT"),
        Node::new(12, Some(1), "INSTANCE").pair("size", 60.0, 20.0).copy_of(5, &[(7, "Hi")]),
    ];
    write_fig(&dir.path("design.fig"), design);
    let mut doc = open(&dir.path("design.fig")).unwrap().document;
    let before = state(&doc);
    let resize = |n, width, height| Edit::Resize { guid: id(n), width, height };
    doc.edit(&resize(3, 60.0, 30.0)).unwrap();
    doc.edit(&resize(6, 55.0, 20.0)).unwrap();
    let inside = |doc: &Document, n| {
        let o = &doc.get_node(&id(n)).unwrap().derived_symbol_data[0];
        (o.width, o.height)
    };
    // The height is the component's own in the wider copy.
    assert_eq!(inside(&doc, 10), (Some(160.0), None));
    assert_eq!(inside(&doc, 11), (Some(30.0), Some(15.0)));
    assert_eq!(rect(&doc, 12)[2], 75.0);

    let path = dir.path("edits/mine.ponte");
    doc.save(&path).unwrap();
    assert_same(&state(&open(&path).unwrap().document), &state(&doc));
    doc.undo();
    doc.undo();
    assert_same(&state(&doc), &before);
}
