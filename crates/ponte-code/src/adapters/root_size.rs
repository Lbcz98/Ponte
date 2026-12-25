//! The size of a rem, which some projects change with the width of the screen.

use std::collections::{BTreeMap, HashMap};

use crate::workspace::DesignSystemWorkspace;

/// The breakpoints of Tailwind's own theme.
const SCREENS: [(&str, f32); 5] =
    [("sm", 640.0), ("md", 768.0), ("lg", 1024.0), ("xl", 1280.0), ("2xl", 1536.0)];

#[derive(Debug, PartialEq)]
enum From {
    Always,
    Width(f32),
    Screen(String),
}

/// Sizes that one stylesheet gives to the root element.
#[derive(Debug, Default)]
pub(super) struct RootSizes {
    sizes: Vec<(From, f32)>,
    /// One of them cannot be read, such as `calc(…)`.
    is_unclear: bool,
}

impl RootSizes {
    /// Reads one declaration. `rules` are the selectors and at-rules around it.
    pub fn read(&mut self, declaration: &str, rules: &[&str]) {
        let Some((name, value)) = declaration.split_once(':') else {
            return;
        };
        let name = name.trim();
        let px = if name.eq_ignore_ascii_case("font-size") {
            root_px(value)
        } else if name.eq_ignore_ascii_case("font") {
            font_size(value).and_then(root_px)
        } else {
            return;
        };
        let mut from = From::Always;
        let mut is_root = false;
        for rule in rules {
            if let Some(query) = rule.strip_prefix("@media") {
                let Some(width) = min_width(query).filter(|_| from == From::Always) else {
                    return;
                };
                from = From::Width(width);
            } else if let Some(name) = rule.strip_prefix("@screen") {
                if from != From::Always {
                    return;
                }
                from = From::Screen(name.trim().to_string());
            } else if rule.starts_with("@layer") {
            } else if !is_root && rule.split(',').any(|s| matches!(s.trim(), "html" | ":root")) {
                is_root = true;
            } else {
                return;
            }
        }
        match px.filter(|_| is_root) {
            Some(px) => self.sizes.push((from, px)),
            None if !is_root || is_keyword(value) => {}
            None => self.is_unclear = true,
        }
    }
}

/// `inherit` and the like leave the size of the browser.
fn is_keyword(value: &str) -> bool {
    let value = value.trim().trim_end_matches("!important").trim_end().to_ascii_lowercase();
    matches!(value.as_str(), "inherit" | "initial" | "unset" | "revert" | "medium")
}

/// The size in a `font` such as `italic 62.5%/1.5 sans-serif`: the first word with a unit.
fn font_size(value: &str) -> Option<&str> {
    let sizes = value.split_whitespace().map(|word| word.split('/').next().unwrap_or(word));
    sizes.into_iter().find(|word| root_px(word).is_some())
}

fn root_px(value: &str) -> Option<f32> {
    let value = value.trim().trim_end_matches("!important").trim_end();
    let number = |unit: &str, factor: f32| Some(value.strip_suffix(unit)?.trim().parse::<f32>().ok()? * factor);
    // `rem`, `em` and `%` of the root are relative to the browser's own 16px.
    number("px", 1.0)
        .or_else(|| number("rem", 16.0))
        .or_else(|| number("em", 16.0))
        .or_else(|| number("%", 0.16))
        .filter(|px| px.is_finite() && *px > 0.0)
}

/// The width of a query that asks for nothing but a minimum width.
fn min_width(query: &str) -> Option<f32> {
    let query = query.to_ascii_lowercase();
    let query = query.trim();
    let query = ["only screen and", "screen and", "all and"]
        .iter()
        .find_map(|media| query.strip_prefix(media))
        .unwrap_or(query);
    let feature = query.trim().strip_prefix('(')?.strip_suffix(')')?;
    let feature = feature.trim();
    // `min-width: 1px`, `width >= 1px` or `1px <= width`
    let width = match feature.strip_prefix("min-width") {
        Some(rest) => rest.trim_start().strip_prefix(':')?,
        None => match feature.strip_prefix("width") {
            Some(rest) => rest.trim_start().strip_prefix(">=")?,
            None => feature.strip_suffix("width")?.trim_end().strip_suffix("<=")?,
        },
    };
    root_px(width).filter(|_| !width.contains('%'))
}

/// Uses the stylesheet that says most about the root element. A design system that names its own
/// sizes is left as it is.
pub(super) fn apply(
    sheets: Vec<RootSizes>,
    screens: &HashMap<String, f32>,
    ws: &mut DesignSystemWorkspace,
) {
    let platform = &mut ws.platform;
    if platform.root_font_size != 16.0 || !platform.root_scale.is_empty() {
        return;
    }
    platform.root_is_unclear = sheets.iter().any(|sheet| sheet.is_unclear);
    let mut best: Option<(Option<f32>, BTreeMap<u32, f32>)> = None;
    for sheet in sheets {
        let mut base = None;
        let mut scale = BTreeMap::new();
        for (from, px) in sheet.sizes {
            let width = match from {
                From::Always => {
                    base = Some(px);
                    continue;
                }
                From::Width(width) => Some(width),
                From::Screen(name) => screens
                    .get(&name)
                    .copied()
                    .or_else(|| SCREENS.iter().find(|s| s.0 == name).map(|s| s.1)),
            };
            if let Some(width) = width {
                scale.insert(width.round() as u32, px);
            }
        }
        let says = scale.len() + usize::from(base.is_some());
        let most = best.as_ref().map_or(0, |(b, s)| s.len() + usize::from(b.is_some()));
        if says > most {
            best = Some((base, scale));
        }
    }
    let Some((base, scale)) = best else {
        return;
    };
    if let Some(px) = base {
        platform.root_font_size = px;
    }
    if !scale.is_empty() {
        // Only lengths in rem follow the root element.
        platform.dimension_unit = "rem".into();
        platform.root_scale = scale.into_iter().collect();
    }
}
