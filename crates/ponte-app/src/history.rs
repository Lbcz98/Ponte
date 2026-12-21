use std::collections::VecDeque;

use ponte_core::{CornerRadii, GlyphRun, Guid, Paint};
use ponte_fig::FigDocument;

pub const MAX_UNDO_STEPS: usize = 500;

/// Reversible zero-token direct canvas edit commands.
#[derive(Debug, Clone)]
pub enum EditCommand {
    MoveNode {
        guid: Guid,
        old_x: f32,
        old_y: f32,
        new_x: f32,
        new_y: f32,
    },
    SetText {
        guid: Guid,
        old_text: Option<String>,
        new_text: String,
        old_glyphs: Vec<GlyphRun>,
    },
    SetOpacity {
        guid: Guid,
        old: f32,
        new: f32,
    },
    SetCornerRadius {
        guid: Guid,
        old: CornerRadii,
        new: CornerRadii,
    },
    SetSolidFill {
        guid: Guid,
        old_fills: Vec<Paint>,
        new_fills: Vec<Paint>,
    },
}

impl EditCommand {
    pub fn guid(&self) -> Guid {
        match self {
            EditCommand::MoveNode { guid, .. }
            | EditCommand::SetText { guid, .. }
            | EditCommand::SetOpacity { guid, .. }
            | EditCommand::SetCornerRadius { guid, .. }
            | EditCommand::SetSolidFill { guid, .. } => *guid,
        }
    }
}

#[derive(Debug, Default)]
pub struct UndoStack {
    undo: VecDeque<EditCommand>,
    redo: Vec<EditCommand>,
}

impl UndoStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.undo.len()
    }

    pub fn push_and_apply(&mut self, doc: &mut FigDocument, cmd: EditCommand) {
        self.push_or_merge(doc, cmd, false);
    }

    /// Apply `cmd` and either merge it into the top undo entry (same node + property)
    /// during a continuous drag/slider gesture, or push a new capped undo step.
    /// Leaves history and redo untouched if the target node does not exist.
    pub fn push_or_merge(&mut self, doc: &mut FigDocument, cmd: EditCommand, merge: bool) {
        if !apply_command(doc, &cmd, false) {
            return;
        }
        self.redo.clear();
        if merge
            && let Some(prev) = self.undo.back_mut()
            && try_merge_command(prev, &cmd)
        {
            return;
        }
        self.undo.push_back(cmd);
        while self.undo.len() > MAX_UNDO_STEPS {
            self.undo.pop_front();
        }
    }

    #[cfg(test)]
    pub fn undo(&mut self, doc: &mut FigDocument) -> bool {
        self.undo_guid(doc).is_some()
    }

    pub fn undo_guid(&mut self, doc: &mut FigDocument) -> Option<Guid> {
        let cmd = self.undo.pop_back()?;
        let guid = cmd.guid();
        apply_command(doc, &cmd, true);
        self.redo.push(cmd);
        Some(guid)
    }

    #[cfg(test)]
    pub fn redo(&mut self, doc: &mut FigDocument) -> bool {
        self.redo_guid(doc).is_some()
    }

    pub fn redo_guid(&mut self, doc: &mut FigDocument) -> Option<Guid> {
        let cmd = self.redo.pop()?;
        let guid = cmd.guid();
        apply_command(doc, &cmd, false);
        self.undo.push_back(cmd);
        while self.undo.len() > MAX_UNDO_STEPS {
            self.undo.pop_front();
        }
        Some(guid)
    }
}

fn try_merge_command(prev: &mut EditCommand, next: &EditCommand) -> bool {
    match (prev, next) {
        (
            EditCommand::MoveNode {
                guid: g1,
                new_x,
                new_y,
                ..
            },
            EditCommand::MoveNode {
                guid: g2,
                new_x: nx,
                new_y: ny,
                ..
            },
        ) if g1 == g2 => {
            *new_x = *nx;
            *new_y = *ny;
            true
        }
        (
            EditCommand::SetOpacity {
                guid: g1, new, ..
            },
            EditCommand::SetOpacity {
                guid: g2, new: nv, ..
            },
        ) if g1 == g2 => {
            *new = *nv;
            true
        }
        (
            EditCommand::SetCornerRadius {
                guid: g1, new, ..
            },
            EditCommand::SetCornerRadius {
                guid: g2, new: nv, ..
            },
        ) if g1 == g2 => {
            *new = *nv;
            true
        }
        _ => false,
    }
}

fn shift_bounds_recursive(doc: &mut FigDocument, guid: Guid, dx: f32, dy: f32) {
    let mut visited = std::collections::HashSet::new();
    let mut stack = vec![guid];
    while let Some(g) = stack.pop() {
        if !visited.insert(g) {
            continue;
        }
        let Some(&idx) = doc.guid_to_idx.get(&g) else {
            continue;
        };
        let node = &mut doc.nodes[idx];
        node.abs_bounds.x += dx;
        node.abs_bounds.y += dy;
        stack.extend(node.children.iter().copied());
    }
}

fn local_delta_to_world(doc: &FigDocument, node_guid: Guid, dx: f32, dy: f32) -> (f32, f32) {
    let mut visited = std::collections::HashSet::new();
    let mut cur = doc.get_node(&node_guid).and_then(|n| n.parent);
    // Accumulate ancestor linear basis from parent up to root (world = root * ... * parent * local).
    let (mut wd_x, mut wd_y) = (dx, dy);
    while let Some(pg) = cur {
        if !visited.insert(pg) {
            break;
        }
        let Some(p) = doc.get_node(&pg) else {
            break;
        };
        let t = p.transform;
        let nx = t.m00 * wd_x + t.m01 * wd_y;
        let ny = t.m10 * wd_x + t.m11 * wd_y;
        wd_x = nx;
        wd_y = ny;
        cur = p.parent;
    }
    (wd_x, wd_y)
}

fn apply_command(doc: &mut FigDocument, cmd: &EditCommand, reverse: bool) -> bool {
    match cmd {
        EditCommand::MoveNode {
            guid,
            old_x,
            old_y,
            new_x,
            new_y,
        } => {
            let (target_x, target_y) = if reverse {
                (*old_x, *old_y)
            } else {
                (*new_x, *new_y)
            };
            let Some(&idx) = doc.guid_to_idx.get(guid) else {
                return false;
            };
            let dx = target_x - doc.nodes[idx].transform.m02;
            let dy = target_y - doc.nodes[idx].transform.m12;
            doc.nodes[idx].transform.m02 = target_x;
            doc.nodes[idx].transform.m12 = target_y;
            if dx.abs() > 1e-4 || dy.abs() > 1e-4 {
                let (dwx, dwy) = local_delta_to_world(doc, *guid, dx, dy);
                shift_bounds_recursive(doc, *guid, dwx, dwy);
            }
            true
        }
        EditCommand::SetText {
            guid,
            old_text,
            new_text,
            old_glyphs,
        } => {
            let Some(&idx) = doc.guid_to_idx.get(guid) else {
                return false;
            };
            let node = &mut doc.nodes[idx];
            if reverse {
                node.text = old_text.clone();
                node.derived_glyphs = old_glyphs.clone();
            } else {
                node.text = Some(new_text.clone());
                // Clear pre-shaped Figma glyph outlines so fallback Skia text shows the live edit immediately.
                node.derived_glyphs.clear();
            }
            true
        }
        EditCommand::SetOpacity { guid, old, new } => {
            let Some(&idx) = doc.guid_to_idx.get(guid) else {
                return false;
            };
            doc.nodes[idx].opacity = if reverse { *old } else { *new }.clamp(0.0, 1.0);
            true
        }
        EditCommand::SetCornerRadius { guid, old, new } => {
            let Some(&idx) = doc.guid_to_idx.get(guid) else {
                return false;
            };
            doc.nodes[idx].corner_radii = if reverse { *old } else { *new };
            true
        }
        EditCommand::SetSolidFill {
            guid,
            old_fills,
            new_fills,
        } => {
            let Some(&idx) = doc.guid_to_idx.get(guid) else {
                return false;
            };
            doc.nodes[idx].fills = if reverse {
                old_fills.clone()
            } else {
                new_fills.clone()
            };
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ponte_core::{Color, DesignNode, Rect};
    use ponte_fig::{FigMeta, LoadTimings, MediaStats, VariableTable};
    use std::collections::HashMap;

    fn sample_doc() -> FigDocument {
        let mut parent = DesignNode::empty(Guid::new(1, 1), "FRAME");
        parent.width = 200.0;
        parent.height = 100.0;
        parent.abs_bounds = Rect::new(10.0, 20.0, 200.0, 100.0);
        parent.transform.m02 = 10.0;
        parent.transform.m12 = 20.0;
        parent.children = vec![Guid::new(1, 2)];

        let mut text_node = DesignNode::empty(Guid::new(1, 2), "TEXT");
        text_node.parent = Some(Guid::new(1, 1));
        text_node.abs_bounds = Rect::new(15.0, 25.0, 80.0, 20.0);
        text_node.text = Some("Hello".into());
        text_node.derived_glyphs.push(GlyphRun {
            blob_index: 0,
            x: 0.0,
            y: 12.0,
            font_size: 16.0,
            rotation: 0.0,
        });
        text_node.fills.push(Paint::Solid {
            color: Color::new(1.0, 1.0, 1.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let guid_to_idx = HashMap::from([(Guid::new(1, 1), 0), (Guid::new(1, 2), 1)]);
        FigDocument {
            path: "synthetic.fig".into(),
            meta: FigMeta {
                file_name: Some("HistoryTest".into()),
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes: vec![parent, text_node],
            guid_to_idx,
            blobs: Vec::new(),
            pages: Vec::new(),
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

    #[test]
    fn move_node_shifts_subtree_bounds_and_undoes_redoes() {
        let mut doc = sample_doc();
        let mut stack = UndoStack::new();
        stack.push_and_apply(
            &mut doc,
            EditCommand::MoveNode {
                guid: Guid::new(1, 1),
                old_x: 10.0,
                old_y: 20.0,
                new_x: 40.0,
                new_y: 55.0,
            },
        );
        assert_eq!(doc.nodes[0].transform.m02, 40.0);
        assert_eq!(doc.nodes[0].abs_bounds.x, 40.0);
        assert_eq!(doc.nodes[1].abs_bounds.x, 45.0);
        assert_eq!(doc.nodes[1].abs_bounds.y, 60.0);

        assert!(stack.undo(&mut doc));
        assert_eq!(doc.nodes[0].transform.m02, 10.0);
        assert_eq!(doc.nodes[1].abs_bounds.x, 15.0);

        assert!(stack.redo(&mut doc));
        assert_eq!(doc.nodes[0].transform.m12, 55.0);
        assert_eq!(doc.nodes[1].abs_bounds.y, 60.0);
    }

    #[test]
    fn set_text_clears_and_restores_glyphs_and_truncates_redo() {
        let mut doc = sample_doc();
        let mut stack = UndoStack::new();
        let old_glyphs = doc.nodes[1].derived_glyphs.clone();
        let old_text = doc.nodes[1].text.clone();
        stack.push_and_apply(
            &mut doc,
            EditCommand::SetText {
                guid: Guid::new(1, 2),
                old_text,
                new_text: "Updated".into(),
                old_glyphs: old_glyphs.clone(),
            },
        );
        assert_eq!(doc.nodes[1].text.as_deref(), Some("Updated"));
        assert!(doc.nodes[1].derived_glyphs.is_empty());

        assert!(stack.undo(&mut doc));
        assert_eq!(doc.nodes[1].text.as_deref(), Some("Hello"));
        assert_eq!(doc.nodes[1].derived_glyphs, old_glyphs);

        // New edit must clear redo history.
        stack.push_and_apply(
            &mut doc,
            EditCommand::SetOpacity {
                guid: Guid::new(1, 2),
                old: 1.0,
                new: 0.5,
            },
        );
        assert!(!stack.can_redo());
        assert_eq!(doc.nodes[1].opacity, 0.5);

        stack.push_and_apply(
            &mut doc,
            EditCommand::SetCornerRadius {
                guid: Guid::new(1, 1),
                old: CornerRadii::default(),
                new: CornerRadii::uniform(12.0),
            },
        );
        assert_eq!(doc.nodes[0].corner_radii.top_left, 12.0);

        let old_fills = doc.nodes[1].fills.clone();
        let new_fills = vec![Paint::Solid {
            color: Color::new(1.0, 0.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        }];
        stack.push_and_apply(
            &mut doc,
            EditCommand::SetSolidFill {
                guid: Guid::new(1, 2),
                old_fills: old_fills.clone(),
                new_fills,
            },
        );
        assert!(matches!(doc.nodes[1].fills[0], Paint::Solid { color, .. } if color.r == 1.0 && color.g == 0.0));
        assert!(stack.undo(&mut doc));
        assert_eq!(doc.nodes[1].fills, old_fills);
    }

    #[test]
    fn coalesces_repeated_gesture_edits_and_caps_stack() {
        let mut doc = sample_doc();
        let mut stack = UndoStack::new();
        let g = Guid::new(1, 2);

        stack.push_or_merge(
            &mut doc,
            EditCommand::SetOpacity {
                guid: g,
                old: 1.0,
                new: 0.8,
            },
            false,
        );
        stack.push_or_merge(
            &mut doc,
            EditCommand::SetOpacity {
                guid: g,
                old: 0.8,
                new: 0.5,
            },
            true,
        );
        stack.push_or_merge(
            &mut doc,
            EditCommand::SetOpacity {
                guid: g,
                old: 0.5,
                new: 0.25,
            },
            true,
        );
        assert_eq!(stack.len(), 1);
        assert!((doc.nodes[1].opacity - 0.25).abs() < 1e-4);
        assert!(stack.undo(&mut doc));
        assert!((doc.nodes[1].opacity - 1.0).abs() < 1e-4);

        for i in 0..(MAX_UNDO_STEPS + 25) {
            stack.push_and_apply(
                &mut doc,
                EditCommand::MoveNode {
                    guid: Guid::new(1, 1),
                    old_x: i as f32,
                    old_y: 0.0,
                    new_x: (i + 1) as f32,
                    new_y: 0.0,
                },
            );
        }
        assert_eq!(stack.len(), MAX_UNDO_STEPS);
    }

    #[test]
    fn missing_node_edit_preserves_undo_and_redo() {
        let mut doc = sample_doc();
        let mut stack = UndoStack::new();
        stack.push_and_apply(
            &mut doc,
            EditCommand::SetOpacity {
                guid: Guid::new(1, 2),
                old: 1.0,
                new: 0.5,
            },
        );
        assert!(stack.undo(&mut doc));
        assert!(stack.can_redo());

        // Edit targeting a nonexistent node must not push an undo step or wipe redo.
        stack.push_and_apply(
            &mut doc,
            EditCommand::SetOpacity {
                guid: Guid::new(999, 999),
                old: 1.0,
                new: 0.2,
            },
        );
        assert_eq!(stack.len(), 0);
        assert!(stack.can_redo());
    }

    #[test]
    fn move_under_scaled_parent_shifts_abs_bounds_in_world_space() {
        let mut doc = sample_doc();
        // Scale parent by 2x horizontally and 3x vertically.
        doc.nodes[0].transform.m00 = 2.0;
        doc.nodes[0].transform.m11 = 3.0;
        let orig_x = doc.nodes[1].abs_bounds.x;
        let orig_y = doc.nodes[1].abs_bounds.y;

        let mut stack = UndoStack::new();
        stack.push_and_apply(
            &mut doc,
            EditCommand::MoveNode {
                guid: Guid::new(1, 2),
                old_x: 0.0,
                old_y: 0.0,
                new_x: 10.0,
                new_y: 5.0,
            },
        );
        // World shift must be (2*10, 3*5) = (20, 15).
        assert!((doc.nodes[1].abs_bounds.x - (orig_x + 20.0)).abs() < 1e-4);
        assert!((doc.nodes[1].abs_bounds.y - (orig_y + 15.0)).abs() < 1e-4);

        assert!(stack.undo(&mut doc));
        assert!((doc.nodes[1].abs_bounds.x - orig_x).abs() < 1e-4);
        assert!((doc.nodes[1].abs_bounds.y - orig_y).abs() < 1e-4);
    }

    #[test]
    fn move_on_cyclic_tree_terminates() {
        let mut doc = sample_doc();
        // Inject a cycle manually (parent <-> child).
        doc.nodes[1].children.push(Guid::new(1, 1));
        let mut stack = UndoStack::new();
        stack.push_and_apply(
            &mut doc,
            EditCommand::MoveNode {
                guid: Guid::new(1, 1),
                old_x: 10.0,
                old_y: 20.0,
                new_x: 30.0,
                new_y: 40.0,
            },
        );
        assert!(stack.undo(&mut doc));
    }
}
