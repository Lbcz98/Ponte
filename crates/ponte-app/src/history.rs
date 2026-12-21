use ponte_core::{CornerRadii, GlyphRun, Guid, Paint};
use ponte_fig::FigDocument;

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

#[derive(Debug, Default)]
pub struct UndoStack {
    undo: Vec<EditCommand>,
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

    pub fn push_and_apply(&mut self, doc: &mut FigDocument, cmd: EditCommand) {
        apply_command(doc, &cmd, false);
        self.undo.push(cmd);
        self.redo.clear();
    }

    pub fn undo(&mut self, doc: &mut FigDocument) -> bool {
        let Some(cmd) = self.undo.pop() else {
            return false;
        };
        apply_command(doc, &cmd, true);
        self.redo.push(cmd);
        true
    }

    pub fn redo(&mut self, doc: &mut FigDocument) -> bool {
        let Some(cmd) = self.redo.pop() else {
            return false;
        };
        apply_command(doc, &cmd, false);
        self.undo.push(cmd);
        true
    }
}

fn shift_bounds_recursive(doc: &mut FigDocument, guid: Guid, dx: f32, dy: f32) {
    let Some(&idx) = doc.guid_to_idx.get(&guid) else {
        return;
    };
    let children = {
        let node = &mut doc.nodes[idx];
        node.abs_bounds.x += dx;
        node.abs_bounds.y += dy;
        node.children.clone()
    };
    for cg in children {
        shift_bounds_recursive(doc, cg, dx, dy);
    }
}

fn apply_command(doc: &mut FigDocument, cmd: &EditCommand, reverse: bool) {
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
                return;
            };
            let dx = target_x - doc.nodes[idx].transform.m02;
            let dy = target_y - doc.nodes[idx].transform.m12;
            doc.nodes[idx].transform.m02 = target_x;
            doc.nodes[idx].transform.m12 = target_y;
            if dx.abs() > 1e-4 || dy.abs() > 1e-4 {
                shift_bounds_recursive(doc, *guid, dx, dy);
            }
        }
        EditCommand::SetText {
            guid,
            old_text,
            new_text,
            old_glyphs,
        } => {
            let Some(&idx) = doc.guid_to_idx.get(guid) else {
                return;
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
        }
        EditCommand::SetOpacity { guid, old, new } => {
            let Some(&idx) = doc.guid_to_idx.get(guid) else {
                return;
            };
            doc.nodes[idx].opacity = if reverse { *old } else { *new }.clamp(0.0, 1.0);
        }
        EditCommand::SetCornerRadius { guid, old, new } => {
            let Some(&idx) = doc.guid_to_idx.get(guid) else {
                return;
            };
            doc.nodes[idx].corner_radii = if reverse { *old } else { *new };
        }
        EditCommand::SetSolidFill {
            guid,
            old_fills,
            new_fills,
        } => {
            let Some(&idx) = doc.guid_to_idx.get(guid) else {
                return;
            };
            doc.nodes[idx].fills = if reverse {
                old_fills.clone()
            } else {
                new_fills.clone()
            };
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
}
