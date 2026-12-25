//! Every command that reads a design takes a `.ponte` document, too.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use common::design::{write_fig, Node};
use ponte_core::{Edit, Guid, LayerKind, NewLayer};
use ponte_doc::Document;
use ponte_fig::FIRST_PAGE;
use ponte_render::SkiaTextMeasurer;

const CODE: &str = r#"export const Pay = () => (
  <div>
    <p>Pay with your card</p>
    <p>Your order is ready</p>
  </div>
);
"#;

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Folder {
    /// With `edited.ponte` for a `.fig`, and `new.ponte` without one. Returns a layer of each.
    fn new(name: &str) -> (Self, [(&'static str, Guid); 2]) {
        let dir = std::env::temp_dir().join(format!("ponte-document-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("repo")).unwrap();
        fs::write(dir.join("repo/Pay.jsx"), CODE).unwrap();
        let guid = |local_id| Guid { session_id: 1, local_id };
        write_fig(&dir.join("design.fig"), vec![
            Node::new(1, None, "CANVAS"),
            Node::new(2, Some(1), "FRAME").pair("size", 100.0, 40.0),
            Node::new(3, Some(2), "TEXT").pair("size", 80.0, 20.0).text("Pay with your card"),
            Node::new(4, Some(2), "TEXT").pair("size", 80.0, 20.0).text("Your order is ready"),
        ]);
        let open = |file: &str| Document::open(&dir.join(file), None, Box::new(SkiaTextMeasurer)).unwrap().document;
        let mut edited = open("design.fig");
        edited.edit(&Edit::Name { guid: guid(2), name: "Checkout".into() }).unwrap();
        edited.edit(&Edit::Resize { guid: guid(2), width: 240.0, height: 80.0 }).unwrap();
        for (layer, text) in [(3, "Pay at the door"), (4, "Come and get it")] {
            edited.edit(&Edit::Text { guid: guid(layer), text: text.into() }).unwrap();
        }
        edited.save(&dir.join("edited.ponte")).unwrap();

        let mut new = Document::blank(None, Box::new(SkiaTextMeasurer));
        let layer = NewLayer { width: Some(240.0), height: Some(80.0), ..NewLayer::new(LayerKind::Frame) };
        let layer = NewLayer { name: Some("Checkout".into()), ..layer };
        let made = new.new_guid();
        new.edit(&Edit::Create { guid: made, parent: FIRST_PAGE, index: None, layer }).unwrap();
        new.save(&dir.join("new.ponte")).unwrap();
        (Self(dir), [("edited.ponte", guid(2)), ("new.ponte", made)])
    }

    fn run(&self, args: &str) -> (bool, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ponte"));
        command.current_dir(&self.0).env("PONTE_DATA_DIR", self.0.join("data")).args(args.split(' '));
        let out = command.output().unwrap();
        (out.status.success(), String::from_utf8([out.stdout, out.stderr].concat()).unwrap())
    }
}

#[test]
fn a_document_is_read_with_its_edits() {
    let (folder, documents) = Folder::new("fig");
    for (file, layer) in documents {
        for (command, expected) in [
            (format!("fig summary {file}"), "1 pages"),
            (format!("fig outline {file}"), "Checkout"),
            (format!("fig inspect {file} {layer}"), "Checkout"),
            (format!("fig render {file} {layer} --out {file}.png"), "Rendered 240x80"),
            (format!("fig measure {file} {layer} {layer}"), "240"),
            (format!("fig export-svg {file} {layer}"), "240"),
            (format!("fig export-evidence {file}"), "schemaVersion"),
            (format!("fig layout-check {file}"), "0"),
            (format!("fig lint {file}"), ""),
            (format!("fig diff {file} {file}"), "{"),
        ] {
            let (is_ok, text) = folder.run(&command);
            assert!(is_ok && text.contains(expected), "ponte {command}: {text}");
        }
        // These get as far as looking for the component.
        let (_, text) = folder.run(&format!("live variants {file} --node {layer}"));
        assert!(text.contains("component") && !text.contains("Zip"), "{text}");
    }
    // What was changed since the .fig.
    let (is_ok, text) = folder.run("fig diff design.fig edited.ponte");
    assert!(is_ok && text.contains("Checkout"), "{text}");
}

#[test]
fn the_code_gets_the_edits_of_a_document() {
    let (folder, _) = Folder::new("code");
    let (is_ok, text) = folder.run("code change edited.ponte --repo repo --node 1:2");
    let first = "-    <p>Pay with your card</p>\n+    <p>Pay at the door</p>\n";
    let second = "-    <p>Your order is ready</p>\n+    <p>Come and get it</p>\n";
    assert!(is_ok && text.contains(&format!("{first}{second}")), "{text}");
    // Found as the code still has it.
    let (is_ok, text) = folder.run("code places edited.ponte --repo repo --node 1:2");
    assert!(is_ok && text.contains("Pay.jsx:3") && text.contains("Pay with your card"), "{text}");
}

#[test]
fn a_document_for_an_older_export_is_refused() {
    let (folder, _) = Folder::new("old");
    write_fig(&folder.0.join("design.fig"), vec![Node::new(1, None, "CANVAS")]);
    let (is_ok, text) = folder.run("fig outline edited.ponte");
    assert!(!is_ok && text.contains("the design changed since the edits were saved"), "{text}");
    // The command has no option for it, so the hint names the app, which does this.
    assert!(text.contains("open the document in the Ponte app, choose the .fig there and save"), "{text}");
    let (file, fig) = (folder.0.join("edited.ponte"), folder.0.join("design.fig"));
    let mut document = Document::open(&file, Some(&fig), Box::new(SkiaTextMeasurer)).unwrap().document;
    document.keep_new_export();
    document.save(&file).unwrap();
    let (is_ok, text) = folder.run("fig outline edited.ponte");
    assert!(is_ok, "{text}");
}
