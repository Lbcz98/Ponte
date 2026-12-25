//! `Figma-Exact` solver.
//!
//! Sizes flow up from an edited node until an ancestor keeps its size, then each re-solved
//! container places its children. Anything the edit cannot reach keeps its stored geometry, and
//! text is only measured again when its content or available width changed.

use std::collections::HashMap;

use ponte_core::{AutoLayout, LayoutConstraint, Matrix2D, TextSizing};

use crate::measure::{auto_text_width, measure_node, TextMeasurer};
use crate::tree::{linear_bounds, Item, Kind, LayoutTree};
use crate::{same, GeometryChange, LayoutEdit, LayoutResult};

/// Tolerance for deciding that a stored group really hugs its stored children.
const GROUP_FIT_TOLERANCE: f32 = 0.5;

/// Values indexed by axis: `[x, y]`.
type Pair = [f32; 2];
type Forced = [Option<f32>; 2];

#[derive(Debug, Clone, Copy)]
pub(crate) struct Placed {
    pub idx: usize,
    pub pos: Pair,
    pub size: Pair,
}

#[derive(Debug)]
pub(crate) struct Arrangement {
    pub size: Pair,
    pub items: Vec<Placed>,
}

struct Line {
    kids: Vec<usize>,
    sizes: Vec<Pair>,
    main: f32,
    cross: f32,
    /// Baseline offset per child, for baseline-aligned children only.
    ascents: Vec<Option<f32>>,
}

pub(crate) struct Solver<'t, 'a, 'm> {
    tree: &'t LayoutTree<'a>,
    measurer: &'m mut dyn TextMeasurer,
    pos: Vec<Pair>,
    size: Vec<Pair>,
    /// Size each container's children are currently placed for.
    base: Vec<Pair>,
    /// Sizes that replace the stored ones (explicit resizes and refitted groups).
    fixed: Vec<Option<Pair>>,
    dirty: Vec<bool>,
    remeasure: Vec<bool>,
    memo: HashMap<(usize, [Option<u32>; 2], bool), Pair>,
}

pub(crate) fn reflow(
    tree: &LayoutTree<'_>,
    edits: &[LayoutEdit],
    measurer: &mut dyn TextMeasurer,
) -> LayoutResult {
    let mut solver = Solver::new(tree, measurer);
    let mut roots = Vec::with_capacity(edits.len());
    for edit in edits {
        let Some(idx) = tree.find(edit.guid()) else {
            continue;
        };
        match *edit {
            LayoutEdit::Text(_) => solver.remeasure[idx] = true,
            LayoutEdit::Container(_) => {}
            LayoutEdit::Resize { width, height, .. } => {
                if !width.is_finite() || !height.is_finite() {
                    continue;
                }
                solver.fixed[idx] = Some([width.max(0.0), height.max(0.0)]);
            }
        }
        let mut cur = Some(idx);
        while let Some(i) = cur {
            solver.dirty[i] = true;
            cur = tree.items[i].parent;
        }
        roots.push((idx, matches!(edit, LayoutEdit::Container(_))));
    }
    for (idx, is_container_edit) in roots {
        solver.settle(idx, is_container_edit);
    }
    LayoutResult {
        changes: solver.changes(),
        unsupported: tree.unsupported.clone(),
    }
}

/// Apply min and max limits. The minimum wins when they conflict, as in CSS.
fn clamp(item: &Item<'_>, axis: usize, v: f32) -> f32 {
    let (min, max) = item.node.size_limits(axis);
    v.min(max.unwrap_or(f32::INFINITY)).max(min.unwrap_or(0.0))
}

fn follows_content(item: &Item<'_>, axis: usize) -> bool {
    match item.kind {
        Kind::Flex => item.auto_layout().is_some_and(|al| al.hugs(axis)),
        Kind::Text => match item.node.text_sizing() {
            TextSizing::AutoWidth => true,
            TextSizing::AutoHeight => axis == 1,
            TextSizing::Fixed => false,
        },
        _ => false,
    }
}

fn aligned_offset(align: Option<&str>, free: f32) -> f32 {
    match align {
        Some("CENTER") => free * 0.5,
        Some("MAX") => free,
        _ => 0.0,
    }
}

fn along(m: usize, main: Option<f32>, cross: Option<f32>) -> Forced {
    if m == 0 { [main, cross] } else { [cross, main] }
}

/// How much the own axes of a turned layer grow when the space around it grows `by`. Exact for
/// quarter turns and for equal growth. Otherwise it would have to be skewed, and this is close.
/// Growing in several steps gives the same as growing at once.
pub fn turned_growth(t: Matrix2D, by: [f32; 2]) -> [f32; 2] {
    [(t.m00, t.m10), (t.m01, t.m11)].map(|(x, y)| {
        let (x, y) = (x * x, y * y);
        let length = x + y;
        if length > 1e-12 { by[0].powf(x / length) * by[1].powf(y / length) } else { 1.0 }
    })
}

impl<'t, 'a, 'm> Solver<'t, 'a, 'm> {
    pub fn new(tree: &'t LayoutTree<'a>, measurer: &'m mut dyn TextMeasurer) -> Self {
        let n = tree.items.len();
        let size: Vec<Pair> = tree
            .items
            .iter()
            .map(|i| [i.node.width, i.node.height])
            .collect();
        Self {
            tree,
            measurer,
            pos: tree
                .items
                .iter()
                .map(|i| [i.node.transform.m02, i.node.transform.m12])
                .collect(),
            base: size.clone(),
            size,
            fixed: vec![None; n],
            dirty: vec![false; n],
            remeasure: vec![false; n],
            memo: HashMap::new(),
        }
    }

    fn item(&self, i: usize) -> &'t Item<'a> {
        &self.tree.items[i]
    }

    fn stored(&self, i: usize) -> Pair {
        let node = self.item(i).node;
        [node.width, node.height]
    }

    fn own(&self, i: usize) -> Pair {
        self.fixed[i].unwrap_or_else(|| self.stored(i))
    }

    fn outer(&self, i: usize, size: Pair) -> Pair {
        let (_, _, w, h) = linear_bounds(self.item(i).node.transform, size[0], size[1]);
        [w, h]
    }

    fn changes(&self) -> Vec<GeometryChange> {
        self.tree
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let (p, s, t) = (self.pos[i], self.size[i], item.node.transform);
                let stored = self.stored(i);
                let unchanged = same(p[0], t.m02)
                    && same(p[1], t.m12)
                    && same(s[0], stored[0])
                    && same(s[1], stored[1]);
                (!unchanged).then_some(GeometryChange {
                    guid: item.node.guid,
                    x: p[0],
                    y: p[1],
                    width: s[0],
                    height: s[1],
                })
            })
            .collect()
    }

    /// Re-solve `start`, then every ancestor whose geometry depends on the result.
    fn settle(&mut self, start: usize, is_container_edit: bool) {
        let mut cur = start;
        loop {
            let item = self.item(cur);
            let (size_before, pos_before) = (self.size[cur], self.pos[cur]);
            if item.kind == Kind::Group && self.refits(cur, start, is_container_edit) {
                self.refit_group(cur);
            } else {
                let size = self.size_of(cur, self.filled_axes(cur), false);
                self.layout(cur, size);
            }
            let Some(p) = item.parent else { return };
            let changed = (0..2).any(|a| {
                !same(size_before[a], self.size[cur][a]) || !same(pos_before[a], self.pos[cur][a])
            });
            let parent = self.item(p);
            let affects_parent = match parent.auto_layout() {
                Some(al) if item.node.in_flow() => {
                    let m = al.main_axis();
                    changed
                        || (al.hugs(1 - m) && item.node.fills_cross_axis())
                        || (al.hugs(m) && item.node.fills_main_axis())
                        || item.node.cross_align(al) == "BASELINE"
                }
                _ => parent.kind == Kind::Group && changed,
            };
            if !affects_parent {
                return;
            }
            cur = p;
        }
    }

    /// Axes whose size comes from the parent rather than from the node itself.
    fn filled_axes(&self, i: usize) -> Forced {
        let item = self.item(i);
        let mut forced = [None, None];
        if let Some(p) = item.parent
            && let Some(al) = self.item(p).auto_layout()
            && item.node.in_flow()
        {
            let m = al.main_axis();
            if item.node.fills_main_axis() && !al.hugs(m) {
                forced[m] = Some(self.size[i][m]);
            }
            if item.node.fills_cross_axis() {
                forced[1 - m] = Some(self.size[i][1 - m]);
            }
        } else if self.fixed[i].is_none()
            && let Some(constraints) = self.constraints(i)
        {
            for a in 0..2 {
                let resizes = matches!(
                    constraints[a],
                    LayoutConstraint::Stretch | LayoutConstraint::Scale
                );
                if resizes && !follows_content(item, a) {
                    forced[a] = Some(self.size[i][a]);
                }
            }
        }
        forced
    }

    /// Constraints that tie the node to its parent's edges, or `None` for a node in the flow.
    fn constraints(&self, i: usize) -> Option<[LayoutConstraint; 2]> {
        let item = self.item(i);
        let lc = &item.node.layout_child;
        match self.item(item.parent?).kind {
            // Operands grow with their boolean shape.
            Kind::Frame if self.item(item.parent?).node.is_boolean() => {
                Some([LayoutConstraint::Scale; 2])
            }
            Kind::Frame => Some([lc.horizontal, lc.vertical]),
            Kind::Flex if lc.absolute => Some([lc.horizontal, lc.vertical]),
            Kind::Group => Some([LayoutConstraint::Scale; 2]),
            _ => None,
        }
    }

    /// Resolve a node's size. `forced` axes are imposed from outside; `hug` ignores the node's own
    /// fixed sizes to find out how much room its content needs.
    fn size_of(&mut self, i: usize, forced: Forced, hug: bool) -> Pair {
        let own = self.own(i);
        let forced_matches = (0..2).all(|a| forced[a].is_none_or(|v| same(v, own[a])));
        if !hug && !self.dirty[i] && forced_matches {
            return own;
        }
        let key = (i, forced.map(|f| f.map(f32::to_bits)), hug);
        if let Some(size) = self.memo.get(&key) {
            return *size;
        }
        let item = self.item(i);
        let size = match item.kind {
            Kind::Text => self.text_size(i, forced),
            Kind::Flex => self.arrange(i, forced, hug).size,
            Kind::Frame | Kind::Group | Kind::Leaf => {
                [forced[0].unwrap_or(own[0]), forced[1].unwrap_or(own[1])]
            }
        };
        self.memo.insert(key, size);
        size
    }

    fn text_size(&mut self, i: usize, forced: Forced) -> Pair {
        let item = self.item(i);
        let sizing = item.node.text_sizing();
        let own = self.own(i);
        let stored = self.stored(i);
        let free_width =
            sizing == TextSizing::AutoWidth && forced[0].is_none() && self.fixed[i].is_none();
        let mut wrap_at = None;
        let mut width = own[0];
        if let Some(w) = forced[0] {
            width = w;
            wrap_at = Some(w);
        } else if free_width {
            if self.remeasure[i] {
                let natural = match item.known.filter(|k| k.is_natural) {
                    Some(known) => known.size[0],
                    None => auto_text_width(measure_node(self.measurer, item.node, None).width),
                };
                width = clamp(item, 0, natural);
                wrap_at = (width < natural).then_some(width);
            }
        } else {
            width = clamp(item, 0, width);
            wrap_at = Some(width);
        }
        let height = if let Some(h) = forced[1] {
            h
        } else if sizing == TextSizing::Fixed {
            own[1]
        } else if self.remeasure[i] || !same(width, stored[0]) {
            let height = match item.known.filter(|k| same(width, k.size[0])) {
                Some(known) => known.size[1],
                None => measure_node(self.measurer, item.node, wrap_at).height,
            };
            clamp(item, 1, height)
        } else {
            stored[1]
        };
        [width, height]
    }

    /// Room a filling child needs on `axis`, or `None` when it adapts to any size.
    fn content_size(&mut self, i: usize, axis: usize, forced: Forced) -> Option<f32> {
        match self.item(i).kind {
            Kind::Flex => Some(self.size_of(i, forced, true)[axis]),
            Kind::Text if axis == 1 && self.item(i).node.text_sizing() != TextSizing::Fixed => {
                Some(self.size_of(i, forced, false)[1])
            }
            _ => None,
        }
    }

    /// Size a container and place its in-flow children for the given outer size.
    pub fn arrange(&mut self, i: usize, forced: Forced, hug: bool) -> Arrangement {
        let item = self.item(i);
        let own = self.own(i);
        let Some(al) = item.auto_layout() else {
            return Arrangement {
                size: [forced[0].unwrap_or(own[0]), forced[1].unwrap_or(own[1])],
                items: Vec::new(),
            };
        };
        let m = al.main_axis();
        let c = 1 - m;
        let stroke = item.node.stroke_inset();
        let [top, right, bottom, left] = al.padding;
        let lead = [left + stroke, top + stroke];
        let pads = [left + right + 2.0 * stroke, top + bottom + 2.0 * stroke];

        let mut outer = forced;
        for a in 0..2 {
            if outer[a].is_none() && !hug {
                outer[a] = (!al.hugs(a)).then(|| clamp(item, a, own[a]));
            }
        }
        let inner = |o: Option<f32>, a: usize| o.map(|v| (v - pads[a]).max(0.0));

        let kids: Vec<usize> = item
            .children
            .iter()
            .copied()
            .filter(|k| self.item(*k).node.in_flow())
            .collect();
        let auto_gap = al.has_auto_spacing();
        let gap = if auto_gap { 0.0 } else { al.spacing };

        let wrap = al.wraps();
        let mut lines = self.solve_lines(al, &kids, inner(outer[m], m), inner(outer[c], c), gap, hug);
        let line_gap = if wrap { al.counter_spacing } else { 0.0 };
        let lines_cross = |lines: &[Line]| {
            lines.iter().map(|l| l.cross).sum::<f32>()
                + line_gap * lines.len().saturating_sub(1) as f32
        };
        let content = along(
            m,
            Some(lines.iter().map(|l| l.main).fold(0.0, f32::max)),
            Some(lines_cross(&lines)),
        )
        .map(|v| v.unwrap_or(0.0));
        let size: Pair =
            [0, 1].map(|a| outer[a].unwrap_or_else(|| clamp(item, a, content[a] + pads[a])));
        // A min or max limit overrode the hugged size, so filling children have to adapt to it.
        if (0..2).any(|a| outer[a].is_none() && !same(size[a], content[a] + pads[a])) {
            lines = self.solve_lines(
                al,
                &kids,
                inner(Some(size[m]), m),
                inner(Some(size[c]), c),
                gap,
                hug,
            );
        }

        let inner_size: Pair = [0, 1].map(|a| (size[a] - pads[a]).max(0.0));
        let cross_free = inner_size[c] - lines_cross(&lines);
        let spread_lines = wrap && lines.len() > 1 && al.has_auto_line_spacing();
        let (mut line_pos, line_gap) = if spread_lines {
            (0.0, line_gap + cross_free.max(0.0) / (lines.len() - 1) as f32)
        } else if wrap {
            (aligned_offset(al.counter_align.as_deref(), cross_free), line_gap)
        } else {
            (0.0, 0.0)
        };

        let mut items = Vec::with_capacity(kids.len());
        for line in &lines {
            let extent = if wrap { line.cross } else { inner_size[c] };
            let free = inner_size[m] - line.main;
            let (mut main_pos, step) = if auto_gap {
                let n = line.kids.len();
                (0.0, if n > 1 { gap + free.max(0.0) / (n - 1) as f32 } else { gap })
            } else {
                (aligned_offset(al.primary_align.as_deref(), free), gap)
            };
            let line_ascent = line.ascents.iter().flatten().copied().fold(0.0, f32::max);
            for (n, &k) in line.kids.iter().enumerate() {
                let kid = self.item(k);
                let local = line.sizes[n];
                let (min_x, min_y, w, h) =
                    linear_bounds(kid.node.transform, local[0], local[1]);
                let (min, bounds) = ([min_x, min_y], [w, h]);
                let cross_pos = match line.ascents[n] {
                    Some(ascent) => line_ascent - ascent,
                    None if kid.node.fills_cross_axis() => 0.0,
                    None => aligned_offset(Some(kid.node.cross_align(al)), extent - bounds[c]),
                };
                let mut pos = [0.0; 2];
                pos[m] = lead[m] + main_pos - min[m];
                pos[c] = lead[c] + line_pos + cross_pos - min[c];
                items.push(Placed {
                    idx: k,
                    pos,
                    size: local,
                });
                main_pos += bounds[m] + step;
            }
            line_pos += extent + line_gap;
        }
        Arrangement { size, items }
    }

    fn solve_lines(
        &mut self,
        al: &AutoLayout,
        kids: &[usize],
        inner_main: Option<f32>,
        inner_cross: Option<f32>,
        gap: f32,
        hug: bool,
    ) -> Vec<Line> {
        let limit = match inner_main {
            Some(limit) if al.wraps() => limit,
            _ => {
                let cross = if al.wraps() { None } else { inner_cross };
                return vec![self.solve_line(al, kids.to_vec(), inner_main, cross, gap, hug)];
            }
        };
        let mut groups: Vec<Vec<usize>> = vec![Vec::new()];
        let mut used = 0.0;
        for &k in kids {
            let size = self.size_of(k, [None, None], false);
            let main = self.outer(k, size)[0];
            let line = groups.last_mut().filter(|line| !line.is_empty());
            match line {
                Some(line) if used + gap + main <= limit + crate::EPSILON => {
                    line.push(k);
                    used += gap + main;
                }
                Some(_) => {
                    groups.push(vec![k]);
                    used = main;
                }
                None => {
                    groups[0].push(k);
                    used = main;
                }
            }
        }
        groups
            .into_iter()
            .map(|line| self.solve_line(al, line, inner_main, None, gap, hug))
            .collect()
    }

    /// Size the children of one line. Unknown (`None`) inner sizes are derived from the content.
    fn solve_line(
        &mut self,
        al: &AutoLayout,
        kids: Vec<usize>,
        inner_main: Option<f32>,
        inner_cross: Option<f32>,
        gap: f32,
        hug: bool,
    ) -> Line {
        let m = al.main_axis();
        let c = 1 - m;
        // In a column, widths do not depend on heights, so the width can be settled first and
        // text in filling children wraps correctly.
        let mut cross = inner_cross;
        if cross.is_none() && m == 1 {
            let mut widths = Vec::with_capacity(kids.len());
            for &k in &kids {
                let size = self.size_of(k, [None, None], false);
                widths.push((k, self.outer(k, size)[0], [None, None]));
            }
            cross = Some(self.cross_extent(c, &widths, hug));
        }

        let gaps = gap * kids.len().saturating_sub(1) as f32;
        let mut sizes = vec![[0.0; 2]; kids.len()];
        let mut main_forced = vec![None; kids.len()];
        let mut growing = Vec::new();
        let mut used = gaps;
        for (n, &k) in kids.iter().enumerate() {
            let kid = self.item(k);
            let kid_cross = cross.filter(|_| kid.node.fills_cross_axis()).map(|v| clamp(kid, c, v));
            if kid.node.fills_main_axis() {
                if inner_main.is_some() {
                    growing.push(n);
                    continue;
                }
                let natural = self.content_size(k, m, along(m, None, kid_cross));
                let fallback = if hug { 0.0 } else { self.own(k)[m] };
                main_forced[n] = Some(clamp(kid, m, natural.unwrap_or(fallback)));
            }
            sizes[n] = self.size_of(k, along(m, main_forced[n], kid_cross), false);
            used += self.outer(k, sizes[n])[m];
        }
        if let Some(limit) = inner_main {
            let growing_kids: Vec<usize> = growing.iter().map(|n| kids[*n]).collect();
            let shares = self.share(&growing_kids, m, limit - used);
            for (&n, share) in growing.iter().zip(shares) {
                let k = kids[n];
                let kid = self.item(k);
                let kid_cross = cross.filter(|_| kid.node.fills_cross_axis()).map(|v| clamp(kid, c, v));
                main_forced[n] = Some(share);
                sizes[n] = self.size_of(k, along(m, Some(share), kid_cross), false);
                used += self.outer(k, sizes[n])[m];
            }
        }

        let ascents: Vec<Option<f32>> = kids
            .iter()
            .zip(&sizes)
            .map(|(&k, &size)| {
                let kid = self.item(k);
                (m == 0 && !kid.node.fills_cross_axis() && kid.node.cross_align(al) == "BASELINE")
                    .then(|| self.baseline(k, size))
            })
            .collect();

        let cross = cross.unwrap_or_else(|| {
            let heights: Vec<_> = kids
                .iter()
                .enumerate()
                .map(|(n, &k)| {
                    let forced = along(m, Some(sizes[n][m]), None);
                    (k, self.outer(k, sizes[n])[c], forced)
                })
                .collect();
            let mut extent = self.cross_extent(c, &heights, hug);
            let ascent = ascents.iter().flatten().copied().fold(0.0, f32::max);
            for (n, a) in ascents.iter().enumerate() {
                if let Some(a) = a {
                    extent = extent.max(ascent - a + heights[n].1);
                }
            }
            for (n, &k) in kids.iter().enumerate() {
                let kid = self.item(k);
                if kid.node.fills_cross_axis() {
                    let forced = along(m, main_forced[n], Some(clamp(kid, c, extent)));
                    sizes[n] = self.size_of(k, forced, false);
                }
            }
            extent
        });

        Line {
            kids,
            sizes,
            main: used,
            cross,
            ascents,
        }
    }

    /// Counter-axis size of a hugging line. Filling children only count for what their content
    /// needs. `kids` holds `(index, outer size on the axis, sizes known on the other axis)`.
    fn cross_extent(&mut self, axis: usize, kids: &[(usize, f32, Forced)], hug: bool) -> f32 {
        let mut extent: Option<f32> = None;
        for &(k, size, forced) in kids {
            let kid = self.item(k);
            let needed = if kid.node.fills_cross_axis() {
                match self.content_size(k, axis, forced) {
                    Some(v) => Some(clamp(kid, axis, v)),
                    // Even a child without content cannot get smaller than its minimum.
                    None => kid.node.size_limits(axis).0,
                }
            } else {
                Some(size)
            };
            if let Some(v) = needed {
                extent = Some(extent.map_or(v, |e| e.max(v)));
            }
        }
        extent.unwrap_or_else(|| {
            if hug {
                0.0
            } else {
                kids.iter().map(|k| k.1).fold(0.0, f32::max)
            }
        })
    }

    /// Split `space` equally between growing children, redistributing what limits take or free.
    fn share(&self, kids: &[usize], axis: usize, space: f32) -> Vec<f32> {
        let mut shares: Vec<Option<f32>> = vec![None; kids.len()];
        loop {
            let open = shares.iter().filter(|s| s.is_none()).count();
            if open == 0 {
                return shares.into_iter().flatten().collect();
            }
            let taken: f32 = shares.iter().flatten().sum();
            let even = ((space - taken) / open as f32).max(0.0);
            let limited: Vec<f32> = kids
                .iter()
                .map(|k| clamp(self.item(*k), axis, even))
                .collect();
            let overshoot: f32 = (0..kids.len())
                .filter(|n| shares[*n].is_none())
                .map(|n| limited[n] - even)
                .sum();
            for (share, &v) in shares.iter_mut().zip(&limited) {
                let settle = if overshoot > 0.0 {
                    v > even
                } else if overshoot < 0.0 {
                    v < even
                } else {
                    true
                };
                if share.is_none() && settle {
                    *share = Some(v);
                }
            }
        }
    }

    /// Distance from the top of the child's bounds to the baseline it aligns on.
    fn baseline(&mut self, i: usize, size: Pair) -> f32 {
        let item = self.item(i);
        let bottom = self.outer(i, size)[1];
        if !item.node.axis_aligned() {
            return bottom;
        }
        match item.kind {
            Kind::Text => item.baseline.unwrap_or_else(|| {
                let auto_width = item.node.text_sizing() == TextSizing::AutoWidth;
                let wrap_at = (!auto_width).then_some(size[0]);
                measure_node(self.measurer, item.node, wrap_at).baseline
            }),
            Kind::Flex => match self.arrange(i, size.map(Some), false).items.first() {
                Some(&first) => first.pos[1] + self.baseline(first.idx, first.size),
                None => bottom,
            },
            _ => bottom,
        }
    }

    /// Commit a size and place the children for it.
    fn layout(&mut self, i: usize, size: Pair) {
        let resized = (0..2).any(|a| !same(self.size[i][a], size[a]));
        if !resized && !self.dirty[i] {
            return;
        }
        if resized {
            self.size[i] = size;
        }
        let item = self.item(i);
        if item.kind == Kind::Flex {
            for placed in self.arrange(i, size.map(Some), false).items {
                self.move_to(placed.idx, placed.pos);
                self.layout(placed.idx, placed.size);
            }
        }
        self.apply_constraints(i);
        self.base[i] = self.size[i];
    }

    /// Whether a layer is part of a boolean shape, directly or in groups.
    fn is_operand(&self, i: usize) -> bool {
        let mut parent = self.item(i).parent;
        while let Some(p) = parent {
            let item = self.item(p);
            if item.node.is_boolean() {
                return true;
            }
            parent = item.parent.filter(|_| item.kind == Kind::Group);
        }
        false
    }

    fn move_to(&mut self, i: usize, pos: Pair) {
        for (current, &target) in self.pos[i].iter_mut().zip(&pos) {
            if !same(*current, target) {
                *current = target;
            }
        }
    }

    /// Move and resize the children that follow the parent's edges instead of the flow.
    fn apply_constraints(&mut self, i: usize) {
        let (old, new) = (self.base[i], self.size[i]);
        if (0..2).all(|a| same(old[a], new[a])) {
            return;
        }
        let item = self.item(i);
        for &k in &item.children {
            let kid = self.item(k);
            let Some(constraints) = self.constraints(k) else {
                continue;
            };
            let transform = kid.node.transform;
            let size = self.size[k];
            if !kid.node.axis_aligned() && self.is_operand(k) {
                let by = [0, 1].map(|a| if old[a] > 0.0 { new[a] / old[a] } else { 1.0 });
                let grown = turned_growth(transform, by);
                let grown = [size[0] * grown[0], size[1] * grown[1]];
                // Its middle stays at the same place of the shape.
                let middle = |size: Pair| {
                    let (min_x, min_y, w, h) = linear_bounds(transform, size[0], size[1]);
                    [min_x + w * 0.5, min_y + h * 0.5]
                };
                let (was, is) = (middle(size), middle(grown));
                let pos = [0, 1].map(|a| (self.pos[k][a] + was[a]) * by[a] - is[a]);
                self.move_to(k, pos);
                self.layout(k, grown);
                continue;
            }
            let (min_x, min_y, w, h) = linear_bounds(transform, size[0], size[1]);
            let bounds = [w, h];
            let mut corner = [self.pos[k][0] + min_x, self.pos[k][1] + min_y];
            // An axis that follows its content is left to the content.
            let mut forced = [0, 1].map(|a| (!follows_content(kid, a)).then_some(size[a]));
            for a in 0..2 {
                let delta = new[a] - old[a];
                let resized = match constraints[a] {
                    LayoutConstraint::Min => None,
                    LayoutConstraint::Center => {
                        corner[a] += delta * 0.5;
                        None
                    }
                    LayoutConstraint::Max => {
                        corner[a] += delta;
                        None
                    }
                    LayoutConstraint::Stretch => Some(bounds[a] + delta),
                    LayoutConstraint::Scale if old[a] > 0.0 => {
                        corner[a] *= new[a] / old[a];
                        Some(bounds[a] * new[a] / old[a])
                    }
                    LayoutConstraint::Scale => None,
                };
                if let Some(v) = resized
                    && kid.node.axis_aligned()
                    && forced[a].is_some()
                {
                    let scale = [transform.m00, transform.m11][a].abs().max(1e-6);
                    forced[a] = Some(clamp(kid, a, v.max(0.0) / scale));
                }
            }
            let size = self.size_of(k, forced, false);
            let (min_x, min_y, _, _) = linear_bounds(transform, size[0], size[1]);
            self.move_to(k, [corner[0] - min_x, corner[1] - min_y]);
            self.layout(k, size);
        }
    }

    /// Whether a group's bounds should be recomputed from its children.
    fn refits(&self, group: usize, start: usize, is_container_edit: bool) -> bool {
        if group == start {
            return is_container_edit;
        }
        // Leave groups alone when the file itself does not have them hugging their children.
        let stored = |k: usize| {
            let t = self.item(k).node.transform;
            ([t.m02, t.m12], self.stored(k))
        };
        let size = self.stored(group);
        self.children_bounds(group, stored).is_some_and(|(min, max)| {
            (0..2).all(|a| {
                min[a].abs() <= GROUP_FIT_TOLERANCE
                    && (max[a] - size[a]).abs() <= GROUP_FIT_TOLERANCE
            })
        })
    }

    fn children_bounds(
        &self,
        group: usize,
        geometry: impl Fn(usize) -> (Pair, Pair),
    ) -> Option<(Pair, Pair)> {
        let mut out: Option<(Pair, Pair)> = None;
        for &k in &self.item(group).children {
            let kid = self.item(k);
            if !kid.node.visible {
                continue;
            }
            let (pos, size) = geometry(k);
            let (min_x, min_y, w, h) = linear_bounds(kid.node.transform, size[0], size[1]);
            let lo = [pos[0] + min_x, pos[1] + min_y];
            let hi = [lo[0] + w, lo[1] + h];
            let (min, max) = out.get_or_insert((lo, hi));
            for a in 0..2 {
                min[a] = min[a].min(lo[a]);
                max[a] = max[a].max(hi[a]);
            }
        }
        out
    }

    fn refit_group(&mut self, group: usize) {
        let Some((min, max)) = self.children_bounds(group, |k| (self.pos[k], self.size[k])) else {
            return;
        };
        let size = [max[0] - min[0], max[1] - min[1]];
        if (0..2).any(|a| !same(min[a], 0.0)) {
            let t = self.item(group).node.transform;
            self.pos[group][0] += t.m00 * min[0] + t.m01 * min[1];
            self.pos[group][1] += t.m10 * min[0] + t.m11 * min[1];
            for &k in &self.item(group).children {
                self.pos[k][0] -= min[0];
                self.pos[k][1] -= min[1];
            }
        }
        for (current, &target) in self.size[group].iter_mut().zip(&size) {
            if !same(*current, target) {
                *current = target;
            }
        }
        self.base[group] = self.size[group];
        self.fixed[group] = Some(self.size[group]);
        self.memo.clear();
    }
}
