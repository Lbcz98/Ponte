//! Synthetic documents and a font-free text measurer.
#![allow(dead_code)]

use std::collections::HashMap;

use ponte_core::{
    AutoLayout, AutoLayoutDirection, DesignNode, Guid, LayoutMode, TextStyle,
};
use ponte_layout::{reflow, LayoutEdit, LayoutResult, LayoutTree, TextMeasurer, TextMetrics};

pub const HUG: &str = "RESIZE_TO_FIT_WITH_IMPLICIT_SIZE";

/// Every character is 10 px wide, every line 20 px tall with its baseline at 15 px.
pub struct Mono;

impl TextMeasurer for Mono {
    fn measure(&mut self, text: &str, _: &TextStyle, max_width: Option<f32>) -> TextMetrics {
        let limit = max_width.unwrap_or(f32::INFINITY);
        let (mut lines, mut widest, mut line) = (1, 0.0f32, 0.0f32);
        for word in text.split(' ') {
            let w = word.len() as f32 * 10.0;
            if line > 0.0 && line + 10.0 + w > limit + 0.01 {
                lines += 1;
                line = w;
            } else {
                line += if line > 0.0 { 10.0 + w } else { w };
            }
            widest = widest.max(line);
        }
        TextMetrics {
            width: widest,
            height: lines as f32 * 20.0,
            baseline: 15.0,
        }
    }
}

#[derive(Default)]
pub struct Doc {
    pub nodes: HashMap<Guid, DesignNode>,
}

pub fn id(n: u32) -> Guid {
    Guid::new(1, n)
}

impl Doc {
    pub fn add(&mut self, n: u32, parent: Option<u32>, kind: &str, rect: [f32; 4]) -> &mut DesignNode {
        let mut node = DesignNode::empty(id(n), kind);
        node.transform.m02 = rect[0];
        node.transform.m12 = rect[1];
        node.width = rect[2];
        node.height = rect[3];
        if let Some(p) = parent {
            node.parent = Some(id(p));
            self.at(p).children.push(id(n));
        }
        self.nodes.entry(id(n)).or_insert(node)
    }

    pub fn text(&mut self, n: u32, parent: u32, text: &str, resize: &str, rect: [f32; 4]) -> &mut DesignNode {
        let node = self.add(n, Some(parent), "TEXT", rect);
        node.text = Some(text.into());
        node.text_style = Some(TextStyle {
            auto_resize: Some(resize.into()),
            ..TextStyle::default()
        });
        node
    }

    pub fn at(&mut self, n: u32) -> &mut DesignNode {
        self.nodes.get_mut(&id(n)).unwrap()
    }

    pub fn rect(&self, n: u32) -> [f32; 4] {
        let node = &self.nodes[&id(n)];
        [node.transform.m02, node.transform.m12, node.width, node.height]
    }

    pub fn tree(&self, root: u32) -> LayoutTree<'_> {
        LayoutTree::new(id(root), |g| self.nodes.get(g))
    }

    pub fn solve(&self, root: u32, mode: LayoutMode, edits: &[LayoutEdit]) -> LayoutResult {
        reflow(&self.tree(root), mode, edits, &mut Mono)
    }

    /// Reflow in `Figma-Exact` mode and write the result back.
    pub fn apply(&mut self, root: u32, edits: &[LayoutEdit]) -> LayoutResult {
        let result = self.solve(root, LayoutMode::FigmaExact, edits);
        self.write(&result);
        result
    }

    pub fn write(&mut self, result: &LayoutResult) {
        for c in &result.changes {
            let node = self.nodes.get_mut(&c.guid).unwrap();
            node.transform.m02 = c.x;
            node.transform.m12 = c.y;
            node.width = c.width;
            node.height = c.height;
        }
    }
}

pub fn stack(direction: AutoLayoutDirection, spacing: f32, padding: f32) -> AutoLayout {
    AutoLayout {
        direction,
        spacing,
        padding: [padding; 4],
        primary_sizing: Some("FIXED".into()),
        ..AutoLayout::default()
    }
}

pub fn row(spacing: f32, padding: f32) -> AutoLayout {
    stack(AutoLayoutDirection::Horizontal, spacing, padding)
}

pub fn column(spacing: f32, padding: f32) -> AutoLayout {
    stack(AutoLayoutDirection::Vertical, spacing, padding)
}

pub fn hug(mut al: AutoLayout) -> AutoLayout {
    al.primary_sizing = Some(HUG.into());
    al.counter_sizing = Some(HUG.into());
    al
}

#[track_caller]
pub fn assert_rect(actual: [f32; 4], expected: [f32; 4]) {
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 0.05, "expected {expected:?}, got {actual:?}");
    }
}
