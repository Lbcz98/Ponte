//! `ponte fig verify`: the design next to what a real browser shows.

use std::path::PathBuf;

use clap::Args;
use ponte_code::{preview_page, DesignSystemWorkspace};
use ponte_core::{DesignNode, Guid, LayoutMode, PonteError, Result};
use ponte_fig::FigDocument;
use ponte_layout::{reflow, LayoutTree};
use ponte_render::{font_installed, SkiaTextMeasurer};
use ponte_verify::{
    compare, expected_boxes, Browser, LaunchOptions, Page, VerifyReport, DEFAULT_ATTRIBUTE,
};
use serde_json::json;

/// Largest side of the browser window.
const MAX_WINDOW: f32 = 16_384.0;

#[derive(Args)]
pub struct VerifyArgs {
    file: PathBuf,
    /// Check this layer and what is in it
    #[arg(long, required_unless_present = "all")]
    node: Option<String>,
    /// Check every top-level layer of every page
    #[arg(long, conflicts_with_all = ["node", "url"])]
    all: bool,
    /// Your own page on this machine, such as a Storybook story, instead of Ponte's code
    #[arg(long)]
    url: Option<String>,
    /// Attribute of the page's elements that holds the layer id, such as 12:34
    #[arg(long, default_value = DEFAULT_ATTRIBUTE)]
    attribute: String,
    /// Window size, such as 1440x900 [default: the size of the layer]
    #[arg(long, value_parser = parse_window)]
    window: Option<[u32; 2]>,
    /// Largest accepted difference in pixels
    #[arg(long, default_value_t = 1.0)]
    tolerance: f32,
    /// Compare with the layout that Ponte predicts for browsers instead of the one in the file
    #[arg(long = "css-native")]
    css_native: bool,
    /// Browser to use [default: PONTE_CHROME, or an installed Chrome, Chromium, Edge or Brave]
    #[arg(long)]
    browser: Option<PathBuf>,
    /// Turn the browser's sandbox off, which it needs when running as root
    #[arg(long = "no-sandbox")]
    no_sandbox: bool,
    /// Number of differences to list, largest first
    #[arg(long, default_value_t = 20)]
    limit: usize,
    #[arg(long)]
    json: bool,
}

pub fn parse_window(value: &str) -> std::result::Result<[u32; 2], String> {
    let side = |s: &str| s.parse().ok().filter(|n| (1..=MAX_WINDOW as u32).contains(n));
    value
        .split_once('x')
        .and_then(|(w, h)| Some([side(w)?, side(h)?]))
        .ok_or_else(|| "expected a size such as 1440x900".into())
}

pub fn run(args: &VerifyArgs, ws: &DesignSystemWorkspace) -> Result<()> {
    if !args.tolerance.is_finite() || args.tolerance < 0.0 {
        return Err(PonteError::InvalidArgument(format!(
            "Invalid --tolerance {}: must be a finite number of pixels",
            args.tolerance
        )));
    }
    let doc = FigDocument::open(&args.file)?;
    let get = |g: &Guid| doc.get_node(g);
    let roots = match &args.node {
        Some(node) => {
            let guid: Guid = node.parse()?;
            get(&guid).ok_or_else(|| PonteError::NodeNotFound(node.clone()))?;
            vec![guid]
        }
        None => {
            let mut roots = Vec::new();
            for page in doc.visible_pages() {
                screens(page.guid, &get, &mut roots);
            }
            roots
        }
    };
    let mut browser = Browser::launch(&LaunchOptions {
        executable: args.browser.clone(),
        no_sandbox: args.no_sandbox,
    })?;
    let mut total = Total::default();
    for root in &roots {
        total.add(check(&mut browser, *root, &get, args, ws)?);
    }
    total.print(roots.len(), args)
}

/// The layers that stand on their own below a page or section.
fn screens<'a>(guid: Guid, get: &impl Fn(&Guid) -> Option<&'a DesignNode>, out: &mut Vec<Guid>) {
    let Some(node) = get(&guid).filter(|n| n.visible) else {
        return;
    };
    if matches!(node.node_type.as_str(), "CANVAS" | "SECTION") || node.is_state_group {
        for child in &node.children {
            screens(*child, get, out);
        }
    } else {
        out.push(guid);
    }
}

struct Checked {
    report: VerifyReport,
    unfollowed: usize,
    /// Text in fonts that are not installed.
    stand_in: usize,
}

fn check<'a>(
    browser: &mut Browser,
    root: Guid,
    get: &impl Fn(&Guid) -> Option<&'a DesignNode>,
    args: &VerifyArgs,
    ws: &DesignSystemWorkspace,
) -> Result<Checked> {
    let solved = args.css_native.then(|| {
        let tree = LayoutTree::new(root, get);
        reflow(&tree, LayoutMode::CssNative, &[], &mut SkiaTextMeasurer)
    });
    let expected = expected_boxes(root, get, solved.as_ref());
    let window = args.window.unwrap_or_else(|| {
        let size = expected.first().map_or([0.0; 2], |e| [e.rect.width, e.rect.height]);
        size.map(|side| side.ceil().clamp(1.0, MAX_WINDOW) as u32)
    });
    let (measured, unfollowed) = match &args.url {
        Some(url) => (browser.measure(Page::Url(url), window, &args.attribute)?, 0),
        None => {
            let page = preview_page(root, get, ws, &args.attribute);
            let measured = browser.measure(Page::Html(&page.html), window, &args.attribute)?;
            (measured, page.unfollowed.len())
        }
    };
    let stand_in = expected
        .iter()
        .filter_map(|e| get(&e.guid)?.text_style.as_ref())
        .filter(|style| !font_installed(style))
        .count();
    Ok(Checked {
        report: compare(&expected, &measured, args.tolerance),
        unfollowed,
        stand_in,
    })
}

#[derive(Default)]
struct Total {
    report: VerifyReport,
    unfollowed: usize,
    stand_in: usize,
}

impl Total {
    fn add(&mut self, c: Checked) {
        self.report.compared += c.report.compared;
        self.report.matching += c.report.matching;
        self.report.missing.extend(c.report.missing);
        self.report.repeated.extend(c.report.repeated);
        self.report.differences.extend(c.report.differences);
        self.unfollowed += c.unfollowed;
        self.stand_in += c.stand_in;
    }

    fn print(mut self, layers: usize, args: &VerifyArgs) -> Result<()> {
        let r = &mut self.report;
        r.differences.sort_by(|a, b| b.delta.total_cmp(&a.delta));
        let differing = r.differences.len();
        r.differences.truncate(args.limit);
        if args.json {
            let mut out = serde_json::to_value(&*r)?;
            out["tolerance"] = json!(args.tolerance);
            out["differences_total"] = json!(differing);
            out["font_missing"] = json!(self.stand_in);
            out["needs_inner_element"] = json!(self.unfollowed);
            crate::print_json(&out)?;
            return Ok(());
        }
        let design = if args.css_native { "Ponte's browser layout" } else { "the design" };
        let page = if args.url.is_some() { "the page" } else { "Ponte's code" };
        println!("{page} in a browser, compared with {design} (tolerance {} px)", args.tolerance);
        println!("  Checked:     {layers} top layers");
        println!("  Boxes:       {} / {} match", r.matching, r.compared);
        let few = |ids: &[String]| {
            let more = if ids.len() > 5 { ", …" } else { "" };
            format!("{} ({}{more})", ids.len(), ids[..ids.len().min(5)].join(", "))
        };
        if !r.missing.is_empty() {
            println!("  No element:  {}", few(&r.missing));
        }
        if !r.repeated.is_empty() {
            println!("  Repeated:    {}; only the first of each is compared", few(&r.repeated));
        }
        if self.stand_in > 0 {
            println!("  Fonts:       {} text layers use a font that is not installed", self.stand_in);
        }
        if self.unfollowed > 0 {
            println!("  By hand:     {} layers need an inner element, which is not in this check", self.unfollowed);
        }
        if differing > 0 {
            println!("  Differences: {differing} (largest {} shown; x, y, width, height)", r.differences.len());
        }
        for d in &r.differences {
            println!("    {:<12} design {}   browser {}", d.guid.to_string(), numbers(d.design), numbers(d.browser));
        }
        Ok(())
    }
}

fn numbers(values: [f32; 4]) -> String {
    values.map(|v| format!("{v:.1}")).join(" ")
}

#[cfg(test)]
#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use ponte_core::{
        AutoLayout, AutoLayoutDirection, Color, CornerRadii, CounterAlign, CssBaseline, Edit, LayerKind,
        LayoutConstraint, LayoutDirection, LayoutSettings, LineHeight, NewLayer, Paint, PrimaryAlign, SizeSettings,
        Sizing, StrokeSettings, TextAlign, TextSettings, TextStyle,
    };
    use ponte_doc::Document;

    use super::common::{self, design::{write_fig, Node}};
    use super::*;

    fn id(n: u32) -> Guid {
        Guid::new(1, n)
    }

    /// A card with a header, a filling body, a badge in the corner and an instance.
    fn card() -> Vec<DesignNode> {
        let node = |n: u32, kind: &str, children: &[u32], [x, y, w, h]: [f32; 4]| {
            let mut node = DesignNode::empty(id(n), kind);
            node.children = children.iter().map(|c| id(*c)).collect();
            (node.transform.m02, node.transform.m12, node.width, node.height) = (x, y, w, h);
            node
        };
        let stack = |direction, spacing, padding: f32| AutoLayout {
            direction,
            spacing,
            padding: [padding; 4],
            primary_sizing: Some("FIXED".into()),
            ..AutoLayout::default()
        };
        let hug = Some("RESIZE_TO_FIT_WITH_IMPLICIT_SIZE".to_string());
        let mut nodes = vec![
            node(1, "FRAME", &[2, 6, 5], [900.0, 50.0, 300.0, 200.0]),
            node(2, "FRAME", &[3, 4], [16.0, 16.0, 268.0, 44.0]),
            node(3, "INSTANCE", &[], [6.0, 6.0, 80.0, 32.0]),
            node(4, "RECTANGLE", &[], [94.0, 6.0, 168.0, 10.0]),
            node(5, "RECTANGLE", &[], [280.0, 4.0, 16.0, 16.0]),
            node(6, "SYMBOL", &[7], [16.0, 72.0, 268.0, 112.0]),
            node(7, "ELLIPSE", &[], [114.0, 36.0, 40.0, 40.0]),
        ];
        nodes[0].auto_layout = Some(stack(AutoLayoutDirection::Vertical, 12.0, 16.0));
        let mut header = stack(AutoLayoutDirection::Horizontal, 8.0, 6.0);
        header.counter_sizing = hug.clone();
        nodes[1].auto_layout = Some(header);
        nodes[1].layout_child.align_self = Some("STRETCH".into());
        let mut button = stack(AutoLayoutDirection::Horizontal, 4.0, 8.0);
        button.primary_sizing = hug.clone();
        button.counter_sizing = hug;
        nodes[2].auto_layout = Some(button);
        nodes[3].layout_child.grow = 1.0;
        let badge = &mut nodes[4].layout_child;
        badge.absolute = true;
        badge.horizontal = LayoutConstraint::Max;
        nodes[5].layout_child.grow = 1.0;
        nodes[5].layout_child.align_self = Some("STRETCH".into());
        let dot = &mut nodes[6].layout_child;
        dot.horizontal = LayoutConstraint::Center;
        dot.vertical = LayoutConstraint::Center;
        nodes
    }

    fn browser() -> Option<Browser> {
        if ponte_verify::find_browser().is_none() && std::env::var_os("CI").is_none() {
            eprintln!("NOT TESTED: no browser found, name one in PONTE_CHROME");
            return None;
        }
        let no_sandbox = std::env::var_os("PONTE_CHROME_NO_SANDBOX").is_some();
        Some(Browser::launch(&LaunchOptions { executable: None, no_sandbox }).unwrap())
    }

    fn paint(hex: &str) -> Option<Vec<Paint>> {
        let color = Color::from_hex(hex).unwrap();
        Some(vec![Paint::Solid { color, opacity: 1.0, visible: true, blend_mode: None, variable_ref: None }])
    }

    /// A font that both Ponte and a browser find on this machine.
    fn font() -> String {
        let installed = |family: &&str| font_installed(&TextStyle { font_family: Some(family.to_string()), ..Default::default() });
        let fonts = ["Liberation Sans", "DejaVu Sans", "Arial", "Helvetica"];
        fonts.into_iter().find(installed).expect("no usual font is installed").into()
    }

    /// A card with a title, a text and a button on an empty page, made only with edits.
    fn made_card(doc: &mut Document) -> Guid {
        let ids: [Guid; 5] = std::array::from_fn(|_| doc.new_guid());
        let [card, title, text, button, label] = ids;
        let look = |size, weight, line_height| TextSettings {
            font_family: Some(font()),
            font_size: Some(size),
            font_weight: Some(weight),
            line_height: Some(line_height),
            ..Default::default()
        };
        let fill = Some(SizeSettings { width: Some(Sizing::Fill), height: None });
        let layers = [
            (card, id(1), NewLayer {
                name: Some("Card".into()),
                width: Some(320.0),
                fills: paint("#ffffff"),
                stroke: Some(StrokeSettings { paints: paint("#d0d0d8"), ..Default::default() }),
                radii: Some(CornerRadii::uniform(12.0)),
                clips: Some(true),
                layout: Some(LayoutSettings {
                    direction: Some(LayoutDirection::Vertical),
                    spacing: Some(12.0),
                    padding: Some([20.0, 24.0, 20.0, 24.0]),
                    ..Default::default()
                }),
                ..NewLayer::new(LayerKind::Frame)
            }),
            (title, card, NewLayer {
                text: Some("Order summary".into()),
                style: Some(look(20.0, 700, LineHeight::Pixels(28.0))),
                sizing: fill,
                ..NewLayer::new(LayerKind::Text)
            }),
            (text, card, NewLayer {
                text: Some("Three items leave the warehouse today and arrive before the end of the week.".into()),
                style: Some(look(14.0, 400, LineHeight::Percent(150.0))),
                sizing: fill,
                ..NewLayer::new(LayerKind::Text)
            }),
            (button, card, NewLayer { fills: paint("#2050e0"), ..NewLayer::new(LayerKind::Frame) }),
            (label, button, NewLayer { text: Some("Track it".into()), fills: paint("#ffffff"), ..NewLayer::new(LayerKind::Text) }),
        ];
        for (guid, parent, layer) in layers {
            assert!(doc.edit(&Edit::Create { guid, parent, index: None, layer }).unwrap());
        }
        // The button is made first and set up later, one edit after the other.
        let row = LayoutSettings {
            direction: Some(LayoutDirection::Horizontal),
            primary_align: Some(PrimaryAlign::Center),
            counter_align: Some(CounterAlign::Center),
            padding: Some([10.0, 16.0, 10.0, 16.0]),
            ..Default::default()
        };
        let style = TextSettings { align_horizontal: Some(TextAlign::Center), ..look(16.0, 700, LineHeight::Pixels(20.0)) };
        for edit in [
            Edit::AutoLayout { guid: button, layout: row },
            Edit::Sizing { guid: button, sizing: SizeSettings { width: Some(Sizing::Fill), height: Some(Sizing::Hug) } },
            Edit::CornerRadius { guid: button, radii: CornerRadii::uniform(8.0) },
            Edit::TextStyle { guid: label, style },
        ] {
            assert!(doc.edit(&edit).unwrap(), "{edit:?}");
        }
        card
    }

    #[test]
    fn a_card_made_with_edits_is_the_same_in_a_browser() {
        let fig = common::temp_fig_path("made-card");
        write_fig(&fig, vec![Node::new(1, None, "CANVAS")]);
        let mut doc = Document::open(&fig, None, Box::new(SkiaTextMeasurer)).unwrap().document;
        std::fs::remove_file(&fig).unwrap();
        let card = made_card(&mut doc);
        let get = |g: &Guid| doc.get_node(g);
        let exact = expected_boxes(card, get, None);
        assert_eq!(exact.len(), 5);
        // One line of title, a button of 40, and a text that needs more than one line.
        let height = exact[0].rect.height;
        assert_eq!(height, 40.0 + 28.0 + 24.0 + 40.0 + exact[2].rect.height);
        assert!(exact[2].rect.height >= 42.0, "{exact:?}");
        assert_eq!((exact[3].rect.width, exact[3].rect.height), (272.0, 40.0));

        let solved = reflow(&LayoutTree::new(card, get), LayoutMode::CssNative, &[], &mut SkiaTextMeasurer);
        let native = expected_boxes(card, get, Some(&solved));
        for (a, b) in exact.iter().zip(&native) {
            let sides = |r: ponte_core::Rect| [r.x, r.y, r.width, r.height];
            let is_same = sides(a.rect).iter().zip(sides(b.rect)).all(|(a, b)| (a - b).abs() <= 1.0);
            assert!(is_same, "{}: {:?} and {:?}", a.guid, a.rect, b.rect);
        }

        let Some(mut browser) = browser() else { return };
        let html = preview_page(card, get, &DesignSystemWorkspace::new(), DEFAULT_ATTRIBUTE).html;
        let boxes = browser.measure(Page::Html(&html), [320, height as u32], DEFAULT_ATTRIBUTE).unwrap();
        for expected in [exact, native] {
            let report = compare(&expected, &boxes, 1.0);
            assert_eq!((report.matching, report.missing.len()), (5, 0), "{:?}\n{html}", report.differences);
        }
    }

    #[test]
    fn generated_code_looks_like_the_design_in_a_browser() {
        let Some(mut browser) = browser() else { return };
        let nodes = card();
        let get = |g: &Guid| nodes.iter().find(|n| n.guid == *g);
        let expected = expected_boxes(id(1), get, None);
        assert_eq!(expected.len(), 7);
        for (baseline, unit) in [
            (CssBaseline::Modern, "px"),
            (CssBaseline::Legacy, "px"),
            (CssBaseline::Legacy, "rem"),
        ] {
            let mut ws = DesignSystemWorkspace::new();
            ws.platform.css_baseline = baseline;
            ws.platform.dimension_unit = unit.into();
            let html = preview_page(id(1), get, &ws, DEFAULT_ATTRIBUTE).html;
            let boxes = browser.measure(Page::Html(&html), [300, 200], DEFAULT_ATTRIBUTE).unwrap();
            let report = compare(&expected, &boxes, 0.1);
            assert_eq!((report.matching, report.missing.len()), (7, 0), "{:?}\n{html}", report.differences);
        }
    }

    #[test]
    fn window_sizes() {
        assert_eq!(parse_window("1440x900"), Ok([1440, 900]));
        for bad in ["", "1440", "0x10", "99999x10", "10x-1", "10xx10"] {
            assert!(parse_window(bad).is_err(), "{bad}");
        }
    }
}
