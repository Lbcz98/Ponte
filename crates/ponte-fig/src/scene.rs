use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use ponte_core::{DesignNode, Guid, Matrix2D, PonteError, Rect, Result};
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
    pub styles_count: usize,
    pub state_groups_count: usize,
    pub symbols_count: usize,
    pub instances_count: usize,
    pub instances_resolved_locally: usize,
    pub instances_via_internal_canvas: usize,
}

impl FigDocument {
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
                if n.name == "Internal Only Canvas" {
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
        let mut on_stack = vec![false; nodes.len()];
        for root_idx in roots {
            compute_abs_bounds(
                &mut nodes,
                &guid_to_idx,
                root_idx,
                Matrix2D::identity(),
                0,
                &mut on_stack,
            );
        }

        // Count styles, symbols, state groups, and offline instance resolution.
        let mut styles_count = 0usize;
        let mut state_groups_count = 0usize;
        let mut symbols_count = 0usize;
        let mut instances_count = 0usize;
        let mut instances_resolved_locally = 0usize;
        let mut instances_via_internal_canvas = 0usize;
        let mut page_cache: HashMap<usize, bool> = HashMap::new();

        let is_on_internal = |mut idx: usize,
                              nodes: &[DesignNode],
                              map: &HashMap<Guid, usize>,
                              cache: &mut HashMap<usize, bool>|
         -> bool {
            let mut trail = Vec::new();
            let mut result = false;
            for _ in 0..64 {
                if let Some(&cached) = cache.get(&idx) {
                    result = cached;
                    break;
                }
                trail.push(idx);
                if nodes[idx].node_type == "CANVAS" {
                    result = nodes[idx].name == "Internal Only Canvas";
                    break;
                }
                if let Some(pg) = nodes[idx].parent
                    && let Some(&pidx) = map.get(&pg)
                {
                    idx = pidx;
                } else {
                    break;
                }
            }
            for t in trail {
                cache.insert(t, result);
            }
            result
        };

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
                    if is_on_internal(sidx, &nodes, &guid_to_idx, &mut page_cache) {
                        instances_via_internal_canvas += 1;
                    }
                }
            }
        }

        let media_stats = archive.compute_media_stats(&nodes);
        let variables = VariableTable::from_raw(raw.variable_sets, raw.variables);
        let index_ms = t_index.elapsed().as_millis() as u64;
        let total_ms = t_total.elapsed().as_millis() as u64;

        let doc = Self {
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
        Ok((doc, archive))
    }

    pub fn get_node(&self, guid: &Guid) -> Option<&DesignNode> {
        self.guid_to_idx.get(guid).map(|&i| &self.nodes[i])
    }

    /// Transform from the node's parent space to page space.
    pub fn parent_world_transform(&self, guid: &Guid) -> Matrix2D {
        let mut world = Matrix2D::identity();
        let mut cur = self.get_node(guid).and_then(|n| n.parent);
        for _ in 0..256 {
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
            let world = match node.node_type.as_str() {
                "CANVAS" | "DOCUMENT" => Matrix2D::identity(),
                _ => parent_xf.multiply(node.transform),
            };
            node.abs_bounds = world.transform_rect(node.width, node.height);
            stack.extend(node.children.iter().map(|c| (*c, world)));
        }
    }

    pub fn visible_pages(&self) -> Vec<&DesignNode> {
        self.pages.iter().map(|&i| &self.nodes[i]).collect()
    }

    pub fn page_of(&self, guid: &Guid) -> Option<&str> {
        let mut cur = self.get_node(guid)?;
        for _ in 0..256 {
            if cur.node_type == "CANVAS" {
                return Some(cur.name.as_str());
            }
            let pg = cur.parent?;
            if pg == cur.guid {
                return None;
            }
            cur = self.get_node(&pg)?;
        }
        None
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
        for node in &self.nodes {
            if let Some(ref want_type) = nt
                && node.node_type != *want_type
            {
                continue;
            }
            if let Some(ref page_q) = pf {
                let page_name = self.page_of(&node.guid).unwrap_or("");
                if !page_name.to_ascii_lowercase().contains(page_q) {
                    continue;
                }
            } else if self.page_of(&node.guid) == Some("Internal Only Canvas") {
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
            ponte_core::Paint::GradientLinear { stops, opacity, .. }
            | ponte_core::Paint::GradientRadial { stops, opacity, .. }
            | ponte_core::Paint::GradientAngular { stops, opacity, .. } => {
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
            ponte_core::Paint::Image { opacity, .. }
            | ponte_core::Paint::Video { opacity, .. } => {
                *opacity = f_op(*opacity);
            }
            ponte_core::Paint::Other { .. } => {}
        }
    }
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
    let m = node.transform;
    if !m.m00.is_finite()
        || !m.m01.is_finite()
        || !m.m02.is_finite()
        || !m.m10.is_finite()
        || !m.m11.is_finite()
        || !m.m12.is_finite()
    {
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
}

fn compute_abs_bounds(
    nodes: &mut [DesignNode],
    guid_to_idx: &HashMap<Guid, usize>,
    idx: usize,
    parent_xf: Matrix2D,
    depth: usize,
    on_stack: &mut [bool],
) {
    if depth > 256 || on_stack[idx] {
        return;
    }
    on_stack[idx] = true;
    let world_xf = if nodes[idx].node_type == "CANVAS" || nodes[idx].node_type == "DOCUMENT" {
        Matrix2D::identity()
    } else {
        parent_xf.multiply(nodes[idx].transform)
    };
    nodes[idx].abs_bounds = world_xf.transform_rect(nodes[idx].width, nodes[idx].height);
    let children = nodes[idx].children.clone();
    for cg in children {
        if let Some(&cidx) = guid_to_idx.get(&cg) {
            compute_abs_bounds(nodes, guid_to_idx, cidx, world_xf, depth + 1, on_stack);
        }
    }
    on_stack[idx] = false;
}
