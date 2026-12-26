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

/// Placement checks shared with the linter. The document also checks its allocation budget
/// and reserved GUIDs, which cannot be seen through a layer lookup.
pub fn why_not_place<'a>(
    edit: &crate::Edit,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
    includes_child: impl Fn(Guid, &Guid) -> bool,
) -> Option<String> {
    let crate::Edit::Place { guid, component, parent, x, y, .. } = edit else { return None };
    if get(guid).is_some() || guid.session_id < 1 << 31 || guid.session_id == u32::MAX {
        return Some(format!("{guid} is not a free GUID for a new layer"));
    }
    if !(x.abs() <= crate::MAX_LENGTH && y.abs() <= crate::MAX_LENGTH) {
        return Some("Numbers must be finite and at most a million.".into());
    }
    let Some(main) = get(component).filter(|n| n.node_type == "SYMBOL" && !n.is_state_group && n.style_type.is_none()) else {
        return Some(format!("{component} is not a main component"));
    };
    let ancestors = |n: &'a DesignNode| std::iter::successors(Some(n), |n| n.parent.and_then(|p| get(&p))).take(MAX_ANCESTORS);
    if !ancestors(main).any(|n| n.node_type == "CANVAS") {
        return Some(format!("{component} is not on a page"));
    }
    let Some(target) = get(parent) else { return Some(format!("{parent} was not found")) };
    if let Some(why) = why_not_a_parent(target, &get) {
        return Some(why);
    }
    let mut owner = None;
    for (depth, node) in ancestors(target).enumerate() {
        if depth >= 60 {
            return Some("Layers can be nested 60 deep.".into());
        }
        if node.node_type == "SYMBOL" {
            owner = Some(node.guid);
        }
        if node.is_boolean() {
            return Some("A boolean shape cannot contain a component.".into());
        }
        if node.is_page() {
            break;
        }
    }
    owner.and_then(|main| why_recursive(main, [*component], &get, includes_child))
}

/// What is wrong with `inner` or a layer around it.
fn why_around<'a>(
    inner: Option<&'a DesignNode>,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> Option<&'static str> {
    let mut cur = inner;
    let mut in_main = false;
    for _ in 0..MAX_ANCESTORS {
        let Some(node) = cur else { break };
        if node.node_type == "INSTANCE" {
            return Some("it is inside a copy of a component");
        }
        if node.is_state_group && !in_main {
            return Some("the variants of a component set cannot be changed");
        }
        in_main |= node.node_type == "SYMBOL";
        if node.node_type == "CANVAS" {
            return (node.name == INTERNAL_PAGE).then_some("it belongs to a component of a library");
        }
        cur = node.parent.and_then(|p| get(&p));
    }
    Some("it is not on a page")
}

/// Components reached directly or through swaps and property defaults.
pub fn component_references<'a>(
    inst: &DesignNode,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> std::collections::BTreeSet<Guid> {
    use crate::ComponentPropVal;
    let own = inst.overridden_symbol_id.or(inst.symbol_id);
    let swapped = inst.symbol_overrides.iter().filter_map(|o| o.overridden_symbol_id);
    let nested = inst.symbol_overrides.iter().flat_map(|o| &o.component_prop_assignments);
    let sym = own.and_then(|s| get(&s));
    let set = sym.and_then(|s| s.parent).and_then(|p| get(&p));
    let defaults = [sym, set].into_iter().flatten().flat_map(|n| &n.component_prop_defs);
    let props = nested.chain(&inst.component_prop_assignments).chain(defaults);
    let by_prop = props.filter_map(|p| match p.value {
        ComponentPropVal::Guid(g) => Some(g),
        _ => None,
    });
    own.into_iter().chain(swapped).chain(by_prop).collect()
}

/// Walk the actual component graph, including swaps. Imported cycles terminate at a seen layer.
pub fn why_recursive<'a>(
    main: Guid,
    roots: impl IntoIterator<Item = Guid>,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
    includes_child: impl Fn(Guid, &Guid) -> bool,
) -> Option<String> {
    component_graph(roots, get, includes_child).any(|g| g == main)
        .then(|| format!("Component {main} cannot contain a copy of itself."))
}

/// Walk once for all candidate mains when the user starts dragging a selection.
pub fn component_graph<'a>(
    roots: impl IntoIterator<Item = Guid>,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
    includes_child: impl Fn(Guid, &Guid) -> bool,
) -> impl Iterator<Item = Guid> {
    let mut pending: Vec<Guid> = roots.into_iter().collect();
    let mut seen = std::collections::HashSet::new();
    std::iter::from_fn(move || {
        let guid = loop {
            let next = pending.pop()?;
            if seen.insert(next) {
                break next;
            }
        };
        if let Some(node) = get(&guid) {
            if node.node_type == "INSTANCE" {
                pending.extend(component_references(node, &get));
            } else {
                // During replay a child list can still include moves and deletions.
                pending.extend(node.children.iter().filter(|c| includes_child(guid, c)));
            }
        }
        Some(guid)
    })
}
