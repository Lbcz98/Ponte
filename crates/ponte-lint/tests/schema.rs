#[path = "../../ponte-layout/tests/common/mod.rs"]
mod common;

use common::*;
use ponte_code::DesignSystemWorkspace;
use ponte_core::{
    own_layout, Color, CornerRadii, DesignToken, Edit, Guid, LayoutDirection, LayoutSettings, LineHeight, Paint,
    SizeSettings, Sizing, StrokeSettings, TextSettings, TokenCategory, TokenTier,
};
use ponte_lint::{lint_edit, Finding, Rule, Severity};

fn token(category: TokenCategory, path: &str, value: &str) -> DesignToken {
    DesignToken {
        path: path.into(),
        css_var: None,
        tailwind_class: None,
        tier: TokenTier::Semantic,
        category,
        value: value.into(),
        description: None,
        usage: None,
        source: "test".into(),
    }
}

fn workspace() -> DesignSystemWorkspace {
    let mut ws = DesignSystemWorkspace::new();
    ws.tokens = vec![
        token(TokenCategory::Spacing, "space.md", "16px"),
        token(TokenCategory::Radius, "radius.sm", "4px"),
        token(TokenCategory::Color, "color.accent", "#0055ff"),
    ];
    ws
}

/// Page 1 with an auto-layout row 2 (children 3 to 5) and a free rectangle 6.
fn doc() -> Doc {
    let mut d = Doc::default();
    d.add(1, None, "CANVAS", [0.0; 4]);
    let mut al = row(8.0, 0.0);
    al.counter_sizing = Some(HUG.into());
    d.add(2, Some(1), "FRAME", [0.0, 0.0, 200.0, 50.0]).auto_layout = Some(al);
    d.add(3, Some(2), "RECTANGLE", [0.0, 0.0, 50.0, 50.0]);
    d.add(4, Some(2), "RECTANGLE", [58.0, 0.0, 92.0, 50.0]).layout_child.grow = 1.0;
    d.text(5, 2, "label", "WIDTH_AND_HEIGHT", [150.0, 0.0, 50.0, 20.0]);
    d.add(6, Some(1), "RECTANGLE", [300.0, 0.0, 40.0, 40.0]);
    d
}

fn check(d: &Doc, edit: Edit) -> Vec<Finding> {
    check_with(d, &edit, &workspace())
}

fn check_with(d: &Doc, edit: &Edit, ws: &DesignSystemWorkspace) -> Vec<Finding> {
    let get = |g: &Guid| d.nodes.get(g);
    lint_edit(edit, get, |n| own_layout(n, get).cloned(), ws)
}

#[track_caller]
fn expect(edit: Edit, expected: &[(Severity, Rule)]) {
    let findings = check(&doc(), edit.clone());
    let found: Vec<_> = findings.iter().map(|f| (f.severity, f.rule)).collect();
    assert_eq!(found, expected, "{edit:?}: {findings:#?}");
}

const E: Severity = Severity::Error;

#[test]
fn whole_layers_cannot_be_checked_yet() {
    let new = ponte_core::Guid::new(1 << 31, 1);
    let layer = ponte_core::NewLayer::new(ponte_core::LayerKind::Frame);
    for edit in [
        Edit::Create { guid: new, parent: id(2), index: None, layer },
        Edit::Duplicate { guid: new, of: id(3) },
        Edit::Delete { guid: id(3) },
        Edit::Reparent { guid: id(3), parent: id(1), index: None },
    ] {
        expect(edit, &[(E, Rule::NotApplicable)]);
    }
}
const W: Severity = Severity::Warning;

#[test]
fn layers_that_cannot_take_the_edit() {
    let guid = id(99);
    expect(Edit::Opacity { guid, opacity: 0.5 }, &[(E, Rule::UnknownLayer)]);
    expect(Edit::Move { guid: id(1), x: 1.0, y: 1.0 }, &[(E, Rule::NotApplicable)]);
    expect(Edit::Move { guid: id(3), x: 1.0, y: 1.0 }, &[(E, Rule::NotApplicable)]);
    expect(Edit::Move { guid: id(6), x: 1.0, y: 1.0 }, &[]);
    expect(Edit::Reorder { guid: id(6), index: 0 }, &[(E, Rule::NotApplicable)]);
    expect(Edit::Reorder { guid: id(3), index: 3 }, &[(E, Rule::InvalidValue)]);
    expect(Edit::Reorder { guid: id(3), index: 2 }, &[]);
    expect(Edit::Text { guid: id(3), text: "a".into() }, &[(E, Rule::NotApplicable)]);
    expect(Edit::Text { guid: id(5), text: "a".into() }, &[]);
    expect(Edit::Spacing { guid: id(6), spacing: 16.0 }, &[(E, Rule::NotApplicable)]);
    expect(Edit::Padding { guid: id(3), padding: [16.0; 4] }, &[(E, Rule::NotApplicable)]);
}

#[test]
fn values_out_of_range() {
    let guid = id(6);
    expect(Edit::Opacity { guid, opacity: 1.5 }, &[(E, Rule::InvalidValue)]);
    expect(Edit::Opacity { guid, opacity: f32::NAN }, &[(E, Rule::InvalidValue)]);
    expect(Edit::Opacity { guid, opacity: 0.5 }, &[]);
    expect(Edit::Resize { guid, width: -1.0, height: 40.0 }, &[(E, Rule::InvalidValue)]);
    let mut radii = CornerRadii { top_left: -4.0, ..CornerRadii::default() };
    expect(Edit::CornerRadius { guid, radii }, &[(E, Rule::InvalidValue)]);
    radii.top_left = 4.0;
    expect(Edit::CornerRadius { guid, radii }, &[]);
    let padding = [16.0, -1.0, 0.0, 0.0];
    expect(Edit::Padding { guid: id(2), padding }, &[(E, Rule::InvalidValue)]);
    let fills = vec![solid(Color::new(255.0, 0.0, 0.0, 1.0))];
    expect(Edit::Fills { guid, fills }, &[(E, Rule::InvalidValue)]);
}

fn solid(color: Color) -> Paint {
    Paint::Solid {
        color,
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    }
}

#[test]
fn edits_without_effect_or_with_a_side_effect() {
    expect(Edit::Visible { guid: id(6), visible: true }, &[(W, Rule::NoEffect)]);
    expect(Edit::Visible { guid: id(6), visible: false }, &[]);
    expect(Edit::Reorder { guid: id(4), index: 1 }, &[(W, Rule::NoEffect)]);

    // The row hugs its height, layer 4 fills the width, and the text follows its content.
    expect(Edit::Resize { guid: id(2), width: 300.0, height: 50.0 }, &[]);
    expect(Edit::Resize { guid: id(2), width: 200.0, height: 60.0 }, &[(W, Rule::Detaches)]);
    expect(Edit::Resize { guid: id(4), width: 60.0, height: 50.0 }, &[(W, Rule::Detaches)]);
    expect(Edit::Resize { guid: id(5), width: 80.0, height: 20.0 }, &[(W, Rule::Detaches)]);

    let mut d = doc();
    d.at(2).auto_layout.as_mut().unwrap().primary_align = Some("SPACE_BETWEEN".into());
    let found = check(&d, Edit::Spacing { guid: id(2), spacing: 16.0 });
    assert_eq!(found[0].rule, Rule::NoEffect);
}

#[test]
fn values_that_are_not_tokens() {
    let guid = id(2);
    expect(Edit::Spacing { guid, spacing: 16.0 }, &[]);
    expect(Edit::Spacing { guid, spacing: -16.0 }, &[]);
    expect(Edit::Spacing { guid, spacing: 0.0 }, &[]);
    let found = check(&doc(), Edit::Spacing { guid, spacing: 15.0 });
    assert_eq!(
        found[0].message,
        "Spacing 15px is not a token. The nearest is `space.md` (16px)."
    );
    // One finding per value, not per side.
    expect(Edit::Padding { guid, padding: [15.0, 15.0, 16.0, 0.0] }, &[(W, Rule::OffToken)]);

    let guid = id(6);
    let round = |r| CornerRadii { top_left: r, top_right: r, bottom_right: r, bottom_left: r };
    expect(Edit::CornerRadius { guid, radii: round(5.0) }, &[(W, Rule::OffToken)]);
    // Fully round, whatever the number.
    expect(Edit::CornerRadius { guid, radii: round(999.0) }, &[]);

    let fills = |hex| vec![solid(Color::from_hex(hex).unwrap())];
    expect(Edit::Fills { guid, fills: fills("#0055ff") }, &[]);
    expect(Edit::Fills { guid, fills: fills("#ff0000") }, &[(W, Rule::OffToken)]);

    // Without tokens there is nothing to compare with.
    let edit = Edit::Fills { guid, fills: fills("#ff0000") };
    let d = doc();
    assert!(check_with(&d, &edit, &DesignSystemWorkspace::new()).is_empty());
}

#[test]
fn boolean_shapes_that_cannot_be_drawn_again() {
    use ponte_core::BooleanOperation::{Subtract, Union};
    let boolean = |n, operation| Edit::Boolean { guid: id(n), operation };
    let mut d = doc();
    d.add(7, Some(1), "BOOLEAN_OPERATION", [0.0, 0.0, 40.0, 40.0]).boolean_operation = Some(Union);
    d.add(8, Some(7), "RECTANGLE", [0.0, 0.0, 40.0, 40.0]);
    let rules = |d: &Doc, edit| check(d, edit).iter().map(|f| (f.severity, f.rule)).collect::<Vec<_>>();
    assert_eq!(rules(&d, boolean(7, Subtract)), []);
    assert_eq!(rules(&d, boolean(7, Union)), [(W, Rule::NoEffect)]);
    assert_eq!(rules(&d, boolean(6, Union)), [(E, Rule::NotApplicable)]);
    d.text(9, 7, "a", "NONE", [0.0, 0.0, 10.0, 10.0]);
    let refused = [(E, Rule::NotApplicable)];
    assert_eq!(rules(&d, boolean(7, Subtract)), refused);
    assert_eq!(rules(&d, Edit::Move { guid: id(8), x: 1.0, y: 1.0 }), refused);
}

#[test]
fn settings_are_checked_against_the_layer() {
    let on = |direction| LayoutSettings { direction: Some(direction), ..Default::default() };
    let layout = |n, layout| Edit::AutoLayout { guid: id(n), layout };
    expect(layout(2, on(LayoutDirection::Vertical)), &[]);
    expect(layout(2, on(LayoutDirection::Horizontal)), &[(W, Rule::NoEffect)]);
    expect(layout(3, on(LayoutDirection::Horizontal)), &[(E, Rule::NotApplicable)]);
    let column = LayoutSettings { wrap: Some(true), ..on(LayoutDirection::Vertical) };
    expect(layout(2, column), &[(E, Rule::NotApplicable)]);
    let settings = LayoutSettings { padding: Some([-1.0; 4]), ..Default::default() };
    expect(layout(2, settings), &[(E, Rule::InvalidValue)]);
    // There are no lines without wrapping.
    let settings = LayoutSettings { counter_spacing: Some(16.0), ..Default::default() };
    expect(layout(2, settings.clone()), &[(W, Rule::NoEffect)]);
    expect(layout(2, LayoutSettings { wrap: Some(true), ..settings }), &[]);

    expect(Edit::Name { guid: id(3), name: String::new() }, &[(E, Rule::InvalidValue)]);
    expect(Edit::Name { guid: id(3), name: "Icon".into() }, &[]);
    expect(Edit::Name { guid: id(1), name: "Icons".into() }, &[(E, Rule::NotApplicable)]);
    expect(Edit::Clip { guid: id(3), clips: true }, &[(E, Rule::NotApplicable)]);
    let clips = !doc().at(2).clips_content;
    expect(Edit::Clip { guid: id(2), clips }, &[]);
    expect(Edit::Clip { guid: id(2), clips: !clips }, &[(W, Rule::NoEffect)]);
}

#[test]
fn a_side_that_follows_something_else_is_checked() {
    use Sizing::{Fill, Fixed, Hug};
    let sizing = |n, width, height| Edit::Sizing { guid: id(n), sizing: SizeSettings { width, height } };
    expect(sizing(4, Some(Fill), None), &[(W, Rule::NoEffect)]);
    expect(sizing(4, Some(Fixed), None), &[]);
    expect(sizing(3, Some(Fill), None), &[]);
    expect(sizing(3, Some(Hug), None), &[(E, Rule::NotApplicable)]);
    expect(sizing(6, Some(Fill), None), &[(E, Rule::NotApplicable)]);
    expect(sizing(5, Some(Hug), Some(Hug)), &[(W, Rule::NoEffect)]);
    expect(sizing(5, None, Some(Fixed)), &[]);
    expect(sizing(3, None, Some(Fill)), &[]);

    // The row is as high as its children. With one left, nothing would tell it how high.
    let mut d = doc();
    for n in [4, 5] {
        d.at(n).layout_child.align_self = Some("STRETCH".into());
    }
    let findings = check(&d, sizing(3, None, Some(Fill)));
    assert_eq!((findings.len(), findings[0].rule, findings[0].related), (1, Rule::Detaches, Some(id(2))));
}

#[test]
fn strokes_and_text_styles_are_compared_with_tokens() {
    let mut ws = workspace();
    ws.tokens.extend([
        token(TokenCategory::BorderWidth, "border.thin", "1px"),
        token(TokenCategory::FontFamily, "font.body", "'Inter', sans-serif"),
        token(TokenCategory::FontSize, "font.md", "16px"),
        token(TokenCategory::FontWeight, "weight.bold", "700"),
        token(TokenCategory::LineHeight, "leading.normal", "1.5"),
    ]);
    let mut d = doc();
    d.at(5).text_style.as_mut().unwrap().font_size = Some(20.0);
    let problems = |edit: Edit| -> Vec<String> {
        check_with(&d, &edit, &ws).into_iter().map(|f| f.message).collect()
    };
    let stroke = |weight, color| Edit::Stroke {
        guid: id(6),
        stroke: StrokeSettings { paints: Some(vec![solid(color)]), weight, ..Default::default() },
    };
    let accent = Color::from_hex("#0055ff").unwrap();
    assert_eq!(problems(stroke(None, accent)), [""; 0], "the first stroke is 1 pixel wide");
    let found = problems(stroke(Some(9.0), Color::new(1.0, 0.0, 0.0, 1.0)));
    assert!(found.len() == 2 && found[0].starts_with("Color") && found[1].starts_with("Stroke weight 9px"), "{found:?}");

    let style = |style| Edit::TextStyle { guid: id(5), style };
    let good = TextSettings {
        font_family: Some("inter".into()),
        font_size: Some(16.0),
        font_weight: Some(700),
        line_height: Some(LineHeight::Pixels(24.0)),
        ..Default::default()
    };
    assert_eq!(problems(style(good.clone())), [""; 0]);
    assert_eq!(problems(style(TextSettings { line_height: Some(LineHeight::Percent(150.0)), ..good })), [""; 0]);
    let bad = TextSettings {
        font_family: Some("Comic Sans".into()),
        font_size: Some(17.0),
        font_weight: Some(300),
        line_height: Some(LineHeight::Percent(300.0)),
        ..Default::default()
    };
    let found = problems(style(bad.clone()));
    assert_eq!(found.len(), 4, "{found:?}");
    assert_eq!(found[0], "Font Comic Sans is not a token.");
    assert_eq!(found[2..], ["Font weight 300 is not a token.", "Line height 300% is not a token."]);
    // Without tokens of a kind, there is nothing to say.
    expect(style(bad), &[]);
    expect(style(TextSettings { font_size: Some(0.0), ..Default::default() }), &[(E, Rule::InvalidValue)]);
    let guid = id(3);
    expect(Edit::TextStyle { guid, style: TextSettings::default() }, &[(E, Rule::NotApplicable)]);
}

#[test]
fn placement_checks_the_source_and_destination_before_the_layer_exists() {
    let mut d = doc();
    d.add(7, None, "CANVAS", [0.0; 4]).name = ponte_core::INTERNAL_PAGE.into();
    d.add(8, Some(7), "SYMBOL", [0.0; 4]);
    let place = |component, parent, x| Edit::Place {
        guid: Guid::new(1 << 31, 1), component: id(component), parent: id(parent), index: None, x, y: 0.0,
    };
    assert!(check(&d, place(8, 2, 0.0)).is_empty());
    for edit in [place(8, 7, 0.0), place(8, 3, 0.0), place(2, 1, 0.0), place(8, 1, f32::INFINITY)] {
        assert_eq!(check(&d, edit)[0].severity, E);
    }
}
