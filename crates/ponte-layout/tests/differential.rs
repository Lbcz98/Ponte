//! Seeded random documents: the solvers must agree wherever Figma and CSS mean the same thing.

mod common;

use common::*;
use ponte_core::{LayoutConstraint, LayoutMode};
use ponte_layout::{audit, LayoutEdit};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as u32 % n
    }

    fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }

    fn px(&mut self, max: u32) -> f32 {
        self.below(max) as f32
    }

    fn pick(&mut self, options: &[&str]) -> Option<String> {
        Some(options[self.below(options.len() as u32) as usize].to_string())
    }
}

fn container(rng: &mut Rng, d: &mut Doc, next: &mut u32, parent: Option<u32>, depth: u32) -> u32 {
    let n = *next;
    *next += 1;
    let size = [0.0, 0.0, 80.0 + rng.px(300), 80.0 + rng.px(300)];
    let mut al = if rng.chance(50) { row(0.0, 0.0) } else { column(0.0, 0.0) };
    al.spacing = rng.px(20) - 4.0;
    al.padding = [0; 4].map(|_| rng.px(16));
    al.primary_align = rng.pick(&["MIN", "CENTER", "MAX", "SPACE_BETWEEN"]);
    al.counter_align = rng.pick(&["MIN", "CENTER", "MAX"]);
    let hugs_main = rng.chance(50);
    if hugs_main {
        al.primary_sizing = Some(HUG.into());
    }
    if rng.chance(50) {
        al.counter_sizing = Some(HUG.into());
    }
    // Known difference: CSS limits a hugging row that wraps to its parent's width.
    if !hugs_main && rng.chance(25) {
        al.wrap = true;
        al.spacing = al.spacing.max(0.0);
        al.counter_spacing = rng.px(10);
    }
    let wrap = al.wrap;
    let horizontal = al.direction == ponte_core::AutoLayoutDirection::Horizontal;
    d.add(n, parent, "FRAME", size).auto_layout = Some(al);

    for i in 0..1 + rng.below(5) {
        if i > 0 && rng.chance(10) {
            use LayoutConstraint::*;
            let rect = [rng.px(60), rng.px(60), 5.0 + rng.px(40), 5.0 + rng.px(40)];
            let lc = &mut d.add(*next, Some(n), "RECTANGLE", rect).layout_child;
            *next += 1;
            lc.absolute = true;
            lc.horizontal = [Min, Center, Max, Stretch, Scale][rng.below(5) as usize];
            lc.vertical = [Min, Center, Max, Stretch, Scale][rng.below(5) as usize];
            continue;
        }
        let child = if depth > 0 && rng.chance(45) {
            container(rng, d, next, Some(n), depth - 1)
        } else {
            let child = *next;
            *next += 1;
            let rect = [0.0, 0.0, 5.0 + rng.px(60), 5.0 + rng.px(60)];
            if rng.chance(30) {
                let words = ["one", "three", "seven", "a", "eleven"];
                let len = 1 + rng.below(4) as usize;
                let resize = if horizontal { "WIDTH_AND_HEIGHT" } else { "HEIGHT" };
                d.text(child, n, &words[..len].join(" "), resize, [0.0, 0.0, 120.0, 20.0]);
            } else {
                d.add(child, Some(n), "RECTANGLE", rect);
                // Known difference: CSS will not shrink a filling child below its content, so
                // only childless layers fill the primary axis here.
                if !hugs_main && !wrap && rng.chance(30) {
                    d.at(child).layout_child.grow = 1.0;
                    if rng.chance(30) {
                        // Stored sizes always respect the node's own limits.
                        let node = d.at(child);
                        node.layout_child.max_width = Some(node.width + rng.px(80));
                        node.layout_child.min_height = Some(node.height * 0.5);
                    }
                }
            }
            child
        };
        // Known difference: CSS counts the natural width of filling text in a hugging column.
        let node = d.at(child);
        let excluded = node.auto_layout.as_ref().is_some_and(|al| al.wrap)
            || (node.node_type == "TEXT" && !horizontal);
        // Known difference: CSS collapses a hugging counter axis, or a wrapped line, in which every
        // child fills.
        if i > 0 && !wrap && !excluded && rng.chance(25) {
            d.at(child).layout_child.align_self = Some("STRETCH".into());
        } else if rng.chance(15) {
            d.at(child).layout_child.align_self = rng.pick(&["MIN", "CENTER", "MAX"]);
        }
    }
    n
}

fn random_doc(seed: u64) -> (Doc, u32) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut d = Doc::default();
    let mut next = 1;
    container(&mut rng, &mut d, &mut next, None, 3);
    (d, next)
}

fn all_edits(d: &Doc, next: u32) -> Vec<LayoutEdit> {
    (1..next)
        .map(|n| {
            if d.nodes[&id(n)].node_type == "TEXT" {
                LayoutEdit::Text(id(n))
            } else {
                LayoutEdit::Container(id(n))
            }
        })
        .collect()
}

/// Re-solving only what one edit can reach must give the same result as re-solving everything.
#[test]
fn incremental_reflow_matches_a_full_solve() {
    for seed in 1..=400 {
        let (mut d, next) = random_doc(seed);
        d.apply(1, &all_edits(&d, next));
        let mut rng = Rng(seed);
        let n = 1 + rng.below(next - 1);
        let edit = if d.nodes[&id(n)].node_type == "TEXT" {
            d.at(n).text = Some("a rather longer piece of text".into());
            LayoutEdit::Text(id(n))
        } else {
            let al = d.at(n).auto_layout.get_or_insert_default();
            al.padding[0] += 7.0;
            LayoutEdit::Container(id(n))
        };
        let full = d.solve(1, LayoutMode::FigmaExact, &all_edits(&d, next));
        let incremental = d.solve(1, LayoutMode::FigmaExact, &[edit]);
        for g in d.nodes.keys() {
            let stored = d.rect(g.local_id);
            let rect = |r: &ponte_layout::LayoutResult| {
                r.get(*g).map_or(stored, |c| [c.x, c.y, c.width, c.height])
            };
            let (a, b) = (rect(&incremental), rect(&full));
            assert!(
                a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 0.05),
                "seed {seed}, edit {edit:?}, node {g}: incremental {a:?}, full {b:?}"
            );
        }
    }
}

#[test]
fn solvers_agree_and_solved_documents_are_stable() {
    for seed in 1..=600 {
        let (mut d, next) = random_doc(seed);
        let edits = all_edits(&d, next);
        d.apply(1, &edits);

        let again = d.solve(1, LayoutMode::FigmaExact, &edits);
        assert!(again.changes.is_empty(), "seed {seed} is not stable: {again:?}");

        let report = audit(&d.tree(1), 0.5, &mut Mono);
        assert_eq!(report.matched, report.containers, "seed {seed}: {report:?}");

        let css = d.solve(1, LayoutMode::CssNative, &edits);
        for c in &css.changes {
            let figma = d.rect(c.guid.local_id);
            let css = [c.x, c.y, c.width, c.height];
            assert!(
                figma.iter().zip(css).all(|(a, b)| (a - b).abs() <= 0.5),
                "seed {seed}, node {}: Figma-Exact {figma:?}, CSS-Native {css:?}",
                c.guid
            );
        }
    }
}
