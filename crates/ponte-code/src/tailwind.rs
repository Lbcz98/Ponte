//! Which Tailwind classes exist in the project.
//!
//! Tailwind 2 only generates the classes of its theme. Arbitrary values such as `w-[13px]` need
//! its JIT mode or Tailwind 3; elsewhere they are silently ignored by the browser.

use crate::adapters::generic::tw_category_and_prefix;
use crate::codegen::fmt_dim;
use crate::matcher::parse_dimension_px;
use crate::workspace::DesignSystemWorkspace;

/// The spacing scale of Tailwind 2, in quarters of a rem.
pub(crate) const TAILWIND_SPACING: [f32; 34] = [
    0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 14.0,
    16.0, 20.0, 24.0, 28.0, 32.0, 36.0, 40.0, 44.0, 48.0, 52.0, 56.0, 60.0, 64.0, 72.0, 80.0, 96.0,
];

/// The theme section of a length class, and whether it also has the steps of `spacing`.
fn section(prefix: &str) -> (&'static str, bool) {
    match prefix {
        "w" => ("width", true),
        "h" => ("height", true),
        "min-w" => ("minWidth", false),
        "max-w" => ("maxWidth", false),
        "min-h" => ("minHeight", false),
        "max-h" => ("maxHeight", true),
        "left" | "right" | "top" | "bottom" => ("inset", true),
        p if p.starts_with("gap") => ("gap", true),
        p if p.starts_with("space") => ("space", true),
        p if p.starts_with('p') => ("padding", true),
        _ => ("margin", true),
    }
}

/// `prefix` with a step of the project's scale, or an arbitrary value when no step fits.
pub(crate) fn tw_space(prefix: &str, px: f32, ws: &DesignSystemWorkspace) -> String {
    let named = |step: &str| {
        let sign = if px < 0.0 { "-" } else { "" };
        format!("{sign}{prefix}-{step}")
    };
    let root = ws.platform.root_font_size;
    let root = if root > 0.0 { root } else { 16.0 };
    let (own, inherits) = section(prefix);
    let replaced = |section: &str| {
        ws.platform.tailwind.as_ref().is_some_and(|t| t.replaced.contains(section))
    };
    let inherits = inherits && !replaced(own);
    // Tailwind 4 counts in the `--spacing` of its theme, and only there.
    let unit = if ws.platform.tailwind.as_ref().is_some_and(|t| t.theme_names.contains("--spacing")) {
        let token = ws.tokens.iter().find(|t| t.path == "css.spacing");
        token.and_then(|t| parse_dimension_px(&t.value, root)).filter(|unit| *unit > 0.0)
    } else {
        Some(root / 4.0)
    };
    if inherits && !replaced("spacing") && let Some(unit) = unit {
        let step = px.abs() / unit;
        // The project may have another value for it.
        let is_default = |step: &f32| {
            let paths = [own, "spacing"].map(|section| format!("tailwind.{section}.{step}"));
            !ws.tokens.iter().any(|t| paths.contains(&t.path))
        };
        if let Some(step) = TAILWIND_SPACING.iter().find(|s| (**s - step).abs() < 0.01).filter(|step| is_default(step)) {
            return named(&step.to_string());
        }
    }
    for section in [own, "spacing"] {
        if section == "spacing" && !inherits {
            continue;
        }
        let path = format!("tailwind.{section}.");
        let class_prefix = tw_category_and_prefix(section).1;
        let step = ws.tokens.iter().filter(|t| t.path.starts_with(&path)).find_map(|t| {
            let value = parse_dimension_px(&t.value, root)?;
            let fits = (value - px.abs()).abs() < 0.01;
            t.tailwind_class.as_deref()?.strip_prefix(class_prefix).filter(|_| fits)
        });
        if let Some(step) = step {
            return named(step);
        }
    }
    format!("{prefix}-[{}]", fmt_dim(px, ws))
}

pub(crate) fn has_arbitrary_values(ws: &DesignSystemWorkspace) -> bool {
    ws.platform.tailwind.as_ref().is_none_or(|t| t.arbitrary_values)
}
