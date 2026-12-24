//! Where layers can be added, moved and removed.

use crate::{AutoLayoutDirection, DesignNode, Guid};

/// The page where Figma keeps the library components that a design uses.
pub const INTERNAL_PAGE: &str = "Internal Only Canvas";

const MAX_ANCESTORS: usize = 256;

/// Why nothing can be put into `parent`, if so.
pub fn why_not_a_parent<'a>(
    parent: &'a DesignNode,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> Option<String> {
    let guid = parent.guid;
    match parent.node_type.as_str() {
        "INSTANCE" => return Some(format!("{guid} is a copy of a component, which has no layers of its own.")),
        "CANVAS" | "FRAME" | "GROUP" | "SECTION" | "BOOLEAN_OPERATION" | "SYMBOL" => {}
        _ => return Some(format!("{guid} cannot hold other layers.")),
    }
    if parent.auto_layout.as_ref().is_some_and(|al| al.direction == AutoLayoutDirection::Grid) {
        return Some(format!("{guid} is a grid, which is not supported."));
    }
    why_around(Some(parent), get).map(|why| format!("Nothing can be added to {guid}: {why}."))
}

/// Why `node` cannot be deleted or moved to another parent, if so.
pub fn why_not_movable<'a>(
    node: &DesignNode,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> Option<String> {
    let guid = node.guid;
    if node.is_page() {
        return Some(format!("{guid} is a page, not a layer."));
    }
    if node.style_type.is_some() {
        return Some(format!("{guid} defines a style, which layers may use."));
    }
    let parent = node.parent.and_then(|p| get(&p));
    why_around(parent, get).map(|why| format!("{guid} has to stay where it is: {why}."))
}

/// What is wrong with `inner` or a layer around it.
fn why_around<'a>(
    inner: Option<&'a DesignNode>,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> Option<&'static str> {
    let mut cur = inner;
    for _ in 0..MAX_ANCESTORS {
        let Some(node) = cur else { break };
        if node.node_type == "SYMBOL" || node.is_state_group {
            return Some("the layers of main components can only be edited");
        }
        if node.node_type == "CANVAS" {
            return (node.name == INTERNAL_PAGE).then_some("it belongs to a component of a library");
        }
        cur = node.parent.and_then(|p| get(&p));
    }
    Some("it is not on a page")
}
