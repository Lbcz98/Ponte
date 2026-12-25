mod common;

use common::*;
use ponte_core::{LayoutConstraint, LayoutMode, Paint};
use ponte_layout::{audit, LayoutEdit};

/// Fixed page (1) > hugging row (2) > hugging button (3) > label (4), then a sibling (5).
/// A free-floating layer (6) sits next to the row.
fn toolbar() -> Doc {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 400.0, 300.0]);
    d.add(2, Some(1), "FRAME", [20.0, 20.0, 144.0, 52.0]).auto_layout = Some(hug(row(8.0, 8.0)));
    d.add(3, Some(2), "FRAME", [8.0, 8.0, 80.0, 36.0]).auto_layout = Some(hug(row(0.0, 8.0)));
    d.text(4, 3, "Save it", "WIDTH_AND_HEIGHT", [8.0, 8.0, 64.0, 20.0]);
    d.add(5, Some(2), "RECTANGLE", [96.0, 8.0, 40.0, 24.0]);
    d.add(6, Some(1), "RECTANGLE", [200.0, 200.0, 10.0, 10.0]);
    d
}

#[test]
fn consistent_document_is_left_alone() {
    let mut d = toolbar();
    // The stored label is 64 px wide although the measurer says 70: unedited text is not measured.
    let edits = [1, 2, 3].map(|n| LayoutEdit::Container(id(n)));
    assert!(d.apply(1, &edits).changes.is_empty());
    let report = audit(&d.tree(1), 0.5, &mut Mono);
    assert_eq!((report.containers, report.matched), (2, 2), "{report:?}");
}

#[test]
fn an_audit_tells_where_the_children_should_be() {
    let mut d = toolbar();
    d.at(5).transform.m02 = 90.0;
    let report = audit(&d.tree(1), 0.5, &mut Mono);
    let [ref wrong] = report.mismatches[..] else { panic!("{report:?}") };
    assert_eq!((wrong.guid, wrong.size_delta, wrong.child_delta), (id(2), 0.0, 6.0));
    let node = d.at(2);
    assert_eq!(wrong.solved, [node.width, node.height]);
    assert_eq!(wrong.children.iter().map(|c| c.guid).collect::<Vec<_>>(), [id(3), id(5)]);
    assert_eq!(wrong.children[1].stored, [90.0, 8.0, 40.0, 24.0]);
    assert_eq!(wrong.children[1].solved, [96.0, 8.0, 40.0, 24.0]);
}

#[test]
fn text_edit_grows_hugging_ancestors_and_moves_only_following_siblings() {
    let mut d = toolbar();
    d.at(4).text = Some("Save changes".into());
    let result = d.apply(1, &[LayoutEdit::Text(id(4))]);
    assert_rect(d.rect(4), [8.0, 8.0, 120.0, 20.0]);
    assert_rect(d.rect(3), [8.0, 8.0, 136.0, 36.0]);
    assert_rect(d.rect(5), [152.0, 8.0, 40.0, 24.0]);
    assert_rect(d.rect(2), [20.0, 20.0, 200.0, 52.0]);
    let mut changed: Vec<u32> = result.changes.iter().map(|c| c.guid.local_id).collect();
    changed.sort_unstable();
    assert_eq!(changed, [2, 3, 4, 5]);
}

#[test]
fn edit_never_moves_nodes_it_cannot_reach() {
    let mut d = toolbar();
    // A second container whose stored geometry disagrees with its own settings.
    d.add(7, Some(1), "FRAME", [0.0, 100.0, 100.0, 50.0]).auto_layout = Some(hug(row(4.0, 4.0)));
    d.add(8, Some(7), "RECTANGLE", [33.0, 1.0, 10.0, 10.0]);
    d.at(4).text = Some("Longer label".into());
    d.apply(1, &[LayoutEdit::Text(id(4))]);
    assert_rect(d.rect(7), [0.0, 100.0, 100.0, 50.0]);
    assert_rect(d.rect(8), [33.0, 1.0, 10.0, 10.0]);
    let report = audit(&d.tree(1), 0.5, &mut Mono);
    assert_eq!(report.mismatches.len(), 1);
    assert_eq!(report.mismatches[0].guid, id(7));
}

#[test]
fn growing_children_share_space_within_limits() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 400.0, 50.0]).auto_layout = Some(row(10.0, 0.0));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 80.0, 50.0]);
    for n in 3..=5 {
        d.add(n, Some(1), "RECTANGLE", [0.0, 0.0, 1.0, 50.0]).layout_child.grow = 1.0;
    }
    d.at(4).layout_child.max_width = Some(40.0);
    d.apply(1, &[LayoutEdit::Container(id(1))]);
    // 400 - 80 - 3 gaps = 290; one child stops at 40 and the other two split the rest.
    assert_rect(d.rect(3), [90.0, 0.0, 125.0, 50.0]);
    assert_rect(d.rect(4), [225.0, 0.0, 40.0, 50.0]);
    assert_rect(d.rect(5), [275.0, 0.0, 125.0, 50.0]);
    // A filling child follows its container.
    d.apply(1, &[LayoutEdit::Resize { guid: id(1), width: 300.0, height: 50.0 }]);
    assert_rect(d.rect(5), [225.0, 0.0, 75.0, 50.0]);
}

#[test]
fn stretched_text_wraps_again_when_the_column_narrows() {
    let mut d = Doc::default();
    let mut al = column(4.0, 10.0);
    al.primary_sizing = Some(HUG.into());
    d.add(1, None, "FRAME", [0.0, 0.0, 220.0, 74.0]).auto_layout = Some(al);
    d.text(2, 1, "aaaa bbbb cccc dddd", "HEIGHT", [10.0, 10.0, 200.0, 20.0])
        .layout_child
        .align_self = Some("STRETCH".into());
    d.add(3, Some(1), "RECTANGLE", [10.0, 34.0, 50.0, 30.0]);
    // Resizing sets both axes, so ask for the height the hugging column should end up with.
    let edit = LayoutEdit::Resize { guid: id(1), width: 120.0, height: 94.0 };
    d.apply(1, &[edit]);
    assert_rect(d.rect(2), [10.0, 10.0, 100.0, 40.0]);
    assert_rect(d.rect(3), [10.0, 54.0, 50.0, 30.0]);
}

#[test]
fn hugging_column_takes_its_width_from_children_that_do_not_fill() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 100.0, 60.0]).auto_layout = Some(hug(column(0.0, 0.0)));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 100.0, 20.0]);
    d.text(3, 1, "one two three", "HEIGHT", [0.0, 20.0, 100.0, 40.0])
        .layout_child
        .align_self = Some("STRETCH".into());
    d.apply(1, &[LayoutEdit::Resize { guid: id(2), width: 60.0, height: 20.0 }]);
    assert_rect(d.rect(1), [0.0, 0.0, 60.0, 80.0]);
    assert_rect(d.rect(3), [0.0, 20.0, 60.0, 60.0]);
}

#[test]
fn minimum_size_of_a_filling_child_opens_a_hugging_parent() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 20.0, 10.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 10.0, 10.0]);
    let filling = d.add(3, Some(1), "RECTANGLE", [10.0, 0.0, 10.0, 10.0]);
    filling.layout_child.align_self = Some("STRETCH".into());
    filling.layout_child.min_height = Some(30.0);
    d.apply(1, &[LayoutEdit::Container(id(1))]);
    assert_rect(d.rect(1), [0.0, 0.0, 20.0, 30.0]);
    assert_rect(d.rect(3), [10.0, 0.0, 10.0, 30.0]);
}

#[test]
fn alignment_spacing_and_overflow() {
    let build = |primary: &str, counter: &str, width: f32| {
        let mut d = Doc::default();
        let mut al = row(10.0, 0.0);
        al.primary_align = Some(primary.into());
        al.counter_align = Some(counter.into());
        d.add(1, None, "FRAME", [0.0, 0.0, width, 100.0]).auto_layout = Some(al);
        d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 50.0, 20.0]);
        d.add(3, Some(1), "RECTANGLE", [0.0, 0.0, 50.0, 40.0]);
        d.apply(1, &[LayoutEdit::Container(id(1))]);
        (d.rect(2), d.rect(3))
    };
    assert_eq!(build("CENTER", "CENTER", 210.0), ([50.0, 40.0, 50.0, 20.0], [110.0, 30.0, 50.0, 40.0]));
    assert_eq!(build("MAX", "MAX", 210.0), ([100.0, 80.0, 50.0, 20.0], [160.0, 60.0, 50.0, 40.0]));
    for auto in ["SPACE_BETWEEN", "SPACE_EVENLY"] {
        assert_eq!(build(auto, "MIN", 210.0), ([0.0, 0.0, 50.0, 20.0], [160.0, 0.0, 50.0, 40.0]));
        assert_eq!(build(auto, "MIN", 80.0).1, [50.0, 0.0, 50.0, 40.0]);
    }
    // Centered content that does not fit overflows on both sides.
    assert_eq!(build("CENTER", "MIN", 70.0).0[0], -20.0);
}

#[test]
fn wrapping_rows_break_and_hug_their_height() {
    let mut d = Doc::default();
    let mut al = row(10.0, 5.0);
    al.wrap = true;
    al.counter_spacing = 6.0;
    al.counter_sizing = Some(HUG.into());
    d.add(1, None, "FRAME", [0.0, 0.0, 130.0, 40.0]).auto_layout = Some(al);
    for n in 2..=4 {
        d.add(n, Some(1), "RECTANGLE", [0.0, 0.0, 55.0, 30.0]);
    }
    d.apply(1, &[LayoutEdit::Container(id(1))]);
    assert_rect(d.rect(3), [70.0, 5.0, 55.0, 30.0]);
    assert_rect(d.rect(4), [5.0, 41.0, 55.0, 30.0]);
    assert_rect(d.rect(1), [0.0, 0.0, 130.0, 76.0]);
}

#[test]
fn constraints_follow_the_resized_edges() {
    use LayoutConstraint::*;
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 100.0, 100.0]);
    for (n, c) in [Min, Center, Max, Stretch, Scale].into_iter().enumerate() {
        let node = d.add(n as u32 + 2, Some(1), "RECTANGLE", [20.0, 20.0, 40.0, 40.0]);
        node.layout_child.horizontal = c;
        node.layout_child.vertical = c;
    }
    // Out-of-flow children of an auto-layout frame use constraints too, one level down.
    d.add(7, Some(5), "RECTANGLE", [30.0, 30.0, 10.0, 10.0]).layout_child.horizontal = Max;
    d.apply(1, &[LayoutEdit::Resize { guid: id(1), width: 200.0, height: 150.0 }]);
    assert_rect(d.rect(2), [20.0, 20.0, 40.0, 40.0]);
    assert_rect(d.rect(3), [70.0, 45.0, 40.0, 40.0]);
    assert_rect(d.rect(4), [120.0, 70.0, 40.0, 40.0]);
    assert_rect(d.rect(5), [20.0, 20.0, 140.0, 90.0]);
    assert_rect(d.rect(6), [40.0, 30.0, 80.0, 60.0]);
    assert_rect(d.rect(7), [130.0, 30.0, 10.0, 10.0]);
}

#[test]
fn missing_sizing_mode_hugs_the_main_axis_and_fixes_the_cross_axis() {
    let mut d = Doc::default();
    let mut al = row(0.0, 5.0);
    al.primary_sizing = None;
    d.add(1, None, "FRAME", [0.0, 0.0, 30.0, 80.0]).auto_layout = Some(al);
    d.add(2, Some(1), "RECTANGLE", [5.0, 5.0, 60.0, 20.0]);
    d.apply(1, &[LayoutEdit::Container(id(1))]);
    assert_rect(d.rect(1), [0.0, 0.0, 70.0, 80.0]);
}

#[test]
fn several_edits_keep_constraint_sizes_and_rewrap_text() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 200.0, 100.0]);
    d.text(2, 1, "aaaa bbbb cccc dddd", "HEIGHT", [0.0, 0.0, 200.0, 20.0])
        .layout_child
        .horizontal = LayoutConstraint::Stretch;
    d.add(3, Some(1), "FRAME", [0.0, 50.0, 200.0, 50.0]).layout_child.horizontal =
        LayoutConstraint::Stretch;
    let edits = [
        LayoutEdit::Resize { guid: id(1), width: 100.0, height: 100.0 },
        LayoutEdit::Text(id(2)),
        LayoutEdit::Container(id(3)),
    ];
    d.apply(1, &edits);
    assert_rect(d.rect(2), [0.0, 0.0, 100.0, 40.0]);
    assert_rect(d.rect(3), [0.0, 50.0, 100.0, 50.0]);
}

#[test]
fn hidden_and_absolute_children_stay_out_of_the_flow() {
    let mut d = toolbar();
    d.at(3).visible = false;
    d.add(9, Some(2), "RECTANGLE", [134.0, 0.0, 10.0, 10.0]);
    d.at(9).layout_child.absolute = true;
    d.at(9).layout_child.horizontal = LayoutConstraint::Max;
    d.apply(1, &[LayoutEdit::Container(id(2))]);
    assert_rect(d.rect(2), [20.0, 20.0, 56.0, 40.0]);
    assert_rect(d.rect(5), [8.0, 8.0, 40.0, 24.0]);
    assert_rect(d.rect(9), [46.0, 0.0, 10.0, 10.0]);
    assert_rect(d.rect(3), [8.0, 8.0, 80.0, 36.0]);
}

#[test]
fn rotated_children_occupy_their_bounding_box() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 10.0, 10.0]).auto_layout = Some(hug(row(5.0, 0.0)));
    let rotated = d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 60.0, 20.0]);
    let t = &mut rotated.transform;
    (t.m00, t.m01, t.m10, t.m11) = (0.0, -1.0, 1.0, 0.0);
    d.add(3, Some(1), "RECTANGLE", [0.0, 0.0, 10.0, 10.0]);
    d.apply(1, &[LayoutEdit::Container(id(1))]);
    assert_rect(d.rect(1), [0.0, 0.0, 35.0, 60.0]);
    // The origin of a node turned 90 degrees clockwise is its top-right corner.
    assert_rect(d.rect(2), [20.0, 0.0, 60.0, 20.0]);
    assert_rect(d.rect(3), [25.0, 0.0, 10.0, 10.0]);
}

#[test]
fn groups_refit_and_pass_the_change_on() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 100.0, 40.0]).auto_layout = Some(hug(row(10.0, 0.0)));
    d.add(2, Some(1), "FRAME", [0.0, 0.0, 50.0, 40.0]).resize_to_fit = true;
    d.add(3, Some(2), "RECTANGLE", [0.0, 0.0, 50.0, 20.0]);
    d.add(4, Some(2), "RECTANGLE", [0.0, 20.0, 30.0, 20.0]);
    d.add(5, Some(1), "RECTANGLE", [60.0, 0.0, 40.0, 40.0]);
    d.apply(1, &[LayoutEdit::Resize { guid: id(3), width: 80.0, height: 20.0 }]);
    assert_rect(d.rect(2), [0.0, 0.0, 80.0, 40.0]);
    assert_rect(d.rect(5), [90.0, 0.0, 40.0, 40.0]);
    assert_rect(d.rect(1), [0.0, 0.0, 130.0, 40.0]);
}

#[test]
fn strokes_take_space_only_when_the_design_says_so() {
    let mut d = Doc::default();
    let mut al = hug(row(0.0, 10.0));
    al.strokes_take_space = true;
    let frame = d.add(1, None, "FRAME", [0.0, 0.0, 0.0, 0.0]);
    frame.auto_layout = Some(al);
    frame.stroke_weight = 2.0;
    frame.strokes.push(Paint::Other { paint_type: "SOLID".into(), visible: true });
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.apply(1, &[LayoutEdit::Container(id(1))]);
    assert_rect(d.rect(1), [0.0, 0.0, 44.0, 44.0]);
    assert_rect(d.rect(2), [12.0, 12.0, 20.0, 20.0]);
    d.at(1).auto_layout.as_mut().unwrap().strokes_take_space = false;
    d.apply(1, &[LayoutEdit::Container(id(1))]);
    assert_rect(d.rect(1), [0.0, 0.0, 40.0, 40.0]);
}

#[test]
fn baseline_alignment_uses_the_first_line_of_text() {
    let mut d = Doc::default();
    let mut al = hug(row(0.0, 0.0));
    al.counter_align = Some("BASELINE".into());
    d.add(1, None, "FRAME", [0.0, 0.0, 0.0, 0.0]).auto_layout = Some(al);
    d.text(2, 1, "abc", "WIDTH_AND_HEIGHT", [0.0, 0.0, 30.0, 20.0]);
    d.add(3, Some(1), "FRAME", [0.0, 0.0, 50.0, 40.0]).auto_layout = Some(hug(row(0.0, 10.0)));
    d.text(4, 3, "abc", "WIDTH_AND_HEIGHT", [10.0, 10.0, 30.0, 20.0]);
    d.add(5, Some(1), "RECTANGLE", [0.0, 0.0, 10.0, 30.0]);
    for mode in [LayoutMode::FigmaExact, LayoutMode::CssNative] {
        let result = d.solve(1, mode, &[LayoutEdit::Container(id(1))]);
        // Baselines: text 15, nested text 10 + 15, rectangle bottom edge 30.
        assert_eq!(result.get(id(2)).unwrap().y, 15.0, "{mode:?}");
        assert_eq!(result.get(id(3)).unwrap().y, 5.0, "{mode:?}");
        assert_eq!(result.get(id(1)).unwrap().height, 45.0, "{mode:?}");
    }
}

#[test]
fn grid_containers_are_reported_and_left_as_stored() {
    let mut d = Doc::default();
    let al = stack(ponte_core::AutoLayoutDirection::Grid, 8.0, 8.0);
    d.add(1, None, "FRAME", [0.0, 0.0, 100.0, 100.0]).auto_layout = Some(al);
    d.add(2, Some(1), "RECTANGLE", [37.0, 11.0, 10.0, 10.0]);
    for mode in [LayoutMode::FigmaExact, LayoutMode::CssNative] {
        let result = d.solve(1, mode, &[LayoutEdit::Container(id(1))]);
        assert!(result.changes.is_empty(), "{mode:?}");
        assert_eq!(result.unsupported, [id(1)]);
    }
}

#[test]
fn deep_and_cyclic_trees_are_safe() {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 10.0, 10.0]).auto_layout = Some(hug(row(0.0, 1.0)));
    for n in 2..=300 {
        d.add(n, Some(n - 1), "FRAME", [1.0, 1.0, 10.0, 10.0]).auto_layout =
            Some(hug(column(0.0, 1.0)));
    }
    d.at(300).children.push(id(1));
    for mode in [LayoutMode::FigmaExact, LayoutMode::CssNative] {
        let result = d.solve(1, mode, &[LayoutEdit::Container(id(1)), LayoutEdit::Text(id(999))]);
        assert!(result.changes.iter().all(|c| c.width.is_finite()), "{mode:?}");
    }
}
