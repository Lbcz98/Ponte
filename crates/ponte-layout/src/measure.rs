use ponte_core::{DesignNode, TextStyle};

use crate::EPSILON;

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

/// Width of the box that Figma draws around auto-width text: always whole pixels.
pub fn auto_text_width(measured: f32) -> f32 {
    (measured - EPSILON).ceil().max(0.0)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_width_boxes_are_whole_pixels() {
        assert_eq!(auto_text_width(10.3), 11.0);
        assert_eq!(auto_text_width(50.0), 50.0);
        // Rounding noise does not add a pixel.
        assert_eq!(auto_text_width(50.004), 50.0);
        assert_eq!(auto_text_width(0.0), 0.0);
    }
}
