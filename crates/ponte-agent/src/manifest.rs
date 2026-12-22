use std::collections::BTreeMap;
use std::fmt::Write;

use ponte_code::DesignSystemWorkspace;
use ponte_core::{CodeComponent, CssBaseline, DesignToken, TokenTier};

const MAX_TOKEN_CHARS: usize = 12_000;
const MAX_COMPONENT_CHARS: usize = 10_000;
const MAX_PATTERN_CHARS: usize = 2_000;
/// Of one component: the values listed for a property, and the text of all its properties.
const MAX_VALUES: usize = 20;
const MAX_PROPS_CHARS: usize = 600;

/// The rules, tokens and components of a design system on one page. The same design system always
/// gives the same text, so an agent's prompt cache can hold on to it.
pub fn manifest(ws: &DesignSystemWorkspace) -> String {
    let mut out = String::from("# Design system\n");
    if ws.tokens.is_empty() && ws.components.is_empty() && ws.patterns.is_empty() {
        out.push_str("None is connected: start Ponte with the folder of a design system.\n");
    }
    rules(ws, &mut out);
    tokens(ws, &mut out);
    components(ws, &mut out);
    if !ws.patterns.is_empty() {
        out.push_str("\n## Patterns\n");
        let mut patterns: Vec<_> = ws.patterns.iter().collect();
        patterns.sort_by(|a, b| a.name.cmp(&b.name));
        let lines = patterns.iter().map(|p| format!("- {}: {}", p.name, one_line(&p.summary)));
        list(lines, MAX_PATTERN_CHARS, "", &mut out);
    }
    out
}

fn rules(ws: &DesignSystemWorkspace, out: &mut String) {
    let p = &ws.platform;
    out.push_str("\n## Rules\n");
    match p.css_baseline {
        CssBaseline::Legacy => out.push_str(
            "- CSS baseline: legacy. Do not use gap, inset, @layer, color-mix() or :has().\n",
        ),
        CssBaseline::Modern => out.push_str("- CSS baseline: modern.\n"),
    }
    let _ = writeln!(out, "- Dimensions: {}, root font size {}px.", p.dimension_unit, p.root_font_size);
    if !p.modes.is_empty() {
        let _ = writeln!(out, "- Color modes: {}.", p.modes.join(", "));
    }
    if !ws.tokens.is_empty() {
        out.push_str("- Use a token below rather than a raw value.\n");
    }
}

fn tokens(ws: &DesignSystemWorkspace, out: &mut String) {
    if ws.tokens.is_empty() {
        return;
    }
    // Raw values are not meant to be used directly, unless there is nothing else.
    let semantic = ws.tokens.iter().any(|t| t.tier == TokenTier::Semantic);
    let shown = |t: &&DesignToken| !semantic || t.tier == TokenTier::Semantic;
    let mut by_category: BTreeMap<String, Vec<&DesignToken>> = BTreeMap::new();
    for t in ws.tokens.iter().filter(shown) {
        by_category.entry(format!("{:?}", t.category)).or_default().push(t);
    }
    out.push_str("\n## Tokens\nname | CSS | Tailwind | value\n");
    let budget = MAX_TOKEN_CHARS / by_category.len().max(1);
    for (category, mut tokens) in by_category {
        tokens.sort_by(|a, b| (&a.path, &a.value).cmp(&(&b.path, &b.value)));
        let _ = writeln!(out, "\n### {category}");
        let lines = tokens.iter().map(|t| {
            let or_dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
            format!("{} | {} | {} | {}", t.path, or_dash(&t.css_var), or_dash(&t.tailwind_class), one_line(&t.value))
        });
        list(lines.map(|l| one_line(&l)), budget, " List them with ponte_get_tokens.", out);
    }
    let hidden = ws.tokens.iter().filter(|t| !shown(t)).count();
    if hidden > 0 {
        let _ = writeln!(out, "\n{hidden} core and component tokens are left out: see ponte_get_tokens.");
    }
}

fn components(ws: &DesignSystemWorkspace, out: &mut String) {
    if ws.components.is_empty() {
        return;
    }
    out.push_str("\n## Components\n");
    list(
        ws.components.values().map(component),
        MAX_COMPONENT_CHARS,
        " ponte_resolve_components names those that the design uses.",
        out,
    );
}

fn component(c: &CodeComponent) -> String {
    let mut line = format!("- {}", one_line(&c.name));
    if let Some(summary) = &c.summary {
        let _ = write!(line, ": {}", one_line(summary));
    }
    if !c.props.is_empty() {
        let props: Vec<String> = c
            .props
            .iter()
            .map(|p| match p.allowed_values.as_slice() {
                [] => one_line(&p.name),
                values => {
                    let more = match values.len().saturating_sub(MAX_VALUES) {
                        0 => String::new(),
                        n => format!("|{n} more"),
                    };
                    let shown = values[..values.len().min(MAX_VALUES)].join("|");
                    format!("{} ({}{more})", one_line(&p.name), one_line(&shown))
                }
            })
            .collect();
        let _ = write!(line, " Props: {}.", shorten(&props.join(", "), MAX_PROPS_CHARS));
    }
    if !c.when_to_use.is_empty() {
        let _ = write!(line, " Use for: {}", one_line(&c.when_to_use.join("; ")));
    }
    if !c.when_not_to_use.is_empty() {
        let _ = write!(line, " Not for: {}", one_line(&c.when_not_to_use.join("; ")));
    }
    line
}

/// Write the lines that fit in a budget, and say how many are missing.
fn list(lines: impl ExactSizeIterator<Item = String>, budget: usize, hint: &str, out: &mut String) {
    let total = lines.len();
    let end = out.len() + budget;
    let mut written = 0;
    for line in lines {
        // One long line does not hide the others.
        if out.len() + line.len() < end {
            out.push_str(&line);
            out.push('\n');
            written += 1;
        }
    }
    if written < total {
        let _ = writeln!(out, "... {} more.{hint}", total - written);
    }
}

fn one_line(text: &str) -> String {
    shorten(&text.split_whitespace().collect::<Vec<_>>().join(" "), 240)
}

fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text.to_string(),
    }
}
