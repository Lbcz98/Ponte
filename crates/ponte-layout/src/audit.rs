use ponte_core::Guid;
use serde::Serialize;

use crate::figma::{grows, hugs, main_axis, sizing_unspecified, stretches, Solver};
use crate::measure::TextMeasurer;
use crate::tree::LayoutTree;
use crate::same;

/// How well the `Figma-Exact` solver reproduces the geometry already stored in a document.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AuditReport {
    /// Visible auto-layout containers that were re-solved.
    pub containers: usize,
    pub matched: usize,
    pub tolerance: f32,
    /// Worst first.
    pub mismatches: Vec<AuditMismatch>,
    pub unsupported: Vec<Guid>,
    /// Main axes with no sizing mode in the file. The solver treats them as hugging.
    pub unspecified_main: UnspecifiedAxes,
    /// Cross axes with no sizing mode in the file. The solver treats them as fixed.
    pub unspecified_cross: UnspecifiedAxes,
}

/// Evidence for what a missing sizing mode means: a hugging axis always fits its content. The match
/// rate cannot show this for axes treated as fixed, which match their stored size by definition.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct UnspecifiedAxes {
    pub total: usize,
    pub fitting_content: usize,
    /// Axes smaller than their content.
    pub overflowing: usize,
}

impl UnspecifiedAxes {
    fn add(&mut self, other: Self) {
        self.total += other.total;
        self.fitting_content += other.fitting_content;
        self.overflowing += other.overflowing;
    }
}

impl AuditReport {
    /// Combine with the report of another subtree of the same document.
    pub fn merge(&mut self, other: AuditReport) {
        self.containers += other.containers;
        self.matched += other.matched;
        self.unspecified_main.add(other.unspecified_main);
        self.unspecified_cross.add(other.unspecified_cross);
        self.unsupported.extend(other.unsupported);
        self.mismatches.extend(other.mismatches);
        self.mismatches
            .sort_by(|a, b| b.max_delta().total_cmp(&a.max_delta()));
    }
}

impl AuditMismatch {
    pub fn max_delta(&self) -> f32 {
        self.size_delta.max(self.child_delta)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditMismatch {
    pub guid: Guid,
    /// Largest difference in the container's own hugged size, in pixels.
    pub size_delta: f32,
    /// Largest difference in a child's position or size, in pixels.
    pub child_delta: f32,
}

/// Solve every visible container in `tree` from its stored inputs and compare the results with
/// the stored geometry. Containers more than `tolerance` pixels off are listed.
pub fn audit(
    tree: &LayoutTree<'_>,
    tolerance: f32,
    measurer: &mut dyn TextMeasurer,
) -> AuditReport {
    let mut solver = Solver::new(tree, measurer);
    let mut report = AuditReport {
        tolerance,
        ..AuditReport::default()
    };
    let mut shown = vec![true; tree.items.len()];
    for (i, item) in tree.items.iter().enumerate() {
        // Figma does not keep the geometry of hidden layers up to date.
        shown[i] = item.node.visible && item.parent.is_none_or(|p| shown[p]);
        if !shown[i] {
            continue;
        }
        if tree.unsupported.contains(&item.node.guid) {
            report.unsupported.push(item.node.guid);
        }
        let Some(al) = item.auto_layout() else {
            continue;
        };
        let stored = [item.node.width, item.node.height];
        let mut outer = stored.map(Some);
        let parent = item
            .parent
            .and_then(|p| tree.items[p].auto_layout())
            .filter(|_| item.in_flow());
        for axis in 0..2 {
            let filled = parent.is_some_and(|p| {
                if axis == main_axis(p) {
                    grows(item)
                } else {
                    stretches(item)
                }
            });
            if filled {
                continue;
            }
            if hugs(al, axis) {
                outer[axis] = None;
            }
            if sizing_unspecified(al, axis) {
                let mut open = stored.map(Some);
                open[axis] = None;
                let content = solver.arrange(i, open, true).size[axis];
                let fits = same(content, stored[axis]);
                let counts = if axis == main_axis(al) {
                    &mut report.unspecified_main
                } else {
                    &mut report.unspecified_cross
                };
                counts.add(UnspecifiedAxes {
                    total: 1,
                    fitting_content: usize::from(fits),
                    overflowing: usize::from(!fits && content > stored[axis]),
                });
            }
        }

        let solved = solver.arrange(i, outer, false);
        let size_delta = (0..2)
            .map(|a| (solved.size[a] - stored[a]).abs())
            .fold(0.0, f32::max);
        let child_delta = solved
            .items
            .iter()
            .map(|p| {
                let node = tree.items[p.idx].node;
                let t = node.transform;
                (p.pos[0] - t.m02)
                    .abs()
                    .max((p.pos[1] - t.m12).abs())
                    .max((p.size[0] - node.width).abs())
                    .max((p.size[1] - node.height).abs())
            })
            .fold(0.0, f32::max);
        report.containers += 1;
        if size_delta.max(child_delta) <= tolerance {
            report.matched += 1;
        } else {
            report.mismatches.push(AuditMismatch {
                guid: item.node.guid,
                size_delta,
                child_delta,
            });
        }
    }
    report
        .mismatches
        .sort_by(|a, b| b.max_delta().total_cmp(&a.max_delta()));
    report
}
