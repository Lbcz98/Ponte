//! What a Tailwind class or a CSS declaration sets, in numbers that can be compared with a design.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use ponte_core::{Color, DesignToken, TailwindConfig, TailwindPackage};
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
    /// Whether it decides a colour, which can be another one in dark mode.
    pub fn is_color(self) -> bool {
        matches!(self, Self::Background | Self::BackgroundOpacity | Self::TextColor | Self::TextOpacity)
    }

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
    /// It is set, but not to anything that can be read: `calc(…)`, a class of a plugin, or one
    /// that only counts in some windows.
    Unknown,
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

/// Tailwind 3's colours for the steps 50, 100, 200, …, 900, 950.
const PALETTE: [(&str, [&str; 11]); 22] = [
    (
        "slate",
        [
            "#f8fafc", "#f1f5f9", "#e2e8f0", "#cbd5e1", "#94a3b8", "#64748b", "#475569", "#334155",
            "#1e293b", "#0f172a", "#020617",
        ],
    ),
    (
        "gray",
        [
            "#f9fafb", "#f3f4f6", "#e5e7eb", "#d1d5db", "#9ca3af", "#6b7280", "#4b5563", "#374151",
            "#1f2937", "#111827", "#030712",
        ],
    ),
    (
        "zinc",
        [
            "#fafafa", "#f4f4f5", "#e4e4e7", "#d4d4d8", "#a1a1aa", "#71717a", "#52525b", "#3f3f46",
            "#27272a", "#18181b", "#09090b",
        ],
    ),
    (
        "neutral",
        [
            "#fafafa", "#f5f5f5", "#e5e5e5", "#d4d4d4", "#a3a3a3", "#737373", "#525252", "#404040",
            "#262626", "#171717", "#0a0a0a",
        ],
    ),
    (
        "stone",
        [
            "#fafaf9", "#f5f5f4", "#e7e5e4", "#d6d3d1", "#a8a29e", "#78716c", "#57534e", "#44403c",
            "#292524", "#1c1917", "#0c0a09",
        ],
    ),
    (
        "red",
        [
            "#fef2f2", "#fee2e2", "#fecaca", "#fca5a5", "#f87171", "#ef4444", "#dc2626", "#b91c1c",
            "#991b1b", "#7f1d1d", "#450a0a",
        ],
    ),
    (
        "orange",
        [
            "#fff7ed", "#ffedd5", "#fed7aa", "#fdba74", "#fb923c", "#f97316", "#ea580c", "#c2410c",
            "#9a3412", "#7c2d12", "#431407",
        ],
    ),
    (
        "amber",
        [
            "#fffbeb", "#fef3c7", "#fde68a", "#fcd34d", "#fbbf24", "#f59e0b", "#d97706", "#b45309",
            "#92400e", "#78350f", "#451a03",
        ],
    ),
    (
        "yellow",
        [
            "#fefce8", "#fef9c3", "#fef08a", "#fde047", "#facc15", "#eab308", "#ca8a04", "#a16207",
            "#854d0e", "#713f12", "#422006",
        ],
    ),
    (
        "lime",
        [
            "#f7fee7", "#ecfccb", "#d9f99d", "#bef264", "#a3e635", "#84cc16", "#65a30d", "#4d7c0f",
            "#3f6212", "#365314", "#1a2e05",
        ],
    ),
    (
        "green",
        [
            "#f0fdf4", "#dcfce7", "#bbf7d0", "#86efac", "#4ade80", "#22c55e", "#16a34a", "#15803d",
            "#166534", "#14532d", "#052e16",
        ],
    ),
    (
        "emerald",
        [
            "#ecfdf5", "#d1fae5", "#a7f3d0", "#6ee7b7", "#34d399", "#10b981", "#059669", "#047857",
            "#065f46", "#064e3b", "#022c22",
        ],
    ),
    (
        "teal",
        [
            "#f0fdfa", "#ccfbf1", "#99f6e4", "#5eead4", "#2dd4bf", "#14b8a6", "#0d9488", "#0f766e",
            "#115e59", "#134e4a", "#042f2e",
        ],
    ),
    (
        "cyan",
        [
            "#ecfeff", "#cffafe", "#a5f3fc", "#67e8f9", "#22d3ee", "#06b6d4", "#0891b2", "#0e7490",
            "#155e75", "#164e63", "#083344",
        ],
    ),
    (
        "sky",
        [
            "#f0f9ff", "#e0f2fe", "#bae6fd", "#7dd3fc", "#38bdf8", "#0ea5e9", "#0284c7", "#0369a1",
            "#075985", "#0c4a6e", "#082f49",
        ],
    ),
    (
        "blue",
        [
            "#eff6ff", "#dbeafe", "#bfdbfe", "#93c5fd", "#60a5fa", "#3b82f6", "#2563eb", "#1d4ed8",
            "#1e40af", "#1e3a8a", "#172554",
        ],
    ),
    (
        "indigo",
        [
            "#eef2ff", "#e0e7ff", "#c7d2fe", "#a5b4fc", "#818cf8", "#6366f1", "#4f46e5", "#4338ca",
            "#3730a3", "#312e81", "#1e1b4b",
        ],
    ),
    (
        "violet",
        [
            "#f5f3ff", "#ede9fe", "#ddd6fe", "#c4b5fd", "#a78bfa", "#8b5cf6", "#7c3aed", "#6d28d9",
            "#5b21b6", "#4c1d95", "#2e1065",
        ],
    ),
    (
        "purple",
        [
            "#faf5ff", "#f3e8ff", "#e9d5ff", "#d8b4fe", "#c084fc", "#a855f7", "#9333ea", "#7e22ce",
            "#6b21a8", "#581c87", "#3b0764",
        ],
    ),
    (
        "fuchsia",
        [
            "#fdf4ff", "#fae8ff", "#f5d0fe", "#f0abfc", "#e879f9", "#d946ef", "#c026d3", "#a21caf",
            "#86198f", "#701a75", "#4a044e",
        ],
    ),
    (
        "pink",
        [
            "#fdf2f8", "#fce7f3", "#fbcfe8", "#f9a8d4", "#f472b6", "#ec4899", "#db2777", "#be185d",
            "#9d174d", "#831843", "#500724",
        ],
    ),
    (
        "rose",
        [
            "#fff1f2", "#ffe4e6", "#fecdd3", "#fda4af", "#fb7185", "#f43f5e", "#e11d48", "#be123c",
            "#9f1239", "#881337", "#4c0519",
        ],
    ),];

/// Tailwind 2 has fewer colours, no step 950, and gives some of them other names.
const PALETTE_2: [(&str, &str); 8] = [
    ("gray", "gray"),
    ("red", "red"),
    ("yellow", "amber"),
    ("green", "emerald"),
    ("blue", "blue"),
    ("indigo", "indigo"),
    ("purple", "violet"),
    ("pink", "pink"),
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

/// The classes that a project's Tailwind has in some of its files, and its CSS variables.
#[derive(Debug, Clone)]
pub struct Theme {
    /// Section, then step, then the value as CSS.
    sections: HashMap<String, HashMap<String, String>>,
    /// Steps that the project defines, and not Tailwind.
    own: HashSet<(String, String)>,
    replaced: BTreeSet<String>,
    /// `None` for one that has several values.
    variables: HashMap<String, Option<String>>,
    /// Pixels of a rem, if they are known.
    root: Option<f32>,
    arbitrary: bool,
    /// The major version of Tailwind.
    version: Option<u32>,
    /// Nothing is known about the classes, not even that they exist.
    is_off: bool,
    /// All that the configuration says is known, so that no other class exists.
    is_complete: bool,
    /// `.dark .title` is how something looks in dark mode.
    has_dark_class: bool,
    /// Variables that `@theme` sets, such as `--color-ink` or `--color-*`. They make the classes of
    /// Tailwind 4, and are not read.
    theme_names: BTreeSet<String>,
}

/// The configurations that decide the classes in a file, those that others are based on first.
#[derive(Debug, Clone, PartialEq)]
struct Setup {
    configs: Vec<usize>,
    version: Option<u32>,
    is_jit: bool,
    is_unclear: bool,
    is_unusual: bool,
}

/// What a package with Tailwind has of its own.
struct Has<'a> {
    config: bool,
    /// A stylesheet that imports Tailwind.
    import: bool,
    /// A stylesheet that imports one of another package.
    other: bool,
    /// The configurations that its stylesheets name.
    named: Vec<&'a str>,
}

/// The [`Theme`] for every file of a repository, which can have more than one Tailwind.
#[derive(Debug, Clone)]
pub struct Themes {
    all: Vec<Theme>,
    /// Folders with a configuration.
    folders: Vec<(String, usize)>,
    /// Folders of packages that ask for Tailwind, and what they have instead of a configuration that
    /// is not made for them.
    packages: Vec<(String, Option<usize>)>,
    /// For files that no configuration is next to.
    other: usize,
}

impl Themes {
    pub fn new(ws: &DesignSystemWorkspace) -> Self {
        let configs = ws.platform.tailwind.as_ref().map_or(&[][..], |t| t.configs.as_slice());
        // Some stylesheet can name one that is not found, or give the classes other names.
        if configs.is_empty() && ws.platform.tailwind.as_ref().is_none_or(|t| t.css_configs.is_empty()) {
            return Self { all: vec![Theme::new(ws)], folders: Vec::new(), packages: Vec::new(), other: 0 };
        }
        let setups: Vec<Setup> = (0..configs.len()).map(|i| Self::setup(ws, configs, i)).collect();
        let mut known: Vec<&Setup> = Vec::new();
        let mut all = Vec::new();
        let mut folders = Vec::new();
        for (config, setup) in configs.iter().zip(&setups) {
            let index = known.iter().position(|k| *k == setup).unwrap_or_else(|| {
                known.push(setup);
                all.push(Theme::of(ws, configs, setup));
                all.len() - 1
            });
            folders.push((config.path.rsplit_once('/').map_or("", |(folder, _)| folder).to_string(), index));
        }
        // With different ones it is not known which of them a file belongs to.
        let other = if all.len() == 1 { 0 } else { all.len() };
        if other == all.len() {
            all.push(Theme { is_off: true, ..Theme::empty(ws) });
        }
        let mut themes = Self { all, folders, packages: Vec::new(), other };
        let packages = ws.platform.tailwind.as_ref().map_or(&[][..], |t| t.packages.as_slice());
        // What belongs to which package: whether it has a configuration, and those that its CSS names.
        let owner = |path: &str| nearest(packages.iter().map(|p| (&*p.folder, &*p.folder)), path);
        let with_config: HashSet<&str> = configs.iter().filter_map(|config| owner(&config.path)).collect();
        let mut named: HashMap<&str, Vec<&str>> = HashMap::new();
        for (css, config) in ws.platform.tailwind.iter().flat_map(|t| &t.css_configs) {
            if let Some(package) = owner(css) {
                named.entry(package).or_default().push(config);
            }
        }
        // Those whose stylesheets import Tailwind, and those that import one of another package.
        let (mut with_own, mut with_other) = (HashSet::new(), HashSet::new());
        for (css, import) in ws.platform.tailwind.iter().flat_map(|t| &t.css_imports) {
            if let Some(package) = owner(css) {
                if import.starts_with("tailwindcss") {
                    with_own.insert(package);
                } else if import.strip_prefix("./").and_then(owner) != Some(package) {
                    with_other.insert(package);
                }
            }
        }
        for package in packages {
            let folder = &*package.folder;
            let has = Has {
                config: with_config.contains(folder), import: with_own.contains(folder), other: with_other.contains(folder),
                named: named.remove(folder).unwrap_or_default(),
            };
            let instead = themes.instead(ws, package, has);
            themes.packages.push((package.folder.clone(), instead));
        }
        themes
    }

    /// What a package has if the nearest configuration is not made for it. `None` if it can be.
    fn instead(&mut self, ws: &DesignSystemWorkspace, package: &TailwindPackage, has: Has<'_>) -> Option<usize> {
        let rules = ws.platform.tailwind.as_ref()?;
        let unknown = Theme { is_off: true, ..Theme::empty(ws) };
        // Nothing that another package says about Tailwind can count.
        let is_alone = has.named.is_empty() && !has.other;
        let theme = match package.version {
            // Tailwind 4 has its theme in CSS, and only reads a configuration that is named there.
            Some(4..) if rules.css_configs.is_empty() || is_alone && has.import => Theme::without_config(ws, package.version),
            Some(4..) => {
                let mut named = has.named;
                named.sort_unstable();
                named.dedup();
                // With none of its own, it can still load a stylesheet of another package.
                let found = if let [only] = named.as_slice() { rules.configs.iter().position(|c| without_end(&c.path) == *only) } else { None };
                match found.map(|config| self.folders[config].1) {
                    Some(theme) if self.all[theme].version == package.version => return Some(theme),
                    _ => unknown,
                }
            }
            _ if has.config => return None,
            None => unknown,
            version if rules.configs.is_empty() && is_alone => Theme::without_config(ws, version),
            version => {
                let near = nearest(self.folders.iter().map(|(folder, theme)| (&**folder, *theme)), &format!("{}/", package.folder));
                let is_other = self.all[near.unwrap_or(self.other)].version.is_some_and(|other| Some(other) != version);
                if !is_other {
                    return None;
                }
                unknown
            }
        };
        self.all.push(theme);
        Some(self.all.len() - 1)
    }

    fn setup(ws: &DesignSystemWorkspace, configs: &[TailwindConfig], index: usize) -> Setup {
        let mut setup = Setup { configs: Vec::new(), version: None, is_jit: false, is_unclear: false, is_unusual: false };
        Self::add_config(configs, index, &mut setup, &mut HashSet::new());
        // One that only passes another one on is the same as that.
        let says_something = |i: &usize| {
            let config = &configs[*i];
            !config.replaced.is_empty() || ws.tokens.iter().any(|t| config_of(t) == Some(&config.path))
        };
        setup.configs.retain(says_something);
        setup
    }

    fn add_config(configs: &[TailwindConfig], index: usize, setup: &mut Setup, seen: &mut HashSet<usize>) {
        if !seen.insert(index) {
            return;
        }
        let config = &configs[index];
        for base in &config.based_on {
            match configs.iter().position(|c| without_end(&c.path) == base) {
                Some(base) => Self::add_config(configs, base, setup, seen),
                None => setup.is_unclear = true,
            }
        }
        setup.configs.push(index);
        setup.version = config.version.or(setup.version);
        setup.is_jit |= config.is_jit;
        setup.is_unclear |= config.is_unclear;
        setup.is_unusual |= config.is_unusual;
    }

    /// The theme for a file, by the configuration nearest to it.
    pub fn of(&self, path: &str) -> &Theme {
        let instead = nearest(self.packages.iter().map(|(folder, theme)| (&**folder, *theme)), path).flatten();
        let near = || nearest(self.folders.iter().map(|(folder, theme)| (&**folder, *theme)), path);
        &self.all[instead.or_else(near).unwrap_or(self.other)]
    }
}

/// The path of a configuration as others name it.
fn without_end(path: &str) -> &str {
    path.rsplit_once('.').map_or(path, |(bare, _)| bare)
}

/// What belongs to the innermost of these folders that a file is in.
fn nearest<'a, T>(folders: impl Iterator<Item = (&'a str, T)>, path: &str) -> Option<T> {
    let is_in = |folder: &str| folder.is_empty() || path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'));
    folders.filter(|(folder, _)| is_in(folder)).max_by_key(|(folder, _)| folder.len()).map(|(_, found)| found)
}

/// The configuration that a class comes from.
fn config_of(token: &DesignToken) -> Option<&str> {
    token.path.starts_with("tailwind.").then_some(token.description.as_deref()?.strip_prefix("From "))?
}

impl Theme {
    fn empty(ws: &DesignSystemWorkspace) -> Self {
        let root = (!ws.platform.root_is_unclear).then_some(ws.platform.root_font_size);
        let mut variables: HashMap<String, Option<String>> = HashMap::new();
        for token in &ws.tokens {
            if let Some(name) = &token.css_var {
                let known = variables.entry(name.clone()).or_insert_with(|| Some(token.value.clone()));
                // The same name with another value elsewhere, such as in another theme.
                if known.as_ref() != Some(&token.value) {
                    *known = None;
                }
            }
        }
        Self {
            sections: HashMap::new(),
            own: HashSet::new(),
            replaced: BTreeSet::new(),
            variables,
            root: root.map(|px| if px.is_finite() && px > 0.0 { px } else { 16.0 }),
            arbitrary: has_arbitrary_values(ws),
            version: ws.platform.tailwind.as_ref().and_then(|t| t.version),
            is_off: false,
            is_complete: false,
            has_dark_class: ws.platform.tailwind.as_ref().is_some_and(|t| t.has_dark_class),
            theme_names: ws.platform.tailwind.as_ref().map(|t| t.theme_names.clone()).unwrap_or_default(),
        }
    }

    /// For a repository with one Tailwind.
    pub fn new(ws: &DesignSystemWorkspace) -> Self {
        let mut theme = Self::empty(ws);
        theme.add_defaults();
        if let Some(tailwind) = &ws.platform.tailwind {
            tailwind.replaced.iter().for_each(|section| theme.replace(section));
        }
        ws.tokens.iter().for_each(|token| theme.add_own(token));
        theme
    }

    fn without_config(ws: &DesignSystemWorkspace, version: Option<u32>) -> Self {
        Self::of(ws, &[], &Setup { configs: Vec::new(), version, is_jit: false, is_unclear: false, is_unusual: false })
    }

    fn of(ws: &DesignSystemWorkspace, configs: &[TailwindConfig], setup: &Setup) -> Self {
        let mut theme = Self::empty(ws);
        theme.version = setup.version;
        theme.arbitrary = setup.is_jit || setup.version.is_none_or(|version| version >= 3);
        theme.is_off = setup.is_unusual;
        if !setup.is_unclear {
            theme.add_defaults();
        }
        for config in setup.configs.iter().map(|i| &configs[*i]) {
            config.replaced.iter().for_each(|section| theme.replace(section));
            ws.tokens.iter().filter(|t| config_of(t) == Some(&config.path)).for_each(|token| theme.add_own(token));
        }
        ws.tokens.iter().filter(|t| config_of(t).is_none()).for_each(|token| theme.add_own(token));
        theme
    }

    /// Takes away a section such as `colors`, or the steps under `colors.gray`.
    fn replace(&mut self, what: &str) {
        let Some((section, step)) = what.split_once('.') else {
            self.sections.remove(what);
            self.own.retain(|(section, _)| section != what);
            self.replaced.insert(what.into());
            return;
        };
        let step = step.replace('.', "-");
        let is_kept = |known: &str| known != step && !known.strip_prefix(&step).is_some_and(|rest| rest.starts_with('-'));
        // One that it has from another section is not known any more, either.
        let inherited: Vec<(String, String)> = self.steps(section).into_iter().map(|(step, css, _)| (step, css)).collect();
        if inherited.iter().any(|(known, _)| !is_kept(known)) {
            self.own.retain(|(own, known)| own != section || is_kept(known));
            self.sections.insert(section.into(), inherited.into_iter().filter(|(known, _)| is_kept(known)).collect());
            self.replaced.insert(section.into());
        }
    }

    fn add_own(&mut self, token: &DesignToken) {
        let Some((section, step)) = token.path.strip_prefix("tailwind.").and_then(|path| path.split_once('.')) else {
            return;
        };
        let class = token.tailwind_class.as_deref();
        let step = class
            .and_then(|class| class.strip_prefix(tw_category_and_prefix(section).1))
            .map_or_else(|| step.replace('.', "-"), str::to_string);
        self.own.insert((section.into(), step.clone()));
        self.sections.entry(section.into()).or_default().insert(step, token.value.clone());
    }

    /// The steps that Tailwind has by itself, as far as they are known for the version.
    fn add_defaults(&mut self) {
        // Tailwind 1 has other values for much of this.
        if self.version.is_some_and(|version| version < 2) {
            return;
        }
        self.is_complete = !self.is_off;
        let is_new = self.version.is_some_and(|version| version >= 4);
        for (section, steps) in DEFAULTS {
            for (step, value) in steps {
                // The steps between have moved by one in Tailwind 4.
                if !(is_new && section == "borderRadius" && !matches!(*step, "none" | "full")) {
                    self.add_default(section, step, value);
                }
            }
        }
        // Tailwind 4 counts in `--spacing`.
        let unit = match self.variables.get("--spacing").filter(|_| is_new) {
            Some(unit) => unit.as_deref().and_then(|unit| parse_dimension_px(unit, self.root?)),
            None => self.root.map(|root| root * 0.25),
        };
        for step in TAILWIND_SPACING {
            let value = if is_new { unit.map(|unit| format!("{}px", step * unit)) } else { Some(format!("{}rem", step * 0.25)) };
            if let Some(value) = value {
                self.add_default("spacing", &step.to_string(), &value);
            }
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
        for section in ["width", "height", "minWidth", "minHeight", "maxWidth", "maxHeight"] {
            for step in ["screen", "min", "max", "fit", "none", "svh", "lvh", "dvh", "svw", "lvw", "dvw", "prose"] {
                self.add_default(section, step, step);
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
        let shades = |name: &str| PALETTE.iter().find(|(n, _)| *n == name).map(|(_, shades)| shades);
        let names: Vec<(&str, &str)> = match self.version {
            Some(2) => PALETTE_2.to_vec(),
            Some(3) => PALETTE.iter().map(|(name, _)| (*name, *name)).collect(),
            // Those that are the same in both.
            None => PALETTE_2.into_iter().filter(|(name, other)| name == other).collect(),
            _ => Vec::new(),
        };
        for (name, other) in names {
            for (i, shade) in shades(other).into_iter().flatten().enumerate() {
                let step = [50, 100, 200, 300, 400, 500, 600, 700, 800, 900, 950][i];
                if step < 950 || self.version == Some(3) {
                    self.add_default("colors", &format!("{name}-{step}"), shade);
                }
            }
        }
    }

    fn add_default(&mut self, section: &str, step: &str, value: &str) {
        self.sections.entry(section.into()).or_default().insert(step.into(), value.into());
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
            let known = self.variables.get(name)?.as_ref()?;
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
        if matches!(value, "screen" | "min" | "max" | "fit" | "none" | "prose" | "min-content" | "max-content" | "fit-content")
            || ["svh", "lvh", "dvh", "svw", "lvw", "dvw"].contains(&value)
        {
            return Some(Setting::Word(value.into()));
        }
        let root = self.root.or((!value.ends_with("em")).then_some(16.0))?;
        parse_dimension_px(value, root).map(Setting::Px)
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

    /// What one class sets.
    pub fn class(&self, token: &str) -> ClassSets {
        let (variants, name) = split_variants(token);
        let short = name.strip_prefix('!').or_else(|| name.strip_suffix('!'));
        let (name, is_important) = (short.unwrap_or(name), short.is_some());
        // The value in a state such as the focus says nothing about the one without it.
        if variants.iter().any(|variant| is_state(variant)) {
            return ClassSets::default();
        }
        let is_dark = variants == ["dark"];
        let (is_for_itself, inside) = reach(&variants);
        let known = self.known_class(name).filter(|sets| {
            (variants.is_empty() || is_dark) && !sets.iter().any(|(property, _)| self.is_in_css(name, variables_for(*property)))
        });
        let is_guess = known.is_none() && variants.is_empty() && self.is_complete && !self.is_in_css(name, &VARIABLES);
        let sets = known.unwrap_or_else(|| touched_by_class(name).into_iter().map(|p| (p, Setting::Unknown)).collect());
        ClassSets { sets, is_important, is_always: variants.is_empty(), is_dark, is_guess, is_for_itself, inside }
    }


    /// Whether a variable of the stylesheets could make a class with this name in Tailwind 4, as
    /// `--color-title` does for `text-title`, or take it away, as `--color-*: initial` does.
    fn is_in_css(&self, name: &str, kinds: &[&str]) -> bool {
        let is_new = self.version.is_none_or(|version| version >= 4);
        // `t-card` and `card` in `rounded-t-card`.
        let mut steps = name.match_indices('-').map(|(at, _)| name[at + 1..].split('/').next().unwrap_or("")).take(3);
        let has = |name: &str| self.variables.contains_key(name) || self.theme_names.contains(name);
        let is_cleared = || !kinds.is_empty() && (has("--*") || kinds.iter().any(|kind| has(&format!("--{kind}-*"))));
        is_new && (is_cleared() || steps.any(|step| kinds.iter().any(|kind| has(&format!("--{kind}-{step}")))))
    }

    fn known_class(&self, token: &str) -> Option<Vec<(Property, Setting)>> {
        if self.is_off {
            return None;
        }
        let word = |property, word: &str| Some(vec![(property, Setting::Word(word.into()))]);
        match token {
            "flex" | "inline-flex" | "block" | "inline-block" | "inline" | "grid" | "inline-grid"
            | "table" | "contents" | "flow-root" | "list-item" => return word(P::Display, token),
            "hidden" => return word(P::Display, "none"),
            "flex-row" | "flex-row-reverse" => return word(P::Direction, "row"),
            "flex-col" | "flex-col-reverse" => return word(P::Direction, "column"),
            _ => {}
        }
        let one = |property, setting| Some(vec![(property, setting)]);

        // Tailwind 4 only has `bg-black/50`.
        if self.version.is_some_and(|version| version >= 4) && token.contains("-opacity-") {
            return None;
        }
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
            return self.root.filter(|_| size == format!("{rem}rem")).map(|root| Setting::Px(height * root));
        }
        let (_, rem) = LARGE_FONT_SIZES.iter().find(|(name, _)| *name == step)?;
        (size == format!("{rem}rem")).then_some(Setting::Number(1.0))
    }

    /// All steps of a section with what they stand for, and whether the project defines them.
    fn steps(&self, section: &str) -> Vec<(String, String, bool)> {
        if self.is_off || (self.version.is_some_and(|v| v >= 4) && matches!(section, "backgroundOpacity" | "textOpacity")) {
            return Vec::new();
        }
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
    /// `sides` are the values of a shorthand in its order, or a single one. Also returns the other
    /// variables with the same value.
    pub fn css_value(&self, old: &str, sides: &[Setting]) -> Result<(String, Vec<String>), String> {
        let old = old.trim();
        let first = sides.first().ok_or("there is no value")?;
        let is_one = sides.iter().all(|side| side == first);
        if let Some(variable) = old.strip_prefix("var(").and_then(|rest| rest.strip_suffix(')')) {
            if variable.contains([',', '(']) || !is_one {
                return Err(format!("`{old}` is not a plain variable"));
            }
            let mut fitting: Vec<(String, f32)> = Vec::new();
            for (variable, value) in &self.variables {
                let Some(value) = value.as_ref().and_then(|value| self.fill_in(value)) else {
                    continue;
                };
                let distance = match (first, color(&value), self.length(&value)) {
                    (Setting::Color(wanted), Some(Setting::Color(known)), _) => color_distance(known, *wanted),
                    (Setting::Px(wanted), _, Some(Setting::Px(known))) => (known - wanted).abs() * 0.04,
                    _ => continue,
                };
                if distance <= 0.02 {
                    fitting.push((variable.clone(), distance));
                }
            }
            let found = best_step(fitting.iter().map(|(name, distance)| (name, *distance, true)), variable.trim());
            return match found {
                Some((variable, same)) => {
                    let named = |variable: &String| format!("var({variable})");
                    Ok((named(&variable), same.iter().map(named).collect()))
                }
                None => Err(format!("the design system has no variable with {}", value_name(first))),
            };
        }
        if old.contains("var(") {
            return Err(format!("`{old}` mixes variables and values"));
        }
        let mut lengths = Vec::new();
        for side in sides {
            match side {
                Setting::Color(color) if sides.len() == 1 => return Ok((css_color(*color), Vec::new())),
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
        Ok((lengths.join(" "), Vec::new()))
    }

    /// What a single color or length stands for.
    pub fn single(&self, value: &str) -> Option<Setting> {
        let value = self.fill_in(without_important(value))?;
        color(&value).or_else(|| self.length(&value))
    }

    /// What a CSS declaration sets. `property` may be written as in a style object
    /// (`paddingTop`).
    pub fn declaration(&self, property: &str, value: &str) -> Vec<(Property, Setting)> {
        self.known_declaration(property, value).unwrap_or_else(|| {
            touched_by(property, value).iter().map(|property| (*property, Setting::Unknown)).collect()
        })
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
        Setting::Unknown => "something unknown".into(),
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
fn like_length(old: &str, px: f32, root: Option<f32>) -> Result<String, String> {
    if px == 0.0 {
        return Ok("0".into());
    }
    let mut units = old.split_whitespace().map(|part| part.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-')));
    match units.find(|unit| !unit.is_empty()).unwrap_or("px") {
        "px" => Ok(format!("{}px", short(px))),
        "rem" => match root {
            Some(root) => Ok(format!("{}rem", short(px / root))),
            None => Err("the size of a rem is not known".into()),
        },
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

/// What a class sets, and when.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClassSets {
    pub sets: Vec<(Property, Setting)>,
    pub is_important: bool,
    /// Not only in some windows.
    pub is_always: bool,
    /// Only in dark mode, and nothing else is asked for.
    pub is_dark: bool,
    /// Tailwind has no such class here. It is only known what one with this name would set.
    pub is_guess: bool,
    /// `false` for `[&>p]:p-4`, which says nothing about the element itself.
    pub is_for_itself: bool,
    /// The tags of the elements in it that it is for, or `*`.
    pub inside: Vec<String>,
}

/// `md:hover:p-4` as `md`, `hover` and `p-4`.
fn split_variants(token: &str) -> (Vec<&str>, &str) {
    let (mut variants, mut start, mut depth) = (Vec::new(), 0, 0usize);
    for (i, c) in token.char_indices() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                variants.push(&token[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    (variants, &token[start..])
}

/// How the variables start that make the classes of Tailwind 4.
const VARIABLES: [&str; 8] = ["color", "spacing", "text", "font", "font-weight", "leading", "radius", "container"];

/// Those that can decide a property. `text-title` can be a colour or a size.
fn variables_for(property: Property) -> &'static [&'static str] {
    match property {
        P::BackgroundOpacity | P::TextOpacity | P::Opacity | P::Direction | P::Display => &[],
        P::Background => &["color"],
        P::TextColor | P::FontSize | P::LineHeight => &["color", "text", "leading"],
        P::FontWeight => &["font", "font-weight"],
        _ if RADIUS.contains(&property) => &["radius"],
        _ => &["spacing", "container"],
    }
}

/// Whether a class with these variants is for the element itself, and the tags of those in it that it
/// is for: `[&>p]`, `[&_*]`, `*`.
fn reach(variants: &[&str]) -> (bool, Vec<String>) {
    let (mut is_for_itself, mut inside) = (true, Vec::new());
    for variant in variants {
        if matches!(*variant, "*" | "**") {
            (is_for_itself, inside) = (false, vec!["*".into()]);
        }
        let Some(selector) = variant.strip_prefix('[').and_then(|v| v.strip_suffix(']')).filter(|v| v.contains('&')) else {
            continue;
        };
        let selector = selector.replace('_', " ");
        let (mut has_own, mut tags) = (false, Vec::new());
        for one in split_outside(&selector, |c| c == ',') {
            let words = split_outside(one, |c| c.is_whitespace() || c == '>').filter(|word| !word.is_empty());
            match words.last() {
                Some(last) if !last.contains('&') => {
                    // The last one of `h1 + p`.
                    let last = last.rsplit(['+', '~']).next().unwrap_or(last);
                    if !last.split(':').skip(1).any(is_state) {
                        let tag: String = last.chars().take_while(|c| c.is_alphanumeric() || *c == '-').collect();
                        tags.push(if tag.is_empty() { "*".into() } else { tag });
                    }
                }
                _ => has_own = true,
            }
        }
        is_for_itself &= has_own;
        inside = tags;
    }
    (is_for_itself, inside)
}

/// Whether something is a state of an element that the design shows apart, or a piece of it that
/// is drawn by itself: `hover`, `group-focus`, `before`.
fn is_state(name: &str) -> bool {
    let name = name.split('/').next().unwrap_or(name);
    let name = name.strip_prefix("group-").or_else(|| name.strip_prefix("peer-")).unwrap_or(name);
    matches!(
        name,
        "hover" | "focus" | "focus-within" | "focus-visible" | "active" | "visited" | "target" | "disabled" | "enabled"
            | "checked" | "indeterminate" | "default" | "required" | "valid" | "invalid" | "user-valid" | "user-invalid"
            | "in-range" | "out-of-range" | "placeholder-shown" | "autofill" | "read-only" | "open"
            | "before" | "after" | "placeholder" | "file" | "marker" | "selection" | "first-line" | "first-letter"
            | "backdrop" | "print" | "motion-safe" | "motion-reduce"
    )
}

/// What a class sets by its name if its value is not known.
fn touched_by_class(name: &str) -> Vec<Property> {
    let name = name.strip_prefix('-').unwrap_or(name);
    let starts = |prefix: &str| name.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('-'));
    if starts("bg-opacity").is_some() {
        return vec![P::BackgroundOpacity];
    }
    if starts("text-opacity").is_some() {
        return vec![P::TextOpacity];
    }
    if starts("opacity").is_some() {
        return vec![P::Opacity];
    }
    if let Some(rest) = starts("bg") {
        let first = rest.split('-').next().unwrap_or(rest);
        let is_other = matches!(
            first,
            "cover" | "contain" | "auto" | "none" | "center" | "top" | "bottom" | "left" | "right" | "fixed" | "local"
                | "scroll" | "repeat" | "no" | "clip" | "origin" | "blend"
        );
        return if is_other { Vec::new() } else { vec![P::Background] };
    }
    if let Some(rest) = starts("text") {
        let first = rest.split('-').next().unwrap_or(rest);
        let is_other = matches!(
            first,
            "left" | "center" | "right" | "justify" | "start" | "end" | "ellipsis" | "clip" | "wrap" | "nowrap"
                | "balance" | "pretty" | "shadow"
        );
        return if is_other { Vec::new() } else { vec![P::TextColor, P::FontSize, P::LineHeight] };
    }
    if let Some(rest) = starts("font") {
        return if matches!(rest, "sans" | "serif" | "mono") { Vec::new() } else { vec![P::FontWeight] };
    }
    if name == "rounded" || starts("rounded").is_some() {
        let own = CORNERS.iter().find(|(prefix, _)| name == *prefix || starts(prefix).is_some());
        // `rounded-s-lg` and `rounded-ee-lg` depend on the direction of the text, so it could be any.
        return own.map_or(RADIUS.to_vec(), |(_, corners)| corners.to_vec());
    }
    let logical: [(&str, &[Property]); 4] = [
        ("ps", &[P::PaddingLeft, P::PaddingRight]),
        ("pe", &[P::PaddingLeft, P::PaddingRight]),
        ("ms", &[P::MarginLeft, P::MarginRight]),
        ("me", &[P::MarginLeft, P::MarginRight]),
    ];
    let mut scaled = SCALED.iter().map(|(prefix, _, properties)| (*prefix, *properties)).chain(logical);
    let is_reverse = matches!(name, "space-x-reverse" | "space-y-reverse");
    scaled.find(|(prefix, _)| !is_reverse && starts(prefix).is_some()).map_or(Vec::new(), |(_, p)| p.to_vec())
}

/// What a CSS property sets if its value is not known.
fn touched_by(property: &str, value: &str) -> &'static [Property] {
    match kebab(property).as_str() {
        "width" | "inline-size" => &[P::Width],
        "height" | "block-size" => &[P::Height],
        "min-width" => &[P::MinWidth],
        "min-height" => &[P::MinHeight],
        "max-width" => &[P::MaxWidth],
        "max-height" => &[P::MaxHeight],
        "padding" => &PADDING,
        "padding-top" => &[P::PaddingTop],
        "padding-right" => &[P::PaddingRight],
        "padding-bottom" => &[P::PaddingBottom],
        "padding-left" => &[P::PaddingLeft],
        "padding-inline" | "padding-inline-start" | "padding-inline-end" => &[P::PaddingRight, P::PaddingLeft],
        "padding-block" | "padding-block-start" | "padding-block-end" => &[P::PaddingTop, P::PaddingBottom],
        "margin" => &MARGIN,
        "margin-top" => &[P::MarginTop],
        "margin-right" => &[P::MarginRight],
        "margin-bottom" => &[P::MarginBottom],
        "margin-left" => &[P::MarginLeft],
        "margin-inline" | "margin-inline-start" | "margin-inline-end" => &[P::MarginRight, P::MarginLeft],
        "margin-block" | "margin-block-start" | "margin-block-end" => &[P::MarginTop, P::MarginBottom],
        "gap" | "grid-gap" => &[P::GapX, P::GapY],
        "column-gap" | "grid-column-gap" => &[P::GapX],
        "row-gap" | "grid-row-gap" => &[P::GapY],
        "border-radius" | "border-start-start-radius" | "border-start-end-radius" | "border-end-start-radius"
        | "border-end-end-radius" => &RADIUS,
        "border-top-left-radius" => &[P::RadiusTopLeft],
        "border-top-right-radius" => &[P::RadiusTopRight],
        "border-bottom-right-radius" => &[P::RadiusBottomRight],
        "border-bottom-left-radius" => &[P::RadiusBottomLeft],
        "background-image" if value.trim() == "none" => &[],
        "background" | "background-color" | "background-image" => &[P::Background],
        "color" => &[P::TextColor],
        "font" => &[P::FontSize, P::FontWeight, P::LineHeight],
        "font-size" => &[P::FontSize],
        "font-weight" => &[P::FontWeight],
        "line-height" => &[P::LineHeight],
        "opacity" => &[P::Opacity],
        "flex-direction" | "flex-flow" => &[P::Direction],
        "display" => &[P::Display],
        _ => &[],
    }
}

/// One setting of a CSS class.
#[derive(Debug, Clone, PartialEq)]
pub struct CssRule {
    pub class: String,
    pub property: Property,
    pub setting: Setting,
    /// Where the value stands in the source, in bytes and without `!important`.
    pub value: Range<usize>,
    pub is_important: bool,
    /// The rule applies wherever the class is used, and not only next to others or in some windows.
    pub is_always: bool,
    /// The same, but only in dark mode.
    pub is_dark: bool,
    /// For a rule without a class: one that an element around has to have, or [`ANY`].
    pub around: Option<String>,
}

/// Stands for a class that is not known.
pub const ANY: &str = "*";

/// What is read from a stylesheet.
#[derive(Debug, Default)]
pub struct Css {
    pub rules: Vec<CssRule>,
    /// Classes with a rule that always applies, whatever it sets.
    pub classes: HashSet<String>,
}

/// What a rule is for: a class, or if it has none `<p`, `#id` or `[hidden`.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Subject {
    name: String,
    /// The rule always applies to it.
    is_always: bool,
    /// It always applies in dark mode.
    is_dark: bool,
    /// Any class wins over the rule, unless it is `!important`.
    is_weak: bool,
    around: Option<String>,
}

/// How [`CssRule::class`] names the elements that a rule is for by something else than a class.
pub fn names_without_class<'a>(tag: &'a str, id: Option<&'a str>, props: impl Iterator<Item = &'a str>) -> Vec<String> {
    let own = [format!("<{tag}"), "<*".to_string()].into_iter().chain(id.map(|id| format!("#{id}")));
    own.chain(props.map(|prop| format!("[{prop}"))).collect()
}

/// What the classes in a stylesheet set. For rules that only apply somewhere, such as `.a .b` or
/// in `@media`, only that they set something. States such as `:hover` are left out.
pub fn css_rules(src: &str, theme: &Theme) -> Css {
    let css = without_comments(src);
    let bytes = css.as_bytes();
    let mut rules = Rules::default();
    let mut always = HashSet::new();
    // The classes for every open block.
    let mut blocks: Vec<Vec<Subject>> = Vec::new();
    let mut when = vec![When::Always];
    let mut start = 0usize;
    let (mut quote, mut parens) = (None, 0usize);
    let mut i = 0;
    // Classes in blocks, and what is set for them.
    let mut work = 0;
    while i < bytes.len() {
        if work > MAX_WORK {
            return Css::unknown();
        }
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
                let head = css[start..i].trim();
                let (outer, mut now) = (blocks.last(), when.last().copied().unwrap_or(When::Always));
                let own = if blocks.len() >= MAX_BLOCKS {
                    Vec::new()
                } else if let Some(at) = head.strip_prefix('@') {
                    let name = at.split(|c: char| !(c.is_alphanumeric() || c == '-')).next().unwrap_or("");
                    match name {
                        "layer" => outer.cloned().unwrap_or_default(),
                        "utility" => vec![Subject { name: at[name.len()..].trim().to_string(), is_always: true, is_dark: false, is_weak: false, around: None }],
                        "media" | "screen" | "supports" | "container" | "variants" | "responsive" => {
                            let condition: String = at[name.len()..].split_whitespace().collect();
                            let is_dark = name == "media" && condition == "(prefers-color-scheme:dark)";
                            now = if is_dark { now.max(When::Dark) } else { When::Sometimes };
                            outer.iter().flat_map(|o| o.iter()).map(|s| s.clone().only(now)).collect()
                        }
                        _ => Vec::new(),
                    }
                } else {
                    let outer = outer.filter(|outer| !outer.is_empty());
                    let (mut seen, mut has_outer) = (HashSet::new(), false);
                    let own = split_outside(head, |c| c == ',').flat_map(|s| subjects(s, outer, &mut has_outer, theme.has_dark_class));
                    let mut own: Vec<Subject> = own.map(|s| s.only(now)).filter(|s| seen.insert(s.clone())).collect();
                    // `&` stands for all of these, however often it is there.
                    let around = outer.into_iter().flatten().filter(|_| has_outer);
                    let around = around.map(|s| Subject { is_always: false, is_dark: false, is_weak: false, ..s.clone() });
                    own.extend(around.filter(|s| seen.insert(s.clone())));
                    own
                };
                work += own.len();
                always.extend(own.iter().filter(|s| s.is_always).map(|s| s.name.clone()));
                blocks.push(own);
                when.push(now);
                (start, parens) = (i + 1, 0);
            }
            (None, b'}') => {
                if let Some(classes) = blocks.pop() {
                    work += add_declaration(&css, start..i, &classes, theme, &mut rules);
                    when.pop();
                }
                (start, parens) = (i + 1, 0);
            }
            (None, b';') if parens == 0 => {
                if let Some(classes) = blocks.last() {
                    work += add_declaration(&css, start..i, classes, theme, &mut rules);
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    Css { rules: without_overruled(rules.all), classes: always }
}

/// When the rules in a block count.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum When {
    Always,
    Dark,
    Sometimes,
}

impl Subject {
    fn only(self, when: When) -> Self {
        match when {
            When::Always => self,
            When::Dark => Self { is_always: false, is_dark: self.is_dark || self.is_always, ..self },
            When::Sometimes => Self { is_always: false, is_dark: false, ..self },
        }
    }
}

/// The rules of a stylesheet. One that says the same as another is not there twice.
#[derive(Default)]
struct Rules {
    all: Vec<CssRule>,
    by_class: HashMap<String, Vec<usize>>,
}

/// Rules for the same element in others are told apart up to this many.
const MAX_AROUND: usize = 64;

impl Rules {
    fn add(&mut self, mut rule: CssRule) {
        let known = self.by_class.entry(rule.class.clone()).or_default();
        if known.len() >= MAX_AROUND && rule.around.is_some() {
            rule.around = Some(ANY.into());
        }
        let is_same = |i: &&usize| {
            let known = &self.all[**i];
            (known.property, known.is_important, known.is_always, known.is_dark, &known.around)
                == (rule.property, rule.is_important, rule.is_always, rule.is_dark, &rule.around)
        };
        match known.iter().find(is_same) {
            // The last one counts.
            Some(i) => self.all[*i] = rule,
            None => {
                known.push(self.all.len());
                self.all.push(rule);
            }
        }
    }
}

/// More than this is not read from one stylesheet. Lists of classes with many rules for all of them
/// would take very long.
const MAX_WORK: usize = 5_000_000;

impl Css {
    /// Anything can be set for any element.
    fn unknown() -> Self {
        let all = [
            "width", "height", "min-width", "min-height", "max-width", "max-height", "padding", "margin", "gap",
            "border-radius", "background", "color", "font", "opacity", "flex-direction", "display",
        ];
        let rules = all.iter().flat_map(|name| touched_by(name, "")).map(|property| CssRule {
            class: "<*".into(),
            property: *property,
            setting: Setting::Unknown,
            value: 0..0,
            is_important: true,
            is_always: false,
            is_dark: false,
            around: Some(ANY.into()),
        });
        Self { rules: rules.collect(), classes: HashSet::new() }
    }
}

/// Blocks inside each other. Deeper ones are not read.
const MAX_BLOCKS: usize = 64;

/// Of two rules that always set the same, only the one that wins.
fn without_overruled(rules: Vec<CssRule>) -> Vec<CssRule> {
    let mut last: HashMap<(&str, Property), usize> = HashMap::new();
    for (i, rule) in rules.iter().enumerate().filter(|(_, rule)| rule.is_always) {
        let best = last.entry((&rule.class, rule.property)).or_insert(i);
        if rule.is_important || !rules[*best].is_important {
            *best = i;
        }
    }
    let wins = |(i, rule): &(usize, &CssRule)| !rule.is_always || last[&(rule.class.as_str(), rule.property)] == *i;
    let keep: Vec<bool> = rules.iter().enumerate().map(|pair| wins(&pair)).collect();
    rules.into_iter().zip(keep).filter_map(|(rule, keep)| keep.then_some(rule)).collect()
}

/// Returns how much it was.
fn add_declaration(css: &str, piece: Range<usize>, classes: &[Subject], theme: &Theme, rules: &mut Rules) -> usize {
    if classes.is_empty() {
        return 0;
    }
    let mut work = 0;
    let mut add = |property: Property, setting: Setting, value: &Range<usize>, is_important: bool| {
        work += classes.len();
        for subject in classes.iter().filter(|s| !s.is_weak || is_important) {
            let is_dark = subject.is_dark && property.is_color();
            rules.add(CssRule {
                class: subject.name.clone(),
                property,
                setting: if subject.is_always || is_dark { setting.clone() } else { Setting::Unknown },
                value: value.clone(),
                is_important,
                is_always: subject.is_always,
                is_dark,
                around: subject.around.clone(),
            });
        }
    };
    if let Some(applied) = css[piece.clone()].trim().strip_prefix("@apply ") {
        for (property, _) in applied.split_whitespace().flat_map(|class| theme.class(class).sets) {
            add(property, Setting::Unknown, &piece, applied.ends_with("!important"));
        }
        return work;
    }
    let Some((property, value)) = css[piece.clone()].split_once(':') else {
        return 0;
    };
    let from = piece.end - value.trim_start().len();
    let short = without_important(value);
    let range = from..from + short.len();
    for (property, setting) in theme.declaration(property, value) {
        add(property, setting, &range, short.len() < value.trim().len());
    }
    work
}

/// The files that a stylesheet names in `@import`.
pub fn css_imports(src: &str) -> Vec<String> {
    let css = without_comments(src);
    let names = css.match_indices("@import").filter_map(|(at, word)| {
        let rest = css[at + word.len()..].split([';', '\n']).next()?.trim();
        let rest = rest.strip_prefix("url(").unwrap_or(rest).trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
        let name = match quote {
            Some(quote) => rest[1..].split(quote).next()?,
            None => rest.split([')', ' ']).next()?,
        };
        (!name.is_empty()).then(|| name.to_string())
    });
    names.collect()
}

/// The pieces between separators that are not in brackets.
fn split_outside(text: &str, is_end: impl Fn(char) -> bool) -> impl Iterator<Item = &str> {
    let (mut pieces, mut start, mut depth, mut is_escaped) = (Vec::new(), 0, 0usize, false);
    for (i, c) in text.char_indices() {
        match c {
            _ if is_escaped => is_escaped = false,
            '\\' => is_escaped = true,
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            c if depth == 0 && is_end(c) => {
                pieces.push(&text[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    pieces.push(&text[start..]);
    pieces.into_iter()
}

/// The element that a selector is for, by its classes if it has some. `outer` is the rule around it,
/// and `has_outer` is set if `&` stands for that.
fn subjects(selector: &str, outer: Option<&Vec<Subject>>, has_outer: &mut bool, has_dark_class: bool) -> Vec<Subject> {
    let selector = selector.trim_start_matches('\u{feff}').trim();
    let words: Vec<&str> = split_outside(selector, |c| c.is_whitespace() || matches!(c, '>' | '+' | '~')).filter(|w| !w.is_empty()).collect();
    let Some(last) = words.last() else {
        return Vec::new();
    };
    let mut classes: Vec<String> = Vec::new();
    let is_in_dark = has_dark_class && outer.is_none() && words.len() == 2 && words[0] == ".dark";
    let mut is_plain = is_in_dark || words.len() == 1 && outer.is_none();
    let mut is_outer = false;
    let chars: Vec<char> = last.chars().collect();
    let (mut i, mut depth) = (0, 0usize);
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '(' | '[' => (depth, is_plain) = (depth + 1, false),
            ')' | ']' => depth = depth.saturating_sub(1),
            '.' | ':' => {
                let mut name = String::new();
                while let Some(c) = chars.get(i).filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '\\')) {
                    // `.md\:p-4`
                    let c = if *c == '\\' { i += 1; chars.get(i).copied().unwrap_or(' ') } else { *c };
                    name.push(c);
                    i += 1;
                }
                if c == '.' {
                    is_plain &= classes.is_empty();
                    classes.push(name);
                } else if depth == 0 && (name.is_empty() || is_state(&name)) {
                    return Vec::new();
                } else {
                    is_plain = false;
                }
            }
            '&' => (is_outer, is_plain) = (true, false),
            _ => is_plain &= depth > 0,
        }
    }
    *has_outer |= is_outer && outer.is_some();
    classes.retain(|class| !class.is_empty());
    let (is_always, is_dark) = (is_plain && !is_in_dark, is_plain && is_in_dark);
    if !classes.is_empty() || (is_outer && outer.is_some()) {
        return classes.into_iter().map(|name| Subject { name, is_always, is_dark, is_weak: false, around: None }).collect();
    }
    // `.page p` wins over a class as well, and nobody knows here whether the text is in a `.page`.
    let is_weak = !selector.contains(['.', '#', '[']) && outer.is_none_or(|outer| outer.iter().all(|s| s.is_weak));
    let word = |text: &str| -> String { text.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).collect() };
    let after = |mark: char| last.split_once(mark).map(|(_, rest)| format!("{mark}{}", word(rest)));
    let tag = word(last);
    let name = match last.chars().next() {
        _ if !tag.is_empty() => format!("<{tag}"),
        Some('*') => "<*".to_string(),
        _ if last.contains(":root") => "<html".to_string(),
        _ => match after('#').or_else(|| after('[')) {
            Some(name) => name,
            None => return Vec::new(),
        },
    };
    let around = words[..words.len() - 1].iter().find(|word| word.contains(['.', '#', '[', '(']));
    let around = around.map(|around| {
        let plain = around.split(['[', '(']).next().unwrap_or("");
        plain.split_once(['.', '#']).map_or(ANY.to_string(), |(_, name)| word(name))
    });
    let outer = || {
        let mut names = outer?.iter().map(|s| s.around.as_deref().unwrap_or(s.name.trim_start_matches('#')));
        let first = names.next()?;
        // `.a, .b { p { } }`
        Some(if names.all(|name| name == first) { first } else { ANY }.to_string())
    };
    vec![Subject { is_dark: is_in_dark && *last == tag, name, is_always: false, is_weak, around: around.or_else(outer) }]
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
    use ponte_core::{TailwindRules, TokenCategory, TokenTier};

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
            version: Some(2),
            ..TailwindRules::default()
        });
        Theme::new(&ws)
    }

    /// What a class sets, as far as it is known.
    fn known(theme: &Theme, class: &str) -> Vec<(Property, Setting)> {
        known_only(theme.class(class).sets)
    }

    fn known_only(sets: Vec<(Property, Setting)>) -> Vec<(Property, Setting)> {
        sets.into_iter().filter(|(_, setting)| *setting != Setting::Unknown).collect()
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
        assert_eq!(known(&t, "w-72"), [(P::Width, Setting::Px(288.0))]);
        assert_eq!(known(&t, "h-0.5"), [(P::Height, Setting::Px(2.0))]);
        assert_eq!(known(&t, "w-px"), [(P::Width, Setting::Px(1.0))]);
        assert_eq!(known(&t, "w-full"), [(P::Width, Setting::Percent(100.0))]);
        assert_eq!(known(&t, "w-1/4"), [(P::Width, Setting::Percent(25.0))]);
        assert_eq!(t.class("w-7/12").sets.len(), 1);
        assert_eq!(known(&t, "h-7/12"), []);
        assert_eq!(known(&t, "w-auto"), [(P::Width, word("auto"))]);
        assert_eq!(known(&t, "max-w-xl"), [(P::MaxWidth, Setting::Px(576.0))]);
        assert_eq!(known(&t, "max-h-4"), [(P::MaxHeight, Setting::Px(16.0))]);
        assert_eq!(known(&t, "min-w-0"), [(P::MinWidth, Setting::Px(0.0))]);
        assert_eq!(known(&t, "max-w-4"), [], "Tailwind 2 has no such step");
        assert_eq!(known(&t, "p-7"), PADDING.map(|p| (p, Setting::Px(28.0))));
        assert_eq!(t.class("px-2").sets.len(), 2);
        assert_eq!(known(&t, "mt-2.5"), [(P::MarginTop, Setting::Px(10.0))]);
        assert_eq!(known(&t, "gap-3"), [(P::GapX, Setting::Px(12.0)), (P::GapY, Setting::Px(12.0))]);
        assert_eq!(known(&t, "space-x-2"), [(P::GapX, Setting::Px(8.0))]);
        assert_eq!(known(&t, "space-x-reverse"), []);
    }

    #[test]
    fn only_margins_and_spaces_can_be_negative() {
        let t = plain();
        assert_eq!(known(&t, "-mb-1"), [(P::MarginBottom, Setting::Px(-4.0))]);
        assert_eq!(known(&t, "-space-y-4"), [(P::GapY, Setting::Px(-16.0))]);
        assert_eq!(known(&t, "-p-4"), []);
        assert_eq!(known(&t, "-mx-auto"), []);
        assert_eq!(known(&t, "-top-10"), []);
    }

    #[test]
    fn corners() {
        let t = theme(vec![token("borderRadius", "tile", "2.5rem")], &[], false);
        assert_eq!(known(&t, "rounded"), RADIUS.map(|p| (p, Setting::Px(4.0))));
        assert_eq!(known(&t, "rounded-2xl"), RADIUS.map(|p| (p, Setting::Px(16.0))));
        assert_eq!(t.class("rounded-full").sets[0].1, Setting::Px(9999.0));
        assert_eq!(known(&t, "rounded-tile"), RADIUS.map(|p| (p, Setting::Px(40.0))));
        let top = [P::RadiusTopLeft, P::RadiusTopRight];
        assert_eq!(known(&t, "rounded-t"), top.map(|p| (p, Setting::Px(4.0))));
        assert_eq!(known(&t, "rounded-t-tile"), top.map(|p| (p, Setting::Px(40.0))));
        assert_eq!(known(&t, "rounded-bl-none"), [(P::RadiusBottomLeft, Setting::Px(0.0))]);
        assert_eq!(known(&t, "rounded-what"), []);
    }

    #[test]
    fn colors_opacities_and_text() {
        let tokens = vec![
            token("colors", "sky.soft", "rgba(255, 0, 0, 0.5)"),
            token("fontSize", "tiny", "0.625rem"),
            token("fontSize", "lg", "1.2rem"),
        ];
        let t = theme(tokens, &[], false);
        assert_eq!(known(&t, "bg-sky-soft"), [(P::Background, Setting::Color(Color::new(1.0, 0.0, 0.0, 0.5)))]);
        assert_eq!(known(&t, "text-gray-50"), [(P::TextColor, hex("#f9fafb"))]);
        assert_eq!(known(&t, "bg-pink-900"), [(P::Background, hex("#831843"))]);
        assert_eq!(known(&t, "bg-transparent"), [(P::Background, Setting::Color(Color::new(0.0, 0.0, 0.0, 0.0)))]);
        assert_eq!(known(&t, "text-current"), [(P::TextColor, word("currentColor"))]);
        assert_eq!(known(&t, "bg-opacity-10"), [(P::BackgroundOpacity, Setting::Number(0.1))]);
        assert_eq!(known(&t, "text-opacity-75"), [(P::TextOpacity, Setting::Number(0.75))]);
        assert_eq!(known(&t, "opacity-100"), [(P::Opacity, Setting::Number(1.0))]);
        assert_eq!(known(&t, "text-sm"),
            [(P::FontSize, Setting::Px(14.0)), (P::LineHeight, Setting::Px(20.0))]
        );
        assert_eq!(t.class("text-5xl").sets[1], (P::LineHeight, Setting::Number(1.0)));
        assert_eq!(known(&t, "text-tiny"), [(P::FontSize, Setting::Px(10.0))]);
        assert_eq!(t.class("text-lg").sets.len(), 1, "the project's size has no known line height");
        assert_eq!(known(&t, "text-center"), []);
        assert_eq!(known(&t, "font-semibold"), [(P::FontWeight, Setting::Number(600.0))]);
        assert_eq!(known(&t, "font-mono"), []);
        assert_eq!(known(&t, "leading-tight"), [(P::LineHeight, Setting::Number(1.25))]);
        assert_eq!(known(&t, "leading-6"), [(P::LineHeight, Setting::Px(24.0))]);
        assert_eq!(known(&t, "bg-black/50"), [], "needs JIT mode");
    }

    #[test]
    fn words_variants_and_unknown_classes() {
        let t = plain();
        assert_eq!(known(&t, "flex"), [(P::Display, word("flex"))]);
        assert_eq!(known(&t, "flex-col"), [(P::Direction, word("column"))]);
        assert_eq!(known(&t, "flex-row"), [(P::Direction, word("row"))]);
        assert_eq!(known(&t, "hidden"), [(P::Display, word("none"))]);
        for class in ["hover:w-4", "md:flex", "border-2", "border-black", "card", "", "-", "w-", "size-4", "[", "w-[13px]"] {
            assert_eq!(known(&t, class), [], "{class}");
        }
    }

    #[test]
    fn arbitrary_values_where_the_project_has_them() {
        let t = theme(Vec::new(), &[], true);
        assert_eq!(known(&t, "w-[13px]"), [(P::Width, Setting::Px(13.0))]);
        assert_eq!(known(&t, "size-4"), [(P::Width, Setting::Px(16.0)), (P::Height, Setting::Px(16.0))]);
        assert_eq!(known(&t, "-mt-[1rem]"), [(P::MarginTop, Setting::Px(-16.0))]);
        assert_eq!(known(&t, "bg-[#fff]"), [(P::Background, hex("#ffffff"))]);
        assert_eq!(known(&t, "text-[rgb(255,0,0)]"), [(P::TextColor, hex("#ff0000"))]);
        assert_eq!(known(&t, "text-[length:15px]"), [(P::FontSize, Setting::Px(15.0))]);
        assert_eq!(known(&t, "leading-[1.2]"), [(P::LineHeight, Setting::Number(1.2))]);
        assert_eq!(known(&t, "rounded-tl-[3px]"), [(P::RadiusTopLeft, Setting::Px(3.0))]);
        assert_eq!(known(&t, "bg-black/50"), [(P::Background, Setting::Color(Color::new(0.0, 0.0, 0.0, 0.5)))]);
        assert_eq!(known(&t, "w-[calc(100%-4px)]"), []);
        assert_eq!(known(&t, "hover:w-[13px]"), []);
    }

    #[test]
    fn replaced_sections_lose_the_default_steps() {
        let tokens = vec![
            token("padding", "card", "1.5rem"),
            token("spacing", "gutter", "13px"),
            token("colors", "brand", "#123456"),
        ];
        let t = theme(tokens, &["padding", "colors", "fontWeight"], false);
        assert_eq!(known(&t, "pt-card"), [(P::PaddingTop, Setting::Px(24.0))]);
        assert_eq!(known(&t, "pt-4"), []);
        assert_eq!(known(&t, "pt-gutter"), []);
        assert_eq!(known(&t, "w-gutter"), [(P::Width, Setting::Px(13.0))]);
        assert_eq!(known(&t, "-ml-gutter"), [(P::MarginLeft, Setting::Px(-13.0))]);
        assert_eq!(known(&t, "w-4"), [(P::Width, Setting::Px(16.0))]);
        assert_eq!(known(&t, "bg-brand"), [(P::Background, hex("#123456"))]);
        assert_eq!(known(&t, "bg-white"), []);
        assert_eq!(known(&t, "font-bold"), []);
    }

    #[test]
    fn rem_follows_the_root_size() {
        let mut ws = DesignSystemWorkspace::new();
        ws.platform.root_font_size = 10.0;
        let t = Theme::new(&ws);
        assert_eq!(known(&t, "w-4"), [(P::Width, Setting::Px(10.0))]);
        assert_eq!(t.declaration("width", "2rem"), [(P::Width, Setting::Px(20.0))]);
        ws.platform.root_font_size = f32::NAN;
        assert_eq!(known(&Theme::new(&ws), "w-4"), [(P::Width, Setting::Px(16.0))]);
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
        assert_eq!(known_only(t.declaration("padding", "1px 2px 3px 4px 5px")), []);
        assert_eq!(t.declaration("padding", "var(--pad)"), sides([4.0, 8.0, 4.0, 8.0]));
        assert_eq!(t.declaration("paddingTop", "1rem"), [(P::PaddingTop, Setting::Px(16.0))]);
        assert_eq!(t.declaration("margin", "0 auto")[1], (P::MarginRight, word("auto")));
        assert_eq!(t.declaration("gap", "4px 8px"), [(P::GapY, Setting::Px(4.0)), (P::GapX, Setting::Px(8.0))]);
        assert_eq!(t.declaration("border-radius", "50%"), RADIUS.map(|p| (p, Setting::Percent(50.0))));
        assert_eq!(t.declaration("borderTopLeftRadius", "3px"), [(P::RadiusTopLeft, Setting::Px(3.0))]);
        assert_eq!(t.declaration("background", "var(--tint)"), [(P::Background, hex("#00ff00"))]);
        assert_eq!(known_only(t.declaration("background", "linear-gradient(red, blue)")), []);
        assert_eq!(known_only(t.declaration("background", "var(--missing, #fff)")), []);
        assert_eq!(t.declaration("color", "#fff !important"), [(P::TextColor, hex("#ffffff"))]);
        assert_eq!(t.declaration("opacity", "70%"), [(P::Opacity, Setting::Number(0.7))]);
        assert_eq!(t.declaration("lineHeight", "1.5"), [(P::LineHeight, Setting::Number(1.5))]);
        assert_eq!(t.declaration("line-height", "20px"), [(P::LineHeight, Setting::Px(20.0))]);
        assert_eq!(t.declaration("font-weight", "bold"), [(P::FontWeight, Setting::Number(700.0))]);
        assert_eq!(known_only(t.declaration("width", "calc(100% - 4px)")), []);
        assert_eq!(known_only(t.declaration("z-index", "3")), []);
    }

    #[test]
    fn css_rules_of_single_classes_know_their_place() {
        let src = "/* é { */ .tile, .panel::before, .row { padding: 0.25rem 8px !important; color:#fff }\n\
                   .tile:hover { width: 1px } .a .b { width: 2px } .a.b { width: 3px } p { width: 4px }\n\
                   @media (min-width: 9px) { .tile { width: 5px } }\n\
                   .icon { background: url(\"a;b}.png\"); /* width: 6px; */ height: 7px; &:hover { height: 8px } width: 9px }";
        let found = css_rules(src, &plain()).rules;
        let of = |class: &str| {
            let rules = found.iter().filter(|r| r.class == class && r.is_always);
            rules.map(|r| (r.property, &src[r.value.clone()])).collect::<Vec<_>>()
        };
        let mut tile = PADDING.map(|p| (p, "0.25rem 8px")).to_vec();
        tile.push((P::TextColor, "#fff"));
        assert_eq!(of("tile"), tile);
        assert_eq!(of("row"), tile);
        assert_eq!(of("icon"), [(P::Background, "url(\"a;b}.png\")"), (P::Height, "7px"), (P::Width, "9px")]);
        assert_eq!(found[0].setting, Setting::Px(4.0));
        // What only counts sometimes is known, too, but not as the value of the class.
        let sometimes = |class: &str| {
            let rules = found.iter().filter(|r| r.class == class && !r.is_always);
            rules.map(|r| (r.property, &src[r.value.clone()])).collect::<Vec<_>>()
        };
        assert_eq!(sometimes("tile"), [(P::Width, "5px")]);
    }

    #[test]
    fn css_values_keep_their_unit_and_stay_variables() {
        let tokens = [("ink", "#112233"), ("snow", "#ffffff"), ("small", "4px"), ("large", "24px"), ("larger", "24px")];
        let t = theme(tokens.map(|(name, value)| variable(name, value)).to_vec(), &[], false);
        let px = |all: &[f32]| all.iter().map(|px| Setting::Px(*px)).collect::<Vec<_>>();
        let write = |old: &str, sides: &[Setting]| t.css_value(old, sides).map_or_else(|why| format!("no: {why}"), |(new, _)| new);
        for (old, sides, new) in [
            ("16px", &[24.0][..], "24px"), ("1rem", &[24.0], "1.5rem"), ("16px", &[0.0], "0"), ("0", &[24.0], "24px"),
            ("16px", &[24.0; 4], "24px"), ("16px", &[8.0, 24.0, 8.0, 24.0], "8px 24px"), ("1rem 2rem", &[8.0, 24.0, 0.0, 24.0], "0.5rem 1.5rem 0"),
            ("16px", &[1.0, 2.0, 3.0, 4.0], "1px 2px 3px 4px"), ("1em", &[24.0], "no: "), ("calc(1px + 1rem)", &[24.0], "no: "),
            ("var(--small)", &[4.0], "var(--small)"), ("var(--small)", &[24.0], "var(--large)"),
            ("var(--small)", &[5.5], "no: the design system has no variable with 5.5 px"),
            ("var(--small)", &[24.0, 4.0, 24.0, 4.0], "no: `var(--small)` is not a plain variable"),
            ("var(--small, 4px)", &[24.0], "no: `var(--small, 4px)` is not a plain variable"),
            ("var(--small) 4px", &[24.0], "no: `var(--small) 4px` mixes variables and values"),
        ] {
            let found = write(old, &px(sides));
            assert!(if new == "no: " { found.starts_with(new) } else { found == new }, "{old} {sides:?}: {found}");
        }
        assert_eq!(write("white", &[hex("#11223380")]), "rgba(17, 34, 51, 0.502)");
        assert_eq!(write("#fff", &[hex("#112233")]), "#112233");
        assert_eq!(write("var(--snow)", &[hex("#112233")]), "var(--ink)");
        assert_eq!(write("16px", &[]), "no: there is no value");
        // Two have the value, so the other one is named as well.
        assert_eq!(t.css_value("var(--small)", &px(&[24.0])), Ok(("var(--large)".into(), vec!["var(--larger)".into()])));
    }

    #[test]
    fn versions_of_tailwind_have_other_classes() {
        let of = |version: u32| {
            let mut ws = DesignSystemWorkspace::default();
            ws.platform.tailwind = Some(TailwindRules { version: Some(version), ..TailwindRules::default() });
            Theme::new(&ws)
        };
        assert_eq!(known(&of(3), "bg-opacity-50"), [(P::BackgroundOpacity, Setting::Number(0.5))]);
        // What is not known still sets something.
        for (version, class, property) in [
            (1, "p-4", P::PaddingTop), (1, "bg-green-500", P::Background), (4, "bg-opacity-50", P::BackgroundOpacity),
            (4, "text-opacity-50", P::TextOpacity), (4, "rounded-lg", P::RadiusTopLeft), (2, "opacity-33", P::Opacity),
            (2, "bg-opacity-33", P::BackgroundOpacity), (2, "text-opacity-33", P::TextOpacity),
        ] {
            let sets = of(version).class(class).sets;
            assert!(sets.contains(&(property, Setting::Unknown)), "{version} {class}: {sets:?}");
        }
        assert_eq!(of(4).steps("textOpacity"), []);
        assert!(!of(3).steps("textOpacity").is_empty());
    }

    #[test]
    fn css_rules_without_a_class_count_if_they_win_over_one() {
        let src = "p, * { width: 1px } main { width: 2px !important } .page p { width: 3px } #top { width: 4px }\n\
                   [hidden] { width: 5px } .list { li { width: 6px } } ul { li { width: 7px } } p:hover, a.b p::before { width: 8px }\n\
                   * { width: 9px !important } :root { width: 10px !important } input[type=\"text\"] { width: 11px }";
        let found = css_rules(src, &plain()).rules;
        assert!(found.iter().all(|r| !r.is_always && r.setting == Setting::Unknown));
        let found: Vec<_> = found.iter().map(|r| (r.class.as_str(), &src[r.value.clone()])).collect();
        assert_eq!(found, [
            ("<main", "2px"), ("<p", "3px"), ("#top", "4px"), ("[hidden", "5px"), ("<li", "6px"), ("<*", "9px"), ("<html", "10px"), ("<input", "11px"),
        ]);
        assert_eq!(names_without_class("p", Some("top"), ["hidden"].into_iter()), ["<p", "<*", "#top", "[hidden"]);
    }

    #[test]
    fn hostile_input_is_ignored() {
        let mut tokens = vec![variable("a", "var(--b) var(--b)"), variable("b", "var(--a) var(--a)")];
        tokens.push(token("spacing", "é", "1e39rem"));
        let t = theme(tokens, &[], true);
        assert_eq!(known_only(t.declaration("padding", "var(--a)")), []);
        for class in ["w-é", "é-4", "w-[é]", "w-[", "bg-[#é]", "bg-é/é", "text-[inf]", "-", "--", "w-[NaN]", "bg-/", "w-[1e39px]"] {
            assert_eq!(known(&t, class), [], "{class}");
        }
        for value in ["var(", "var(--a", "var()", "!", "!important", "é", "%", "1e39px", "inf", ""] {
            assert_eq!(known_only(t.declaration("width", value)), [], "{value}");
        }
        for css in [
            "", "}", "}}}{", "{{{{", ".é{width:1px", ".é{width:é;}", "/*", "/*/", ".a{/*é", ".a{width:\"é\\", "\\", ".a{:}",
            ".a{width:(;}.b{", ".a{'\\é}",
        ] {
            assert!(css_rules(css, &t).rules.iter().all(|rule| rule.setting == Setting::Unknown), "{css}");
        }
        assert_eq!(css_rules(&"{".repeat(100_000), &t).rules, []);
        // `&` stands for all that is around it, and rules for the same thing say nothing new.
        let nested = format!(".a{{{}color:red{}", "&,& &,& & &{".repeat(16), "}".repeat(17));
        assert!(css_rules(&nested, &t).rules.len() <= 2);
        // Too many of them: nothing is known then.
        let list = (0..3_000).map(|i| format!(".a{i}")).collect::<Vec<_>>().join(",");
        let all = css_rules(&format!("{list} {{{}}}", "color: red;".repeat(3_000)), &t).rules;
        assert!(all.iter().all(|r| r.class == "<*" && r.around.as_deref() == Some(ANY) && r.is_important && r.setting == Setting::Unknown));
        assert!([P::PaddingTop, P::TextColor, P::Background, P::RadiusTopLeft].iter().all(|p| all.iter().any(|r| r.property == *p)));
        let many: String = (0..1_000).map(|i| format!(".k{i} p {{ color: red }} .k{i} .a {{ color: red; color: blue !important }}\n")).collect();
        // Up to some number, it is remembered what is around the `p`.
        assert_eq!(css_rules(&many, &t).rules.len(), MAX_AROUND + 3);
        assert_eq!(css_rules("} .é{width:1px}", &t).rules.len(), 1);
    }
}
