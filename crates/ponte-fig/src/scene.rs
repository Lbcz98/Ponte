use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use ponte_core::{DesignNode, Guid, Matrix2D, PonteError, Rect, Result, INTERNAL_PAGE};
use serde::{Deserialize, Serialize};

use crate::archive::{FigArchive, FigMeta, MediaStats};
use crate::kiwi::decode_kiwi_buffer;
use crate::variables::VariableTable;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LoadTimings {
    pub zip_ms: u64,
    pub decompress_ms: u64,
    pub decode_ms: u64,
    pub index_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutlineItem {
    pub guid: Guid,
    pub node_type: String,
    pub name: String,
    pub width: f32,
    pub height: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<OutlineItem>,
    pub child_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasurementResult {
    pub from: Guid,
    pub to: Guid,
    pub from_bounds: Rect,
    pub to_bounds: Rect,
    pub horizontal_gap: f32,
    pub vertical_gap: f32,
    pub center_dx: f32,
    pub center_dy: f32,
    pub contains_or_overlaps: bool,
}

/// Decoded offline `.fig` scene graph ready for fast inspection, library linking, and MCP queries.
pub struct FigDocument {
    pub path: String,
    pub meta: FigMeta,
    pub version: u32,
    pub origin_file_key: Option<String>,
    /// Go through [`FigDocument::take_node`] and [`FigDocument::put_node`] to remove and add layers.
    pub nodes: Vec<DesignNode>,
    pub guid_to_idx: HashMap<Guid, usize>,
    pub blobs: Vec<Vec<u8>>,
    pub pages: Vec<usize>,
    pub internal_canvas: Option<usize>,
    pub variables: VariableTable,
    pub media_stats: MediaStats,
    pub bytes_consumed: usize,
    pub total_msg_bytes: usize,
    pub load_timings: LoadTimings,
    /// This and the counts below are those of the file.
    pub styles_count: usize,
    pub state_groups_count: usize,
    pub symbols_count: usize,
    pub instances_count: usize,
    pub instances_resolved_locally: usize,
    pub instances_via_internal_canvas: usize,
}

/// The page of a design that did not start from a `.fig`.
pub const FIRST_PAGE: Guid = Guid { session_id: 0, local_id: 1 };

impl FigDocument {
    /// A design with one empty page. It is always the same, so `.ponte` files can start from it.
    pub fn blank(name: &str) -> Self {
        let root = Guid::new(0, 0);
        let nodes = vec![
            DesignNode { name: "Document".into(), children: vec![FIRST_PAGE], ..DesignNode::empty(root, "DOCUMENT") },
            DesignNode { name: "Page 1".into(), parent: Some(root), ..DesignNode::empty(FIRST_PAGE, "CANVAS") },
        ];
        Self {
            path: String::new(),
            meta: FigMeta { file_name: Some(name.into()), exported_at: None },
            version: 0,
            origin_file_key: None,
            guid_to_idx: nodes.iter().enumerate().map(|(i, n)| (n.guid, i)).collect(),
            nodes,
            blobs: Vec::new(),
            pages: vec![1],
            internal_canvas: None,
            variables: VariableTable::default(),
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 0,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        }
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let (doc, _archive) = Self::open_with_archive(path)?;
        Ok(doc)
    }

    pub fn open_with_archive(path: impl AsRef<Path>) -> Result<(Self, FigArchive)> {
        let t_total = Instant::now();
        let t_zip = Instant::now();
        let mut archive = FigArchive::open(&path)?;
        let meta = archive.read_meta()?;
        let canvas_bytes = archive.read_canvas_fig()?;
        let zip_ms = t_zip.elapsed().as_millis() as u64;

        let (raw, dt) = decode_kiwi_buffer(&canvas_bytes)?;

        let t_index = Instant::now();
        let mut nodes = raw.nodes;
        // One layer per GUID, the last one winning. Lookups go by GUID, so duplicates
        // would give a layer several parents and make traversals factorial.
        let mut seen = HashSet::with_capacity(nodes.len());
        let mut is_last: Vec<bool> = nodes.iter().rev().map(|n| seen.insert(n.guid)).collect();
        nodes.reverse();
        let mut keep = is_last.drain(..);
        nodes.retain(|_| keep.next() == Some(true));
        nodes.reverse();
        drop(keep);
        for n in &mut nodes {
            sanitize_node(n);
        }
        let mut guid_to_idx = HashMap::with_capacity(nodes.len());
        for (i, n) in nodes.iter().enumerate() {
            guid_to_idx.insert(n.guid, i);
        }

        // Break any parent-pointer cycle (including multi-node cycles like A <-> B)
        // before building children lists so tree traversals are always acyclic.
        let mut parent_state = vec![0u8; nodes.len()];
        for start in 0..nodes.len() {
            if parent_state[start] != 0 {
                continue;
            }
            let mut chain: Vec<usize> = Vec::new();
            let mut cur = start;
            loop {
                if parent_state[cur] == 2 {
                    break;
                }
                if parent_state[cur] == 1 {
                    // cur closes a cycle; break the edge from the previous node in the chain.
                    if let Some(&prev) = chain.last() {
                        nodes[prev].parent = None;
                    }
                    break;
                }
                parent_state[cur] = 1;
                chain.push(cur);
                if let Some(pg) = nodes[cur].parent
                    && let Some(&pidx) = guid_to_idx.get(&pg)
                {
                    if pidx == cur {
                        nodes[cur].parent = None;
                        break;
                    }
                    cur = pidx;
                } else {
                    break;
                }
            }
            for idx in chain {
                parent_state[idx] = 2;
            }
        }

        // Build ordered children lists sorted by Figma's fractional sort_position string.
        let mut children_map: HashMap<usize, Vec<(String, usize)>> = HashMap::new();
        for (i, n) in nodes.iter().enumerate() {
            if let Some(pg) = n.parent
                && let Some(&pidx) = guid_to_idx.get(&pg)
            {
                if i == pidx {
                    continue;
                }
                let pos = n.sort_position.clone().unwrap_or_default();
                children_map.entry(pidx).or_default().push((pos, i));
            }
        }
        for (pidx, mut kids) in children_map {
            kids.sort_by(|a, b| a.0.cmp(&b.0));
            let mut seen = std::collections::HashSet::with_capacity(kids.len());
            let mut guids = Vec::with_capacity(kids.len());
            for (_, ci) in kids {
                let g = nodes[ci].guid;
                if g != nodes[pidx].guid && seen.insert(g) {
                    guids.push(g);
                }
            }
            nodes[pidx].children = guids;
        }

        let mut pages = Vec::new();
        let mut internal_canvas = None;
        for (i, n) in nodes.iter().enumerate() {
            if n.node_type == "CANVAS" {
                if n.name == INTERNAL_PAGE {
                    internal_canvas = Some(i);
                } else {
                    pages.push(i);
                }
            }
        }

        // Compute recursive world-space axis-aligned bounding boxes from root pages.
        let roots: Vec<usize> = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                n.node_type == "DOCUMENT"
                    || (n.node_type == "CANVAS"
                        && n.parent
                            .and_then(|p| guid_to_idx.get(&p))
                            .is_none())
            })
            .map(|(i, _)| i)
            .collect();
        let mut visited = vec![false; nodes.len()];
        let mut stack: Vec<(usize, Matrix2D)> = roots
            .into_iter()
            .map(|idx| (idx, Matrix2D::identity()))
            .collect();
        while let Some((idx, parent_xf)) = stack.pop() {
            if std::mem::replace(&mut visited[idx], true) {
                continue;
            }
            let node = &mut nodes[idx];
            let world = set_abs_bounds(node, parent_xf);
            stack.extend(
                node.children
                    .iter()
                    .filter_map(|c| guid_to_idx.get(c).map(|&i| (i, world))),
            );
        }

        // Count styles, symbols, state groups, and offline instance resolution.
        let mut styles_count = 0usize;
        let mut state_groups_count = 0usize;
        let mut symbols_count = 0usize;
        let mut instances_count = 0usize;
        let mut instances_resolved_locally = 0usize;
        let mut instances_via_internal_canvas = 0usize;
        let mut canvases = HashMap::new();

        for n in &nodes {
            if n.style_type.is_some() {
                styles_count += 1;
            }
            if n.is_state_group {
                state_groups_count += 1;
            }
            if n.node_type == "SYMBOL" {
                symbols_count += 1;
            }
            if n.node_type == "INSTANCE" {
                instances_count += 1;
                if let Some(sid) = n.symbol_id
                    && let Some(&sidx) = guid_to_idx.get(&sid)
                {
                    instances_resolved_locally += 1;
                    let page = canvas_of(&nodes, &guid_to_idx, sidx, &mut canvases);
                    if page.is_some_and(|i| nodes[i].name == INTERNAL_PAGE) {
                        instances_via_internal_canvas += 1;
                    }
                }
            }
        }

        let media_stats = archive.compute_media_stats(&nodes);
        let variables = VariableTable::from_raw(raw.variable_sets, raw.variables);
        let index_ms = t_index.elapsed().as_millis() as u64;
        let total_ms = t_total.elapsed().as_millis() as u64;

        let mut doc = Self {
            path: path.as_ref().display().to_string(),
            meta,
            version: raw.version,
            origin_file_key: raw.origin_file_key,
            nodes,
            guid_to_idx,
            blobs: raw.blobs,
            pages,
            internal_canvas,
            variables,
            media_stats,
            bytes_consumed: raw.bytes_consumed,
            total_msg_bytes: raw.total_bytes,
            load_timings: LoadTimings {
                zip_ms,
                decompress_ms: dt.decompress_ms,
                decode_ms: dt.decode_ms,
                index_ms,
                total_ms,
            },
            styles_count,
            state_groups_count,
            symbols_count,
            instances_count,
            instances_resolved_locally,
            instances_via_internal_canvas,
        };
        crate::fitted::fit_instances(&mut doc);
        Ok((doc, archive))
    }

    pub fn get_node(&self, guid: &Guid) -> Option<&DesignNode> {
        self.guid_to_idx.get(guid).map(|&i| &self.nodes[i])
    }

    /// The number of layers. `nodes` can be longer, because removed layers leave a gap.
    pub fn layer_count(&self) -> usize {
        self.guid_to_idx.len()
    }

    /// Whether the slot at `idx` is a gap that [`FigDocument::take_node`] left.
    pub fn is_gap(&self, idx: usize) -> bool {
        self.nodes.get(idx).is_none_or(|n| self.guid_to_idx.get(&n.guid) != Some(&idx))
    }

    /// Take a layer out, and tell which slot it was in. It leaves a gap there, so that no other layer
    /// gets another position. The caller updates the parent. Pages stay.
    pub fn take_node(&mut self, guid: &Guid) -> Option<(usize, DesignNode)> {
        let idx = *self.guid_to_idx.get(guid)?;
        if self.pages.contains(&idx) || self.internal_canvas == Some(idx) {
            return None;
        }
        self.guid_to_idx.remove(guid);
        let node = std::mem::replace(&mut self.nodes[idx], gap());
        while !self.nodes.is_empty() && self.is_gap(self.nodes.len() - 1) {
            self.nodes.pop();
        }
        Some((idx, node))
    }

    /// Put a layer into the slot that [`FigDocument::take_node`] told, or behind all others if there
    /// is one already. The caller updates the parent, and makes sure that the GUID is not used.
    pub fn put_node(&mut self, slot: usize, node: DesignNode) {
        let slot = if self.is_gap(slot) { slot } else { self.nodes.len() };
        while self.nodes.len() <= slot {
            self.nodes.push(gap());
        }
        self.guid_to_idx.insert(node.guid, slot);
        self.nodes[slot] = node;
    }

    /// Transform from the node's parent space to page space.
    pub fn parent_world_transform(&self, guid: &Guid) -> Matrix2D {
        let mut world = Matrix2D::identity();
        let mut cur = self.get_node(guid).and_then(|n| n.parent);
        for _ in 0..self.nodes.len() {
            let Some(node) = cur.and_then(|g| self.get_node(&g)) else {
                break;
            };
            if matches!(node.node_type.as_str(), "CANVAS" | "DOCUMENT") {
                break;
            }
            world = node.transform.multiply(world);
            cur = node.parent;
        }
        world
    }

    /// Recompute `abs_bounds` for the subtree at `guid` after its geometry changed.
    pub fn refresh_abs_bounds(&mut self, guid: &Guid) {
        let mut visited = HashSet::new();
        let mut stack = vec![(*guid, self.parent_world_transform(guid))];
        while let Some((g, parent_xf)) = stack.pop() {
            let Some(&idx) = self.guid_to_idx.get(&g) else {
                continue;
            };
            if !visited.insert(g) {
                continue;
            }
            let node = &mut self.nodes[idx];
            let world = set_abs_bounds(node, parent_xf);
            stack.extend(node.children.iter().map(|c| (*c, world)));
        }
    }

    pub fn visible_pages(&self) -> Vec<&DesignNode> {
        self.pages.iter().map(|&i| &self.nodes[i]).collect()
    }

    pub fn page_of(&self, guid: &Guid) -> Option<&str> {
        let idx = *self.guid_to_idx.get(guid)?;
        let page = canvas_of(&self.nodes, &self.guid_to_idx, idx, &mut HashMap::new())?;
        Some(self.nodes[page].name.as_str())
    }

    pub fn style_name(&self, guid: &Guid) -> Option<&str> {
        self.get_node(guid).map(|n| n.name.as_str())
    }

    pub fn parse_variant_props(name: &str) -> BTreeMap<String, String> {
        let mut props = BTreeMap::new();
        if !name.contains('=') {
            return props;
        }
        for part in name.split(',') {
            if let Some((k, v)) = part.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if !key.is_empty() && !val.is_empty() {
                    props.insert(key.to_string(), val.to_string());
                }
            }
        }
        props
    }

    pub fn find_page_by_name(&self, name: &str) -> Option<&DesignNode> {
        let lower = name.to_ascii_lowercase();
        self.visible_pages()
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(name) || p.name.to_ascii_lowercase().contains(&lower))
    }

    pub fn outline(
        &self,
        root_guid: Option<Guid>,
        page_name: Option<&str>,
        max_depth: usize,
        limit: usize,
    ) -> Result<Vec<OutlineItem>> {
        let mut remaining = limit.max(1);
        let roots: Vec<&DesignNode> = if let Some(g) = root_guid {
            vec![self
                .get_node(&g)
                .ok_or_else(|| PonteError::NodeNotFound(g.to_string()))?]
        } else if let Some(pn) = page_name {
            vec![self
                .find_page_by_name(pn)
                .ok_or_else(|| PonteError::NodeNotFound(format!("page '{pn}'")))?]
        } else {
            self.visible_pages()
        };

        let mut items = Vec::new();
        for root in roots {
            if remaining == 0 {
                break;
            }
            items.push(self.build_outline(root, 0, max_depth, &mut remaining));
        }
        Ok(items)
    }

    fn build_outline(
        &self,
        node: &DesignNode,
        depth: usize,
        max_depth: usize,
        remaining: &mut usize,
    ) -> OutlineItem {
        *remaining = remaining.saturating_sub(1);
        let component_label = if node.node_type == "INSTANCE" {
            node.symbol_id
                .and_then(|sid| self.get_node(&sid))
                .map(|sym| sym.name.clone())
        } else {
            None
        };
        let text_preview = node.text.as_ref().map(|t| {
            let single = t.replace('\n', " ");
            if single.chars().count() > 48 {
                let mut s: String = single.chars().take(45).collect();
                s.push_str("...");
                s
            } else {
                single
            }
        });
        let mut children = Vec::new();
        if depth < max_depth && *remaining > 0 {
            for cg in &node.children {
                if *remaining == 0 {
                    break;
                }
                if let Some(child) = self.get_node(cg)
                    && child.visible
                {
                    children.push(self.build_outline(child, depth + 1, max_depth, remaining));
                }
            }
        }
        OutlineItem {
            guid: node.guid,
            node_type: node.node_type.clone(),
            name: node.name.clone(),
            width: (node.width * 10.0).round() / 10.0,
            height: (node.height * 10.0).round() / 10.0,
            component_label,
            text_preview,
            child_count: node.children.len(),
            children,
        }
    }

    pub fn find_nodes(
        &self,
        query: Option<&str>,
        node_type: Option<&str>,
        page_filter: Option<&str>,
        limit: usize,
    ) -> Vec<&DesignNode> {
        let q = query.map(|s| s.to_ascii_lowercase());
        let nt = node_type.map(|s| s.to_ascii_uppercase());
        let pf = page_filter.map(|s| s.to_ascii_lowercase());

        let mut results = Vec::new();
        let mut canvases = HashMap::new();
        for (idx, node) in self.nodes.iter().enumerate() {
            if self.is_gap(idx) {
                continue;
            }
            if let Some(ref want_type) = nt
                && node.node_type != *want_type
            {
                continue;
            }
            let page_name = canvas_of(&self.nodes, &self.guid_to_idx, idx, &mut canvases)
                .map(|i| self.nodes[i].name.as_str());
            if let Some(ref page_q) = pf {
                let page_name = page_name.unwrap_or("");
                if !page_name.to_ascii_lowercase().contains(page_q) {
                    continue;
                }
            } else if page_name == Some(INTERNAL_PAGE) || page_name.is_none() && node.node_type != "DOCUMENT" {
                // Deleted main components that copies still show are on no page.
                continue;
            }
            if let Some(ref qq) = q {
                let name_hit = node.name.to_ascii_lowercase().contains(qq);
                let text_hit = node
                    .text
                    .as_deref()
                    .is_some_and(|t| t.to_ascii_lowercase().contains(qq));
                if !name_hit && !text_hit {
                    continue;
                }
            }
            results.push(node);
            if results.len() >= limit {
                break;
            }
        }
        results
    }

    pub fn measure(&self, from: Guid, to: Guid) -> Result<MeasurementResult> {
        let a = self
            .get_node(&from)
            .ok_or_else(|| PonteError::NodeNotFound(from.to_string()))?;
        let b = self
            .get_node(&to)
            .ok_or_else(|| PonteError::NodeNotFound(to.to_string()))?;
        let ra = a.abs_bounds;
        let rb = b.abs_bounds;

        let h_gap = if ra.right() <= rb.x {
            rb.x - ra.right()
        } else if rb.right() <= ra.x {
            ra.x - rb.right()
        } else {
            0.0
        };
        let v_gap = if ra.bottom() <= rb.y {
            rb.y - ra.bottom()
        } else if rb.bottom() <= ra.y {
            ra.y - rb.bottom()
        } else {
            0.0
        };
        let overlaps = h_gap == 0.0 && v_gap == 0.0;

        Ok(MeasurementResult {
            from,
            to,
            from_bounds: ra,
            to_bounds: rb,
            horizontal_gap: h_gap,
            vertical_gap: v_gap,
            center_dx: rb.center_x() - ra.center_x(),
            center_dy: rb.center_y() - ra.center_y(),
            contains_or_overlaps: overlaps,
        })
    }
}

/// The page holding a layer. `cache` keeps a scan over every layer linear.
fn canvas_of(
    nodes: &[DesignNode],
    guid_to_idx: &HashMap<Guid, usize>,
    mut idx: usize,
    cache: &mut HashMap<usize, Option<usize>>,
) -> Option<usize> {
    let mut trail = Vec::new();
    let mut page = None;
    while trail.len() <= nodes.len() {
        if let Some(&cached) = cache.get(&idx) {
            page = cached;
            break;
        }
        trail.push(idx);
        if nodes[idx].node_type == "CANVAS" {
            page = Some(idx);
            break;
        }
        match nodes[idx].parent.and_then(|p| guid_to_idx.get(&p)) {
            Some(&parent) if parent != idx => idx = parent,
            _ => break,
        }
    }
    cache.extend(trail.into_iter().map(|t| (t, page)));
    page
}

fn sanitize_color(c: &mut ponte_core::Color) {
    let f = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    c.r = f(c.r);
    c.g = f(c.g);
    c.b = f(c.b);
    c.a = f(c.a);
}

fn sanitize_paints(paints: &mut [ponte_core::Paint]) {
    let f_op = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 };
    for p in paints {
        match p {
            ponte_core::Paint::Solid { color, opacity, .. } => {
                sanitize_color(color);
                *opacity = f_op(*opacity);
            }
            ponte_core::Paint::GradientLinear { stops, opacity, transform, .. }
            | ponte_core::Paint::GradientRadial { stops, opacity, transform, .. }
            | ponte_core::Paint::GradientAngular { stops, opacity, transform, .. } => {
                *transform = transform.filter(|m| is_finite_matrix(*m));
                *opacity = f_op(*opacity);
                for s in stops {
                    sanitize_color(&mut s.color);
                    s.position = if s.position.is_finite() {
                        s.position.clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                }
            }
            ponte_core::Paint::Image { opacity, transform, .. }
            | ponte_core::Paint::Video { opacity, transform, .. } => {
                *transform = transform.filter(|m| is_finite_matrix(*m));
                *opacity = f_op(*opacity);
            }
            ponte_core::Paint::Shader { opacity, .. } => *opacity = f_op(*opacity),
            ponte_core::Paint::Other { .. } => {}
        }
    }
}

fn gap() -> DesignNode {
    DesignNode { visible: false, ..DesignNode::empty(Guid::new(u32::MAX, u32::MAX), "NONE") }
}

/// Replace values that cannot be drawn or laid out (non-finite, negative sizes, bad opacity).
pub fn sanitize_node(node: &mut DesignNode) {
    let nonneg = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
    node.opacity = if node.opacity.is_finite() {
        node.opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    node.width = nonneg(node.width);
    node.height = nonneg(node.height);
    node.stroke_weight = nonneg(node.stroke_weight);
    node.corner_radii.top_left = nonneg(node.corner_radii.top_left);
    node.corner_radii.top_right = nonneg(node.corner_radii.top_right);
    node.corner_radii.bottom_right = nonneg(node.corner_radii.bottom_right);
    node.corner_radii.bottom_left = nonneg(node.corner_radii.bottom_left);
    if !is_finite_matrix(node.transform) {
        node.transform = Matrix2D::identity();
    }
    if let Some(ref mut al) = node.auto_layout {
        // Spacing may legitimately be negative (overlapping children).
        for v in [&mut al.spacing, &mut al.counter_spacing] {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
        for p in &mut al.padding {
            *p = nonneg(*p);
        }
    }
    let lc = &mut node.layout_child;
    lc.grow = nonneg(lc.grow);
    // Figma writes 0 (min) or an infinite/zero value (max) on an axis that has no limit.
    for v in [
        &mut lc.min_width,
        &mut lc.min_height,
        &mut lc.max_width,
        &mut lc.max_height,
    ] {
        *v = v.filter(|x| x.is_finite() && *x > 0.0);
    }
    sanitize_paints(&mut node.fills);
    sanitize_paints(&mut node.strokes);
    sanitize_effects(&mut node.effects);
    if let Some(style) = &mut node.text_style {
        for v in [&mut style.font_size, &mut style.line_height_px] {
            *v = v.filter(|x| x.is_finite() && *x > 0.0);
        }
        style.letter_spacing = style.letter_spacing.filter(|x| x.is_finite());
    }
    sanitize_glyphs(&mut node.derived_glyphs);
    if let Some(vn) = &mut node.vector_network {
        vn.normalized_width = nonneg(vn.normalized_width);
        vn.normalized_height = nonneg(vn.normalized_height);
    }
    for o in node
        .symbol_overrides
        .iter_mut()
        .chain(&mut node.derived_symbol_data)
    {
        o.opacity = o.opacity.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
        o.width = o.width.filter(|v| v.is_finite()).map(|v| v.max(0.0));
        o.height = o.height.filter(|v| v.is_finite()).map(|v| v.max(0.0));
        o.transform = o.transform.filter(|m| is_finite_matrix(*m));
        for paints in [&mut o.fills, &mut o.strokes].into_iter().flatten() {
            sanitize_paints(paints);
        }
        if let Some(glyphs) = &mut o.derived_glyphs {
            sanitize_glyphs(glyphs);
        }
    }
}

fn is_finite_matrix(m: Matrix2D) -> bool {
    [m.m00, m.m01, m.m02, m.m10, m.m11, m.m12]
        .iter()
        .all(|v| v.is_finite())
}

fn sanitize_effects(effects: &mut [ponte_core::Effect]) {
    use ponte_core::Effect;
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    let nonneg = |v: f32| finite(v).max(0.0);
    for effect in effects {
        match effect {
            Effect::DropShadow { color, offset_x, offset_y, radius, spread, .. }
            | Effect::InnerShadow { color, offset_x, offset_y, radius, spread, .. } => {
                if let Some(c) = color {
                    sanitize_color(c);
                }
                *offset_x = finite(*offset_x);
                *offset_y = finite(*offset_y);
                *radius = nonneg(*radius);
                *spread = finite(*spread);
            }
            Effect::LayerBlur { radius, .. } | Effect::BackgroundBlur { radius, .. } => {
                *radius = nonneg(*radius);
            }
            Effect::Other { .. } => {}
        }
    }
}

fn sanitize_glyphs(glyphs: &mut [ponte_core::GlyphRun]) {
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    for g in glyphs {
        g.x = finite(g.x);
        g.y = finite(g.y);
        g.font_size = finite(g.font_size).max(0.0);
        g.rotation = finite(g.rotation);
    }
}

/// Set `abs_bounds` from the parent's transform and return this node's own.
fn set_abs_bounds(node: &mut DesignNode, parent_xf: Matrix2D) -> Matrix2D {
    let world = match node.node_type.as_str() {
        "CANVAS" | "DOCUMENT" => Matrix2D::identity(),
        _ => parent_xf.multiply(node.transform),
    };
    node.abs_bounds = world.transform_rect(node.width, node.height);
    world
}
