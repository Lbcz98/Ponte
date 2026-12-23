//! In-memory documents, on top of the layout crate's synthetic layers and measurer.
#![allow(dead_code)]

#[path = "../../../ponte-layout/tests/common/mod.rs"]
mod layout;

use std::collections::HashMap;

pub use layout::*;
use ponte_core::{GeometryRef, GlyphRun, Guid};
use ponte_doc::Document;
use ponte_fig::{FigDocument, FigMeta, LoadTimings, MediaStats, VariableTable};
use ponte_layout::TextMeasurer;

impl Doc {
    /// Page 0 plus every layer added so far. Layers without a parent go on the page.
    pub fn open(self) -> Document {
        self.open_with(Box::new(Mono))
    }

    pub fn open_with(mut self, measurer: Box<dyn TextMeasurer + Send + Sync>) -> Document {
        let mut tops: Vec<Guid> = self
            .nodes
            .values()
            .filter(|n| n.parent.is_none())
            .map(|n| n.guid)
            .collect();
        tops.sort();
        self.add(0, None, "CANVAS", [0.0; 4]).children = tops.clone();
        for top in &tops {
            self.nodes.get_mut(top).unwrap().parent = Some(id(0));
        }
        let mut nodes: Vec<_> = self.nodes.into_values().collect();
        nodes.sort_by_key(|n| n.guid);
        let guid_to_idx: HashMap<Guid, usize> =
            nodes.iter().enumerate().map(|(i, n)| (n.guid, i)).collect();
        let mut fig = FigDocument {
            path: "synthetic".into(),
            meta: FigMeta {
                file_name: None,
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes,
            guid_to_idx,
            blobs: vec![b"glyph".to_vec(), line_blob(10.0, 20.0)],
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
        };
        for top in &tops {
            fig.refresh_abs_bounds(top);
        }
        Document::new(fig, measurer)
    }
}

pub fn line_blob(x: f32, y: f32) -> Vec<u8> {
    let mut blob = vec![1];
    blob.extend([0.0f32, 0.0].iter().flat_map(|v| v.to_le_bytes()));
    blob.push(2);
    blob.extend([x, y].iter().flat_map(|v| v.to_le_bytes()));
    blob.push(0);
    blob
}

pub fn glyph(x: f32) -> GlyphRun {
    GlyphRun {
        blob_index: 0,
        x,
        y: 15.0,
        font_size: 16.0,
        rotation: 0.0,
    }
}

pub fn outline(blob_index: u32) -> GeometryRef {
    GeometryRef {
        blob_index,
        winding_nonzero: true,
    }
}

pub fn rect(doc: &Document, n: u32) -> [f32; 4] {
    let node = doc.get_node(&id(n)).unwrap();
    [node.transform.m02, node.transform.m12, node.width, node.height]
}

/// Everything the renderer reads that edits may change.
pub fn state(doc: &Document) -> String {
    doc.nodes.iter().map(|n| format!("{n:?}\n")).collect()
}

/// Compare two [`state`]s, showing only the first layer that differs.
#[track_caller]
pub fn assert_same(actual: &str, expected: &str) {
    for (a, e) in actual.lines().zip(expected.lines()) {
        assert_eq!(a, e);
    }
    assert_eq!(actual.len(), expected.len());
}
