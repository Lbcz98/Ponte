//! What a Tailwind class or a CSS declaration sets, in numbers that can be compared with a design.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use ponte_core::Color;
use serde::{Deserialize, Serialize};

use crate::adapters::generic::tw_category_and_prefix;
use crate::matcher::{parse_color, parse_dimension_px};
use crate::tailwind::{has_arbitrary_values, TAILWIND_SPACING};
use crate::workspace::DesignSystemWorkspace;

use Property as P;

/// A CSS property that a design value can change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Property {
    Width,
    Height,
    MinWidth,
    MinHeight,
    MaxWidth,
    MaxHeight,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    /// Between children in a row: `gap` or `space-x`.
    GapX,
    /// Between children in a column: `gap` or `space-y`.
    GapY,
    RadiusTopLeft,
    RadiusTopRight,
    RadiusBottomRight,
    RadiusBottomLeft,
    Background,
    BackgroundOpacity,
    TextColor,
    TextOpacity,
    FontSize,
    FontWeight,
    LineHeight,
    Opacity,
    /// A word: `row` or `column`.
    Direction,
    /// A word: `flex`, `block`, `none`, …
    Display,
}

impl Property {
    /// For people, such as `padding top`.
    pub fn name(self) -> String {
        if RADIUS.contains(&self) {
            return "corner radius".into();
        }
        kebab(&format!("{self:?}")).trim_start_matches('-').replace('-', " ")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Setting {
    Px(f32),
    Percent(f32),
    Number(f32),
    Color(Color),
    /// A keyword such as `row`, `auto` or `currentColor`.
    Word(String),
}

const PADDING: [Property; 4] = [P::PaddingTop, P::PaddingRight, P::PaddingBottom, P::PaddingLeft];
const MARGIN: [Property; 4] = [P::MarginTop, P::MarginRight, P::MarginBottom, P::MarginLeft];
const RADIUS: [Property; 4] =
    [P::RadiusTopLeft, P::RadiusTopRight, P::RadiusBottomRight, P::RadiusBottomLeft];

/// Classes that are a prefix and a step of a theme section. A prefix comes before those that it
/// starts with.
const SCALED: [(&str, &str, &[Property]); 27] = [
    ("min-w", "minWidth", &[P::MinWidth]),
    ("min-h", "minHeight", &[P::MinHeight]),
    ("max-w", "maxWidth", &[P::MaxWidth]),
    ("max-h", "maxHeight", &[P::MaxHeight]),
    ("w", "width", &[P::Width]),
    ("h", "height", &[P::Height]),
    ("pt", "padding", &[P::PaddingTop]),
    ("pr", "padding", &[P::PaddingRight]),
    ("pb", "padding", &[P::PaddingBottom]),
    ("pl", "padding", &[P::PaddingLeft]),
    ("px", "padding", &[P::PaddingRight, P::PaddingLeft]),
    ("py", "padding", &[P::PaddingTop, P::PaddingBottom]),
    ("p", "padding", &PADDING),
    ("mt", "margin", &[P::MarginTop]),
    ("mr", "margin", &[P::MarginRight]),
    ("mb", "margin", &[P::MarginBottom]),
    ("ml", "margin", &[P::MarginLeft]),
    ("mx", "margin", &[P::MarginRight, P::MarginLeft]),
    ("my", "margin", &[P::MarginTop, P::MarginBottom]),
    ("m", "margin", &MARGIN),
    ("gap-x", "gap", &[P::GapX]),
    ("gap-y", "gap", &[P::GapY]),
    ("gap", "gap", &[P::GapX, P::GapY]),
    ("space-x", "space", &[P::GapX]),
    ("space-y", "space", &[P::GapY]),
    ("size", "size", &[P::Width, P::Height]),
    ("leading", "lineHeight", &[P::LineHeight]),
];

const CORNERS: [(&str, &[Property]); 9] = [
    ("rounded-tl", &[P::RadiusTopLeft]),
    ("rounded-tr", &[P::RadiusTopRight]),
    ("rounded-br", &[P::RadiusBottomRight]),
    ("rounded-bl", &[P::RadiusBottomLeft]),
    ("rounded-t", &[P::RadiusTopLeft, P::RadiusTopRight]),
    ("rounded-r", &[P::RadiusTopRight, P::RadiusBottomRight]),
    ("rounded-b", &[P::RadiusBottomRight, P::RadiusBottomLeft]),
    ("rounded-l", &[P::RadiusTopLeft, P::RadiusBottomLeft]),
    ("rounded", &RADIUS),
];

/// Step, size and line height in rem.
const FONT_SIZES: [(&str, f32, f32); 8] = [
    ("xs", 0.75, 1.0),
    ("sm", 0.875, 1.25),
    ("base", 1.0, 1.5),
    ("lg", 1.125, 1.75),
    ("xl", 1.25, 1.75),
    ("2xl", 1.5, 2.0),
    ("3xl", 1.875, 2.25),
    ("4xl", 2.25, 2.5),
];
/// Sizes whose line height is 1.
const LARGE_FONT_SIZES: [(&str, f32); 5] =
    [("5xl", 3.0), ("6xl", 3.75), ("7xl", 4.5), ("8xl", 6.0), ("9xl", 8.0)];

/// Steps with the same value in every project that does not replace the section.
const DEFAULTS: [(&str, &[(&str, &str)]); 9] = [
    (
        "borderRadius",
        &[
            ("none", "0px"),
            ("sm", "0.125rem"),
            ("DEFAULT", "0.25rem"),
            ("md", "0.375rem"),
            ("lg", "0.5rem"),
            ("xl", "0.75rem"),
            ("2xl", "1rem"),
            ("3xl", "1.5rem"),
            ("full", "9999px"),
        ],
    ),
    (
        "fontWeight",
        &[
            ("thin", "100"),
            ("extralight", "200"),
            ("light", "300"),
            ("normal", "400"),
            ("medium", "500"),
            ("semibold", "600"),
            ("bold", "700"),
            ("extrabold", "800"),
            ("black", "900"),
        ],
    ),
    (
        "lineHeight",
        &[
            ("none", "1"),
            ("tight", "1.25"),
            ("snug", "1.375"),
            ("normal", "1.5"),
            ("relaxed", "1.625"),
            ("loose", "2"),
            ("3", "0.75rem"),
            ("4", "1rem"),
            ("5", "1.25rem"),
            ("6", "1.5rem"),
            ("7", "1.75rem"),
            ("8", "2rem"),
            ("9", "2.25rem"),
            ("10", "2.5rem"),
        ],
    ),
    (
        "maxWidth",
        &[
            ("0", "0rem"),
            ("xs", "20rem"),
            ("sm", "24rem"),
            ("md", "28rem"),
            ("lg", "32rem"),
            ("xl", "36rem"),
            ("2xl", "42rem"),
            ("3xl", "48rem"),
            ("4xl", "56rem"),
            ("5xl", "64rem"),
            ("6xl", "72rem"),
            ("7xl", "80rem"),
            ("full", "100%"),
            ("screen-sm", "640px"),
            ("screen-md", "768px"),
            ("screen-lg", "1024px"),
            ("screen-xl", "1280px"),
            ("screen-2xl", "1536px"),
        ],
    ),
    ("minWidth", &[("0", "0px"), ("full", "100%")]),
    ("minHeight", &[("0", "0px"), ("full", "100%")]),
    ("maxHeight", &[("full", "100%")]),
    ("margin", &[("auto", "auto")]),
    (
        "colors",
        &[
            ("transparent", "transparent"),
            ("current", "currentColor"),
            ("black", "#000000"),
            ("white", "#ffffff"),
        ],
    ),
];

/// Tailwind 2's colours for the steps 50, 100, 200, …, 900.
const PALETTE: [(&str, [&str; 10]); 8] = [
    (
        "gray",
        [
            "#f9fafb", "#f3f4f6", "#e5e7eb", "#d1d5db", "#9ca3af", "#6b7280", "#4b5563", "#374151",
            "#1f2937", "#111827",
        ],
    ),
    (
        "red",
        [
            "#fef2f2", "#fee2e2", "#fecaca", "#fca5a5", "#f87171", "#ef4444", "#dc2626", "#b91c1c",
            "#991b1b", "#7f1d1d",
        ],
    ),
    (
        "yellow",
        [
            "#fffbeb", "#fef3c7", "#fde68a", "#fcd34d", "#fbbf24", "#f59e0b", "#d97706", "#b45309",
            "#92400e", "#78350f",
        ],
    ),
    (
        "green",
        [
            "#ecfdf5", "#d1fae5", "#a7f3d0", "#6ee7b7", "#34d399", "#10b981", "#059669", "#047857",
            "#065f46", "#064e3b",
        ],
    ),
    (
        "blue",
        [
            "#eff6ff", "#dbeafe", "#bfdbfe", "#93c5fd", "#60a5fa", "#3b82f6", "#2563eb", "#1d4ed8",
            "#1e40af", "#1e3a8a",
        ],
    ),
    (
        "indigo",
        [
            "#eef2ff", "#e0e7ff", "#c7d2fe", "#a5b4fc", "#818cf8", "#6366f1", "#4f46e5", "#4338ca",
            "#3730a3", "#312e81",
        ],
    ),
    (
        "purple",
        [
            "#f5f3ff", "#ede9fe", "#ddd6fe", "#c4b5fd", "#a78bfa", "#8b5cf6", "#7c3aed", "#6d28d9",
            "#5b21b6", "#4c1d95",
        ],
    ),
    (
        "pink",
        [
            "#fdf2f8", "#fce7f3", "#fbcfe8", "#f9a8d4", "#f472b6", "#ec4899", "#db2777", "#be185d",
            "#9d174d", "#831843",
        ],
    ),
];

const OPACITIES: [u8; 15] = [0, 5, 10, 20, 25, 30, 40, 50, 60, 70, 75, 80, 90, 95, 100];

/// Values longer than this are not expanded, however many variables they use.
const MAX_VALUE: usize = 4096;

/// The section whose steps `section` also has.
fn parent(section: &str) -> Option<&'static str> {
    match section {
        "padding" | "margin" | "gap" | "space" | "width" | "height" | "maxHeight" => Some("spacing"),
        "size" => Some("width"),
        "backgroundColor" | "textColor" => Some("colors"),
        "backgroundOpacity" | "textOpacity" => Some("opacity"),
        _ => None,
    }
}

/// The classes of a project's Tailwind, and its CSS variables.
#[derive(Debug, Clone)]
pub struct Theme {
    /// Section, then step, then the value as CSS.
    sections: HashMap<String, HashMap<String, String>>,
    /// Steps that the project defines, and not Tailwind.
    own: HashSet<(String, String)>,
    replaced: BTreeSet<String>,
    variables: HashMap<String, String>,
    root: f32,
    arbitrary: bool,
}

impl Theme {
    pub fn new(ws: &DesignSystemWorkspace) -> Self {
        let root = ws.platform.root_font_size;
        let mut theme = Self {
            sections: HashMap::new(),
            own: HashSet::new(),
            replaced: ws.platform.tailwind.as_ref().map(|t| t.replaced.clone()).unwrap_or_default(),
            variables: HashMap::new(),
            root: if root.is_finite() && root > 0.0 { root } else { 16.0 },
            arbitrary: has_arbitrary_values(ws),
        };
        theme.add_defaults();
        for token in &ws.tokens {
            if let Some(name) = &token.css_var {
                theme.variables.entry(name.clone()).or_insert_with(|| token.value.clone());
            }
            let Some((section, step)) =
                token.path.strip_prefix("tailwind.").and_then(|path| path.split_once('.'))
            else {
                continue;
            };
            let class = token.tailwind_class.as_deref();
            let step = class
                .and_then(|class| class.strip_prefix(tw_category_and_prefix(section).1))
                .map_or_else(|| step.replace('.', "-"), str::to_string);
            theme.own.insert((section.into(), step.clone()));
            theme.sections.entry(section.into()).or_default().insert(step, token.value.clone());
        }
        theme
    }

    fn add_defaults(&mut self) {
        for (section, steps) in DEFAULTS {
            for (step, value) in steps {
                self.add_default(section, step, value);
            }
        }
        for step in TAILWIND_SPACING {
            self.add_default("spacing", &step.to_string(), &format!("{}rem", step * 0.25));
        }
        self.add_default("spacing", "px", "1px");
        for section in ["width", "height"] {
            self.add_default(section, "auto", "auto");
            self.add_default(section, "full", "100%");
            // Tailwind 2 has no twelfths for heights.
            let parts: &[u8] = if section == "width" { &[2, 3, 4, 5, 6, 12] } else { &[2, 3, 4, 5, 6] };
            for whole in parts {
                for part in 1..*whole {
                    let share = f32::from(part) * 100.0 / f32::from(*whole);
                    self.add_default(section, &format!("{part}/{whole}"), &format!("{share}%"));
                }
            }
        }
        for (step, size, _) in FONT_SIZES {
            self.add_default("fontSize", step, &format!("{size}rem"));
        }
        for (step, size) in LARGE_FONT_SIZES {
            self.add_default("fontSize", step, &format!("{size}rem"));
        }
        for step in OPACITIES {
            self.add_default("opacity", &step.to_string(), &(f32::from(step) / 100.0).to_string());
        }
        for (name, shades) in PALETTE {
            for (i, shade) in shades.into_iter().enumerate() {
                let step = if i == 0 { 50 } else { i * 100 };
                self.add_default("colors", &format!("{name}-{step}"), shade);
            }
        }
    }

    fn add_default(&mut self, section: &str, step: &str, value: &str) {
        if !self.replaced.contains(section) {
            self.sections.entry(section.into()).or_default().insert(step.into(), value.into());
        }
    }

    /// The value of a step, from the section or the one it inherits from.
    fn step(&self, section: &str, step: &str) -> Option<&str> {
        if let Some(value) = self.sections.get(section).and_then(|steps| steps.get(step)) {
            return Some(value);
        }
        let parent = parent(section).filter(|_| !self.replaced.contains(section))?;
        self.step(parent, step)
    }

    /// The value in `[…]`, without the hint in `[length:…]`.
    fn arbitrary(&self, step: &str) -> Option<String> {
        let value = step.strip_prefix('[')?.strip_suffix(']').filter(|_| self.arbitrary)?;
        let value = match value.split_once(':') {
            Some(("length" | "color" | "percentage" | "number", value)) => value,
            _ => value,
        };
        Some(value.replace('_', " "))
    }

    /// What a step stands for, as CSS with its variables filled in.
    fn css(&self, section: &str, step: &str) -> Option<String> {
        let own = self.arbitrary(step);
        self.fill_in(own.as_deref().or_else(|| self.step(section, step))?)
    }

    /// `value` with every `var()` replaced. `None` if a variable is not known.
    fn fill_in(&self, value: &str) -> Option<String> {
        let mut value = value.trim().to_string();
        for _ in 0..8 {
            let Some(start) = value.find("var(") else {
                return Some(value);
            };
            let inner = &value[start + 4..];
            let end = inner.find(')')?;
            // A fallback only applies where the variable is not set.
            let name = inner[..end].split(',').next()?.trim();
            let known = self.variables.get(name)?;
            let mut depth = 1;
            let close = inner.bytes().position(|b| {
                depth += i32::from(b == b'(') - i32::from(b == b')');
                depth == 0
            })?;
            let filled = format!("{}{known}{}", &value[..start], &inner[close + 1..]);
            if filled.len() > MAX_VALUE {
                return None;
            }
            value = filled;
        }
        None
    }

    fn length(&self, value: &str) -> Option<Setting> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("auto") {
            return Some(Setting::Word("auto".into()));
        }
        if let Some(share) = value.strip_suffix('%') {
            return number(share).map(Setting::Percent);
        }
        parse_dimension_px(value, self.root).map(Setting::Px)
    }

    fn line_height(&self, value: &str) -> Option<Setting> {
        number(value).map(Setting::Number).or_else(|| self.length(value))
    }

    /// A colour of the theme or in brackets, with the opacity in `black/50`.
    fn color(&self, section: &str, step: &str) -> Option<Setting> {
        let known = |step: &str| color(&self.css(section, step)?);
        if let Some(found) = known(step) {
            return Some(found);
        }
        let (step, share) = step.rsplit_once('/').filter(|_| self.arbitrary)?;
        let share = opacity(&self.css("opacity", share)?)?;
        match known(step)? {
            Setting::Color(c) => Some(Setting::Color(Color::new(c.r, c.g, c.b, c.a * share))),
            _ => None,
        }
    }

    /// What one class sets. Empty for unknown classes, and for those that only apply in some
    /// state or window (`hover:`, `md:`).
    pub fn class(&self, token: &str) -> Vec<(Property, Setting)> {
        self.known_class(token).unwrap_or_default()
    }

    fn known_class(&self, token: &str) -> Option<Vec<(Property, Setting)>> {
        let word = |property, word: &str| Some(vec![(property, Setting::Word(word.into()))]);
        match token {
            "flex" | "inline-flex" | "block" | "inline-block" | "inline" | "grid" | "inline-grid"
            | "table" | "contents" | "flow-root" | "list-item" => return word(P::Display, token),
            "hidden" => return word(P::Display, "none"),
            "flex-row" | "flex-row-reverse" => return word(P::Direction, "row"),
            "flex-col" | "flex-col-reverse" => return word(P::Direction, "column"),
            _ => {}
        }
        if token.split('[').next()?.contains(':') {
            return None;
        }
        let one = |property, setting| Some(vec![(property, setting)]);

        if let Some(step) = token.strip_prefix("bg-opacity-") {
            return one(P::BackgroundOpacity, Setting::Number(opacity(&self.css("backgroundOpacity", step)?)?));
        }
        if let Some(step) = token.strip_prefix("text-opacity-") {
            return one(P::TextOpacity, Setting::Number(opacity(&self.css("textOpacity", step)?)?));
        }
        if let Some(step) = token.strip_prefix("opacity-") {
            return one(P::Opacity, Setting::Number(opacity(&self.css("opacity", step)?)?));
        }
        if let Some(step) = token.strip_prefix("bg-") {
            return one(P::Background, self.color("backgroundColor", step)?);
        }
        if let Some(step) = token.strip_prefix("font-") {
            return one(P::FontWeight, Setting::Number(number(&self.css("fontWeight", step)?)?));
        }
        if let Some(step) = token.strip_prefix("text-") {
            if let Some(color) = self.color("textColor", step) {
                return one(P::TextColor, color);
            }
            let size = self.css("fontSize", step)?;
            let mut set = vec![(P::FontSize, self.length(&size)?)];
            set.extend(self.default_line_height(step, &size).map(|height| (P::LineHeight, height)));
            return Some(set);
        }
        for (prefix, corners) in CORNERS {
            let Some(rest) = token.strip_prefix(prefix) else {
                continue;
            };
            let step = if rest.is_empty() { Some("DEFAULT") } else { rest.strip_prefix('-') };
            if let Some(radius) = step.and_then(|step| self.length(&self.css("borderRadius", step)?)) {
                return Some(corners.iter().map(|corner| (*corner, radius.clone())).collect());
            }
        }

        let (is_negative, positive) = match token.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, token),
        };
        for (prefix, section, properties) in SCALED {
            let Some(step) = positive.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('-')) else {
                continue;
            };
            if is_negative && !matches!(section, "margin" | "space") {
                return None;
            }
            // Tailwind 2 has no `size-4`.
            if section == "size" && !self.arbitrary {
                return None;
            }
            let value = self.css(section, step)?;
            let setting = if section == "lineHeight" { self.line_height(&value) } else { self.length(&value) };
            let setting = match setting? {
                Setting::Px(px) if is_negative => Setting::Px(-px),
                Setting::Percent(share) if is_negative => Setting::Percent(-share),
                Setting::Word(_) if is_negative => return None,
                other => other,
            };
            return Some(properties.iter().map(|p| (*p, setting.clone())).collect());
        }
        None
    }

    /// Tailwind's own font sizes come with a line height. A size that the project changed has
    /// the project's, which the workspace does not know.
    fn default_line_height(&self, step: &str, size: &str) -> Option<Setting> {
        if let Some((_, rem, height)) = FONT_SIZES.iter().find(|(name, ..)| *name == step) {
            return (size == format!("{rem}rem")).then_some(Setting::Px(height * self.root));
        }
        let (_, rem) = LARGE_FONT_SIZES.iter().find(|(name, _)| *name == step)?;
        (size == format!("{rem}rem")).then_some(Setting::Number(1.0))
    }

    /// All steps of a section with what they stand for, and whether the project defines them.
    fn steps(&self, section: &str) -> Vec<(String, String, bool)> {
        let mut steps: HashMap<&str, (String, bool)> = HashMap::new();
        let mut next = Some(section);
        while let Some(section) = next {
            for step in self.sections.get(section).into_iter().flatten().map(|(step, _)| step) {
                if let Some(css) = self.css(section, step) {
                    let is_own = self.own.contains(&(section.to_string(), step.clone()));
                    steps.entry(step).or_insert((css, is_own));
                }
            }
            next = parent(section).filter(|_| !self.replaced.contains(section));
        }
        steps.into_iter().map(|(step, (css, is_own))| (step.to_string(), css, is_own)).collect()
    }

    /// The classes that set lengths like the class `like` does, such as `py-2 px-4` in place of
    /// `p-3`. Sides that `wanted` has with 0 get no class if others have one.
    pub fn length_classes(&self, like: &str, wanted: &[(Property, f32)]) -> Result<Pick, String> {
        let corners = CORNERS.iter().map(|(prefix, properties)| (*prefix, "borderRadius", *properties));
        let family: Vec<(&str, &str, &[Property])> = SCALED.into_iter().chain(corners).collect();
        let unknown = || format!("`{like}` is not a class that can be changed");
        let step_of = |prefix: &str| match like.strip_prefix(prefix)? {
            "" => Some("DEFAULT"),
            rest => rest.strip_prefix('-'),
        };
        let own = family.iter().find_map(|(prefix, section, _)| Some((*section, step_of(prefix)?)));
        let (section, old) = own.filter(|(section, _)| matches!(*section, "padding" | "borderRadius")).ok_or_else(unknown)?;
        // From all sides to a single one.
        let mut prefixes: Vec<_> = family.into_iter().filter(|(_, s, _)| *s == section).collect();
        prefixes.sort_by_key(|(_, _, properties)| std::cmp::Reverse(properties.len()));

        let mut open: Vec<(Property, f32)> = wanted.to_vec();
        if open.iter().any(|(_, px)| *px > 0.0) {
            open.retain(|(_, px)| *px > 0.0);
        }
        let mut pick = Pick::default();
        for (prefix, _, properties) in prefixes {
            let sides: Vec<f32> = open.iter().filter(|(p, _)| properties.contains(p)).map(|(_, px)| *px).collect();
            if sides.len() != properties.len() || sides.iter().any(|px| (px - sides[0]).abs() > 0.01) {
                continue;
            }
            let (step, same) = self.length_step(section, prefix, old, sides[0])?;
            pick.classes.push(class_name(prefix, &step));
            pick.same.extend(same.iter().map(|step| class_name(prefix, step)));
            open.retain(|(p, _)| !properties.contains(p));
        }
        if open.is_empty() && !pick.classes.is_empty() { Ok(pick) } else { Err(unknown()) }
    }

    /// The step of a length, and others that stand for the same.
    fn length_step(&self, section: &str, prefix: &str, old: &str, wanted: f32) -> Result<(String, Vec<String>), String> {
        let px = |css: &str| match self.length(css)? {
            Setting::Px(px) => Some(px),
            _ => None,
        };
        let is_round = |px: f32| px >= 999.0;
        let steps: Vec<(String, f32, bool)> =
            self.steps(section).into_iter().filter_map(|(step, css, is_own)| Some((step, px(&css)?, is_own))).collect();
        let distance = |px: f32| if is_round(px) && is_round(wanted) { 0.0 } else { (px - wanted).abs() };
        let fitting = steps.iter().filter(|(_, px, _)| distance(*px) <= 0.5);
        let was_own = steps.iter().any(|(step, _, is_own)| step == old && *is_own);
        if let Some(found) = best_step(fitting.map(|(step, px, is_own)| (step, distance(*px), *is_own == was_own)), old) {
            return Ok(found);
        }
        // Only where it was already written like this.
        if let Some(value) = self.arbitrary(old).filter(|v| !v.contains('(')) {
            return Ok((format!("[{}]", like_length(&value, wanted, self.root)?), Vec::new()));
        }
        let mut near: Vec<&(String, f32, bool)> = steps.iter().filter(|(_, px, _)| !is_round(*px)).collect();
        near.sort_by(|a, b| distance(a.1).total_cmp(&distance(b.1)).then(a.0.cmp(&b.0)));
        near.dedup_by(|a, b| a.1 == b.1);
        let near = near.iter().take(2).map(|(step, px, _)| format!("`{}` with {} px", class_name(prefix, step), short(*px)));
        Err(missing(&format!("{} px", short(wanted)), near.collect()))
    }

    /// The class for a color like the class `like`, and the one for its opacity if it needs one or
    /// had one before.
    pub fn color_classes(&self, like: &str, wanted: Color, had_opacity: bool) -> Result<(Pick, Option<String>), String> {
        let unknown = || format!("`{like}` is not a class that can be changed");
        let (prefix, section, opacities) = match like.split('-').next() {
            Some("bg") => ("bg", "backgroundColor", "backgroundOpacity"),
            Some("text") => ("text", "textColor", "textOpacity"),
            _ => return Err(unknown()),
        };
        let old = like.get(prefix.len() + 1..).ok_or_else(unknown)?;
        let mut steps = self.steps(section);
        steps.sort();
        let known: Vec<(String, Color, bool)> = steps
            .into_iter()
            .filter_map(|(step, css, is_own)| match color(&css)? {
                Setting::Color(color) => Some((step, color, is_own)),
                _ => None,
            })
            .collect();
        let find = |wanted: Color, is_mixed: bool| {
            let fitting = known.iter().filter(|(step, color, _)| {
                // Tailwind 2 cannot mix an opacity into a color that is a variable.
                let can_mix = !is_mixed || self.step(section, step).is_some_and(|css| !css.contains("var("));
                can_mix && color_distance(*color, wanted) <= 0.02
            });
            best_step(fitting.map(|(step, color, is_own)| (step, color_distance(*color, wanted), *is_own)), old)
        };
        let pick = |(step, same): (String, Vec<String>)| Pick {
            classes: vec![class_name(prefix, &step)],
            same: same.iter().map(|step| class_name(prefix, step)).collect(),
        };
        if !had_opacity && let Some(found) = find(wanted, false) {
            return Ok((pick(found), None));
        }
        let mut shares = self.steps(opacities);
        shares.sort();
        let share = shares.iter().find(|(_, css, _)| opacity(css).is_some_and(|o| (o - wanted.a).abs() <= 0.011));
        let solid = Color { a: 1.0, ..wanted };
        if let Some(((step, ..), found)) = share.zip(find(solid, true)) {
            return Ok((pick(found), Some(format!("{prefix}-opacity-{step}"))));
        }
        let mut near: Vec<&(String, Color, bool)> = known.iter().collect();
        near.sort_by(|a, b| color_distance(a.1, wanted).total_cmp(&color_distance(b.1, wanted)).then(b.2.cmp(&a.2)));
        near.dedup_by(|a, b| color_distance(a.1, b.1) < 0.001);
        let near = near.iter().take(2).map(|(step, color, _)| format!("`{}` with {}", class_name(prefix, step), color_name(*color)));
        Err(missing(&color_name(wanted), near.collect()))
    }

    /// A CSS value in the way `old` is written: with its unit, or another variable for a variable.
    /// `sides` are the values of a shorthand in its order, or a single one.
    pub fn css_value(&self, old: &str, sides: &[Setting]) -> Result<String, String> {
        let old = old.trim();
        let first = sides.first().ok_or("there is no value")?;
        let is_one = sides.iter().all(|side| side == first);
        if let Some(variable) = old.strip_prefix("var(").and_then(|rest| rest.strip_suffix(')')) {
            if variable.contains([',', '(']) || !is_one {
                return Err(format!("`{old}` is not a plain variable"));
            }
            let mut fitting: Vec<(String, f32, bool)> = Vec::new();
            for (variable, value) in &self.variables {
                let Some(value) = self.fill_in(value) else {
                    continue;
                };
                let distance = match (first, color(&value), self.length(&value)) {
                    (Setting::Color(wanted), Some(Setting::Color(known)), _) => color_distance(known, *wanted),
                    (Setting::Px(wanted), _, Some(Setting::Px(known))) => (known - wanted).abs() * 0.04,
                    _ => continue,
                };
                if distance <= 0.02 {
                    fitting.push((variable.clone(), distance, true));
                }
            }
            let found = best_step(fitting.iter().map(|(name, distance, is_own)| (name, *distance, *is_own)), variable.trim());
            return match found {
                Some((variable, _)) => Ok(format!("var({variable})")),
                None => Err(format!("the design system has no variable with {}", value_name(first))),
            };
        }
        if old.contains("var(") {
            return Err(format!("`{old}` mixes variables and values"));
        }
        let mut lengths = Vec::new();
        for side in sides {
            match side {
                Setting::Color(color) if sides.len() == 1 => return Ok(css_color(*color)),
                Setting::Px(px) => lengths.push(like_length(old, *px, self.root)?),
                other => return Err(format!("{} cannot be written", value_name(other))),
            }
        }
        if let [top, right, bottom, left] = lengths.as_slice() {
            let count = match (top == bottom, right == left) {
                (true, true) if top == right => 1,
                (true, true) => 2,
                (false, true) => 3,
                _ => 4,
            };
            lengths.truncate(count);
        }
        Ok(lengths.join(" "))
    }

    /// What a single color or length stands for.
    pub fn single(&self, value: &str) -> Option<Setting> {
        let value = self.fill_in(without_important(value))?;
        color(&value).or_else(|| self.length(&value))
    }

    /// What a CSS declaration sets. `property` may be written as in a style object
    /// (`paddingTop`). Variables that the workspace does not know set nothing.
    pub fn declaration(&self, property: &str, value: &str) -> Vec<(Property, Setting)> {
        self.known_declaration(property, value).unwrap_or_default()
    }

    fn known_declaration(&self, property: &str, value: &str) -> Option<Vec<(Property, Setting)>> {
        let value = self.fill_in(without_important(value))?;
        let value = value.as_str();
        let one = |property, setting| Some(vec![(property, setting)]);
        let length = |property| Some(vec![(property, self.length(value)?)]);
        match kebab(property).as_str() {
            "width" => length(P::Width),
            "height" => length(P::Height),
            "min-width" => length(P::MinWidth),
            "min-height" => length(P::MinHeight),
            "max-width" => length(P::MaxWidth),
            "max-height" => length(P::MaxHeight),
            "padding-top" => length(P::PaddingTop),
            "padding-right" => length(P::PaddingRight),
            "padding-bottom" => length(P::PaddingBottom),
            "padding-left" => length(P::PaddingLeft),
            "margin-top" => length(P::MarginTop),
            "margin-right" => length(P::MarginRight),
            "margin-bottom" => length(P::MarginBottom),
            "margin-left" => length(P::MarginLeft),
            "column-gap" => length(P::GapX),
            "row-gap" => length(P::GapY),
            "border-top-left-radius" => length(P::RadiusTopLeft),
            "border-top-right-radius" => length(P::RadiusTopRight),
            "border-bottom-right-radius" => length(P::RadiusBottomRight),
            "border-bottom-left-radius" => length(P::RadiusBottomLeft),
            "font-size" => length(P::FontSize),
            "padding" => self.four(value, PADDING),
            "margin" => self.four(value, MARGIN),
            "border-radius" => self.four(value, RADIUS),
            "gap" => {
                let mut parts = value.split_whitespace();
                let row = self.length(parts.next()?)?;
                let column = parts.next().map_or(Some(row.clone()), |part| self.length(part))?;
                parts.next().is_none().then(|| vec![(P::GapY, row), (P::GapX, column)])
            }
            "background" | "background-color" => one(P::Background, color(value)?),
            "color" => one(P::TextColor, color(value)?),
            "font-weight" => {
                let weight = match value {
                    "normal" => 400.0,
                    "bold" => 700.0,
                    other => number(other)?,
                };
                one(P::FontWeight, Setting::Number(weight))
            }
            "line-height" => one(P::LineHeight, self.line_height(value)?),
            "opacity" => one(P::Opacity, Setting::Number(opacity(value)?)),
            "flex-direction" => match value {
                "row" | "row-reverse" => one(P::Direction, Setting::Word("row".into())),
                "column" | "column-reverse" => one(P::Direction, Setting::Word("column".into())),
                _ => None,
            },
            "display" if !value.is_empty() => one(P::Display, Setting::Word(value.to_ascii_lowercase())),
            _ => None,
        }
    }

    /// One to four lengths for the four sides or corners, clockwise.
    fn four(&self, value: &str, properties: [Property; 4]) -> Option<Vec<(Property, Setting)>> {
        let parts: Vec<Setting> =
            value.split_whitespace().take(5).map(|part| self.length(part)).collect::<Option<_>>()?;
        let order = match parts.len() {
            1 => [0, 0, 0, 0],
            2 => [0, 1, 0, 1],
            3 => [0, 1, 2, 1],
            4 => [0, 1, 2, 3],
            _ => return None,
        };
        Some(properties.into_iter().zip(order).map(|(p, i)| (p, parts[i].clone())).collect())
    }
}

/// Classes for a value, and others with the same value that were not taken.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pick {
    pub classes: Vec<String>,
    pub same: Vec<String>,
}

/// Out of steps with the same value: the nearest value, then the preferred ones, then the name most
/// like the old one.
pub fn best_step<'a>(
    steps: impl Iterator<Item = (&'a String, f32, bool)>,
    old: &str,
) -> Option<(String, Vec<String>)> {
    let alike = |step: &str| step.bytes().zip(old.bytes()).take_while(|(a, b)| a == b).count();
    let mut steps: Vec<(i32, bool, usize, &String)> = steps
        .map(|(step, distance, is_preferred)| ((distance * 1000.0).round() as i32, !is_preferred, usize::MAX - alike(step), step))
        .collect();
    steps.sort_by(|a, b| (a.0, a.1, a.2, a.3.len(), a.3).cmp(&(b.0, b.1, b.2, b.3.len(), b.3)));
    let mut names = steps.into_iter().map(|(.., step)| step.clone());
    Some((names.next()?, names.collect()))
}

fn class_name(prefix: &str, step: &str) -> String {
    if step == "DEFAULT" { prefix.to_string() } else { format!("{prefix}-{step}") }
}

fn missing(wanted: &str, near: Vec<String>) -> String {
    let near = if near.is_empty() { String::new() } else { format!(". The nearest are {}", near.join(" and ")) };
    format!("the design system has nothing with {wanted}{near}")
}

fn color_distance(a: Color, b: Color) -> f32 {
    [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)].iter().map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
}

fn channels(c: Color) -> [u8; 3] {
    [c.r, c.g, c.b].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// `#1A2B3C at 40%`, for people.
pub fn color_name(c: Color) -> String {
    let [r, g, b] = channels(c);
    let hex = format!("#{r:02X}{g:02X}{b:02X}");
    if c.a < 0.995 { format!("{hex} at {:.0}%", c.a * 100.0) } else { hex }
}

/// `12 px` or a color, for people.
pub fn value_name(setting: &Setting) -> String {
    match setting {
        Setting::Px(px) if *px >= 9999.0 => "round".into(),
        Setting::Px(px) => format!("{} px", short(*px)),
        Setting::Color(color) => color_name(*color),
        Setting::Percent(share) => format!("{share}%"),
        Setting::Number(number) => short(*number),
        Setting::Word(word) => word.clone(),
    }
}

/// In a form that old browsers know: no `#rrggbbaa` and no `rgb(1 2 3 / 40%)`.
fn css_color(c: Color) -> String {
    let [r, g, b] = channels(c);
    if c.a < 0.995 { format!("rgba({r}, {g}, {b}, {})", short(c.a)) } else { format!("#{r:02x}{g:02x}{b:02x}") }
}

/// With up to four decimals.
fn short(value: f32) -> String {
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// A length with the unit that `old` uses.
fn like_length(old: &str, px: f32, root: f32) -> Result<String, String> {
    if px == 0.0 {
        return Ok("0".into());
    }
    let mut units = old.split_whitespace().map(|part| part.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-')));
    match units.find(|unit| !unit.is_empty()).unwrap_or("px") {
        "px" => Ok(format!("{}px", short(px))),
        "rem" => Ok(format!("{}rem", short(px / root))),
        unit => Err(format!("lengths in `{unit}` cannot be written")),
    }
}

fn number(value: &str) -> Option<f32> {
    value.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

/// `0.5` or `50%`.
fn opacity(value: &str) -> Option<f32> {
    let share = match value.trim().strip_suffix('%') {
        Some(percent) => number(percent)? / 100.0,
        None => number(value)?,
    };
    Some(share.clamp(0.0, 1.0))
}

fn color(value: &str) -> Option<Setting> {
    match value.trim().to_ascii_lowercase().as_str() {
        "currentcolor" => Some(Setting::Word("currentColor".into())),
        "black" => Some(Setting::Color(Color::new(0.0, 0.0, 0.0, 1.0))),
        "white" => Some(Setting::Color(Color::new(1.0, 1.0, 1.0, 1.0))),
        other => parse_color(other).map(Setting::Color),
    }
}

fn without_important(value: &str) -> &str {
    let value = value.trim();
    match value.rsplit_once('!') {
        Some((rest, word)) if word.trim().eq_ignore_ascii_case("important") => rest.trim_end(),
        _ => value,
    }
}

/// `paddingTop` as `padding-top`.
fn kebab(property: &str) -> String {
    let property = property.trim();
    let mut out = String::with_capacity(property.len() + 4);
    for c in property.chars() {
        if c.is_ascii_uppercase() && !property.contains('-') {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// One setting of a CSS class.
#[derive(Debug, Clone, PartialEq)]
pub struct CssRule {
    pub class: String,
    pub property: Property,
    pub setting: Setting,
    /// Where the value stands in the source, in bytes and without `!important`.
    pub value: Range<usize>,
}

/// The declarations of rules that apply to one class wherever it is used: `.name`, alone or in a
/// list. Pseudo elements, states and anything inside another block are left out.
pub fn css_rules(src: &str, theme: &Theme) -> Vec<CssRule> {
    let css = without_comments(src);
    let bytes = css.as_bytes();
    let mut rules = Vec::new();
    let mut classes: Vec<&str> = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    let (mut quote, mut parens) = (None, 0usize);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match (quote, b) {
            (_, b'\\') => i += 1,
            // A string cannot go on in the next line.
            (Some(q), _) if b == q || b == b'\n' => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'(') => parens += 1,
            (None, b')') => parens = parens.saturating_sub(1),
            (None, b'{') => {
                if depth == 0 {
                    classes = css[start..i].split(',').filter_map(single_class).collect();
                }
                (depth, start, parens) = (depth + 1, i + 1, 0);
            }
            (None, b'}') => {
                if depth == 1 {
                    add_declaration(&css, start..i, &classes, theme, &mut rules);
                }
                (depth, start, parens) = (depth.saturating_sub(1), i + 1, 0);
            }
            (None, b';') if parens == 0 => {
                if depth == 1 {
                    add_declaration(&css, start..i, &classes, theme, &mut rules);
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    rules
}

fn add_declaration(css: &str, piece: Range<usize>, classes: &[&str], theme: &Theme, rules: &mut Vec<CssRule>) {
    if classes.is_empty() {
        return;
    }
    let Some((property, value)) = css[piece.clone()].split_once(':') else {
        return;
    };
    let from = piece.end - value.trim_start().len();
    let range = from..from + without_important(value).len();
    for (property, setting) in theme.declaration(property, value) {
        rules.extend(classes.iter().map(|class| CssRule {
            class: (*class).to_string(),
            property,
            setting: setting.clone(),
            value: range.clone(),
        }));
    }
}

/// The name in a selector that is nothing but one class.
fn single_class(selector: &str) -> Option<&str> {
    let name = selector.trim().strip_prefix('.')?;
    let is_name = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
    is_name.then_some(name)
}

/// `src` with spaces in place of its comments, so that everything else keeps its position.
fn without_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let (mut copied, mut i) = (0, 0);
    let mut quote = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            _ if b == b'\\' => i += 1,
            Some(q) if b == q || b == b'\n' => quote = None,
            Some(_) => {}
            None if matches!(b, b'"' | b'\'') => quote = Some(b),
            None if bytes[i..].starts_with(b"/*") => {
                let end = src[i + 2..].find("*/").map_or(src.len(), |end| i + 2 + end + 2);
                out.push_str(&src[copied..i]);
                out.extend(std::iter::repeat_n(' ', end - i));
                (copied, i) = (end, end);
                continue;
            }
            None => {}
        }
        i += 1;
    }
    out.push_str(&src[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use ponte_core::{DesignToken, TailwindRules, TokenCategory, TokenTier};

    use super::*;

    fn token(section: &str, step: &str, value: &str) -> DesignToken {
        let (category, prefix) = tw_category_and_prefix(section);
        DesignToken {
            path: format!("tailwind.{section}.{step}"),
            css_var: None,
            tailwind_class: Some(format!("{prefix}{}", step.replace('.', "-"))),
            tier: TokenTier::Semantic,
            category,
            value: value.into(),
            description: None,
            usage: None,
            source: "tailwind".into(),
        }
    }

    fn variable(name: &str, value: &str) -> DesignToken {
        let token = token("colors", name, value);
        DesignToken {
            path: format!("css.{name}"),
            css_var: Some(format!("--{name}")),
            tailwind_class: None,
            category: TokenCategory::Other,
            ..token
        }
    }

    fn theme(tokens: Vec<DesignToken>, replaced: &[&str], arbitrary_values: bool) -> Theme {
        let mut ws = DesignSystemWorkspace { tokens, ..DesignSystemWorkspace::default() };
        ws.platform.tailwind = Some(TailwindRules {
            arbitrary_values,
            replaced: replaced.iter().map(ToString::to_string).collect(),
        });
        Theme::new(&ws)
    }

    fn plain() -> Theme {
        theme(Vec::new(), &[], false)
    }

    fn hex(value: &str) -> Setting {
        Setting::Color(Color::from_hex(value).unwrap())
    }

    fn word(value: &str) -> Setting {
        Setting::Word(value.into())
    }

    #[test]
    fn lengths_come_from_the_default_scales() {
        let t = plain();
        assert_eq!(t.class("w-72"), [(P::Width, Setting::Px(288.0))]);
        assert_eq!(t.class("h-0.5"), [(P::Height, Setting::Px(2.0))]);
        assert_eq!(t.class("w-px"), [(P::Width, Setting::Px(1.0))]);
        assert_eq!(t.class("w-full"), [(P::Width, Setting::Percent(100.0))]);
        assert_eq!(t.class("w-1/4"), [(P::Width, Setting::Percent(25.0))]);
        assert_eq!(t.class("w-7/12").len(), 1);
        assert_eq!(t.class("h-7/12"), []);
        assert_eq!(t.class("w-auto"), [(P::Width, word("auto"))]);
        assert_eq!(t.class("max-w-xl"), [(P::MaxWidth, Setting::Px(576.0))]);
        assert_eq!(t.class("max-h-4"), [(P::MaxHeight, Setting::Px(16.0))]);
        assert_eq!(t.class("min-w-0"), [(P::MinWidth, Setting::Px(0.0))]);
        assert_eq!(t.class("max-w-4"), [], "Tailwind 2 has no such step");
        assert_eq!(t.class("p-7"), PADDING.map(|p| (p, Setting::Px(28.0))));
        assert_eq!(t.class("px-2").len(), 2);
        assert_eq!(t.class("mt-2.5"), [(P::MarginTop, Setting::Px(10.0))]);
        assert_eq!(t.class("gap-3"), [(P::GapX, Setting::Px(12.0)), (P::GapY, Setting::Px(12.0))]);
        assert_eq!(t.class("space-x-2"), [(P::GapX, Setting::Px(8.0))]);
        assert_eq!(t.class("space-x-reverse"), []);
    }

    #[test]
    fn only_margins_and_spaces_can_be_negative() {
        let t = plain();
        assert_eq!(t.class("-mb-1"), [(P::MarginBottom, Setting::Px(-4.0))]);
        assert_eq!(t.class("-space-y-4"), [(P::GapY, Setting::Px(-16.0))]);
        assert_eq!(t.class("-p-4"), []);
        assert_eq!(t.class("-mx-auto"), []);
        assert_eq!(t.class("-top-10"), []);
    }

    #[test]
    fn corners() {
        let t = theme(vec![token("borderRadius", "tile", "2.5rem")], &[], false);
        assert_eq!(t.class("rounded"), RADIUS.map(|p| (p, Setting::Px(4.0))));
        assert_eq!(t.class("rounded-2xl"), RADIUS.map(|p| (p, Setting::Px(16.0))));
        assert_eq!(t.class("rounded-full")[0].1, Setting::Px(9999.0));
        assert_eq!(t.class("rounded-tile"), RADIUS.map(|p| (p, Setting::Px(40.0))));
        let top = [P::RadiusTopLeft, P::RadiusTopRight];
        assert_eq!(t.class("rounded-t"), top.map(|p| (p, Setting::Px(4.0))));
        assert_eq!(t.class("rounded-t-tile"), top.map(|p| (p, Setting::Px(40.0))));
        assert_eq!(t.class("rounded-bl-none"), [(P::RadiusBottomLeft, Setting::Px(0.0))]);
        assert_eq!(t.class("rounded-what"), []);
    }

    #[test]
    fn colors_opacities_and_text() {
        let tokens = vec![
            token("colors", "sky.soft", "rgba(255, 0, 0, 0.5)"),
            token("fontSize", "tiny", "0.625rem"),
            token("fontSize", "lg", "1.2rem"),
        ];
        let t = theme(tokens, &[], false);
        assert_eq!(t.class("bg-sky-soft"), [(P::Background, Setting::Color(Color::new(1.0, 0.0, 0.0, 0.5)))]);
        assert_eq!(t.class("text-gray-50"), [(P::TextColor, hex("#f9fafb"))]);
        assert_eq!(t.class("bg-pink-900"), [(P::Background, hex("#831843"))]);
        assert_eq!(t.class("bg-transparent"), [(P::Background, Setting::Color(Color::new(0.0, 0.0, 0.0, 0.0)))]);
        assert_eq!(t.class("text-current"), [(P::TextColor, word("currentColor"))]);
        assert_eq!(t.class("bg-opacity-10"), [(P::BackgroundOpacity, Setting::Number(0.1))]);
        assert_eq!(t.class("text-opacity-75"), [(P::TextOpacity, Setting::Number(0.75))]);
        assert_eq!(t.class("opacity-100"), [(P::Opacity, Setting::Number(1.0))]);
        assert_eq!(
            t.class("text-sm"),
            [(P::FontSize, Setting::Px(14.0)), (P::LineHeight, Setting::Px(20.0))]
        );
        assert_eq!(t.class("text-5xl")[1], (P::LineHeight, Setting::Number(1.0)));
        assert_eq!(t.class("text-tiny"), [(P::FontSize, Setting::Px(10.0))]);
        assert_eq!(t.class("text-lg").len(), 1, "the project's size has no known line height");
        assert_eq!(t.class("text-center"), []);
        assert_eq!(t.class("font-semibold"), [(P::FontWeight, Setting::Number(600.0))]);
        assert_eq!(t.class("font-mono"), []);
        assert_eq!(t.class("leading-tight"), [(P::LineHeight, Setting::Number(1.25))]);
        assert_eq!(t.class("leading-6"), [(P::LineHeight, Setting::Px(24.0))]);
        assert_eq!(t.class("bg-black/50"), [], "needs JIT mode");
    }

    #[test]
    fn words_variants_and_unknown_classes() {
        let t = plain();
        assert_eq!(t.class("flex"), [(P::Display, word("flex"))]);
        assert_eq!(t.class("flex-col"), [(P::Direction, word("column"))]);
        assert_eq!(t.class("flex-row"), [(P::Direction, word("row"))]);
        assert_eq!(t.class("hidden"), [(P::Display, word("none"))]);
        for class in ["hover:w-4", "md:flex", "border-2", "border-black", "card", "", "-", "w-", "w-screen", "size-4", "[", "w-[13px]"] {
            assert_eq!(t.class(class), [], "{class}");
        }
    }

    #[test]
    fn arbitrary_values_where_the_project_has_them() {
        let t = theme(Vec::new(), &[], true);
        assert_eq!(t.class("w-[13px]"), [(P::Width, Setting::Px(13.0))]);
        assert_eq!(t.class("size-4"), [(P::Width, Setting::Px(16.0)), (P::Height, Setting::Px(16.0))]);
        assert_eq!(t.class("-mt-[1rem]"), [(P::MarginTop, Setting::Px(-16.0))]);
        assert_eq!(t.class("bg-[#fff]"), [(P::Background, hex("#ffffff"))]);
        assert_eq!(t.class("text-[rgb(255,0,0)]"), [(P::TextColor, hex("#ff0000"))]);
        assert_eq!(t.class("text-[length:15px]"), [(P::FontSize, Setting::Px(15.0))]);
        assert_eq!(t.class("leading-[1.2]"), [(P::LineHeight, Setting::Number(1.2))]);
        assert_eq!(t.class("rounded-tl-[3px]"), [(P::RadiusTopLeft, Setting::Px(3.0))]);
        assert_eq!(t.class("bg-black/50"), [(P::Background, Setting::Color(Color::new(0.0, 0.0, 0.0, 0.5)))]);
        assert_eq!(t.class("w-[calc(100%-4px)]"), []);
        assert_eq!(t.class("hover:w-[13px]"), []);
    }

    #[test]
    fn replaced_sections_lose_the_default_steps() {
        let tokens = vec![
            token("padding", "card", "1.5rem"),
            token("spacing", "gutter", "13px"),
            token("colors", "brand", "#123456"),
        ];
        let t = theme(tokens, &["padding", "colors", "fontWeight"], false);
        assert_eq!(t.class("pt-card"), [(P::PaddingTop, Setting::Px(24.0))]);
        assert_eq!(t.class("pt-4"), []);
        assert_eq!(t.class("pt-gutter"), []);
        assert_eq!(t.class("w-gutter"), [(P::Width, Setting::Px(13.0))]);
        assert_eq!(t.class("-ml-gutter"), [(P::MarginLeft, Setting::Px(-13.0))]);
        assert_eq!(t.class("w-4"), [(P::Width, Setting::Px(16.0))]);
        assert_eq!(t.class("bg-brand"), [(P::Background, hex("#123456"))]);
        assert_eq!(t.class("bg-white"), []);
        assert_eq!(t.class("font-bold"), []);
    }

    #[test]
    fn rem_follows_the_root_size() {
        let mut ws = DesignSystemWorkspace::new();
        ws.platform.root_font_size = 10.0;
        let t = Theme::new(&ws);
        assert_eq!(t.class("w-4"), [(P::Width, Setting::Px(10.0))]);
        assert_eq!(t.declaration("width", "2rem"), [(P::Width, Setting::Px(20.0))]);
        ws.platform.root_font_size = f32::NAN;
        assert_eq!(Theme::new(&ws).class("w-4"), [(P::Width, Setting::Px(16.0))]);
    }

    #[test]
    fn declarations_and_shorthands() {
        let tokens = vec![variable("pad", "4px 8px"), variable("tint", "var(--base)"), variable("base", "#00ff00")];
        let t = theme(tokens, &[], false);
        let px = |values: [f32; 4]| values.map(Setting::Px);
        let sides = |values| PADDING.into_iter().zip(px(values)).collect::<Vec<_>>();
        assert_eq!(t.declaration("padding", "1px"), sides([1.0; 4]));
        assert_eq!(t.declaration("padding", "1px 2px"), sides([1.0, 2.0, 1.0, 2.0]));
        assert_eq!(t.declaration("padding", "1px 2px 3px"), sides([1.0, 2.0, 3.0, 2.0]));
        assert_eq!(t.declaration("padding", "1px 2px 3px 4px"), sides([1.0, 2.0, 3.0, 4.0]));
        assert_eq!(t.declaration("padding", "1px 2px 3px 4px 5px"), []);
        assert_eq!(t.declaration("padding", "var(--pad)"), sides([4.0, 8.0, 4.0, 8.0]));
        assert_eq!(t.declaration("paddingTop", "1rem"), [(P::PaddingTop, Setting::Px(16.0))]);
        assert_eq!(t.declaration("margin", "0 auto")[1], (P::MarginRight, word("auto")));
        assert_eq!(t.declaration("gap", "4px 8px"), [(P::GapY, Setting::Px(4.0)), (P::GapX, Setting::Px(8.0))]);
        assert_eq!(t.declaration("border-radius", "50%"), RADIUS.map(|p| (p, Setting::Percent(50.0))));
        assert_eq!(t.declaration("borderTopLeftRadius", "3px"), [(P::RadiusTopLeft, Setting::Px(3.0))]);
        assert_eq!(t.declaration("background", "var(--tint)"), [(P::Background, hex("#00ff00"))]);
        assert_eq!(t.declaration("background", "linear-gradient(red, blue)"), []);
        assert_eq!(t.declaration("background", "var(--missing, #fff)"), []);
        assert_eq!(t.declaration("color", "#fff !important"), [(P::TextColor, hex("#ffffff"))]);
        assert_eq!(t.declaration("opacity", "70%"), [(P::Opacity, Setting::Number(0.7))]);
        assert_eq!(t.declaration("lineHeight", "1.5"), [(P::LineHeight, Setting::Number(1.5))]);
        assert_eq!(t.declaration("line-height", "20px"), [(P::LineHeight, Setting::Px(20.0))]);
        assert_eq!(t.declaration("font-weight", "bold"), [(P::FontWeight, Setting::Number(700.0))]);
        assert_eq!(t.declaration("width", "calc(100% - 4px)"), []);
        assert_eq!(t.declaration("z-index", "3"), []);
    }

    #[test]
    fn css_rules_of_single_classes_know_their_place() {
        let src = "/* é { */ .tile, .panel::before, .row { padding: 0.25rem 8px !important; color:#fff }\n\
                   .tile:hover { width: 1px } .a .b { width: 2px } .a.b { width: 3px } p { width: 4px }\n\
                   @media (min-width: 9px) { .tile { width: 5px } }\n\
                   .icon { background: url(\"a;b}.png\"); /* width: 6px; */ height: 7px; &:hover { height: 8px } width: 9px }";
        let found = css_rules(src, &plain());
        let of = |class: &str| {
            let rules = found.iter().filter(|r| r.class == class);
            rules.map(|r| (r.property, &src[r.value.clone()])).collect::<Vec<_>>()
        };
        let mut tile = PADDING.map(|p| (p, "0.25rem 8px")).to_vec();
        tile.push((P::TextColor, "#fff"));
        assert_eq!(of("tile"), tile);
        assert_eq!(of("row"), tile);
        assert_eq!(of("icon"), [(P::Height, "7px"), (P::Width, "9px")]);
        assert_eq!(found.len(), 12);
        assert_eq!(found[0].setting, Setting::Px(4.0));
    }

    #[test]
    fn hostile_input_is_ignored() {
        let mut tokens = vec![variable("a", "var(--b) var(--b)"), variable("b", "var(--a) var(--a)")];
        tokens.push(token("spacing", "é", "1e39rem"));
        let t = theme(tokens, &[], true);
        assert_eq!(t.declaration("padding", "var(--a)"), []);
        for class in ["w-é", "é-4", "w-[é]", "w-[", "bg-[#é]", "bg-é/é", "text-[inf]", "-", "--", "w-[NaN]", "bg-/", "w-[1e39px]"] {
            assert_eq!(t.class(class), [], "{class}");
        }
        for value in ["var(", "var(--a", "var()", "!", "!important", "é", "%", "1e39px", "inf", ""] {
            assert_eq!(t.declaration("width", value), [], "{value}");
        }
        for css in [
            "", "}", "}}}{", "{{{{", ".é{width:1px", ".é{width:é;}", "/*", "/*/", ".a{/*é", ".a{width:\"é\\", "\\", ".a{:}",
            ".a{width:(;}.b{", ".a{'\\é}",
        ] {
            assert_eq!(css_rules(css, &t), [], "{css}");
        }
        assert_eq!(css_rules(&"{".repeat(100_000), &t), []);
        assert_eq!(css_rules("} .é{width:1px}", &t).len(), 1);
    }
}
