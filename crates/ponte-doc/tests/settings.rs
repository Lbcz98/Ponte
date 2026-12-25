//! Names, auto-layout, sizing, strokes, clipping and text styles of new and existing layers.

mod common;
#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::fs;
use std::path::PathBuf;

use common::*;
use fig::design::{write_fig, Node};
use ponte_core::{
    AutoLayout, CounterAlign, GlyphRun, Guid, LayoutDirection, LayoutSettings, LineHeight, PrimaryAlign, SizeSettings, Sizing, StrokeAlign,
    StrokeSettings, SymbolOverride, TextAlign, TextSettings,
};
use ponte_doc::{Document, Edit, LayerKind, NewLayer};
use ponte_fig::FIRST_PAGE;
use Sizing::{Fill, Fixed, Hug};

fn layout(n: u32, layout: LayoutSettings) -> Edit {
    Edit::AutoLayout { guid: id(n), layout }
}

fn turn(n: u32, direction: LayoutDirection) -> Edit {
    layout(n, LayoutSettings { direction: Some(direction), ..Default::default() })
}

fn sizing(n: u32, width: Option<Sizing>, height: Option<Sizing>) -> Edit {
    Edit::Sizing { guid: id(n), sizing: SizeSettings { width, height } }
}

fn stroke(n: u32, stroke: StrokeSettings) -> Edit {
    Edit::Stroke { guid: id(n), stroke }
}

fn style(n: u32, style: TextSettings) -> Edit {
    Edit::TextStyle { guid: id(n), style }
}

#[track_caller]
fn refused(doc: &mut Document, edit: &Edit, why: &str) {
    let before = state(doc);
    let error = doc.edit(edit).unwrap_err().to_string();
    assert!(error.contains(why), "{error}");
    assert_same(&state(doc), &before);
}

/// Do the edit, check that it can be undone and redone, and leave it done.
#[track_caller]
fn done(doc: &mut Document, edit: &Edit) {
    let before = state(doc);
    assert!(doc.edit(edit).unwrap(), "{edit:?} changed nothing");
    let after = state(doc);
    doc.undo().unwrap();
    assert_same(&state(doc), &before);
    doc.redo().unwrap();
    assert_same(&state(doc), &after);
    assert!(!doc.edit(edit).unwrap(), "{edit:?} changed something twice");
}

/// Frame 1 of 100 by 100 with boxes 2 and 3, and text 4.
fn plain() -> Doc {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 100.0, 100.0]);
    d.add(2, Some(1), "RECTANGLE", [40.0, 40.0, 20.0, 20.0]);
    d.add(3, Some(1), "RECTANGLE", [0.0, 0.0, 30.0, 10.0]);
    d.text(4, 1, "Hi", "WIDTH_AND_HEIGHT", [0.0, 80.0, 20.0, 20.0]).derived_glyphs = vec![glyph(0.0)];
    d
}

/// Figma can keep that a layer hugs its content when it fills its parent instead.
#[test]
fn a_layer_that_fills_its_parent_already_is_left_as_it_is() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 200.0, 20.0]).auto_layout = Some(row(0.0, 0.0));
    d.add(2, Some(1), "FRAME", [0.0, 0.0, 200.0, 20.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    d.at(2).layout_child.grow = 1.0;
    d.add(3, Some(2), "RECTANGLE", [0.0, 0.0, 30.0, 20.0]);
    let mut doc = d.open();
    let to = |width| Edit::Sizing { guid: id(2), sizing: SizeSettings { width: Some(width), height: None } };
    assert!(!doc.edit(&to(Sizing::Fill)).unwrap());
    done(&mut doc, &to(Sizing::Hug));
    assert_eq!(rect(&doc, 2)[2], 30.0);
    done(&mut doc, &to(Sizing::Fill));
    assert_eq!(rect(&doc, 2)[2], 200.0);
}

/// Column 1 hugs label 2, which is as wide as its text, paragraph 3, which fills the width, and
/// box 4. Figma measured both texts a bit smaller than the test does.
fn article() -> Doc {
    let mut d = Doc::default();
    let sides = AutoLayout { counter_sizing: None, ..hug(column(0.0, 0.0)) };
    d.add(1, None, "FRAME", [0.0, 0.0, 200.0, 87.0]).auto_layout = Some(sides);
    d.text(2, 1, "Title", "WIDTH_AND_HEIGHT", [0.0, 0.0, 47.0, 19.0]).derived_glyphs = vec![glyph(0.0)];
    d.text(3, 1, "Many words in here to read", "HEIGHT", [0.0, 19.0, 200.0, 38.0]).layout_child.align_self = Some("STRETCH".into());
    d.add(4, Some(1), "RECTANGLE", [0.0, 57.0, 200.0, 30.0]);
    d
}

fn padding(n: u32, padding: [f32; 4]) -> Edit {
    Edit::Padding { guid: id(n), padding }
}

fn font_size(n: u32, size: f32) -> Edit {
    style(n, TextSettings { font_size: Some(size), ..Default::default() })
}

#[test]
fn a_text_that_is_as_before_gets_the_size_from_figma_back() {
    let mut d = article();
    for n in [2, 3] {
        d.at(n).text_style.as_mut().unwrap().font_size = Some(16.0);
    }
    let mut doc = d.open();
    let before = state(&doc);
    let text = |n, text: &str| Edit::Text { guid: id(n), text: text.into() };
    for (there, back) in [
        (font_size(2, 20.0), font_size(2, 16.0)),
        (font_size(3, 20.0), font_size(3, 16.0)),
        (text(2, "Other"), text(2, "Title")),
        (text(3, "Short"), text(3, "Many words in here to read")),
        // The paragraph gets narrower and wraps again.
        (padding(1, [0.0, 0.0, 0.0, 100.0]), padding(1, [0.0; 4])),
    ] {
        done(&mut doc, &there);
        assert_ne!(rect(&doc, 4)[1], 57.0, "{there:?}");
        done(&mut doc, &back);
        assert_same(&state(&doc), &before);
    }

    // How it is aligned does not change how large it is.
    done(&mut doc, &style(2, TextSettings { align_horizontal: Some(TextAlign::Right), ..Default::default() }));
    done(&mut doc, &font_size(2, 20.0));
    assert_eq!(rect(&doc, 2), [0.0, 0.0, 50.0, 20.0]);
    done(&mut doc, &font_size(2, 16.0));
    assert_eq!(rect(&doc, 2), [0.0, 0.0, 47.0, 19.0]);

    // Nor does it change for a duplicate.
    let guid = doc.new_guid();
    doc.edit(&Edit::Duplicate { guid, of: id(2) }).unwrap();
    for (size, expected) in [(20.0, [50.0, 20.0]), (16.0, [47.0, 19.0])] {
        let Edit::TextStyle { style, .. } = font_size(2, size) else { unreachable!() };
        doc.edit(&Edit::TextStyle { guid, style }).unwrap();
        let node = doc.get_node(&guid).unwrap();
        assert_eq!([node.width, node.height], expected);
    }
}

/// Row 1 aligns box 2 and texts 3 and 4 on their baseline, which Figma has 2 px lower in the texts
/// than the test measures it.
fn caption() -> Doc {
    let mut d = Doc::default();
    let settings = AutoLayout { counter_align: Some("BASELINE".into()), ..hug(row(0.0, 0.0)) };
    d.add(1, None, "FRAME", [0.0, 0.0, 90.0, 33.0]).auto_layout = Some(settings);
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 10.0, 30.0]);
    for (n, text, x, width) in [(3, "Title", 10.0, 50.0), (4, "Sub", 60.0, 30.0)] {
        let node = d.text(n, 1, text, "WIDTH_AND_HEIGHT", [x, 13.0, width, 20.0]);
        node.text_style.as_mut().unwrap().font_size = Some(16.0);
        node.derived_glyphs = vec![GlyphRun { y: 17.0, ..glyph(0.0) }];
    }
    d
}

#[test]
fn a_row_is_aligned_on_the_baselines_of_figma() {
    let mut doc = caption().open();
    let before = state(&doc);
    let tops = |doc: &Document| [2, 3, 4].map(|n| rect(doc, n)[1]);
    // Other letters have the same baseline.
    done(&mut doc, &Edit::Text { guid: id(3), text: "Other words".into() });
    assert_eq!(tops(&doc), [0.0, 13.0, 13.0]);
    done(&mut doc, &Edit::Text { guid: id(3), text: "Title".into() });
    assert_same(&state(&doc), &before);

    // Another style is measured, and the text next to it stays where it is.
    done(&mut doc, &font_size(3, 20.0));
    assert_eq!(tops(&doc), [0.0, 15.0, 13.0]);
    done(&mut doc, &font_size(3, 16.0));
    assert_same(&state(&doc), &before);

    // A new text has nothing from Figma.
    let layer = NewLayer { text: Some("New".into()), ..NewLayer::new(LayerKind::Text) };
    let guid = doc.new_guid();
    doc.edit(&Edit::Create { guid, parent: id(1), index: None, layer }).unwrap();
    assert_eq!(doc.get_node(&guid).unwrap().transform.m12, 15.0);
    assert_eq!(tops(&doc), [0.0, 13.0, 13.0]);
}

#[test]
fn a_glyph_that_is_not_on_the_first_line_at_the_top_does_not_tell_the_baseline() {
    let top_of_3 = |set: &dyn Fn(&mut ponte_core::DesignNode)| {
        let mut d = caption();
        set(d.at(3));
        let mut doc = d.open();
        let spacing = LayoutSettings { spacing: Some(5.0), ..Default::default() };
        doc.edit(&layout(1, spacing)).unwrap();
        rect(&doc, 3)[1]
    };
    let align = |n: &mut ponte_core::DesignNode, to: &str| {
        n.text_style.as_mut().unwrap().align_vertical = Some(to.into());
    };
    let fixed = |n: &mut ponte_core::DesignNode| n.text_style.as_mut().unwrap().auto_resize = None;
    assert_eq!(top_of_3(&|_| {}), 13.0);
    // Nothing in the first line has an outline, whether the second one was typed or wrapped.
    let on_line_2 = |n: &mut ponte_core::DesignNode| n.derived_glyphs[0].y = 37.0;
    for text in [" \nTitle", "\u{200b}\nTitle", "\u{200b} Title"] {
        assert_eq!(top_of_3(&|n| { n.text = Some(text.into()); on_line_2(n) }), 15.0, "{text:?}");
    }
    let lines = |n: &mut ponte_core::DesignNode, height| n.text_style.as_mut().unwrap().line_height_px = Some(height);
    assert_eq!(top_of_3(&|n| { lines(n, 20.0); on_line_2(n) }), 15.0);
    // These are on the first one: in a high line, and next to letters that are larger than the style.
    assert_eq!(top_of_3(&|n| { lines(n, 60.0); on_line_2(n) }), 0.0);
    let price = |n: &mut ponte_core::DesignNode| {
        on_line_2(n);
        n.derived_glyphs.push(GlyphRun { font_size: 40.0, ..n.derived_glyphs[0] });
    };
    assert_eq!(top_of_3(&price), 0.0);
    assert_eq!(top_of_3(&fixed), 13.0);
    // The lines are in the middle of a box, which can be higher than they are.
    assert_eq!(top_of_3(&|n| align(n, "CENTER")), 13.0);
    assert_eq!(top_of_3(&|n| { fixed(n); align(n, "CENTER") }), 15.0);

    // Frame 3 has the baseline of text 5, which is as high as the frame.
    let mut d = caption();
    (d.at(3).node_type, d.at(3).text, d.at(3).text_style) = ("FRAME".into(), None, None);
    d.at(3).auto_layout = Some(row(0.0, 0.0));
    let inside = d.text(5, 3, "Title", "HEIGHT", [0.0, 0.0, 50.0, 20.0]);
    inside.layout_child.align_self = Some("STRETCH".into());
    inside.text_style.as_mut().unwrap().align_vertical = Some("CENTER".into());
    inside.derived_glyphs = vec![GlyphRun { y: 17.0, ..glyph(0.0) }];
    let mut doc = d.open();
    doc.edit(&layout(1, LayoutSettings { spacing: Some(5.0), ..Default::default() })).unwrap();
    assert_eq!(rect(&doc, 3)[1], 15.0);
}

/// Copy 20 of component 10, where box 11 and text 12 are aligned on the baseline of Figma. Either the
/// component or the copy has the glyphs that tell it.
fn aligned_component(has_own_glyphs: bool) -> Doc {
    let mut d = component();
    for n in [10, 20] {
        d.at(n).auto_layout.as_mut().unwrap().counter_align = Some("BASELINE".into());
        d.at(n).height = 23.0;
    }
    d.at(12).transform.m12 = 3.0;
    d.at(12).text_style.as_mut().unwrap().font_size = Some(16.0);
    let glyphs = vec![GlyphRun { y: 17.0, ..glyph(0.0) }];
    d.at(12).derived_glyphs = if has_own_glyphs { Vec::new() } else { glyphs.clone() };
    d.at(20).derived_symbol_data[0].derived_glyphs = has_own_glyphs.then_some(glyphs);
    d
}

/// How far text 12 is below the top of copy 20.
fn top_in_copy(doc: &Document) -> f32 {
    let copy = doc.get_node(&id(20)).unwrap();
    let place = copy.derived_symbol_data.iter().filter(|o| o.guid_path == [id(12)]).find_map(|o| o.transform);
    place.unwrap_or(doc.get_node(&id(12)).unwrap().transform).m12
}

#[test]
fn a_resized_copy_is_aligned_on_the_baselines_of_figma() {
    for has_own_glyphs in [false, true] {
        let mut doc = aligned_component(has_own_glyphs).open();
        done(&mut doc, &Edit::Resize { guid: id(20), width: 200.0, height: 40.0 });
        assert_eq!(top_in_copy(&doc), 3.0, "{has_own_glyphs}");
    }
}

#[test]
fn a_copy_of_another_size_follows_the_baselines_of_its_component() {
    let mut d = aligned_component(false);
    d.at(20).width = 120.0;
    d.at(20).auto_layout.as_mut().unwrap().primary_sizing = Some("FIXED".into());
    let mut doc = d.open();
    let before = state(&doc);
    done(&mut doc, &font_size(12, 20.0));
    assert_eq!((rect(&doc, 12)[1], top_in_copy(&doc)), (5.0, 5.0));
    assert_eq!([10, 20].map(|n| rect(&doc, n)[3]), [25.0; 2]);
    done(&mut doc, &font_size(12, 16.0));
    assert_same(&state(&doc), &before);
}

#[test]
fn a_size_that_figma_did_not_measure_is_not_that_of_the_text() {
    // A fixed box, and texts that fill their parent.
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 300.0, 90.0]).auto_layout = Some(row(0.0, 0.0));
    d.text(2, 1, "Fixed", "NONE", [0.0, 0.0, 80.0, 70.0]);
    d.text(3, 1, "Tall", "HEIGHT", [80.0, 0.0, 60.0, 90.0]).layout_child.align_self = Some("STRETCH".into());
    d.text(4, 1, "Wide", "WIDTH_AND_HEIGHT", [140.0, 0.0, 160.0, 18.0]).layout_child.grow = 1.0;
    let mut doc = d.open();
    done(&mut doc, &sizing(2, None, Some(Hug)));
    assert_eq!(rect(&doc, 2)[2..], [80.0, 20.0]);
    done(&mut doc, &sizing(3, None, Some(Hug)));
    assert_eq!(rect(&doc, 3)[2..], [60.0, 20.0]);
    done(&mut doc, &sizing(4, Some(Hug), None));
    assert_eq!(rect(&doc, 4)[2..], [40.0, 20.0]);

    // A layer that was made here has nothing from Figma.
    let layer = NewLayer { text: Some("New".into()), ..NewLayer::new(LayerKind::Text) };
    let guid = doc.new_guid();
    doc.edit(&Edit::Create { guid, parent: id(1), index: None, layer }).unwrap();
    doc.edit(&Edit::Text { guid, text: String::new() }).unwrap();
    assert_eq!(doc.get_node(&guid).map(|n| [n.width, n.height]), Some([0.0, 20.0]));
}

#[test]
fn a_text_was_stretched_by_its_parent_as_that_was() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 300.0, 90.0]).auto_layout = Some(row(0.0, 0.0));
    let tall = d.text(2, 1, "Tall", "HEIGHT", [0.0, 0.0, 60.0, 90.0]);
    tall.layout_child.align_self = Some("STRETCH".into());
    tall.text_style.as_mut().unwrap().font_size = Some(16.0);
    let mut doc = d.open();
    done(&mut doc, &turn(1, LayoutDirection::None));
    for size in [20.0, 16.0] {
        done(&mut doc, &font_size(2, size));
        assert_eq!(rect(&doc, 2)[2..], [60.0, 20.0]);
    }
}

/// Component 10, a row of box 11 and text 12 that hugs them, and copy 20 of it on the page.
fn component() -> Doc {
    let mut d = Doc::default();
    let main = d.add(10, None, "SYMBOL", [0.0, 0.0, 80.0, 20.0]);
    main.auto_layout = Some(hug(row(10.0, 0.0)));
    d.add(11, Some(10), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]).fill_geometry = vec![outline(1)];
    d.at(11).stroke_geometry = vec![outline(1)];
    d.at(11).stroke_weight = 1.0;
    d.at(11).strokes = vec![solid()];
    d.text(12, 10, "Hello", "WIDTH_AND_HEIGHT", [30.0, 0.0, 50.0, 20.0]).derived_glyphs = vec![glyph(0.0)];
    let copy = d.add(20, None, "INSTANCE", [0.0, 100.0, 80.0, 20.0]);
    copy.symbol_id = Some(id(10));
    copy.auto_layout = Some(hug(row(10.0, 0.0)));
    copy.derived_symbol_data = vec![
        SymbolOverride {
            guid_path: vec![id(12)],
            derived_glyphs: Some(vec![glyph(0.0)]),
            ..SymbolOverride::default()
        },
        SymbolOverride {
            guid_path: vec![id(11)],
            stroke_geometry: Some(vec![outline(1)]),
            ..SymbolOverride::default()
        },
    ];
    d
}

/// It is wider than the component, and as high as what is in it.
#[test]
fn a_copy_of_another_width_gets_its_height_back_with_the_component() {
    let mut d = component();
    d.at(12).text_style.as_mut().unwrap().font_size = Some(20.0);
    (d.at(12).width, d.at(10).width, d.at(20).width) = (100.0, 130.0, 200.0);
    d.at(20).auto_layout.as_mut().unwrap().primary_sizing = Some("FIXED".into());
    let mut doc = d.open_with(Box::new(Sized));
    let before = state(&doc);
    done(&mut doc, &font_size(12, 40.0));
    assert_eq!([10, 20].map(|n| rect(&doc, n)[3]), [40.0; 2]);
    done(&mut doc, &font_size(12, 20.0));
    assert_same(&state(&doc), &before);
}

/// The text of the component is a bit smaller in Figma than the test measures it.
#[test]
fn copies_get_the_size_from_figma_back_with_their_component() {
    let mut d = component();
    (d.at(12).width, d.at(12).height) = (47.0, 19.0);
    d.at(12).text_style.as_mut().unwrap().font_size = Some(16.0);
    for n in [10, 20] {
        d.at(n).width = 77.0;
    }
    let mut doc = d.open();
    let before = state(&doc);
    let text = |text: &str| Edit::Text { guid: id(12), text: text.into() };
    for (there, back, width) in
        [(font_size(12, 20.0), font_size(12, 16.0), 80.0), (text("Hello you"), text("Hello"), 120.0)]
    {
        done(&mut doc, &there);
        assert_eq!([10, 20].map(|n| rect(&doc, n)[2]), [width; 2]);
        done(&mut doc, &back);
        assert_same(&state(&doc), &before);
    }
}

fn own_of(doc: &Document, n: u32, inside: u32) -> SymbolOverride {
    let copy = doc.get_node(&id(n)).unwrap();
    copy.derived_symbol_data.iter().find(|o| o.guid_path == [id(inside)]).cloned().unwrap_or_default()
}

#[test]
fn turning_auto_layout_on_places_the_children_and_keeps_the_size() {
    let mut doc = plain().open();
    done(&mut doc, &turn(1, LayoutDirection::Horizontal));
    assert_eq!(rect(&doc, 1), [0.0, 0.0, 100.0, 100.0]);
    assert_eq!([2, 3, 4].map(|n| rect(&doc, n)[0]), [0.0, 20.0, 50.0]);

    let settings = LayoutSettings {
        primary_align: Some(PrimaryAlign::Max),
        counter_align: Some(CounterAlign::Center),
        spacing: Some(5.0),
        padding: Some([0.0, 10.0, 0.0, 0.0]),
        ..Default::default()
    };
    done(&mut doc, &layout(1, settings));
    assert_eq!(rect(&doc, 4), [70.0, 40.0, 20.0, 20.0]);
    assert_eq!(rect(&doc, 3), [35.0, 45.0, 30.0, 10.0]);

    done(&mut doc, &turn(1, LayoutDirection::Vertical));
    assert_eq!(rect(&doc, 4), [35.0, 80.0, 20.0, 20.0]);
    let before = [1, 2, 3, 4].map(|n| rect(&doc, n));
    done(&mut doc, &turn(1, LayoutDirection::None));
    assert_eq!([1, 2, 3, 4].map(|n| rect(&doc, n)), before, "the layers stay where they are");
    done(&mut doc, &Edit::Move { guid: id(2), x: 1.0, y: 2.0 });
}

#[test]
fn wrapping_moves_what_does_not_fit_to_the_next_line() {
    let mut doc = plain().open();
    let settings = LayoutSettings {
        direction: Some(LayoutDirection::Horizontal),
        wrap: Some(true),
        spacing: Some(30.0),
        counter_spacing: Some(5.0),
        ..Default::default()
    };
    done(&mut doc, &layout(1, settings));
    assert_eq!(rect(&doc, 3), [50.0, 0.0, 30.0, 10.0]);
    assert_eq!(rect(&doc, 4), [0.0, 25.0, 20.0, 20.0]);
    let not_in_a_column = LayoutSettings {
        direction: Some(LayoutDirection::Vertical),
        wrap: Some(true),
        ..Default::default()
    };
    refused(&mut doc, &layout(1, not_in_a_column), "Only a row can wrap");
}

#[test]
fn filling_layers_keep_their_side_when_the_direction_changes() {
    let mut doc = plain().open();
    doc.edit(&turn(1, LayoutDirection::Horizontal)).unwrap();
    done(&mut doc, &sizing(3, Some(Fill), None));
    assert_eq!(rect(&doc, 3), [20.0, 0.0, 60.0, 10.0]);
    done(&mut doc, &sizing(2, None, Some(Fill)));
    assert_eq!(rect(&doc, 2), [0.0, 0.0, 20.0, 100.0]);

    done(&mut doc, &turn(1, LayoutDirection::Vertical));
    assert_eq!(rect(&doc, 3), [0.0, 70.0, 100.0, 10.0]);
    assert_eq!(rect(&doc, 2), [0.0, 0.0, 20.0, 70.0]);

    // They keep the size they have, and other settings than that are gone.
    doc.edit(&turn(1, LayoutDirection::None)).unwrap();
    doc.edit(&turn(1, LayoutDirection::Horizontal)).unwrap();
    assert_eq!(rect(&doc, 2)[3], 70.0);
    assert_eq!(rect(&doc, 3)[2], 100.0);
}

#[test]
fn a_side_is_fixed_or_follows_the_content_or_the_parent() {
    let mut doc = plain().open();
    doc.edit(&turn(1, LayoutDirection::Horizontal)).unwrap();
    done(&mut doc, &sizing(1, Some(Hug), Some(Hug)));
    assert_eq!(rect(&doc, 1), [0.0, 0.0, 70.0, 20.0]);
    done(&mut doc, &sizing(1, Some(Fixed), None));
    doc.edit(&Edit::Text { guid: id(4), text: "Hello".into() }).unwrap();
    assert_eq!(rect(&doc, 1), [0.0, 0.0, 70.0, 20.0], "it no longer follows");

    // The text wraps in what is left for it.
    doc.edit(&Edit::Resize { guid: id(1), width: 90.0, height: 20.0 }).unwrap();
    doc.edit(&Edit::Text { guid: id(4), text: "Hi you".into() }).unwrap();
    done(&mut doc, &sizing(4, Some(Fill), None));
    assert_eq!(rect(&doc, 4), [50.0, 0.0, 40.0, 40.0]);
    done(&mut doc, &sizing(4, Some(Hug), None));
    assert_eq!(rect(&doc, 4), [50.0, 0.0, 60.0, 20.0]);
    done(&mut doc, &sizing(4, None, Some(Fixed)));

    refused(&mut doc, &sizing(2, Some(Hug), None), "as large as its content");
    refused(&mut doc, &sizing(4, Some(Hug), Some(Fixed)), "is as high, too");
    refused(&mut doc, &sizing(1, Some(Fill), None), "that auto-layout places");
}

#[test]
fn a_parent_is_not_as_large_as_what_fills_it() {
    let hugging = || {
        let mut d = plain();
        d.at(1).auto_layout = Some(hug(row(0.0, 0.0)));
        d.open()
    };
    // Along the row, the parent has to know how much room there is.
    let mut doc = hugging();
    doc.edit(&sizing(1, None, Some(Hug))).unwrap();
    let hugs = |doc: &Document, axis| doc.get_node(&id(1)).unwrap().auto_layout.as_ref().unwrap().hugs(axis);
    done(&mut doc, &sizing(2, Some(Fill), None));
    assert_eq!((hugs(&doc, 0), hugs(&doc, 1)), (false, true));

    // Across it, the others still decide until there are none.
    let mut doc = hugging();
    done(&mut doc, &sizing(2, None, Some(Fill)));
    done(&mut doc, &sizing(3, None, Some(Fill)));
    assert!(hugs(&doc, 1));
    assert_eq!(rect(&doc, 2)[3], 20.0);
    done(&mut doc, &sizing(4, None, Some(Fill)));
    assert!(!hugs(&doc, 1));

    // The other way round, the children keep the size they have.
    done(&mut doc, &sizing(1, None, Some(Hug)));
    let child = &doc.get_node(&id(2)).unwrap().layout_child;
    assert_eq!((child.grow, child.align_self.as_deref()), (0.0, None));
}

#[test]
fn only_frames_and_components_have_auto_layout() {
    let mut d = component();
    d.add(1, None, "GROUP", [0.0, 0.0, 20.0, 20.0]);
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.add(3, None, "FRAME", [0.0, 0.0, 20.0, 20.0]);
    let mut doc = d.open();
    for n in [1, 2, 12] {
        refused(&mut doc, &turn(n, LayoutDirection::Vertical), "Only frames and main components");
    }
    refused(&mut doc, &turn(20, LayoutDirection::Vertical), "in its main component");
    refused(&mut doc, &turn(0, LayoutDirection::Vertical), "a page");
    let spacing = LayoutSettings { spacing: Some(1.0), ..Default::default() };
    refused(&mut doc, &layout(3, spacing), "Give a direction");
    refused(&mut doc, &Edit::Clip { guid: id(2), clips: true }, "Only frames");
    refused(&mut doc, &stroke(1, StrokeSettings::default()), "A group has no stroke");
    refused(&mut doc, &style(2, TextSettings::default()), "not a text");
    refused(&mut doc, &Edit::Name { guid: id(2), name: " ".into() }, "needs a name");
}

#[test]
fn copies_follow_the_auto_layout_of_their_component() {
    let mut doc = component().open();
    done(&mut doc, &turn(10, LayoutDirection::Vertical));
    assert_eq!(rect(&doc, 10), [0.0, 0.0, 50.0, 50.0]);
    assert_eq!(rect(&doc, 20), [0.0, 100.0, 50.0, 50.0]);
    let mut doc = component().open();
    done(&mut doc, &sizing(10, Some(Fixed), None));
    doc.edit(&Edit::Text { guid: id(12), text: "Hello you".into() }).unwrap();
    assert_eq!(rect(&doc, 20), [0.0, 100.0, 80.0, 20.0]);
}

#[test]
fn a_copy_can_hug_its_content_again() {
    let mut doc = component().open();
    doc.edit(&Edit::Resize { guid: id(20), width: 200.0, height: 20.0 }).unwrap();
    done(&mut doc, &sizing(20, Some(Hug), None));
    assert_eq!(rect(&doc, 20), [0.0, 100.0, 80.0, 20.0]);
    doc.edit(&Edit::Text { guid: id(12), text: "Hello you".into() }).unwrap();
    assert_eq!(rect(&doc, 20), [0.0, 100.0, 120.0, 20.0]);
}

#[test]
fn copies_follow_strokes_and_text_styles() {
    let mut doc = component().open();
    let thick = StrokeSettings { weight: Some(4.0), align: Some(StrokeAlign::Outside), ..Default::default() };
    done(&mut doc, &stroke(11, thick));
    assert!(doc.get_node(&id(11)).unwrap().stroke_geometry.is_empty(), "the outline had the old weight");
    assert!(own_of(&doc, 20, 11).stroke_geometry.is_none_or(|g| g.is_empty()));
    done(&mut doc, &style(12, TextSettings { font_weight: Some(700), ..Default::default() }));
    assert!(doc.get_node(&id(12)).unwrap().derived_glyphs.is_empty(), "the letters are others now");
    assert!(own_of(&doc, 20, 12).derived_glyphs.is_none_or(|g| g.is_empty()));
    doc.undo();
    doc.undo();
    assert_eq!(own_of(&doc, 20, 12).derived_glyphs, Some(vec![glyph(0.0)]));
    assert_eq!(own_of(&doc, 20, 11).stroke_geometry, Some(vec![outline(1)]));
}

#[test]
fn a_stroke_only_loses_its_outline_when_that_no_longer_fits() {
    let mut doc = component().open();
    let paint = StrokeSettings { paints: Some(vec![solid(), solid()]), ..Default::default() };
    done(&mut doc, &stroke(11, paint));
    assert_eq!(doc.get_node(&id(11)).unwrap().stroke_geometry, [outline(1)]);

    let mut d = Doc::default();
    let icon = d.add(1, None, "VECTOR", [0.0, 0.0, 20.0, 20.0]);
    (icon.stroke_weight, icon.strokes, icon.stroke_geometry) = (2.0, vec![solid()], vec![outline(1)]);
    let mut doc = d.open();
    done(&mut doc, &stroke(1, StrokeSettings { paints: Some(Vec::new()), ..Default::default() }));
    let thick = StrokeSettings { weight: Some(4.0), ..Default::default() };
    refused(&mut doc, &stroke(1, thick), "finished outline");
}

#[test]
fn strokes_that_take_space_reflow_the_container() {
    let mut d = plain();
    let mut settings = row(0.0, 0.0);
    settings.strokes_take_space = true;
    d.at(1).auto_layout = Some(settings);
    let mut doc = d.open();
    let paints = Some(vec![solid()]);
    done(&mut doc, &stroke(1, StrokeSettings { paints, weight: Some(3.0), ..Default::default() }));
    assert_eq!(rect(&doc, 2), [3.0, 3.0, 20.0, 20.0]);
}

/// Texts are as wide as their font size, and their lines as high.
struct Sized;

impl ponte_layout::TextMeasurer for Sized {
    fn measure(
        &mut self,
        text: &str,
        style: &ponte_core::TextStyle,
        _: Option<f32>,
    ) -> ponte_layout::TextMetrics {
        let size = style.font_size.unwrap_or(10.0);
        let height = style.resolved_line_height_px().unwrap_or(size);
        ponte_layout::TextMetrics { width: text.len() as f32 * size, height, baseline: size }
    }
}

#[test]
fn a_text_is_measured_again_when_its_letters_change() {
    let mut doc = plain().open_with(Box::new(Sized));
    let font = |font_size| TextSettings { font_size: Some(font_size), ..Default::default() };
    done(&mut doc, &style(4, font(30.0)));
    assert_eq!(rect(&doc, 4), [0.0, 80.0, 60.0, 30.0]);
    let line = TextSettings { line_height: Some(LineHeight::Percent(150.0)), ..Default::default() };
    done(&mut doc, &style(4, line));
    assert_eq!(rect(&doc, 4), [0.0, 80.0, 60.0, 45.0]);

    let mut doc = plain().open_with(Box::new(Sized));
    let align = TextSettings { align_horizontal: Some(TextAlign::Center), ..Default::default() };
    done(&mut doc, &style(4, align));
    assert_eq!(rect(&doc, 4), [0.0, 80.0, 20.0, 20.0], "Figma measured it");
}

#[test]
fn a_new_layer_takes_every_setting_at_once() {
    let mut doc = plain().open();
    let parent = doc.new_guid();
    let card = NewLayer {
        name: Some("Card".into()),
        layout: Some(LayoutSettings {
            direction: Some(LayoutDirection::Vertical),
            spacing: Some(8.0),
            padding: Some([10.0; 4]),
            ..Default::default()
        }),
        clips: Some(true),
        width: Some(200.0),
        stroke: Some(StrokeSettings { paints: Some(vec![solid()]), ..Default::default() }),
        opacity: Some(0.5),
        ..NewLayer::new(LayerKind::Frame)
    };
    done_once(&mut doc, &Edit::Create { guid: parent, parent: id(0), index: None, layer: card });
    let node = doc.get_node(&parent).unwrap();
    assert_eq!((node.width, node.height), (200.0, 20.0));
    assert_eq!((node.name.as_str(), node.clips_content, node.stroke_weight, node.opacity), ("Card", true, 1.0, 0.5));

    let title = doc.new_guid();
    let text = NewLayer {
        text: Some("Some title".into()),
        style: Some(TextSettings { font_weight: Some(600), font_size: Some(20.0), ..Default::default() }),
        sizing: Some(SizeSettings { width: Some(Fill), height: None }),
        ..NewLayer::new(LayerKind::Text)
    };
    done_once(&mut doc, &Edit::Create { guid: title, parent, index: None, layer: text });
    let node = doc.get_node(&title).unwrap();
    assert_eq!((node.transform.m02, node.width, node.height), (10.0, 180.0, 20.0));
    assert_eq!(node.text_style.as_ref().unwrap().font_style.as_deref(), Some("Semi Bold"));
    assert_eq!(doc.get_node(&parent).unwrap().height, 40.0);

    let wrong = NewLayer { style: Some(TextSettings::default()), ..NewLayer::new(LayerKind::Frame) };
    let guid = doc.new_guid();
    refused(&mut doc, &Edit::Create { guid, parent, index: None, layer: wrong }, "not a text");
    let wrong = NewLayer {
        sizing: Some(SizeSettings { width: Some(Fill), height: None }),
        ..NewLayer::new(LayerKind::Frame)
    };
    refused(&mut doc, &Edit::Create { guid, parent: id(0), index: None, layer: wrong }, "that auto-layout places");
}

#[track_caller]
fn done_once(doc: &mut Document, edit: &Edit) {
    let before = state(doc);
    assert!(doc.edit(edit).unwrap());
    let after = state(doc);
    doc.undo().unwrap();
    assert_same(&state(doc), &before);
    doc.redo().unwrap();
    assert_same(&state(doc), &after);
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn settings_are_saved_in_a_newer_version_of_the_file() {
    let dir = Folder(std::env::temp_dir().join(format!("ponte-settings-{}", std::process::id())));
    fs::create_dir_all(&dir.0).unwrap();
    let size = |n: u32, parent, kind: &str| Node::new(n, Some(parent), kind).pair("size", 40.0, 40.0);
    let nodes = vec![
        Node::new(1, None, "CANVAS"),
        size(2, 1, "FRAME").name("stackMode", "HORIZONTAL"),
        size(3, 2, "RECTANGLE"),
        size(4, 2, "TEXT").text("four"),
    ];
    write_fig(&dir.0.join("design.fig"), nodes);
    let path = dir.0.join("a.ponte");
    let open = |name: &str| Document::open(&dir.0.join(name), None, Box::new(Mono)).unwrap().document;
    let version = || fs::read_to_string(&path).unwrap().lines().nth(2).unwrap().trim().to_string();
    let edits: [(u32, Edit); 7] = [
        (1, layout(2, LayoutSettings { spacing: Some(4.0), ..Default::default() })),
        (4, turn(2, LayoutDirection::None)),
        (4, Edit::Name { guid: id(3), name: "Box".into() }),
        (4, Edit::Clip { guid: id(2), clips: !open("design.fig").get_node(&id(2)).unwrap().clips_content }),
        (4, stroke(3, StrokeSettings { paints: Some(vec![solid()]), ..Default::default() })),
        (4, style(4, TextSettings { font_weight: Some(700), ..Default::default() })),
        (1, sizing(4, Some(Fill), None)),
    ];
    for (needs, edit) in edits {
        let mut doc = open("design.fig");
        assert!(doc.edit(&edit).unwrap(), "{edit:?}");
        doc.save(&path).unwrap();
        assert_eq!(version(), format!("\"version\": {needs},"), "{edit:?}");
        assert_same(&state(&open("a.ponte")), &state(&doc));
        if needs == 4 {
            let text = fs::read_to_string(&path).unwrap().replace("\"version\": 4", "\"version\": 2");
            fs::write(&path, text).unwrap();
            let error = Document::open(&path, None, Box::new(Mono)).err().unwrap().to_string();
            assert!(error.contains("need version 4"), "{error}");
        }
        fs::remove_file(&path).unwrap();
    }

    // The name of a new layer was there before.
    let mut doc = open("design.fig");
    let guid: Guid = doc.new_guid();
    let layer = NewLayer::new(LayerKind::Frame);
    doc.edit(&Edit::Create { guid, parent: id(1), index: None, layer }).unwrap();
    doc.edit(&Edit::Name { guid, name: "Mine".into() }).unwrap();
    doc.save(&path).unwrap();
    assert_eq!(version(), "\"version\": 2,");
    assert_eq!(open("a.ponte").get_node(&guid).unwrap().name, "Mine");
}

#[test]
fn a_design_without_a_fig_can_have_settings() {
    let dir = Folder(std::env::temp_dir().join(format!("ponte-settings-blank-{}", std::process::id())));
    fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("a.ponte");
    let mut doc = Document::blank(Some(&path), Box::new(Mono));
    let [frame, text] = std::array::from_fn(|_| doc.new_guid());
    for (guid, parent, kind) in [(frame, FIRST_PAGE, LayerKind::Frame), (text, frame, LayerKind::Text)] {
        doc.edit(&Edit::Create { guid, parent, index: None, layer: NewLayer::new(kind) }).unwrap();
    }
    doc.save(&path).unwrap();
    let saved = || fs::read_to_string(&path).unwrap();
    assert!(saved().contains("\"version\": 3"));

    let row = LayoutSettings { direction: Some(LayoutDirection::Horizontal), ..Default::default() };
    let bold = TextSettings { font_weight: Some(700), ..Default::default() };
    for edit in [
        Edit::AutoLayout { guid: frame, layout: row },
        Edit::Stroke { guid: frame, stroke: StrokeSettings { paints: Some(vec![solid()]), ..Default::default() } },
        Edit::TextStyle { guid: text, style: bold },
    ] {
        assert!(doc.edit(&edit).unwrap(), "{edit:?}");
    }
    doc.save(&path).unwrap();
    assert!(saved().contains("\"version\": 4") && !saved().contains("source"), "{}", saved());
    let opened = Document::open(&path, None, Box::new(Mono)).unwrap();
    assert!(opened.missing.is_empty() && opened.document.has_no_fig());
    assert_same(&state(&opened.document), &state(&doc));

    let whole = saved();
    for version in 1..4 {
        fs::write(&path, whole.replace("\"version\": 4", &format!("\"version\": {version}"))).unwrap();
        assert!(Document::open(&path, None, Box::new(Mono)).is_err(), "{version}");
    }
}
