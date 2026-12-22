use ponte_core::{DesignNode, TextStyle};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub height: f32,
    /// Distance from the top of the box to the first baseline.
    pub baseline: f32,
}

/// Font access for the solvers.
pub trait TextMeasurer {
    /// Measure `text`, wrapping at `max_width` when given. A `max_width` of zero breaks at every
    /// opportunity, so the returned width is that of the longest unbreakable run.
    fn measure(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>) -> TextMetrics;
}

/// How a text node's box follows its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextSizing {
    Fixed,
    AutoHeight,
    AutoWidth,
}

pub(crate) fn text_sizing(node: &DesignNode) -> TextSizing {
    match node.text_style.as_ref().and_then(|s| s.auto_resize.as_deref()) {
        Some("WIDTH_AND_HEIGHT") => TextSizing::AutoWidth,
        Some("HEIGHT") => TextSizing::AutoHeight,
        _ => TextSizing::Fixed,
    }
}

pub(crate) fn measure_node(
    measurer: &mut dyn TextMeasurer,
    node: &DesignNode,
    max_width: Option<f32>,
) -> TextMetrics {
    let default_style = TextStyle::default();
    let m = measurer.measure(
        node.text.as_deref().unwrap_or(""),
        node.text_style.as_ref().unwrap_or(&default_style),
        max_width,
    );
    let clean = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
    TextMetrics {
        width: clean(m.width),
        height: clean(m.height),
        baseline: clean(m.baseline),
    }
}
