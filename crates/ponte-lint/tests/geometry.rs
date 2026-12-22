//! Every rule has a layout that breaks it and a similar one that does not.

#[path = "../../ponte-layout/tests/common/mod.rs"]
mod common;

use common::*;
use ponte_core::{Color, DesignNode, LayoutMode, Matrix2D, Paint};
use ponte_layout::{TextMeasurer, TextMetrics};
use ponte_lint::{contrast_ratio, lint_geometry, Finding, GeometryOptions, Rule, Severity};

fn paint(hex: &str, opacity: f32) -> Paint {
    Paint::Solid {
        color: Color::from_hex(hex).unwrap(),
        opacity,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    }
}

fn mono(node: &DesignNode, width: f32) -> Option<TextMetrics> {
    let style = node.text_style.as_ref()?;
    Some(Mono.measure(node.text.as_deref()?, style, Some(width)))
}

fn lint(d: &Doc) -> Vec<Finding> {
    lint_geometry(
        id(1),
        |g| d.nodes.get(g),
        None,
        &GeometryOptions::default(),
        &mut mono,
    )
}

#[track_caller]
fn expect(d: &Doc, rules: &[(Rule, u32)]) -> Vec<Finding> {
    let findings = lint(d);
    let found: Vec<_> = findings.iter().map(|f| (f.rule, f.guid.local_id)).collect();
    assert_eq!(found, rules, "{findings:#?}");
    findings
}

/// A 200 by 100 frame, layer 1.
fn frame() -> Doc {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [500.0, 500.0, 200.0, 100.0]);
    d
}

#[test]
fn collapsed_layers_with_content() {
    let mut d = frame();
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 0.0, 20.0]).fills = vec![paint("#ff0000", 1.0)];
    let found = expect(&d, &[(Rule::Collapsed, 2)]);
    assert_eq!(found[0].severity, Severity::Error);
    assert!(found[0].message.contains("width is 0px"), "{}", found[0].message);

    // Lines, spacers and empty text are flat on purpose.
    let mut d = frame();
    d.add(2, Some(1), "LINE", [0.0, 0.0, 50.0, 0.0]).strokes = vec![paint("#ff0000", 1.0)];
    d.add(3, Some(1), "FRAME", [0.0, 0.0, 50.0, 0.0]);
    d.text(4, 1, "", "WIDTH_AND_HEIGHT", [0.0, 0.0, 0.0, 20.0]);
    // An empty result of combining shapes.
    d.add(5, Some(1), "BOOLEAN_OPERATION", [0.0, 0.0, 0.0, 0.0]).fills = vec![paint("#ff0000", 1.0)];
    expect(&d, &[]);
}

#[test]
fn flow_children_that_do_not_fit() {
    let mut d = frame();
    d.at(1).auto_layout = Some(row(0.0, 0.0));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 150.0, 50.0]);
    d.add(3, Some(1), "RECTANGLE", [150.0, 0.0, 80.0, 50.0]);
    let found = expect(&d, &[(Rule::Overflow, 1)]);
    assert_eq!(found[0].related, Some(id(3)));
    assert!(found[0].message.contains("30px"), "{}", found[0].message);

    d.at(1).clips_content = true;
    expect(&d, &[(Rule::Clipped, 1)]);

    // A badge that hangs over the edge is placed there by hand.
    d.at(3).layout_child.absolute = true;
    expect(&d, &[]);
}

#[test]
fn text_larger_than_its_box() {
    let mut d = frame();
    d.text(2, 1, "one two three", "NONE", [0.0, 0.0, 70.0, 20.0]);
    let found = expect(&d, &[(Rule::Overflow, 2)]);
    assert!(found[0].message.contains("20px too high"), "{}", found[0].message);

    // A box slightly lower than its lines still shows every letter.
    d.at(2).text_style.as_mut().unwrap().line_height_px = Some(20.0);
    d.at(2).height = 37.0;
    expect(&d, &[]);
    d.at(2).height = 20.0;
    // Text that ends in an ellipsis is cut on purpose.
    d.at(2).text_style.as_mut().unwrap().truncate = true;
    expect(&d, &[]);
    d.at(2).text_style.as_mut().unwrap().truncate = false;

    // An unbreakable word can be wider than a box that grows in height.
    d.at(2).text_style.as_mut().unwrap().auto_resize = Some("HEIGHT".into());
    d.at(2).width = 40.0;
    d.at(2).height = 60.0;
    let found = expect(&d, &[(Rule::Overflow, 2)]);
    assert!(found[0].message.contains("10px too wide"), "{}", found[0].message);

    d.at(2).width = 70.0;
    d.at(2).height = 40.0;
    expect(&d, &[]);

    // No measurement, no finding.
    d.at(2).height = 5.0;
    let options = GeometryOptions::default();
    let get = |g: &ponte_core::Guid| d.nodes.get(g);
    assert!(lint_geometry(id(1), get, None, &options, &mut |_, _| None).is_empty());
}

#[test]
fn text_cut_off_by_any_layer_around_it() {
    let mut d = frame();
    d.at(1).clips_content = true;
    d.add(2, Some(1), "FRAME", [150.0, 0.0, 200.0, 100.0]);
    d.text(3, 2, "label", "WIDTH_AND_HEIGHT", [20.0, 0.0, 50.0, 20.0]);
    let found = expect(&d, &[(Rule::Clipped, 3)]);
    assert!(found[0].message.starts_with("20px"), "{}", found[0].message);

    // Only the empty edge of a centered label is cut off.
    d.text(4, 2, "ab", "NONE", [15.0, 40.0, 40.0, 20.0]);
    d.at(3).transform.m02 = 0.0;
    expect(&d, &[(Rule::Clipped, 4)]);
    d.at(4).text_style.as_mut().unwrap().align_horizontal = Some("CENTER".into());
    expect(&d, &[]);

    // Fully out of view, as in a scrolling list, and fully in view.
    for x in [60.0, 0.0] {
        d.at(3).transform.m02 = x;
        expect(&d, &[]);
    }
}

#[test]
fn layers_that_cover_each_other() {
    let mut d = frame();
    d.at(1).auto_layout = Some(row(0.0, 0.0));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 50.0, 50.0]);
    d.add(3, Some(1), "RECTANGLE", [40.0, 0.0, 50.0, 50.0]);
    let found = expect(&d, &[(Rule::Overlap, 3)]);
    assert_eq!(found[0].related, Some(id(2)));
    // Avatars in a stack.
    d.at(1).auto_layout = Some(row(-10.0, 0.0));
    expect(&d, &[]);

    // Outside auto-layout only text on text is a problem.
    d.at(1).auto_layout = None;
    expect(&d, &[]);
    d.text(4, 1, "one", "WIDTH_AND_HEIGHT", [100.0, 0.0, 30.0, 20.0]);
    d.text(5, 1, "two", "WIDTH_AND_HEIGHT", [100.0, 10.0, 30.0, 20.0]);
    expect(&d, &[(Rule::Overlap, 5)]);
    d.at(5).transform.m12 = 17.0;
    expect(&d, &[]);
}

#[test]
fn contrast_against_what_is_really_behind_the_text() {
    assert!((contrast_ratio(Color::new(1.0, 1.0, 1.0, 1.0), Color::new(0.0, 0.0, 0.0, 1.0)) - 21.0).abs() < 0.01);

    let mut d = frame();
    d.at(1).fills = vec![paint("#141414", 1.0)];
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 200.0, 100.0]).fills = vec![paint("#ffffff", 0.1)];
    d.text(3, 1, "label", "WIDTH_AND_HEIGHT", [10.0, 10.0, 50.0, 20.0]).fills =
        vec![paint("#666666", 1.0)];
    let found = expect(&d, &[(Rule::LowContrast, 3)]);
    // The translucent white layer lightens the background.
    assert!(found[0].message.contains("#666666 on #2c2c2c"), "{}", found[0].message);

    // Between 3:1 and 4.5:1 is enough for large text only.
    d.at(3).fills = vec![paint("#808080", 1.0)];
    expect(&d, &[(Rule::LowContrast, 3)]);
    d.at(3).text_style.as_mut().unwrap().font_size = Some(24.0);
    expect(&d, &[]);

    // Opacity of the layers around the text counts.
    d.at(3).fills = vec![paint("#ffffff", 1.0)];
    expect(&d, &[]);
    d.at(3).opacity = 0.2;
    expect(&d, &[(Rule::LowContrast, 3)]);
}

#[test]
fn unknown_backgrounds_are_not_judged() {
    let mut d = frame();
    d.text(3, 1, "label", "WIDTH_AND_HEIGHT", [10.0, 10.0, 50.0, 20.0]).fills =
        vec![paint("#222222", 1.0)];
    // Nothing behind it.
    expect(&d, &[]);
    let options = GeometryOptions {
        backdrop: Some(Color::new(0.0, 0.0, 0.0, 1.0)),
        ..GeometryOptions::default()
    };
    let get = |g: &ponte_core::Guid| d.nodes.get(g);
    let found = lint_geometry(id(1), get, None, &options, &mut mono);
    assert_eq!(found[0].rule, Rule::LowContrast);

    // An image over a known color, and an instance whose content is not looked at.
    for kind in ["RECTANGLE", "INSTANCE"] {
        let mut d = frame();
        d.at(1).fills = vec![paint("#141414", 1.0)];
        d.add(2, Some(1), kind, [0.0, 0.0, 200.0, 100.0]).fills = vec![Paint::Image {
            hash: None,
            opacity: 1.0,
            visible: true,
            scale_mode: None,
            transform: None,
        }];
        d.text(3, 1, "label", "WIDTH_AND_HEIGHT", [10.0, 10.0, 50.0, 20.0]).fills =
            vec![paint("#222222", 1.0)];
        expect(&d, &[]);
    }
}

#[test]
fn hidden_layers_and_rotation() {
    let mut d = frame();
    d.at(1).auto_layout = Some(row(0.0, 0.0));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 500.0, 50.0]).visible = false;
    expect(&d, &[]);
    // A quarter turn moves the layer to the left of its origin.
    let node = d.add(3, Some(1), "RECTANGLE", [50.0, 0.0, 90.0, 50.0]);
    node.transform = Matrix2D {
        m00: 0.0,
        m01: -1.0,
        m02: 50.0,
        m10: 1.0,
        m11: 0.0,
        m12: 0.0,
    };
    expect(&d, &[]);
    d.at(3).transform.m02 = 40.0;
    expect(&d, &[(Rule::Overflow, 1)]);
}

#[test]
fn checks_what_a_browser_would_show() {
    let mut d = frame();
    d.at(1).auto_layout = Some(row(0.0, 0.0));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 150.0, 50.0]);
    // Figma lets a filling frame get narrower than its content; CSS does not.
    d.add(3, Some(1), "FRAME", [150.0, 0.0, 50.0, 50.0]).auto_layout = Some(row(0.0, 0.0));
    d.at(3).layout_child.grow = 1.0;
    d.at(3).clips_content = false;
    d.add(4, Some(3), "RECTANGLE", [0.0, 0.0, 80.0, 50.0]);
    expect(&d, &[(Rule::Overflow, 3)]);

    let css = d.solve(1, LayoutMode::CssNative, &[]);
    let found = lint_geometry(
        id(1),
        |g| d.nodes.get(g),
        Some(&css),
        &GeometryOptions::default(),
        &mut mono,
    );
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!((found[0].rule, found[0].guid), (Rule::Overflow, id(1)));
}
