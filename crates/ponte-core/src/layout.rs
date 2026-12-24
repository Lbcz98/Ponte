//! What the stored auto-layout settings mean. The layout solvers, the generated code and the
//! linters all read them through these methods, so they cannot disagree.
//!
//! Axes are numbered: 0 is x, 1 is y.

use crate::types::{AutoLayout, AutoLayoutDirection, DesignNode, LayoutChild, Matrix2D, TextStyle};

/// How a text layer's box follows its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSizing {
    Fixed,
    AutoHeight,
    AutoWidth,
}

/// `SPACE_EVENLY` is the file format's older name for what the editor calls "Auto" spacing.
fn space_between(align: Option<&str>) -> bool {
    matches!(align, Some("SPACE_BETWEEN" | "SPACE_EVENLY"))
}

impl AutoLayout {
    /// The axis the container places its children along.
    pub fn main_axis(&self) -> usize {
        usize::from(self.direction == AutoLayoutDirection::Vertical)
    }

    /// The stored sizing mode of `axis`, if the file has one.
    pub fn sizing(&self, axis: usize) -> Option<&str> {
        if axis == self.main_axis() {
            self.primary_sizing.as_deref()
        } else {
            self.counter_sizing.as_deref()
        }
    }

    /// Whether the container's size on `axis` follows its content. When the file omits the
    /// setting, the main axis hugs and the cross axis is fixed. Grids are never solved, so they
    /// keep their size.
    pub fn hugs(&self, axis: usize) -> bool {
        self.direction != AutoLayoutDirection::Grid
            && self
                .sizing(axis)
                .map_or(axis == self.main_axis(), |s| s.starts_with("RESIZE_TO_FIT"))
    }

    /// Let the container's size on `axis` follow its content, or stop it.
    pub fn set_hugs(&mut self, axis: usize, hugs: bool) {
        if self.hugs(axis) == hugs {
            return;
        }
        let sizing = if axis == self.main_axis() { &mut self.primary_sizing } else { &mut self.counter_sizing };
        *sizing = Some(if hugs { "RESIZE_TO_FIT" } else { "FIXED" }.into());
    }

    /// Place the children along another direction. The width and height follow the content as before.
    pub fn turn(&mut self, direction: AutoLayoutDirection) {
        if self.direction == direction {
            return;
        }
        let hugs = [0, 1].map(|a| self.hugs(a));
        self.direction = direction;
        (0..2).for_each(|a| self.set_hugs(a, hugs[a]));
    }

    pub fn wraps(&self) -> bool {
        self.wrap && self.direction == AutoLayoutDirection::Horizontal
    }

    /// Whether free space, not `spacing`, separates the children.
    pub fn has_auto_spacing(&self) -> bool {
        space_between(self.primary_align.as_deref())
    }

    /// Whether free space, not `counter_spacing`, separates wrapped lines.
    pub fn has_auto_line_spacing(&self) -> bool {
        space_between(self.counter_align_content.as_deref())
    }
}

impl LayoutChild {
    /// Let the auto-layout `around` it decide the size on `axis`, or stop it.
    pub fn set_fills(&mut self, around: &AutoLayout, axis: usize, fills: bool) {
        if around.main_axis() == axis {
            self.grow = if fills { 1.0 } else { 0.0 };
        } else if fills {
            self.align_self = Some("STRETCH".into());
        } else if self.align_self.as_deref() == Some("STRETCH") {
            self.align_self = None;
        }
    }
}

impl TextStyle {
    pub fn is_italic(&self) -> bool {
        self.font_style.as_deref().is_some_and(|s| {
            let lower = s.to_ascii_lowercase();
            lower.contains("italic") || lower.contains("oblique")
        })
    }
}

impl DesignNode {
    /// Whether the node takes part in its parent's auto-layout flow, if the parent has one.
    pub fn in_flow(&self) -> bool {
        self.visible && !self.layout_child.absolute
    }

    /// Whether the auto-layout of `parent` decides the node's position.
    pub fn is_placed_by(&self, parent: &DesignNode) -> bool {
        parent.auto_layout.is_some() && self.in_flow()
    }

    /// The node's own auto-layout, when its spacing and padding can be edited. The layout of an
    /// instance belongs to its component, and grids are not supported.
    pub fn editable_layout(&self) -> Option<&AutoLayout> {
        self.auto_layout
            .as_ref()
            .filter(|al| al.direction != AutoLayoutDirection::Grid && self.node_type != "INSTANCE")
    }

    /// Only nodes without rotation or skew can fill an axis.
    pub fn axis_aligned(&self) -> bool {
        self.transform.is_axis_aligned()
    }

    /// Whether the auto-layout `around` it decides the node's size on `axis`.
    pub fn fills(&self, around: &AutoLayout, axis: usize) -> bool {
        if around.main_axis() == axis { self.fills_main_axis() } else { self.fills_cross_axis() }
    }

    /// Fills the auto-layout parent's main axis.
    pub fn fills_main_axis(&self) -> bool {
        self.layout_child.grow > 0.0 && self.axis_aligned()
    }

    /// Fills the auto-layout parent's cross axis.
    pub fn fills_cross_axis(&self) -> bool {
        self.layout_child.align_self.as_deref() == Some("STRETCH") && self.axis_aligned()
    }

    /// Cross-axis alignment inside `parent`: the node's own, or else the parent's.
    pub fn cross_align<'a>(&'a self, parent: &'a AutoLayout) -> &'a str {
        match self.layout_child.align_self.as_deref() {
            Some(a @ ("MIN" | "CENTER" | "MAX" | "BASELINE")) => a,
            _ => parent.counter_align.as_deref().unwrap_or("MIN"),
        }
    }

    /// Minimum and maximum size on `axis`.
    pub fn size_limits(&self, axis: usize) -> (Option<f32>, Option<f32>) {
        let lc = &self.layout_child;
        if axis == 0 {
            (lc.min_width, lc.max_width)
        } else {
            (lc.min_height, lc.max_height)
        }
    }

    /// Space the container's own strokes take from its content box, per side.
    pub fn stroke_inset(&self) -> f32 {
        if !self.auto_layout.as_ref().is_some_and(|al| al.strokes_take_space)
            || self.strokes.is_empty()
        {
            return 0.0;
        }
        match self.stroke_align.as_deref() {
            Some("OUTSIDE") => 0.0,
            Some("CENTER") => self.stroke_weight * 0.5,
            _ => self.stroke_weight,
        }
    }

    /// Whether the layer's children are layers of their own. The operands of a boolean shape are
    /// not.
    pub fn holds_layers(&self) -> bool {
        matches!(
            self.node_type.as_str(),
            "FRAME" | "GROUP" | "SECTION" | "SYMBOL" | "INSTANCE"
        )
    }

    pub fn text_sizing(&self) -> TextSizing {
        match self.text_style.as_ref().and_then(|s| s.auto_resize.as_deref()) {
            Some("WIDTH_AND_HEIGHT") => TextSizing::AutoWidth,
            Some("HEIGHT") => TextSizing::AutoHeight,
            _ => TextSizing::Fixed,
        }
    }

    pub fn is_page(&self) -> bool {
        matches!(self.node_type.as_str(), "CANVAS" | "DOCUMENT")
    }

    /// Groups are sized by their children and have no box of their own.
    pub fn is_group(&self) -> bool {
        self.auto_layout.is_none() && (self.node_type == "GROUP" || self.resize_to_fit)
    }
}

impl Matrix2D {
    /// No rotation or skew.
    pub fn is_axis_aligned(&self) -> bool {
        self.m01.abs() < 1e-4 && self.m10.abs() < 1e-4
    }
}
