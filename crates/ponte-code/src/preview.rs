//! A complete page from the snippets of many layers, to see what a browser makes of them.

use std::collections::HashMap;
use std::fmt::Write;

use ponte_core::{AutoLayout, DesignNode, Guid};

use crate::codegen::generate_node_snippets;
use crate::workspace::DesignSystemWorkspace;

const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Default)]
pub struct PreviewPage {
    pub html: String,
    /// Layers whose snippets come with instructions that this page does not follow.
    pub unfollowed: Vec<Guid>,
}

/// A page with an element for `root` and every visible layer in it, built only from the CSS
/// snippets. `attribute` carries the layer's id.
///
/// Values are written out instead of using the tokens of `ws`, because the page has no
/// stylesheet that defines them. Instances are empty boxes with the size of their content.
pub fn preview_page<'a>(
    root: Guid,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
    ws: &DesignSystemWorkspace,
    attribute: &str,
) -> PreviewPage {
    let mut plain = DesignSystemWorkspace::new();
    plain.platform = ws.platform.clone();
    let mut nodes = HashMap::new();
    collect(root, None, &get, &mut nodes, 0);
    let mut out = Output {
        nodes: &nodes,
        ws: &plain,
        attribute,
        css: String::new(),
        body: String::new(),
        unfollowed: Vec::new(),
    };
    out.element(root);
    let root_size = match plain.platform.root_font_size {
        size if size > 0.0 => size,
        _ => 16.0,
    };
    PreviewPage {
        html: format!(
            "<!doctype html>\n<html><head><meta charset=\"utf-8\"><style>\n\
             html {{ font-size: {root_size}px; }}\n* {{ margin: 0; }}\n{}</style></head>\n<body>{}</body></html>\n",
            out.css, out.body
        ),
        unfollowed: out.unfollowed,
    }
}

/// Copies the layers in the form that they have on this page.
fn collect<'a>(
    guid: Guid,
    parent: Option<Guid>,
    get: &impl Fn(&Guid) -> Option<&'a DesignNode>,
    nodes: &mut HashMap<Guid, DesignNode>,
    depth: usize,
) {
    let Some(node) = get(&guid).filter(|n| n.visible || parent.is_none()) else {
        return;
    };
    if nodes.contains_key(&guid) {
        return;
    }
    let mut own = node.clone();
    own.name = class(guid);
    own.parent = parent;
    own.visible = true;
    if node.node_type == "INSTANCE" {
        let component = node.overridden_symbol_id.or(node.symbol_id).and_then(|id| get(&id));
        own.auto_layout = own
            .auto_layout
            .or_else(|| component?.auto_layout.clone())
            // There is only one box inside.
            .map(|al| AutoLayout {
                spacing: 0.0,
                counter_spacing: 0.0,
                wrap: false,
                ..al
            });
        (own.symbol_id, own.overridden_symbol_id) = (None, None);
        own.children.clear();
    } else if matches!(node.node_type.as_str(), "SYMBOL" | "SECTION") {
        // On its own a component starts a new document, but here it stands where it is drawn.
        own.node_type = "FRAME".into();
    }
    own.is_state_group = false;
    let children = if own.holds_layers() && depth < MAX_DEPTH {
        own.children.clone()
    } else {
        own.children.clear();
        Vec::new()
    };
    nodes.insert(guid, own);
    for child in children {
        collect(child, Some(guid), get, nodes, depth + 1);
    }
}

fn class(guid: Guid) -> String {
    format!("n{guid}").replace(':', "-")
}

struct Output<'n> {
    nodes: &'n HashMap<Guid, DesignNode>,
    ws: &'n DesignSystemWorkspace,
    attribute: &'n str,
    css: String,
    body: String,
    unfollowed: Vec<Guid>,
}

impl Output<'_> {
    fn element(&mut self, guid: Guid) {
        let nodes = self.nodes;
        let Some(node) = nodes.get(&guid) else {
            return;
        };
        let snippets = generate_node_snippets(node, &|g| nodes.get(g), None, self.ws);
        let class = &node.name;
        let _ = writeln!(self.css, ".{class} {{ {} }}", snippets.css.trim());
        self.css.push_str(snippets.child_css.as_deref().unwrap_or(""));
        // The other notes are about Tailwind, which this page does not use.
        if snippets.layout_notes.iter().any(|n| n.contains("inner element")) {
            self.unfollowed.push(guid);
        }
        let _ = write!(self.body, "<div class=\"{class}\" {}=\"{guid}\">", self.attribute);
        if let Some(text) = node.text.as_deref().filter(|_| node.node_type == "TEXT") {
            escape(text, &mut self.body);
        }
        if node.node_type == "INSTANCE" {
            self.instance_content(node);
        }
        for child in &node.children {
            self.element(*child);
        }
        self.body.push_str("</div>");
    }

    /// Holds a hugging instance open.
    fn instance_content(&mut self, node: &DesignNode) {
        let Some(al) = &node.auto_layout else {
            return;
        };
        let [top, right, bottom, left] = al.padding.map(|p| p.max(0.0));
        let border = 2.0 * node.stroke_inset();
        let size = |a: usize, total: f32, padding: f32| {
            if al.hugs(a) { (total - padding - border).max(0.0) } else { 0.0 }
        };
        let _ = write!(
            self.body,
            "<div style=\"flex:none;width:{}px;height:{}px\"></div>",
            size(0, node.width, left + right),
            size(1, node.height, top + bottom)
        );
    }
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '\u{2028}' => out.push('\n'),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_has_every_visible_layer_and_escapes_text() {
        let id = |n| Guid::new(1, n);
        let node = |n: u32, kind: &str, children: &[u32]| {
            let mut node = DesignNode::empty(id(n), kind);
            node.children = children.iter().map(|c| id(*c)).collect();
            node.parent = Some(id(9));
            (node.width, node.height) = (10.0, 10.0);
            node
        };
        let mut nodes = [
            node(1, "FRAME", &[2, 3, 4, 7]),
            node(2, "TEXT", &[]),
            node(3, "FRAME", &[]),
            node(4, "BOOLEAN_OPERATION", &[5]),
            node(5, "RECTANGLE", &[]),
            node(7, "INSTANCE", &[]),
            node(9, "CANVAS", &[1]),
        ];
        nodes[0].name = "</style><script>".into();
        nodes[1].text = Some("</div><script>&amp;".into());
        nodes[2].visible = false;
        let ws = DesignSystemWorkspace::new();
        let page = preview_page(id(1), |g| nodes.iter().find(|n| n.guid == *g), &ws, "data-id");
        for n in [1, 2, 4, 7] {
            assert!(page.html.contains(&format!("data-id=\"1:{n}\"")), "{n}: {}", page.html);
        }
        assert!(!page.html.contains("\"1:3\"") && !page.html.contains("\"1:5\""));
        assert!(page.html.contains("&lt;/div>&lt;script>&amp;amp;"), "{}", page.html);
        assert!(!page.html.contains("<script"));
    }
}
