//! Dual-mode auto-layout reflow.
//!
//! * [`LayoutMode::FigmaExact`] re-solves only what an edit can affect and leaves every other
//!   node at the geometry stored in the `.fig`.
//! * [`LayoutMode::CssNative`] lays the whole tree out the way a browser would, so the two
//!   results can be compared.
//!
//! The crate depends only on `ponte-core`. Fonts stay behind the [`TextMeasurer`] trait.

mod audit;
mod css;
mod figma;
mod measure;
mod tree;

use ponte_core::{AutoLayout, AutoLayoutDirection, Guid, LayoutMode};
use serde::Serialize;

pub use audit::{audit, AuditMismatch, AuditReport, UnspecifiedAxes};
pub use measure::{TextMeasurer, TextMetrics};
pub use tree::{LayoutTree, MAX_LAYOUT_DEPTH};

/// Geometry differences at or below this many pixels are treated as unchanged.
pub const EPSILON: f32 = 0.01;

/// What changed in the document since its geometry was last consistent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LayoutEdit {
    /// The node's text or text style changed, so it has to be measured again.
    Text(Guid),
    /// Give the node this size. The [`LayoutTree`] must still hold the size from before the
    /// resize. An axis that fills its parent or hugs its content keeps doing so: change that
    /// setting first to detach it.
    Resize {
        guid: Guid,
        width: f32,
        height: f32,
    },
    /// The container's auto-layout settings, or the set, order or visibility of its children,
    /// changed.
    Container(Guid),
}

impl LayoutEdit {
    pub fn guid(self) -> Guid {
        match self {
            LayoutEdit::Text(guid)
            | LayoutEdit::Container(guid)
            | LayoutEdit::Resize { guid, .. } => guid,
        }
    }
}

/// New geometry for one node, in its parent's coordinate space.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GeometryChange {
    pub guid: Guid,
    /// Translation of the node's transform (`m02`, `m12`).
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LayoutResult {
    /// Only nodes whose geometry differs from the stored geometry, in tree order.
    pub changes: Vec<GeometryChange>,
    /// Containers left as stored because their layout type is not supported (grid).
    pub unsupported: Vec<Guid>,
}

/// Whether an auto-layout container's size on `axis` (0 is x, 1 is y) follows its content.
pub fn hugs_axis(layout: &AutoLayout, axis: usize) -> bool {
    layout.direction != AutoLayoutDirection::Grid && figma::hugs(layout, axis)
}

/// Whether `axis` (0 is x, 1 is y) is the one the container places its children along.
pub fn is_main_axis(layout: &AutoLayout, axis: usize) -> bool {
    figma::main_axis(layout) == axis
}

impl LayoutResult {
    pub fn get(&self, guid: Guid) -> Option<&GeometryChange> {
        self.changes.iter().find(|c| c.guid == guid)
    }
}

/// Compute the geometry that follows from `edits`. Edits to nodes outside `tree` are ignored.
pub fn reflow(
    tree: &LayoutTree<'_>,
    mode: LayoutMode,
    edits: &[LayoutEdit],
    measurer: &mut dyn TextMeasurer,
) -> LayoutResult {
    match mode {
        LayoutMode::FigmaExact => figma::reflow(tree, edits, measurer),
        LayoutMode::CssNative => css::layout(tree, edits, measurer),
    }
}

pub(crate) fn same(a: f32, b: f32) -> bool {
    (a - b).abs() <= EPSILON
}
