//! Propose, apply and undo on a synthetic design.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;
#[path = "../../ponte-doc/tests/common/mod.rs"]
mod doc;

use std::fs;
use std::path::PathBuf;

use fig::design::{write_fig, Node};
use doc::{hug, id, random_setting, row, Doc, Mono};
use ponte_agent::{manifest, parse_edits, review, Review, Session, MAX_EDITS};
use ponte_code::DesignSystemWorkspace;
use ponte_core::{DesignToken, Edit, Paint, PonteError, SizeSettings, Sizing, TokenCategory, TokenTier};
use ponte_doc::Document;
use ponte_lint::{lint_edit, Rule, Severity};
use serde_json::json;

struct Setup {
    dir: PathBuf,
    doc: Document,
    session: Session,
    ws: DesignSystemWorkspace,
}

impl Setup {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-agent-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // A row that hugs two boxes, in a frame that is just wide enough.
        write_fig(
            &dir.join("design.fig"),
            vec![
                Node::new(1, None, "CANVAS"),
                Node::new(5, Some(1), "FRAME")
                    .pair("size", 120.0, 60.0)
                    .name("stackMode", "VERTICAL")
                    .name("stackPrimarySizing", "FIXED"),
                Node::new(2, Some(5), "FRAME")
                    .pair("size", 100.0, 40.0)
                    .name("stackMode", "HORIZONTAL")
                    .name("stackPrimarySizing", "RESIZE_TO_FIT"),
                Node::new(3, Some(2), "FRAME").pair("size", 60.0, 40.0),
                Node::new(4, Some(2), "FRAME").pair("size", 40.0, 40.0),
            ],
        );
        let session = Session::new(&dir.join("design.ponte"), &dir.join("store")).unwrap();
        let mut setup = Self {
            doc: open(&dir),
            dir,
            session,
            ws: DesignSystemWorkspace::new(),
        };
        setup.ws.tokens = vec![token("space.sm", 8.0), token("space.md", 16.0)];
        setup
    }

    fn propose(&mut self, edits: &[Edit]) -> Review {
        self.try_propose(edits).unwrap()
    }

    fn try_propose(&mut self, edits: &[Edit]) -> Result<Review, PonteError> {
        let fit = &mut |_: &_, _| None;
        self.session.propose(&mut self.doc, &self.ws, edits.to_vec(), "Wider\n row", fit)
    }

    fn file(&self) -> PathBuf {
        self.dir.join("design.ponte")
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn open(dir: &std::path::Path) -> Document {
    let (fig, file) = (dir.join("design.fig"), dir.join("design.ponte"));
    Document::open_with_edits(&fig, &file, false, Box::new(Mono)).unwrap().document
}

fn token(path: &str, px: f32) -> DesignToken {
    DesignToken {
        path: path.into(),
        css_var: Some(format!("--{}", path.replace('.', "-"))),
        tailwind_class: None,
        tier: TokenTier::Semantic,
        category: TokenCategory::Spacing,
        value: format!("{px}px"),
        description: None,
        usage: None,
        source: "test".into(),
    }
}

fn state(doc: &Document) -> String {
    format!("{:?}", doc.nodes)
}

fn spacing(spacing: f32) -> Edit {
    Edit::Spacing { guid: id(2), spacing }
}

#[test]
fn a_proposal_changes_nothing_until_it_is_applied() {
    let mut s = Setup::new("apply");
    let original = state(&s.doc);

    let review = s.propose(&[spacing(8.0)]);
    assert!(review.can_apply && review.edits.is_empty() && review.layout_findings.is_empty());
    assert_eq!(review.layers_total, 2);
    let row = &review.layers[0];
    assert_eq!((row.guid, row.before.width, row.after.unwrap().width), (id(2), 100.0, 108.0));
    assert_eq!(state(&s.doc), original);
    assert!(!s.file().exists());

    let applied = s.session.apply(&mut s.doc, review.proposal_id.as_deref().unwrap()).unwrap();
    assert_eq!(applied.checkpoint.message, "Before agent edit: Wider row");
    assert_eq!(applied.layers_changed, 2);
    assert_eq!(state(&open(&s.dir)), state(&s.doc));
    let changed = state(&s.doc);
    assert_ne!(changed, original);

    let id = s.propose(&[spacing(16.0)]).proposal_id.unwrap();
    s.session.apply(&mut s.doc, &id).unwrap();
    assert_eq!(s.session.undo(&mut s.doc, None).unwrap().remaining, 1);
    assert_eq!(state(&s.doc), changed);
    assert_eq!(state(&open(&s.dir)), changed);
    s.session.undo(&mut s.doc, None).unwrap();
    assert_eq!(state(&open(&s.dir)), original);
    assert!(s.session.undo(&mut s.doc, None).is_err());
}

#[test]
fn problems_are_reported_and_errors_refused() {
    let mut s = Setup::new("problems");
    let original = state(&s.doc);

    // Not a token, and now wider than the frame around it.
    let review = s.propose(&[spacing(30.0)]);
    assert!(review.can_apply);
    assert_eq!(review.edits[0].findings[0].rule, Rule::OffToken);
    assert!(matches!(review.layout_findings[0].rule, Rule::Overflow | Rule::Clipped));
    assert_eq!(review.layout_findings_total, review.layout_findings.len());

    // The edits after a broken one are checked too.
    let review = s.propose(&[
        Edit::Text { guid: id(3), text: "x".into() },
        Edit::Opacity { guid: id(9), opacity: 1.0 },
        spacing(8.0),
        spacing(-1.0),
    ]);
    assert!(!review.can_apply && review.proposal_id.is_none());
    let rules: Vec<_> = review.edits.iter().map(|e| (e.index, e.findings[0].rule)).collect();
    assert_eq!(rules[..2], [(0, Rule::NotApplicable), (1, Rule::UnknownLayer)]);

    // Nothing would change.
    let review = s.propose(&[spacing(0.0)]);
    assert!(!review.can_apply);
    assert_eq!(review.edits[0].findings[0].rule, Rule::NoEffect);

    assert!(s.try_propose(&[]).is_err());
    assert!(s.try_propose(&vec![spacing(8.0); MAX_EDITS + 1]).is_err());
    assert_eq!(state(&s.doc), original);
}

#[test]
fn a_proposal_is_only_valid_for_the_design_it_was_checked_on() {
    let mut s = Setup::new("stale");
    let first = s.propose(&[spacing(8.0)]).proposal_id.unwrap();
    let second = s.propose(&[spacing(16.0)]).proposal_id.unwrap();
    s.session.apply(&mut s.doc, &first).unwrap();
    let e = s.session.apply(&mut s.doc, &second).unwrap_err().to_string();
    assert!(e.contains("propose the edits again"), "{e}");
    assert!(s.session.apply(&mut s.doc, "p99").is_err());

    // The desktop app saves the same file.
    let third = s.propose(&[spacing(16.0)]).proposal_id.unwrap();
    let mut app = open(&s.dir);
    app.edit(&Edit::Resize { guid: id(5), width: 300.0, height: 60.0 }).unwrap();
    app.save(&s.file()).unwrap();
    assert!(s.session.apply(&mut s.doc, &third).is_err());
    assert_eq!(state(&s.doc), state(&app));
    let e = s.session.undo(&mut s.doc, None).unwrap_err().to_string();
    assert!(e.contains("cannot undo"), "{e}");
    assert_eq!(state(&open(&s.dir)), state(&app));

    // Its edits are kept by the next proposal.
    let fourth = s.propose(&[spacing(16.0)]).proposal_id.unwrap();
    s.session.apply(&mut s.doc, &fourth).unwrap();
    assert_eq!(open(&s.dir).get_node(&id(5)).unwrap().width, 300.0);
}

#[test]
fn a_failed_save_leaves_the_document_as_it_was() {
    let mut s = Setup::new("failed");
    let original = state(&s.doc);
    let id = s.propose(&[spacing(8.0)]).proposal_id.unwrap();
    // The checkpoint store cannot be created.
    fs::write(s.dir.join("store"), "").unwrap();
    assert!(s.session.apply(&mut s.doc, &id).is_err());
    assert_eq!(state(&s.doc), original);
    assert!(!s.file().exists());
}

#[test]
fn edits_can_be_written_short() {
    let edits = parse_edits(&json!([
        { "op": "fills", "guid": "1:2", "color": "#ff000080" },
        { "op": "corner_radius", "guid": "1:2", "radius": 4 },
        { "op": "padding", "guid": "1:2", "padding": [1, 2, 3, 4] },
    ]))
    .unwrap();
    let Edit::Fills { fills, .. } = &edits[0] else { panic!() };
    let Paint::Solid { color, opacity, visible: true, .. } = &fills[0] else { panic!() };
    assert_eq!((color.r, color.a), (1.0, 1.0));
    assert!((opacity - 0.5).abs() < 0.01);
    let Edit::CornerRadius { radii, .. } = &edits[1] else { panic!() };
    assert_eq!((radii.top_left, radii.bottom_left), (4.0, 4.0));

    let source = "fn fill(at: vec2f, size: vec2f) -> vec4f { return vec4f(at / size, 0, 1); }";
    let edits = parse_edits(&json!([{ "op": "fills", "guid": "1:2", "shader": source }])).unwrap();
    let Edit::Fills { fills, .. } = &edits[0] else { panic!() };
    assert_eq!(fills[..], [Paint::Shader { source: source.into(), opacity: 1.0, visible: true }]);

    let edits = parse_edits(&json!([{ "op": "stroke", "guid": "1:2", "stroke": { "color": "#f00", "weight": 2 } }])).unwrap();
    let Edit::Stroke { stroke, .. } = &edits[0] else { panic!() };
    assert_eq!((stroke.paints.as_ref().unwrap().len(), stroke.weight, stroke.align), (1, Some(2.0), None));

    let broken = json!({ "kind": "shader", "source": "fn fill() {}", "opacity": 1, "visible": true });
    for (bad, why) in [
        (json!([{ "op": "fills", "guid": "1:2", "shader": "\nfn fill( {" }]), "edit 0: Invalid argument: shader: line 2"),
        (json!([{ "op": "fills", "guid": "1:2", "fills": [broken] }]), "fn fill(at: vec2f, size: vec2f)"),
        (json!([{ "op": "stroke", "guid": "1:2", "stroke": { "paints": [broken] } }]), "fn fill(at: vec2f, size: vec2f)"),
        (json!([{ "op": "stroke", "guid": "1:2", "stroke": { "color": "blurple" } }]), "edit 0"),
        (json!([{ "op": "name", "guid": "1:2", "name": "x".repeat(2000) }]), "at most 1024 bytes"),
        (json!([{ "op": "text_style", "guid": "1:2", "style": { "font_family": "x".repeat(2000) } }]), "at most 1024 bytes"),
        (json!({}), "must be a list"),
        (json!([]), "empty"),
        (json!([{ "op": "fills", "guid": "1:2", "color": "blurple" }]), "edit 0"),
        (json!([{ "op": "visible", "guid": "1:2", "visible": true }, { "op": "explode" }]), "edit 1"),
        (json!([{ "op": "visible", "guid": "1:2", "visible": true, "color": "#fff" }]), "edit 0"),
    ] {
        let e = parse_edits(&bad).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
    }
}

/// An edit is refused exactly if the check before it finds an error, and changes something unless
/// the check says that it does not.
#[test]
fn the_check_and_the_document_agree_about_settings() {
    let ws = DesignSystemWorkspace::new();
    let (mut refused, mut same, mut done) = (0, 0, 0);
    let mut seed = 7u64;
    let mut below = |n: u32| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((seed >> 33) % u64::from(n)) as u32
    };
    for _ in 0..300 {
        let mut d = Doc::default();
        d.add(1, None, "FRAME", [0.0, 0.0, 200.0, 100.0]).auto_layout = Some(hug(row(4.0, 2.0)));
        d.add(2, Some(1), "FRAME", [0.0, 0.0, 50.0, 40.0]);
        if below(2) == 0 {
            // Figma can keep that a layer hugs its content when it fills its parent instead.
            d.at(2).auto_layout = Some(hug(row(0.0, 0.0)));
            d.at(2).layout_child.grow = 1.0;
        }
        d.add(3, Some(2), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
        d.text(4, 1, "Some words", "WIDTH_AND_HEIGHT", [0.0, 0.0, 100.0, 20.0]);
        d.add(5, None, "SYMBOL", [0.0, 200.0, 50.0, 40.0]).auto_layout = Some(hug(row(0.0, 5.0)));
        d.add(6, Some(5), "ELLIPSE", [5.0, 5.0, 40.0, 30.0]);
        d.add(7, Some(1), "INSTANCE", [0.0, 0.0, 50.0, 40.0]).symbol_id = Some(id(5));
        // A file can store the component's settings on a copy, too.
        d.at(7).auto_layout = d.at(5).auto_layout.clone().filter(|_| below(2) == 0);
        d.add(8, None, "GROUP", [0.0, 300.0, 10.0, 10.0]);
        d.add(9, Some(8), "VECTOR", [0.0, 0.0, 10.0, 10.0]);
        let mut doc = d.open();
        for _ in 0..20 {
            let guid = id(below(10));
            let edit = random_setting(&mut below, guid);
            let findings = lint_edit(&edit, |g| doc.get_node(g), |n| doc.layout_of(n), &ws);
            let is_wrong = findings.iter().any(|f| f.severity == Severity::Error);
            let is_same = findings.iter().any(|f| f.message == "The layer already has this value.");
            let result = doc.edit(&edit);
            assert_eq!(result.is_err(), is_wrong, "{edit:?}: {findings:?} {result:?}");
            match result {
                Err(_) => refused += 1,
                Ok(changed) => {
                    // A warning can say why nothing changes.
                    assert!(if changed { !is_same } else { !findings.is_empty() }, "{edit:?}: {findings:?} {changed}");
                    if changed { done += 1 } else { same += 1 }
                }
            }
        }
    }
    assert!(refused > 100 && same > 100 && done > 100, "{refused} {same} {done}");
}

#[test]
fn a_review_knows_how_a_copy_is_sized_after_its_component_changed() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 50.0, 40.0]).auto_layout = Some(hug(row(0.0, 5.0)));
    d.add(2, Some(1), "ELLIPSE", [5.0, 5.0, 40.0, 30.0]);
    d.add(3, None, "INSTANCE", [0.0, 100.0, 50.0, 40.0]).symbol_id = Some(id(1));
    // As a file stores it, which no longer counts when the component gets another sizing.
    d.at(3).auto_layout = d.at(1).auto_layout.clone();
    let mut doc = d.open();
    let sizing = |n, to| Edit::Sizing { guid: id(n), sizing: SizeSettings { width: Some(to), height: Some(to) } };
    doc.edit(&sizing(1, Sizing::Fixed)).unwrap();

    let mut says = |to| {
        let review = review(&mut doc, &DesignSystemWorkspace::new(), &[sizing(3, to)], &mut |_, _| None).unwrap();
        review.edits.iter().flat_map(|e| &e.findings).map(|f| f.message.clone()).collect::<Vec<_>>()
    };
    assert_eq!(says(Sizing::Fixed), ["The layer already has this value."]);
    assert_eq!(says(Sizing::Hug), [""; 0]);
}

#[test]
fn layers_cannot_be_added_or_removed_yet() {
    for edit in [
        json!({ "op": "create", "guid": "2147483649:1", "parent": "1:1", "layer": { "kind": "frame" } }),
        json!({ "op": "duplicate", "guid": "2147483649:1", "of": "1:2" }),
        json!({ "op": "delete", "guid": "1:2" }),
        json!({ "op": "reparent", "guid": "1:3", "parent": "1:1" }),
    ] {
        let e = parse_edits(&json!([edit])).unwrap_err().to_string();
        assert!(e.contains("Unsupported"), "{e}");
    }
}

#[test]
fn the_manifest_is_stable_and_bounded() {
    let mut ws = DesignSystemWorkspace::new();
    assert!(manifest(&ws).contains("None is connected"));
    ws.tokens = (0..2000).map(|i| token(&format!("space.{i:04}"), i as f32)).collect();
    ws.tokens.push(DesignToken { tier: TokenTier::Core, ..token("raw.1", 1.0) });
    let text = manifest(&ws);
    assert!(text.contains("space.0001 | --space-0001 | - | 1px"));
    assert!(text.contains(" more. List them with ponte_get_tokens."));
    assert!(text.contains("1 core and component tokens are left out"));
    assert!(text.len() < 16_000, "{}", text.len());
    ws.tokens.reverse();
    assert_eq!(manifest(&ws), text);
}

#[test]
fn a_number_that_does_not_fit_cannot_ruin_the_file() {
    let mut setup = Setup::new("infinite");
    let paint = json!({"kind": "image", "opacity": 1.0, "visible": true,
        "transform": {"m00": 1e39, "m01": 0.0, "m02": 0.0, "m10": 0.0, "m11": 1.0, "m12": 0.0}});
    let edits = parse_edits(&json!([{"op": "fills", "guid": "1:3", "fills": [paint]}])).unwrap();
    let review = setup.propose(&edits);
    assert!(!review.can_apply && review.proposal_id.is_none(), "{review:?}");
    // The document drops the number itself, too, so what it saves can be opened.
    setup.doc.edit(&edits[0]).unwrap();
    let file = setup.file();
    setup.doc.save(&file).unwrap();
    open(&setup.dir);
}

#[test]
fn a_removed_file_is_written_again_with_every_edit() {
    let mut setup = Setup::new("removed");
    let resize = |width| Edit::Resize { guid: id(3), width, height: 40.0 };
    let first = setup.propose(&[resize(70.0)]).proposal_id.unwrap();
    let applied = setup.session.apply(&mut setup.doc, &first).unwrap();
    assert!(!applied.restored_missing_file);

    // Removed between a proposal and its apply.
    let second = setup.propose(&[resize(80.0)]).proposal_id.unwrap();
    fs::remove_file(setup.file()).unwrap();
    let applied = setup.session.apply(&mut setup.doc, &second).unwrap();
    assert!(applied.restored_missing_file);
    assert_eq!(open(&setup.dir).get_node(&id(3)).unwrap().width, 80.0);

    // The history is still there, also after another removal.
    fs::remove_file(setup.file()).unwrap();
    let undone = setup.session.undo(&mut setup.doc, None).unwrap();
    assert!(undone.restored_missing_file && undone.remaining == 1);
    assert_eq!(open(&setup.dir).get_node(&id(3)).unwrap().width, 70.0);
}
