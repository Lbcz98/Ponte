//! Edits, undo and reflow on in-memory documents.

mod common;

use common::*;
use ponte_core::{Color, CornerRadii, Paint, SymbolOverride};
use ponte_doc::{Document, Edit, MAX_UNDO_STEPS};

fn shift(n: u32, x: f32, y: f32) -> Edit {
    Edit::Move { guid: id(n), x, y }
}

fn resize(n: u32, width: f32, height: f32) -> Edit {
    Edit::Resize {
        guid: id(n),
        width,
        height,
    }
}

fn text(n: u32, text: &str) -> Edit {
    Edit::Text {
        guid: id(n),
        text: text.into(),
    }
}

fn reorder(n: u32, index: usize) -> Edit {
    Edit::Reorder { guid: id(n), index }
}

fn order(doc: &Document, n: u32) -> Vec<u32> {
    let node = doc.get_node(&id(n)).unwrap();
    node.children.iter().map(|c| c.local_id).collect()
}

fn paths(doc: &Document, n: u32) -> &[SymbolOverride] {
    &doc.get_node(&id(n)).unwrap().derived_symbol_data
}

/// Frame 1 at (10, 20), twice as large on the page, with box 2 and its child 3.
fn nested() -> Doc {
    let mut d = Doc::default();
    let frame = d.add(1, None, "FRAME", [10.0, 20.0, 200.0, 100.0]);
    frame.transform.m00 = 2.0;
    frame.transform.m11 = 2.0;
    d.add(2, Some(1), "FRAME", [5.0, 5.0, 80.0, 40.0]);
    d.add(3, Some(2), "RECTANGLE", [1.0, 1.0, 10.0, 10.0]);
    d
}

/// Row 1 hugs box 2 and text 3, inside column 4 with footer 5.
fn button_in_column() -> Doc {
    let mut d = Doc::default();
    d.add(4, None, "FRAME", [0.0, 0.0, 200.0, 70.0]).auto_layout = Some(hug(column(10.0, 0.0)));
    d.add(1, Some(4), "FRAME", [0.0, 0.0, 90.0, 40.0]).auto_layout = Some(hug(row(10.0, 10.0)));
    d.add(2, Some(1), "RECTANGLE", [10.0, 10.0, 10.0, 20.0]);
    let label = d.text(3, 1, "Hello", "WIDTH_AND_HEIGHT", [30.0, 10.0, 50.0, 20.0]);
    label.derived_glyphs = vec![glyph(0.0), glyph(10.0)];
    d.add(5, Some(4), "RECTANGLE", [0.0, 50.0, 200.0, 20.0]);
    d
}

#[test]
fn moving_a_layer_moves_its_subtree_on_the_page() {
    let mut doc = nested().open();
    let before = state(&doc);
    assert!(doc.edit(&shift(2, 15.0, 25.0)).unwrap());
    let bounds = doc.get_node(&id(3)).unwrap().abs_bounds;
    assert_eq!((bounds.x, bounds.y), (42.0, 72.0));
    assert_eq!(doc.undo(), Some(id(2)));
    assert_same(&state(&doc), &before);
    assert_eq!(doc.redo(), Some(id(2)));
    assert_eq!(rect(&doc, 2), [15.0, 25.0, 80.0, 40.0]);
}

#[test]
fn text_edit_reflows_everything_around_it() {
    let mut doc = button_in_column().open();
    let before = state(&doc);
    doc.edit(&text(3, "Hello world")).unwrap();
    assert_rect(rect(&doc, 3), [30.0, 10.0, 110.0, 20.0]);
    assert_rect(rect(&doc, 1), [0.0, 0.0, 150.0, 40.0]);
    assert!(doc.get_node(&id(3)).unwrap().derived_glyphs.is_empty());

    // Typing the original text again gives back Figma's own glyphs.
    doc.edit(&text(3, "Hello")).unwrap();
    assert_same(&state(&doc), &before);
    doc.undo();
    doc.undo();
    assert_same(&state(&doc), &before);
}

#[test]
fn spacing_and_padding_reflow_and_reject_other_layers() {
    let mut doc = button_in_column().open();
    let spacing = |n, spacing| Edit::Spacing { guid: id(n), spacing };
    doc.edit(&spacing(1, 30.0)).unwrap();
    assert_rect(rect(&doc, 1), [0.0, 0.0, 110.0, 40.0]);
    doc.edit(&Edit::Padding { guid: id(1), padding: [0.0, 10.0, 0.0, 10.0] }).unwrap();
    assert_rect(rect(&doc, 5), [0.0, 30.0, 200.0, 20.0]);
    assert!(doc.edit(&spacing(2, 1.0)).is_err());
    assert!(doc.edit(&spacing(1, f32::NAN)).is_err());
}

#[test]
fn resizing_detaches_only_the_changed_axis() {
    let mut doc = button_in_column().open();
    doc.edit(&resize(1, 300.0, 40.0)).unwrap();
    assert_rect(rect(&doc, 1), [0.0, 0.0, 300.0, 40.0]);
    let al = doc.get_node(&id(1)).unwrap().auto_layout.clone().unwrap();
    assert_eq!(al.primary_sizing.as_deref(), Some("FIXED"));
    assert_eq!(al.counter_sizing.as_deref(), Some(HUG));

    doc.edit(&resize(3, 30.0, 20.0)).unwrap();
    let style = doc.get_node(&id(3)).unwrap().text_style.clone().unwrap();
    assert_eq!(style.auto_resize.as_deref(), Some("HEIGHT"));
}

#[test]
fn resizing_a_filling_child_keeps_the_new_size() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 100.0, 50.0]).auto_layout = Some(row(0.0, 0.0));
    let child = d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 100.0, 50.0]);
    child.layout_child.grow = 1.0;
    child.layout_child.align_self = Some("STRETCH".into());
    let mut doc = d.open();
    doc.edit(&resize(2, 40.0, 50.0)).unwrap();
    assert_rect(rect(&doc, 2), [0.0, 0.0, 40.0, 50.0]);
    let lc = &doc.get_node(&id(2)).unwrap().layout_child;
    assert_eq!((lc.grow, lc.align_self.as_deref()), (0.0, Some("STRETCH")));
}

#[test]
fn hiding_a_child_closes_the_gap() {
    let mut doc = button_in_column().open();
    let before = state(&doc);
    doc.edit(&Edit::Visible { guid: id(2), visible: false }).unwrap();
    assert_rect(rect(&doc, 1), [0.0, 0.0, 70.0, 40.0]);
    doc.edit(&Edit::Visible { guid: id(2), visible: true }).unwrap();
    assert_same(&state(&doc), &before);
}

#[test]
fn layout_children_are_reordered_not_moved() {
    let mut doc = button_in_column().open();
    let before = state(&doc);
    assert!(doc.edit(&shift(2, 50.0, 0.0)).is_err());
    assert!(doc.edit(&reorder(4, 0)).is_err());
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo());

    doc.edit(&reorder(2, 9)).unwrap();
    assert_eq!(order(&doc, 1), [3, 2]);
    assert_rect(rect(&doc, 2), [70.0, 10.0, 10.0, 20.0]);
    assert!(!doc.edit(&reorder(2, 1)).unwrap());
}

#[test]
fn drop_position_follows_the_pointer() {
    let mut d = Doc::default();
    let mut wrapping = row(0.0, 0.0);
    wrapping.wrap = true;
    d.add(1, None, "FRAME", [0.0, 0.0, 100.0, 40.0]).auto_layout = Some(wrapping);
    for (n, x, y) in [(2, 0.0, 0.0), (3, 50.0, 0.0), (4, 0.0, 20.0), (5, 50.0, 20.0)] {
        d.add(n, Some(1), "RECTANGLE", [x, y, 50.0, 20.0]);
    }
    let doc = d.open();
    let siblings = doc.flow_siblings(&[id(2)]).unwrap();
    assert_eq!(siblings.index_at(10.0, 10.0), 0);
    assert_eq!(siblings.index_at(90.0, 10.0), 1);
    assert_eq!(siblings.index_at(10.0, 30.0), 1);
    assert_eq!(siblings.index_at(90.0, 30.0), 3);
    assert_eq!(doc.flow_siblings(&[id(1)]), None);
}

#[test]
fn moving_a_group_child_refits_the_group() {
    let mut d = Doc::default();
    d.add(1, None, "GROUP", [0.0, 0.0, 30.0, 10.0]);
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 10.0, 10.0]);
    d.add(3, Some(1), "RECTANGLE", [20.0, 0.0, 10.0, 10.0]);
    let mut doc = d.open();
    doc.edit(&shift(3, 50.0, 0.0)).unwrap();
    assert_rect(rect(&doc, 1), [0.0, 0.0, 60.0, 10.0]);
    assert_eq!(doc.get_node(&id(3)).unwrap().abs_bounds.x, 50.0);
}

#[test]
fn a_gesture_is_one_step_and_can_be_cancelled() {
    let mut doc = nested().open();
    let before = state(&doc);
    for i in 1..=20 {
        doc.edit_live(&shift(2, 5.0 + i as f32, 5.0)).unwrap();
    }
    assert_eq!(rect(&doc, 2)[0], 25.0);
    doc.end_gesture();
    doc.edit_live(&shift(2, 40.0, 5.0)).unwrap();
    doc.cancel_gesture();
    assert_eq!(rect(&doc, 2)[0], 25.0);
    doc.undo();
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo());

    // Dragging back to the start leaves nothing to undo.
    doc.edit_live(&shift(2, 9.0, 5.0)).unwrap();
    doc.edit_live(&shift(2, 5.0, 5.0)).unwrap();
    doc.end_gesture();
    assert!(!doc.can_undo());
    assert!(!doc.has_unsaved_changes());
}

#[test]
fn live_resize_does_not_depend_on_the_path_taken() {
    let mut direct = button_in_column().open();
    direct.edit(&resize(1, 120.0, 40.0)).unwrap();
    let mut dragged = button_in_column().open();
    for w in [300.0, 5.0, 60.0, 120.0] {
        dragged.edit_live(&resize(1, w, 40.0)).unwrap();
    }
    assert_same(&state(&dragged), &state(&direct));
}

#[test]
fn history_is_capped_and_failed_edits_leave_it_alone() {
    let mut doc = nested().open();
    for i in 0..MAX_UNDO_STEPS + 5 {
        doc.edit(&shift(2, 100.0 + i as f32, 5.0)).unwrap();
    }
    doc.undo();
    assert!(doc.edit(&shift(99, 0.0, 0.0)).is_err());
    assert!(doc.edit(&shift(2, f32::INFINITY, 0.0)).is_err());
    assert!(doc.can_redo());
    doc.redo();
    let mut steps = 0;
    while doc.undo().is_some() {
        steps += 1;
    }
    assert_eq!(steps, MAX_UNDO_STEPS);
    assert!(doc.has_unsaved_changes());
    doc.edit(&shift(2, 1.0, 1.0)).unwrap();
    assert!(!doc.can_redo());
}

#[test]
fn values_are_kept_drawable() {
    let mut doc = nested().open();
    doc.edit(&Edit::Opacity { guid: id(2), opacity: 7.0 }).unwrap();
    let radii = CornerRadii {
        top_left: -4.0,
        ..CornerRadii::default()
    };
    assert!(!doc.edit(&Edit::CornerRadius { guid: id(2), radii }).unwrap());
    let bad = Paint::Solid {
        color: Color::new(f32::NAN, 0.0, 0.0, 1.0),
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    };
    doc.edit(&Edit::Fills { guid: id(2), fills: vec![bad] }).unwrap();
    let node = doc.get_node(&id(2)).unwrap();
    assert_eq!(node.opacity, 1.0);
    assert!(!format!("{:?}", node.fills).contains("NaN"));
    assert!(doc.edit(&resize(0, 1.0, 1.0)).is_err());
}

#[test]
fn stored_outlines_follow_the_size() {
    let mut d = Doc::default();
    d.add(1, None, "RECTANGLE", [0.0, 0.0, 10.0, 20.0]).fill_geometry = vec![outline(1)];
    d.add(2, None, "STAR", [0.0, 0.0, 10.0, 20.0]).fill_geometry = vec![outline(1)];
    let mut doc = d.open();
    let blobs = doc.blobs.len();
    for w in [15.0, 30.0] {
        doc.edit(&resize(1, w, 20.0)).unwrap();
        doc.edit(&resize(2, w, 20.0)).unwrap();
    }
    assert!(doc.get_node(&id(1)).unwrap().fill_geometry.is_empty());
    let scaled = doc.get_node(&id(2)).unwrap().fill_geometry[0].blob_index;
    assert_eq!(doc.blobs[scaled as usize], line_blob(30.0, 20.0));
    assert_eq!(doc.blobs.len(), blobs + 1, "repeated resizes reuse the copy");
    doc.edit(&resize(2, 10.0, 20.0)).unwrap();
    assert_eq!(doc.get_node(&id(2)).unwrap().fill_geometry, [outline(1)]);
}

#[test]
fn an_ellipsis_moves_with_the_width() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 400.0, 100.0]);
    // 60 px wide, so it needs an ellipsis at 50 px.
    let label = d.text(2, 1, "Hi you", "NONE", [0.0, 0.0, 100.0, 20.0]);
    let style = label.text_style.as_mut().unwrap();
    style.truncate = true;
    style.max_lines = Some(1);
    label.derived_glyphs = vec![glyph(0.0)];
    let mut doc = d.open();
    doc.edit(&resize(2, 50.0, 20.0)).unwrap();
    assert!(doc.get_node(&id(2)).unwrap().derived_glyphs.is_empty());
    doc.edit(&resize(2, 70.0, 20.0)).unwrap();
    assert_eq!(doc.get_node(&id(2)).unwrap().derived_glyphs, [glyph(0.0)]);
}

#[test]
fn aligned_glyphs_shift_with_the_box() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 400.0, 100.0]);
    let label = d.text(2, 1, "Hi you", "NONE", [0.0, 0.0, 100.0, 20.0]);
    label.text_style.as_mut().unwrap().align_horizontal = Some("CENTER".into());
    label.derived_glyphs = vec![glyph(20.0)];
    let mut doc = d.open();
    doc.edit(&resize(2, 140.0, 20.0)).unwrap();
    assert_eq!(doc.get_node(&id(2)).unwrap().derived_glyphs, [glyph(40.0)]);
    // Too narrow for one line: the text has to be laid out again.
    doc.edit(&resize(2, 30.0, 20.0)).unwrap();
    assert!(doc.get_node(&id(2)).unwrap().derived_glyphs.is_empty());
}

#[test]
fn cyclic_documents_terminate() {
    let mut d = nested();
    d.at(3).children.push(id(2));
    let mut doc = d.open();
    doc.edit(&shift(2, 9.0, 9.0)).unwrap();
    doc.edit(&resize(2, 50.0, 50.0)).unwrap();
}

/// Component 10 (a hugging row with icon 11 and text 12) and instance 21 of it in column 20.
fn component() -> Doc {
    let mut d = Doc::default();
    d.add(10, None, "SYMBOL", [0.0, 0.0, 80.0, 20.0]).auto_layout = Some(hug(row(10.0, 0.0)));
    d.add(11, Some(10), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.text(12, 10, "Hello", "WIDTH_AND_HEIGHT", [30.0, 0.0, 50.0, 20.0])
        .derived_glyphs = vec![glyph(0.0)];
    d.add(20, None, "FRAME", [500.0, 0.0, 200.0, 50.0]).auto_layout = Some(hug(column(10.0, 0.0)));
    d.add(21, Some(20), "INSTANCE", [0.0, 0.0, 80.0, 20.0]).symbol_id = Some(id(10));
    d.add(22, Some(20), "RECTANGLE", [0.0, 30.0, 200.0, 20.0]);
    let own = SymbolOverride {
        guid_path: vec![id(12)],
        width: Some(50.0),
        height: Some(20.0),
        derived_glyphs: Some(vec![glyph(0.0)]),
        ..SymbolOverride::default()
    };
    d.at(21).derived_symbol_data = vec![own];
    d
}

#[test]
fn instances_follow_their_component() {
    let mut doc = component().open();
    let before = state(&doc);
    doc.edit(&text(12, "Hello world")).unwrap();
    assert_rect(rect(&doc, 10), [0.0, 0.0, 140.0, 20.0]);
    assert_rect(rect(&doc, 21), [0.0, 0.0, 140.0, 20.0]);
    let label = &paths(&doc, 21)[0];
    assert_eq!((label.width, &label.derived_glyphs), (None, &None));

    doc.edit(&resize(11, 20.0, 60.0)).unwrap();
    assert_rect(rect(&doc, 22), [0.0, 70.0, 200.0, 20.0]);
    doc.undo();
    doc.undo();
    assert_same(&state(&doc), &before);
}

#[test]
fn resizing_an_instance_of_a_cyclic_component_terminates() {
    let mut d = component();
    d.add(13, Some(10), "FRAME", [0.0, 0.0, 10.0, 10.0]);
    d.add(14, Some(13), "FRAME", [0.0, 0.0, 10.0, 10.0]);
    d.at(14).children.push(id(13));
    let mut doc = d.open();
    doc.edit(&resize(21, 130.0, 20.0)).unwrap();
    assert_rect(rect(&doc, 21), [0.0, 0.0, 130.0, 20.0]);
}

#[test]
fn an_instance_with_its_own_text_keeps_it() {
    let mut d = component();
    let own = &mut d.at(21).derived_symbol_data[0];
    own.width = Some(20.0);
    own.derived_glyphs = Some(vec![glyph(3.0)]);
    d.at(21).width = 50.0;
    d.at(21).symbol_overrides = vec![SymbolOverride {
        guid_path: vec![id(12)],
        text: Some("Hi".into()),
        ..SymbolOverride::default()
    }];
    let mut doc = d.open();
    doc.edit(&text(12, "Hello world")).unwrap();
    assert_eq!(paths(&doc, 21)[0].derived_glyphs, Some(vec![glyph(3.0)]));
    assert_rect(rect(&doc, 21), [0.0, 0.0, 50.0, 20.0]);
}

#[test]
fn resizing_an_instance_reflows_its_content() {
    let mut d = component();
    let label = d.at(12);
    label.layout_child.grow = 1.0;
    label.text_style.as_mut().unwrap().auto_resize = Some("HEIGHT".into());
    let mut doc = d.open();
    let before = state(&doc);

    doc.edit(&resize(21, 130.0, 20.0)).unwrap();
    let label = &paths(&doc, 21)[0];
    assert_eq!((label.width, label.height), (Some(100.0), Some(20.0)));
    assert_eq!(label.derived_glyphs, Some(vec![glyph(0.0)]));
    doc.edit(&resize(21, 80.0, 20.0)).unwrap();
    assert_eq!(paths(&doc, 21)[0].width, Some(50.0));
    doc.undo();
    doc.undo();
    assert_same(&state(&doc), &before);
}

#[test]
fn a_narrower_instance_grows_with_its_wrapped_text() {
    let mut d = component();
    d.at(12).text = Some("Hello world".into());
    d.at(12).layout_child.grow = 1.0;
    d.at(12).text_style.as_mut().unwrap().auto_resize = Some("HEIGHT".into());
    for (n, w) in [(12, 110.0), (10, 140.0), (21, 140.0)] {
        d.at(n).width = w;
    }
    d.at(21).derived_symbol_data[0].width = Some(110.0);
    let mut doc = d.open();
    doc.edit(&resize(21, 90.0, 20.0)).unwrap();
    assert_rect(rect(&doc, 21), [0.0, 0.0, 90.0, 40.0]);
    assert_rect(rect(&doc, 22), [0.0, 50.0, 200.0, 20.0]);
}

#[test]
fn nested_instances_reflow_by_path() {
    let mut d = component();
    // Component 30 stretches an instance of component 10 whose text fills it.
    d.at(12).layout_child.grow = 1.0;
    d.at(12).text_style.as_mut().unwrap().auto_resize = Some("HEIGHT".into());
    d.add(30, None, "SYMBOL", [0.0, 100.0, 80.0, 20.0]).auto_layout = Some(row(0.0, 0.0));
    let inner = d.add(31, Some(30), "INSTANCE", [0.0, 0.0, 80.0, 20.0]);
    inner.symbol_id = Some(id(10));
    inner.layout_child.grow = 1.0;
    d.add(40, None, "INSTANCE", [0.0, 200.0, 80.0, 20.0]).symbol_id = Some(id(30));
    let mut doc = d.open();
    doc.edit(&resize(40, 180.0, 20.0)).unwrap();
    let width = |path: &[u32]| {
        let path: Vec<_> = path.iter().map(|n| id(*n)).collect();
        paths(&doc, 40).iter().find(|o| o.guid_path == path).and_then(|o| o.width)
    };
    assert_eq!(width(&[31]), Some(180.0));
    assert_eq!(width(&[31, 12]), Some(150.0));
}

/// Small deterministic generator, so that failures can be reproduced from the seed.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % u64::from(n)) as u32
    }
}

#[test]
fn a_document_tells_when_a_component_changed() {
    let mut d = component();
    d.add(50, None, "FRAME", [0.0, 500.0, 10.0, 10.0]).is_state_group = true;
    let mut doc = d.open();
    let mut last = 0;
    let mut has_changed = |doc: &Document| {
        let now = doc.component_changes();
        std::mem::replace(&mut last, now) != now
    };
    let opacity = |n, opacity| Edit::Opacity { guid: id(n), opacity };
    doc.edit(&opacity(22, 0.5)).unwrap();
    doc.edit(&resize(21, 90.0, 20.0)).unwrap();
    assert!(!has_changed(&doc), "a copy of it is not the component");
    doc.edit(&opacity(11, 0.5)).unwrap();
    assert!(has_changed(&doc));
    doc.edit_live(&opacity(10, 0.5)).unwrap();
    assert!(has_changed(&doc));
    doc.cancel_gesture();
    assert!(has_changed(&doc));
    doc.undo();
    assert!(has_changed(&doc));
    doc.redo();
    assert!(has_changed(&doc));
    for (n, is_component) in [(10, true), (50, true), (22, false)] {
        doc.edit(&Edit::Name { guid: id(n), name: "Other".into() }).unwrap();
        assert_eq!(has_changed(&doc), is_component, "the name of {n}");
    }
}

#[test]
fn any_sequence_of_edits_can_be_undone_and_redone() {
    const LAYERS: [u32; 11] = [1, 2, 3, 4, 5, 10, 11, 12, 20, 21, 22];
    for seed in 0..300 {
        let mut rng = Rng(seed);
        let mut d = component();
        d.nodes.extend(button_in_column().nodes);
        let mut doc = d.open();
        let mut states = vec![state(&doc)];
        for _ in 0..25 {
            let guid = id(LAYERS[rng.below(11) as usize]);
            let v = rng.below(150) as f32;
            let edit = match rng.below(13) {
                9.. => random_setting(&mut |n| rng.below(n), guid),
                0 => Edit::Move { guid, x: v, y: 3.0 },
                1 => Edit::Resize { guid, width: v, height: 30.0 },
                2 => Edit::Reorder { guid, index: rng.below(3) as usize },
                3 => Edit::Text { guid, text: "word ".repeat(rng.below(5) as usize) },
                4 => Edit::Visible { guid, visible: rng.below(2) == 0 },
                5 => Edit::Opacity { guid, opacity: v / 150.0 },
                6 => Edit::Spacing { guid, spacing: v - 20.0 },
                7 => Edit::Padding { guid, padding: [v, 1.0, 2.0, 3.0] },
                _ => Edit::CornerRadius { guid, radii: CornerRadii { top_left: v, ..CornerRadii::default() } },
            };
            // Edits that do not apply to a layer are refused and must change nothing.
            if doc.edit(&edit).unwrap_or(false) {
                states.push(state(&doc));
            }
            assert!(state(&doc) == *states.last().unwrap(), "seed {seed}: {edit:?}");
        }
        for s in states.iter().rev().skip(1) {
            doc.undo().unwrap();
            assert!(state(&doc) == *s, "seed {seed}: undo");
        }
        assert!(!doc.can_undo() && !doc.has_unsaved_changes());
        for s in &states[1..] {
            doc.redo().unwrap();
            assert!(state(&doc) == *s, "seed {seed}: redo");
        }
    }
}

#[test]
fn several_edits_are_one_step_or_none() {
    let mut doc = button_in_column().open();
    let place = |doc: &Document| [1, 2, 3, 4, 5].map(|n| doc.get_node(&id(n)).cloned().unwrap());
    let original = format!("{:?}", place(&doc));
    assert!(doc.edit(&resize(5, 200.0, 30.0)).unwrap());
    doc.undo();

    // One fails, and what could be redone still can.
    let wrong = [resize(2, 40.0, 40.0), shift(99, 0.0, 0.0)];
    assert!(doc.edit_all(&wrong).is_err());
    assert_eq!(format!("{:?}", place(&doc)), original);
    assert!(doc.can_redo() && !doc.can_undo() && !doc.has_unsaved_edits());
    assert!(!doc.edit_all(&[]).unwrap() && doc.can_redo());

    let edits = [resize(2, 40.0, 40.0), text(3, "Hello again"), resize(2, 60.0, 10.0), reorder(3, 0)];
    assert!(doc.edit_all(&edits).unwrap());
    assert!(!doc.can_redo() && doc.has_unsaved_edits());
    let edited = format!("{:?}", place(&doc));
    let mut alone = button_in_column().open();
    edits.iter().for_each(|edit| assert!(alone.edit(edit).unwrap()));
    assert_eq!(edited, format!("{:?}", place(&alone)));

    assert_eq!(doc.undo(), Some(id(2)));
    assert_eq!(format!("{:?}", place(&doc)), original);
    assert!(!doc.can_undo() && !doc.has_unsaved_edits());
    doc.redo();
    assert_eq!(format!("{:?}", place(&doc)), edited);
}

#[test]
fn an_attempt_leaves_a_drag_and_the_history_alone() {
    let mut doc = nested().open();
    let original = state(&doc);
    let attempt = |doc: &mut Document| {
        let before = state(doc);
        doc.attempt(|doc| assert!(doc.edit(&resize(2, 33.0, 44.0)).unwrap() && !doc.can_redo()));
        assert_same(&state(doc), &before);
    };
    doc.edit_live(&shift(2, 50.0, 5.0)).unwrap();
    attempt(&mut doc);
    doc.edit_live(&shift(2, 90.0, 5.0)).unwrap();
    let dragged = state(&doc);
    doc.undo();
    assert_same(&state(&doc), &original);
    assert!(!doc.can_undo());

    attempt(&mut doc);
    assert!(doc.can_redo());
    doc.redo();
    assert_same(&state(&doc), &dragged);
    doc.undo();

    doc.edit_live(&shift(2, 50.0, 5.0)).unwrap();
    attempt(&mut doc);
    doc.cancel_gesture();
    assert_same(&state(&doc), &original);
}
