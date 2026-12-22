//! Comparing the design's boxes with the browser's.

use std::collections::HashMap;

use ponte_core::{DesignNode, Guid, Matrix2D, Rect};
use ponte_layout::{GeometryChange, LayoutResult, MAX_LAYOUT_DEPTH};
use serde::Serialize;

use crate::page::MeasuredBox;

/// Where a layer should be, relative to the checked layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExpectedBox {
    pub guid: Guid,
    /// The layer around it, as an index into the same list.
    pub parent: Option<usize>,
    pub rect: Rect,
}

/// One layer that the browser shows elsewhere or in another size. Boxes are `[x, y, width,
/// height]`, relative to the nearest layer around it that the page has too. So a layer that only
/// moves along with its parent is not listed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoxDifference {
    #[serde(serialize_with = "ponte_core::guid_as_text")]
    pub guid: Guid,
    pub design: [f32; 4],
    pub browser: [f32; 4],
    /// The largest of the four differences.
    pub delta: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct VerifyReport {
    /// Layers that the page has an element for.
    pub compared: usize,
    pub matching: usize,
    /// Visible layers without an element.
    pub missing: Vec<String>,
    /// Layers with more than one element. The first one is compared.
    pub repeated: Vec<String>,
    /// Largest first.
    pub differences: Vec<BoxDifference>,
}

/// The visible layers at and below `root`, parents first, with `solved` in place of the stored
/// geometry. The contents of instances are not included.
pub fn expected_boxes<'a>(
    root: Guid,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
    solved: Option<&LayoutResult>,
) -> Vec<ExpectedBox> {
    let solved: HashMap<Guid, &GeometryChange> = solved
        .iter()
        .flat_map(|r| &r.changes)
        .map(|c| (c.guid, c))
        .collect();
    let mut out: Vec<ExpectedBox> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut open = vec![(root, None, Matrix2D::identity(), 0)];
    while let Some((guid, parent, around, depth)) = open.pop() {
        let Some(node) = get(&guid).filter(|n| n.visible || parent.is_none()) else {
            continue;
        };
        if !seen.insert(guid) {
            continue;
        }
        let mut own = node.transform;
        let mut size = [node.width, node.height];
        if let Some(c) = solved.get(&guid) {
            (own.m02, own.m12) = (c.x, c.y);
            size = [c.width, c.height];
        }
        if parent.is_none() {
            (own.m02, own.m12) = (0.0, 0.0);
        }
        let matrix = around.multiply(own);
        let index = out.len();
        out.push(ExpectedBox {
            guid,
            parent,
            rect: matrix.transform_rect(size[0], size[1]),
        });
        if node.holds_layers() && node.node_type != "INSTANCE" && depth < MAX_LAYOUT_DEPTH {
            open.extend(node.children.iter().rev().map(|c| (*c, Some(index), matrix, depth + 1)));
        }
    }
    out
}

/// Compares every expected box that the page has an element for. Differences up to `tolerance`
/// pixels are ignored.
pub fn compare(expected: &[ExpectedBox], measured: &[MeasuredBox], tolerance: f32) -> VerifyReport {
    let mut elements: HashMap<Guid, (Rect, usize)> = HashMap::new();
    for m in measured {
        // Elements inside an instance have longer ids, which name no layer of their own.
        if let Ok(guid) = m.id.parse::<Guid>() {
            elements.entry(guid).or_insert((m.rect, 0)).1 += 1;
        }
    }
    let mut report = VerifyReport::default();
    for e in expected {
        let Some(&(shown, count)) = elements.get(&e.guid) else {
            report.missing.push(e.guid.to_string());
            continue;
        };
        if count > 1 {
            report.repeated.push(e.guid.to_string());
        }
        let mut around = e.parent;
        while let Some(p) = around.filter(|p| !elements.contains_key(&expected[*p].guid)) {
            around = expected[p].parent;
        }
        // The checked layer itself can be anywhere on the page, so only its size counts.
        let (design_origin, page_origin) = match around {
            Some(p) => (expected[p].rect, elements[&expected[p].guid].0),
            None => (e.rect, shown),
        };
        let design = within(e.rect, design_origin);
        let browser = within(shown, page_origin);
        let delta = design.iter().zip(browser).map(|(d, b)| (d - b).abs()).fold(0.0, f32::max);
        report.compared += 1;
        if delta <= tolerance {
            report.matching += 1;
        } else {
            report.differences.push(BoxDifference {
                guid: e.guid,
                design,
                browser,
                delta,
            });
        }
    }
    report.differences.sort_by(|a, b| b.delta.total_cmp(&a.delta));
    report
}

fn within(rect: Rect, origin: Rect) -> [f32; 4] {
    [rect.x - origin.x, rect.y - origin.y, rect.width, rect.height]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> Guid {
        Guid::new(1, n)
    }

    fn node(n: u32, children: &[u32], [x, y, w, h]: [f32; 4]) -> DesignNode {
        let mut node = DesignNode::empty(id(n), "FRAME");
        node.children = children.iter().map(|c| id(*c)).collect();
        (node.transform.m02, node.transform.m12, node.width, node.height) = (x, y, w, h);
        node
    }

    fn shown(n: &str, [x, y, w, h]: [f32; 4]) -> MeasuredBox {
        MeasuredBox {
            id: n.into(),
            rect: Rect::new(x, y, w, h),
        }
    }

    #[test]
    fn a_shift_is_reported_once_and_where_it_happens() {
        let mut nodes = [
            node(1, &[2, 5], [500.0, 500.0, 200.0, 100.0]),
            node(2, &[3], [10.0, 10.0, 100.0, 50.0]),
            node(3, &[4], [5.0, 5.0, 50.0, 20.0]),
            node(4, &[], [1.0, 1.0, 10.0, 10.0]),
            node(5, &[], [0.0, 0.0, 10.0, 10.0]),
        ];
        nodes[4].visible = false;
        let boxes = expected_boxes(id(1), |g| nodes.iter().find(|n| n.guid == *g), None);
        assert_eq!(boxes.len(), 4, "hidden layers are left out");
        assert_eq!(boxes[3].rect, Rect::new(16.0, 16.0, 10.0, 10.0));

        // Layer 2 is 8 px too low and takes its content along. Layer 3 has no element.
        let page = [
            shown("1:1", [40.0, 7.0, 200.0, 100.0]),
            shown("1:2", [50.0, 25.0, 100.0, 50.4]),
            shown("1:4", [56.0, 31.0, 10.0, 10.0]),
            shown("1:4", [0.0, 0.0, 10.0, 10.0]),
            shown("I1:9;2:2", [0.0, 0.0, 1.0, 1.0]),
        ];
        let report = compare(&boxes, &page, 0.5);
        assert_eq!((report.compared, report.matching), (3, 2));
        assert_eq!((report.missing, report.repeated), (vec!["1:3".to_string()], vec!["1:4".to_string()]));
        let [d] = &report.differences[..] else {
            panic!("{:?}", report.differences);
        };
        assert_eq!((d.guid, d.design[1], d.browser[1], d.delta), (id(2), 10.0, 18.0, 8.0));
    }

    #[test]
    fn the_checked_layer_is_compared_by_size_only() {
        let node = node(1, &[], [5.0, 5.0, 20.0, 10.0]);
        let boxes = expected_boxes(id(1), |_| Some(&node), None);
        assert_eq!(compare(&boxes, &[shown("1:1", [90.0, 90.0, 20.0, 10.0])], 0.1).matching, 1);
        assert_eq!(compare(&boxes, &[shown("1:1", [90.0, 90.0, 21.0, 10.0])], 0.1).matching, 0);
    }
}
