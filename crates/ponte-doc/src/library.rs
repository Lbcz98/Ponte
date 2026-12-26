//! A library has its own node IDs, blob indices and media archive. Mount its definitions under
//! an internal canvas so layout, rendering and Live can use the ordinary instance machinery.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use ponte_core::{ComponentPropVal, DesignNode, Guid, INTERNAL_PAGE, Paint, PonteError, Result};
use ponte_fig::{FigArchive, FigDocument, LibraryIndex, VariableValue};
use serde::{Deserialize, Serialize};

use crate::Document;

const FIRST: u32 = 0x7fff_fff0;
pub(crate) const LIMIT: usize = 16;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Link {
    pub path: PathBuf,
    pub session: u32,
    pub canvas_crc32: u32,
}

pub(crate) struct Library {
    pub link: Link,
    name: String,
    bytes: usize,
    originals: Vec<Guid>,
}

fn problem(path: &Path, reason: &str) -> PonteError {
    PonteError::InvalidArgument(format!("Library {}: {reason}", path.display()))
}

/// Decode on a worker before publishing anything to the document.
pub struct LibraryFile {
    path: PathBuf,
    fig: FigDocument,
    archive: FigArchive,
    crc: u32,
}

impl LibraryFile {
    pub fn read(path: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        if !path.is_file() || !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("fig")) {
            return Err(problem(&path, "expected a .fig file"));
        }
        let (fig, mut archive) = FigDocument::open_with_archive(&path)?;
        let crc = archive.canvas_crc32()?;
        Ok(Self { path, fig, archive, crc })
    }
}

impl Document {
    pub fn library_name(&self, guid: Guid) -> Option<&str> {
        self.libraries.get(&guid.session_id).map(|lib| lib.name.as_str())
    }

    /// The ID that users see in the source file. The document ID stays unique across exports.
    pub fn library_original(&self, guid: Guid) -> Option<Guid> {
        let library = self.libraries.get(&guid.session_id)?;
        library.originals.get(guid.local_id.checked_sub(1)? as usize).copied()
    }

    pub fn index_attachments(&self, index: &mut LibraryIndex) {
        for (&session, lib) in &self.libraries {
            index.register_attachment(session, lib.name.clone());
        }
    }

    /// Index a file only once. A mounted library becomes a saved dependency only on placement.
    pub fn attach_library(&mut self, archive: &mut FigArchive, index: &mut LibraryIndex, path: &Path) -> Result<usize> {
        self.attach_loaded(archive, index, LibraryFile::read(path)?)
    }

    pub fn attach_loaded(&mut self, archive: &mut FigArchive, index: &mut LibraryIndex, file: LibraryFile) -> Result<usize> {
        let path = &file.path;
        if self.libraries.values().any(|lib| lib.link.path == *path) || self.source.as_ref().is_some_and(|s| s.path == *path) {
            return Ok(0);
        }
        let session = (FIRST..FIRST + LIMIT as u32).find(|s| self.available(*s))
            .ok_or_else(|| problem(path, "no free library slot"))?;
        self.mount(archive, Some(index), file, session)
    }

    fn available(&self, session: u32) -> bool {
        (FIRST..FIRST + LIMIT as u32).contains(&session)
            && !self.guid_to_idx.keys().chain(self.base.keys()).chain(self.variables.by_guid.keys())
                .any(|g| g.session_id == session)
    }

    pub(crate) fn restore_libraries(&mut self, archive: &mut FigArchive, file: &Path, links: &[Link]) -> Result<()> {
        let dir = file.parent().unwrap_or(Path::new(""));
        for link in links {
            let path = dir.join(&link.path);
            if !self.available(link.session) {
                return Err(problem(&path, "invalid or occupied library slot"));
            }
            let file = LibraryFile::read(&path).map_err(|e| problem(&path, &e.to_string()))?;
            if file.crc != link.canvas_crc32 {
                return Err(problem(&path, "export changed. Restore the original library export to reopen this document."));
            }
            self.mount(archive, None, file, link.session)?;
        }
        Ok(())
    }

    fn mount(&mut self, media: &mut FigArchive, index: Option<&mut LibraryIndex>, file: LibraryFile, session: u32) -> Result<usize> {
        let LibraryFile { path, fig: mut lib, archive, crc: canvas_crc32 } = file;
        if self.libraries.values().any(|lib| lib.link.path == path) {
            return Err(problem(&path, "duplicate library"));
        }
        if lib.symbols_count == 0 {
            return if index.is_some() { Ok(0) } else { Err(problem(&path, "no components")) };
        }
        let bytes = lib.total_msg_bytes;
        if bytes + self.libraries.values().map(|l| l.bytes).sum::<usize>() > 512 * 1024 * 1024 {
            return Err(problem(&path, "attached libraries exceed 512 MiB of decoded design data"));
        }
        let mut keep = BTreeSet::new();
        let mut pending: Vec<_> = lib.nodes.iter()
            .filter(|n| n.node_type == "SYMBOL" || n.is_state_group || n.style_type.is_some())
            .map(|n| n.guid).collect();
        while let Some(g) = pending.pop() {
            if keep.insert(g) && let Some(n) = lib.get_node(&g) {
                pending.extend(&n.children);
            }
        }
        if self.nodes.iter().filter(|n| self.libraries.contains_key(&n.guid.session_id)).count()
            + keep.len() > 250_000 {
            return Err(problem(&path, "more than 250,000 library layers"));
        }
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if let Some(index) = index {
            index.add_library(&lib);
            index.register_attachment(session, name.clone());
        }
        let link = Link { path, session, canvas_crc32 };
        let originals = keep.iter().copied().collect();
        self.libraries.insert(session, Library { link, name, bytes, originals });
        media.mount(session, archive);
        let canvas = Guid::new(session, 0);
        let mut page = DesignNode::empty(canvas, "CANVAS");
        page.name = INTERNAL_PAGE.into();
        // Assign the IDs of real nodes in sorted source order before visiting references. This
        // also keeps orphan references distinct from every node of the receiving design.
        let mut ids = HashMap::new();
        let mut id = |old: Guid| {
            let next = Guid::new(session, ids.len() as u32 + 1);
            *ids.entry(old).or_insert(next)
        };
        for &g in &keep {
            id(g);
        }
        let mut blobs = BTreeMap::new();
        let offset = self.fig.blobs.len();
        let mut added = Vec::new();
        let mut blob = |i: &mut u32| {
            *i = *blobs.entry(*i).or_insert_with(|| {
                let Some(data) = lib.blobs.get_mut(*i as usize) else { return u32::MAX };
                let at = offset + added.len();
                added.push(std::mem::take(data));
                at as u32
            });
        };
        let mut count = 0;
        for mut node in lib.nodes.into_iter().filter(|n| keep.contains(&n.guid)) {
            if node.node_type == "SYMBOL" {
                count += 1;
            }
            node.guid = id(node.guid);
            node.parent = Some(match node.parent.filter(|p| keep.contains(p)) {
                Some(g) => id(g),
                None => {
                    page.children.push(node.guid);
                    canvas
                }
            });
            for child in &mut node.children {
                *child = id(*child);
            }
            remap(&mut node, &mut id, &mut blob);
            self.fig.put_node(self.fig.nodes.len(), node);
        }
        self.fig.blobs.extend(added);
        self.fig.put_node(self.fig.nodes.len(), page);
        for mut set in lib.variables.sets {
            set.guid = id(set.guid);
            for mode in &mut set.modes {
                mode.id = id(mode.id);
            }
            self.fig.variables.sets.push(set);
        }
        let variables = lib.variables.by_guid.into_iter().collect::<BTreeMap<_, _>>();
        for mut variable in variables.into_values() {
            variable.guid = id(variable.guid);
            for value in variable.values_by_mode.values_mut() {
                if let VariableValue::Alias { target } = value {
                    *target = id(*target);
                }
            }
            self.fig.variables.by_guid.insert(variable.guid, variable);
        }
        self.shown_by.take();
        Ok(count)
    }
}

fn remap(n: &mut DesignNode, id: &mut impl FnMut(Guid) -> Guid, blob: &mut impl FnMut(&mut u32)) {
    let session = n.guid.session_id;
    for g in n.symbol_id.iter_mut().chain(&mut n.overridden_symbol_id).chain(&mut n.override_key)
        .chain(n.style_refs.values_mut()).chain(n.bound_variables.values_mut()) {
        *g = id(*g);
    }
    for r in &mut n.component_prop_refs {
        r.def_id = id(r.def_id);
    }
    let assignments = |values: &mut [ponte_core::ComponentPropAssignment], id: &mut dyn FnMut(Guid) -> Guid| {
        for a in values {
            a.def_id = id(a.def_id);
            if let ComponentPropVal::Guid(g) = &mut a.value {
                *g = id(*g);
            }
        }
    };
    assignments(&mut n.component_prop_assignments, id);
    assignments(&mut n.component_prop_defs, id);
    let paint = |p: &mut Paint, id: &mut dyn FnMut(Guid) -> Guid| match p {
        Paint::Image { hash: Some(h), .. } | Paint::Video { hash: Some(h), .. } => *h = format!("@{session}:{h}"),
        Paint::Solid { variable_ref: Some(g), .. } => *g = id(*g),
        _ => {}
    };
    for p in n.fills.iter_mut().chain(&mut n.strokes) {
        paint(p, id);
    }
    if let Some(v) = &mut n.vector_network {
        blob(&mut v.blob_index);
    }
    for r in n.fill_geometry.iter_mut().chain(&mut n.stroke_geometry) {
        blob(&mut r.blob_index);
    }
    for g in &mut n.derived_glyphs {
        blob(&mut g.blob_index);
    }
    for o in n.symbol_overrides.iter_mut().chain(&mut n.derived_symbol_data) {
        for g in o.guid_path.iter_mut().chain(&mut o.overridden_symbol_id) {
            *g = id(*g);
        }
        assignments(&mut o.component_prop_assignments, id);
        for p in o.fills.iter_mut().chain(&mut o.strokes).flatten() {
            paint(p, id);
        }
        for r in o.fill_geometry.iter_mut().chain(&mut o.stroke_geometry).flatten() {
            blob(&mut r.blob_index);
        }
        for g in o.derived_glyphs.iter_mut().flatten() {
            blob(&mut g.blob_index);
        }
    }
}
