//! The `.ponte` file: a readable JSON list of what differs from the original design. It refers to
//! the `.fig` instead of copying it, so it stays small and works with plain-text diffs. A design that
//! did not start from a `.fig` is what differs from an empty page.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher, RandomState};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use ponte_core::{
    guid_as_text, lock_folder, AutoLayout, CornerRadii, DesignNode, Effect, Guid, LayoutChild, Matrix2D, Paint, PonteError,
    Result, TextStyle,
};
use ponte_fig::{sanitize_node, FigArchive, FigDocument};
use ponte_layout::TextMeasurer;
use serde::{Deserialize, Serialize};

use crate::derive::same_style;
use crate::document::Document;
use crate::layers::Blank;

pub const DOCUMENT_EXTENSION: &str = "ponte";
const FORMAT: &str = "ponte";
/// Written when no layer was created, moved to another parent or deleted, so that an older Ponte can
/// open the file.
const VERSION_WITHOUT_LAYERS: u32 = 1;
const VERSION_WITH_LAYERS: u32 = 2;
/// A design without a `.fig`.
const VERSION_WITHOUT_FIG: u32 = 3;
/// Any design with something that [`NodePatch::has_settings`] looks for.
const VERSION_WITH_SETTINGS: u32 = 4;
/// Any design with a new group or boolean shape, or with something that [`NodePatch::has_looks`]
/// looks for.
const VERSION_WITH_GROUPS: u32 = 5;
const VERSION: u32 = 6;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// The largest file a checkpoint keeps. A larger one could be saved but not be changed again.
const MAX_SAVED_BYTES: u64 = 32 * 1024 * 1024;

/// The `.fig` a document is based on.
#[derive(Debug, Clone)]
pub(crate) struct Source {
    pub(crate) path: PathBuf,
    canvas_crc32: u32,
}

#[derive(Debug, Deserialize)]
struct Header {
    format: String,
    version: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedDocument {
    format: String,
    version: u32,
    /// Missing if the design started from an empty page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<SavedSource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    libraries: Vec<crate::library::Link>,
    layers: Vec<NodePatch>,
    /// Created layers and those with another parent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    placed: Vec<SavedPlace>,
    /// Layers of the design that were deleted, with everything still inside them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    deleted: Vec<String>,
}

/// Where a layer is. It was created if it has a `kind` or is a `copy_of` a layer of the design.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedPlace {
    #[serde(serialize_with = "guid_as_text")]
    pub guid: Guid,
    #[serde(serialize_with = "guid_as_text")]
    pub parent: Guid,
    /// The layer below it in the parent, if there is one.
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "some_guid_as_text")]
    pub after: Option<Guid>,
    /// The position in the parent. It is saved here and not with the other properties, because it
    /// means nothing in another parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Blank>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "some_guid_as_text")]
    pub copy_of: Option<Guid>,
    /// An instance made from the component itself, without a source instance.
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "some_guid_as_text")]
    pub component: Option<Guid>,
}

impl SavedPlace {
    /// Whether it is a new group or boolean shape, which Ponte could not make before version 5 of the
    /// file.
    fn is_around_others(&self) -> bool {
        matches!(self.kind, Some(Blank::Group | Blank::Boolean))
    }
}

fn some_guid_as_text<S: serde::Serializer>(
    guid: &Option<Guid>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    match guid {
        Some(guid) => guid_as_text(guid, serializer),
        None => serializer.serialize_none(),
    }
}

/// What a file says about the layers.
#[derive(Default)]
struct SavedLayers {
    components: bool,
    patches: Vec<(Guid, NodePatch)>,
    placed: Vec<SavedPlace>,
    deleted: BTreeSet<Guid>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedSource {
    /// Relative to the `.ponte` file.
    path: PathBuf,
    /// Checksum of the design data, as 8 hex digits.
    canvas_crc32: String,
}

/// The current values of a layer's edited properties.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct NodePatch {
    guid: String,
    /// Of a layer made from a blank one, [`SavedPlace`] has the name.
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    x: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<f32>,
    /// How the layer is turned or mirrored: `[m00, m01, m10, m11]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    turn: Option<[f32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    visible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    opacity: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    corner_radii: Option<CornerRadii>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fills: Option<Vec<Paint>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    strokes: Option<Vec<Paint>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stroke_weight: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stroke_align: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effects: Option<Vec<Effect>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    clips_content: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    /// All of it, if more than `text_auto_resize` changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    text_style: Option<TextStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_auto_resize: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_layout: Option<AutoLayout>,
    /// The layer had auto-layout, and has none now.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    auto_layout_off: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    layout_child: Option<LayoutChild>,
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    boolean_operation: Option<ponte_core::BooleanOperation>,
    /// The layer is in `Document::own_sizes`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    own_size: bool,
}

fn turn_of(node: &DesignNode) -> [f32; 4] {
    [node.transform.m00, node.transform.m01, node.transform.m10, node.transform.m11]
}

fn auto_resize(node: &DesignNode) -> Option<&String> {
    node.text_style.as_ref().and_then(|s| s.auto_resize.as_ref())
}

impl NodePatch {
    /// `order` is the order of the children, if it changed.
    fn between(base: &DesignNode, node: &DesignNode, order: Option<Vec<Guid>>) -> Self {
        fn changed<T: PartialEq + Clone>(old: &T, new: &T) -> Option<T> {
            (old != new).then(|| new.clone())
        }
        Self {
            guid: node.guid.to_string(),
            name: changed(&base.name, &node.name),
            x: changed(&base.transform.m02, &node.transform.m02),
            y: changed(&base.transform.m12, &node.transform.m12),
            turn: changed(&turn_of(base), &turn_of(node)),
            width: changed(&base.width, &node.width),
            height: changed(&base.height, &node.height),
            visible: changed(&base.visible, &node.visible),
            opacity: changed(&base.opacity, &node.opacity),
            corner_radii: changed(&base.corner_radii, &node.corner_radii),
            fills: changed(&base.fills, &node.fills),
            strokes: changed(&base.strokes, &node.strokes),
            stroke_weight: changed(&base.stroke_weight, &node.stroke_weight),
            stroke_align: changed(&base.stroke_align, &node.stroke_align).flatten(),
            effects: changed(&base.effects, &node.effects),
            clips_content: changed(&base.clips_content, &node.clips_content),
            text: changed(&base.text, &node.text).flatten(),
            text_style: node.text_style.clone().filter(|_| !same_style(base, node)),
            text_auto_resize: changed(&auto_resize(base), &auto_resize(node))
                .flatten()
                .cloned(),
            auto_layout: changed(&base.auto_layout, &node.auto_layout).flatten(),
            auto_layout_off: base.auto_layout.is_some() && node.auto_layout.is_none(),
            layout_child: changed(&base.layout_child, &node.layout_child),
            children: order.map(|c| c.iter().map(Guid::to_string).collect()),
            boolean_operation: changed(&base.boolean_operation, &node.boolean_operation).flatten(),
            own_size: false,
        }
    }

    /// Whether it has something that Ponte could not change before version 4 of the file.
    fn has_settings(&self) -> bool {
        self.name.is_some()
            || self.strokes.is_some()
            || self.stroke_weight.is_some()
            || self.stroke_align.is_some()
            || self.clips_content.is_some()
            || self.text_style.is_some()
            || self.auto_layout_off
    }

    /// Whether it has something that Ponte could not change before version 5 of the file.
    fn has_looks(&self) -> bool {
        self.turn.is_some() || self.effects.is_some() || self.own_size
    }

    fn is_empty(&self) -> bool {
        *self
            == Self {
                guid: self.guid.clone(),
                ..Self::default()
            }
    }

    fn apply(&self, node: &mut DesignNode) {
        fn set<T: Clone>(target: &mut T, value: &Option<T>) {
            if let Some(v) = value {
                *target = v.clone();
            }
        }
        set(&mut node.name, &self.name);
        set(&mut node.transform.m02, &self.x);
        set(&mut node.transform.m12, &self.y);
        if let Some([m00, m01, m10, m11]) = self.turn {
            node.transform = Matrix2D { m00, m01, m10, m11, ..node.transform };
        }
        set(&mut node.width, &self.width);
        set(&mut node.height, &self.height);
        set(&mut node.visible, &self.visible);
        set(&mut node.opacity, &self.opacity);
        set(&mut node.corner_radii, &self.corner_radii);
        set(&mut node.fills, &self.fills);
        set(&mut node.strokes, &self.strokes);
        set(&mut node.stroke_weight, &self.stroke_weight);
        set(&mut node.effects, &self.effects);
        set(&mut node.clips_content, &self.clips_content);
        set(&mut node.layout_child, &self.layout_child);
        if node.is_boolean() && self.boolean_operation.is_some() {
            node.boolean_operation = self.boolean_operation;
        }
        if self.text.is_some() {
            node.text = self.text.clone();
        }
        if self.stroke_align.is_some() {
            node.stroke_align = self.stroke_align.clone();
        }
        if self.text_style.is_some() {
            node.text_style = self.text_style.clone();
        }
        if self.text_auto_resize.is_some() {
            node.text_style.get_or_insert_default().auto_resize = self.text_auto_resize.clone();
        }
        if self.auto_layout.is_some() {
            node.auto_layout = self.auto_layout.clone();
        } else if self.auto_layout_off {
            node.auto_layout = None;
        }
        // Only an order of the children the design has makes sense.
        if let Some(ref children) = self.children
            && let Ok(order) = children.iter().map(|c| c.parse()).collect::<Result<Vec<Guid>>>()
            && order.len() == node.children.len()
            && order.iter().collect::<BTreeSet<_>>() == node.children.iter().collect()
        {
            node.children = order;
        }
        sanitize_node(node);
    }
}

pub struct Opened {
    pub document: Document,
    pub archive: FigArchive,
    /// Layers whose edits do not fit the design, mostly because it no longer has them. Their edits
    /// are kept in the `.ponte` file.
    pub missing: Vec<Guid>,
    /// Whether the edits were saved for another export of the design than the one that was opened.
    pub new_export: bool,
}

fn invalid(path: &Path, why: impl std::fmt::Display) -> PonteError {
    PonteError::Document(format!("{}: {why}", path.display()))
}

/// Whether a path names a `.ponte` document, by its extension.
pub fn is_document(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(DOCUMENT_EXTENSION))
}

/// The name of a file without its extension.
fn stem_of(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

impl Document {
    /// A design with one empty page, which needs no `.fig`. It is written to `path` when it is saved
    /// first, or wherever [`Document::save`] says if there is no path yet.
    pub fn blank(path: Option<&Path>, measurer: Box<dyn TextMeasurer + Send + Sync>) -> Self {
        let name = path.map_or_else(|| "Untitled".into(), stem_of);
        let mut document = Self::new(FigDocument::blank(&name), measurer);
        document.blank = true;
        if let Some(path) = path {
            document.is_at(path);
        }
        document
    }

    fn is_at(&mut self, path: &Path) {
        self.path = Some(path.to_path_buf());
        if self.blank {
            // There is no other file to name the design after, or to tell it apart from others.
            let whole = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
            self.fig.path = whole.display().to_string();
            self.fig.meta.file_name = Some(stem_of(path));
        }
    }

    /// Whether the design started from an empty page, and not from a `.fig`.
    pub fn has_no_fig(&self) -> bool {
        self.blank
    }

    /// Open a `.ponte` document, or a `.fig` as a new document. `fig` names the design to use
    /// instead of the one the `.ponte` refers to, which also accepts a newer export of it.
    pub fn open(path: &Path, fig: Option<&Path>, measurer: Box<dyn TextMeasurer + Send + Sync>) -> Result<Opened> {
        Self::open_checked(path, fig, fig.is_none(), measurer)
    }

    /// [`Document::open`], refusing a design that the edits were not saved for when `same_export`.
    fn open_checked(
        path: &Path,
        fig: Option<&Path>,
        same_export: bool,
        measurer: Box<dyn TextMeasurer + Send + Sync>,
    ) -> Result<Opened> {
        let path = &follow_link(path);
        if !is_document(path) {
            if fig.is_some() {
                return Err(PonteError::InvalidArgument(
                    "a replacement .fig can only be given for a .ponte document".into(),
                ));
            }
            let (document, archive) = open_source(path, None, measurer)?;
            return Ok(Opened {
                document,
                archive,
                missing: Vec::new(),
                new_export: false,
            });
        }

        let (saved, on_disk) = parse(path, &read_text(path)?)?;
        let Some(saved_source) = &saved.source else {
            if fig.is_some() {
                return Err(invalid(path, "this design did not start from a .fig, so none can be given for it"));
            }
            let mut document = Self::blank(Some(path), measurer);
            let mut archive = FigArchive::none();
            document.restore_libraries(&mut archive, path, &saved.libraries)?;
            let missing = document.apply_saved(parse_layers(saved)?, BTreeSet::new());
            document.on_disk = Some(on_disk);
            return Ok(Opened { document, archive, missing, new_export: false });
        };
        let source = match fig {
            Some(fig) => fig.to_path_buf(),
            None => path.parent().unwrap_or(Path::new("")).join(&saved_source.path),
        };
        let saved_crc32 = source_crc32(path, saved_source);
        let expected = match same_export {
            true => Some(saved_crc32?),
            false => None,
        };
        let saved_crc32 = u32::from_str_radix(&saved_source.canvas_crc32, 16).ok();
        let (mut document, mut archive) = open_source(&source, expected, measurer).map_err(|e| match e {
            PonteError::Io(e) => invalid(path, format!("cannot open {}: {e}", source.display())),
            e => e,
        })?;

        document.restore_libraries(&mut archive, path, &saved.libraries)?;
        let missing = document.apply_saved(parse_layers(saved)?, BTreeSet::new());
        document.path = Some(path.to_path_buf());
        document.on_disk = Some(on_disk);
        let new_export = document.source.as_ref().map(|s| s.canvas_crc32) != saved_crc32;
        Ok(Opened {
            document,
            archive,
            missing,
            new_export,
        })
    }

    /// Open the design `fig` with the edits in the `.ponte` file `path`, which [`Document::save`]
    /// creates if there is none yet. Edits saved for another design are refused, unless
    /// `accept_new_export` says that `fig` is a newer export of the same one. If `fig` is `path`, the
    /// file has to be there, and says itself which design it is for.
    pub fn open_with_edits(
        fig: &Path,
        path: &Path,
        accept_new_export: bool,
        measurer: Box<dyn TextMeasurer + Send + Sync>,
    ) -> Result<Opened> {
        if is_document(path) && is_same_file(fig, path) {
            let design = Self::design_of(path)?.filter(|_| accept_new_export);
            return Self::open_checked(path, design.as_deref(), !accept_new_export, measurer);
        }
        if is_document(fig) || !is_document(path) {
            return Err(PonteError::InvalidArgument(format!(
                "edits are kept in a .{DOCUMENT_EXTENSION} file, next to a .fig design"
            )));
        }
        let path = &follow_link(path);
        if fs::symlink_metadata(path).is_ok() {
            return Self::open_checked(path, Some(fig), !accept_new_export, measurer);
        }
        let mut opened = Self::open(fig, None, measurer)?;
        opened.document.path = Some(path.to_path_buf());
        Ok(opened)
    }

    /// Whether another program changed, created or removed the `.ponte` file since this document
    /// last read or wrote it.
    pub fn changed_on_disk(&self) -> Result<bool> {
        let Some(path) = &self.path else {
            return Ok(false);
        };
        let now = read_if_there(path)?.as_deref().map(fingerprint);
        Ok(match self.file_missing {
            // Its return is a change, even with the same content.
            true => now.is_some(),
            false => now != self.on_disk,
        })
    }

    /// Whether the file holds something else than this document last read or wrote there, so that
    /// saving would be refused. A removed file does not count: saving writes it again.
    pub fn changed_by_another(&self) -> Result<bool> {
        let Some(path) = &self.path else {
            return Ok(false);
        };
        Ok(read_if_there(path)?.is_some_and(|text| Some(fingerprint(&text)) != self.on_disk))
    }

    /// The `.fig` that the `.ponte` file `path` was saved for, unless it started from an empty page.
    pub fn design_of(path: &Path) -> Result<Option<PathBuf>> {
        let path = &follow_link(path);
        let (saved, _) = parse(path, &read_text(path)?)?;
        Ok(saved.source.map(|source| path.parent().unwrap_or(Path::new("")).join(source.path)))
    }

    /// Replace the edits by those in the `.ponte` file. The undo history is lost. Returns the layers
    /// whose edits do not fit the design. Nothing changes on error.
    ///
    /// If the file was removed, the edits and their history stay, [`Document::file_missing`] says
    /// so, and saving writes the file again. They also stay if it comes back as it was.
    pub fn reload(&mut self) -> Result<Vec<Guid>> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| PonteError::Unsupported("reloading a document without a file".into()))?;
        let (layers, on_disk) = match read_if_there(&path)? {
            None if self.on_disk.is_some() => {
                self.file_missing = true;
                return Ok(Vec::new());
            }
            None => (SavedLayers::default(), None),
            Some(text) if self.file_missing && Some(fingerprint(&text)) == self.on_disk => {
                self.file_missing = false;
                return Ok(Vec::new());
            }
            Some(text) => {
                let (saved, on_disk) = parse(&path, &text)?;
                let ours = self.source.as_ref().map(|s| s.canvas_crc32);
                let theirs = saved.source.as_ref().map(|s| source_crc32(&path, s)).transpose()?;
                if theirs != ours {
                    return Err(invalid(&path, "the edits now belong to another version of the design"));
                }
                for link in &saved.libraries {
                    let active = self.libraries.get(&link.session);
                    let source = path.parent().unwrap_or(Path::new("")).join(&link.path);
                    if !active.is_some_and(|a| a.link.canvas_crc32 == link.canvas_crc32 && is_same_file(&a.link.path, &source)) {
                        return Err(invalid(&path, "library attachments changed, reopen the document"));
                    }
                }
                (parse_layers(saved)?, Some(on_disk))
            }
        };
        let restored = self.reset();
        self.on_disk = on_disk;
        Ok(self.apply_saved(layers, restored))
    }

    /// Returns the layers whose edits do not fit the design.
    fn apply_saved(&mut self, saved: SavedLayers, mut touched: BTreeSet<Guid>) -> Vec<Guid> {
        let mut missing = BTreeSet::new();
        let mut placed = BTreeMap::new();
        // Older files could only record moves outside components. An unresolved move in
        // such a file must not silently start modifying a main in another export.
        let (places, blocked): (Vec<_>, Vec<_>) = saved.placed.into_iter().partition(|p| {
            saved.components || (self.component_around(p.parent).is_none() && !self.was_inside_main(p.guid))
        });
        missing.extend(blocked.iter().map(|p| p.guid));
        self.orphan_places.extend(blocked);
        let places = self.parents_first(places);
        let mut lifted = self.lift(&places);
        for place in places {
            if self.place(&place, &mut lifted, &saved.deleted).is_ok() {
                touched.extend([place.guid, place.parent]);
                placed.insert(place.guid, place);
            } else {
                missing.insert(place.guid);
                self.orphan_places.push(place);
            }
        }
        self.leave_old_parents(placed.keys());
        for guid in placed.keys() {
            if !self.is_created(guid) {
                self.rebind(*guid);
            }
        }
        // A layer that the design does not have either is no loss, but it may come back.
        let (allowed, protected): (BTreeSet<_>, BTreeSet<_>) = saved.deleted.iter().copied()
            .partition(|g| saved.components || !self.was_inside_main(*g));
        self.orphan_deletions = self.delete_saved(allowed);
        self.orphan_deletions.extend(protected);
        self.deleted_before = &saved.deleted - &self.orphan_deletions;
        // What went with a layer around it was not deleted itself, and has to come back with a design
        // where it is somewhere else.
        let is_gone = |g: &Guid| {
            (self.fig.get_node(g).is_none() || self.is_kept(g)) && !saved.deleted.contains(g)
        };
        let gone: Vec<Guid> = placed.keys().copied().filter(is_gone).collect();
        self.absent = self.orphan_places.iter().map(|p| p.guid).filter(is_gone).chain(gone.iter().copied()).collect();
        self.orphan_places.extend(gone.iter().filter_map(|g| placed.remove(g)));
        missing.extend(gone);
        self.missing_component_edits = saved.components && (!self.orphan_places.is_empty() || !self.orphan_deletions.is_empty());
        missing.extend(self.orphan_deletions.iter().filter(|g| self.fig.get_node(g).is_some()));
        let own_sizes: Vec<Guid> = saved.patches.iter().filter(|(_, p)| p.own_size).map(|(g, _)| *g).collect();
        for (guid, mut patch) in saved.patches {
            if self.libraries.contains_key(&guid.session_id) {
                missing.insert(guid);
                continue;
            }
            if placed.contains_key(&guid) {
                (patch.x, patch.y) = (None, None);
            }
            match self.node_mut(guid) {
                Some(node) => patch.apply(node),
                None => {
                    missing.insert(guid);
                    self.orphans.insert(guid, patch);
                }
            }
        }
        // Another export can have another size.
        self.own_sizes = own_sizes.into_iter().filter(|g| self.may_have_own_size(g)).collect();
        // Those that lost a layer are among them.
        touched.extend(self.base.keys());
        self.refresh_layers(touched);
        missing.into_iter().collect()
    }

    /// Save to `path`, which must end in `.ponte`. An existing file is only replaced when the
    /// document was opened from it or saved to it before, and nobody changed it since.
    pub fn save(&mut self, path: &Path) -> Result<()> {
        if !is_document(path) {
            return Err(PonteError::InvalidArgument(format!(
                "{}: the file name must end in .{DOCUMENT_EXTENSION}",
                path.display()
            )));
        }
        // A link stays, and what it points at is replaced.
        let path = &follow_link(path);
        // Held until the file is replaced.
        let _lock = lock_folder(path)?;
        if self.path.as_deref() != Some(path) {
            if fs::symlink_metadata(path).is_ok() {
                return Err(PonteError::InvalidArgument(format!(
                    "{} already exists",
                    path.display()
                )));
            }
        } else if fs::symlink_metadata(path).is_ok()
            && Some(fingerprint(&read_text(path)?)) != self.on_disk
        {
            return Err(invalid(
                path,
                "the file changed on disk; move it aside to save, or open it again",
            ));
        }
        let source = match &self.source {
            Some(source) => Some(SavedSource {
                path: relative_to(path, &source.path)?,
                canvas_crc32: format!("{:08x}", source.canvas_crc32),
            }),
            None if self.blank => None,
            None => return Err(PonteError::Unsupported("saving a design that has no .fig file".into())),
        };

        let mut placed = self.placed_layers();
        let known: BTreeSet<Guid> = placed.iter().map(|p| p.guid).collect();
        let named: BTreeSet<Guid> = placed.iter().filter(|p| p.name.is_some()).map(|p| p.guid).collect();
        let mut layers = self.orphans.clone();
        for (guid, base) in &self.base {
            if let Some(node) = self.get_node(guid) {
                let mut patch = NodePatch::between(base, node, self.new_order(base, node));
                if known.contains(guid) {
                    (patch.x, patch.y) = (None, None);
                }
                if named.contains(guid) {
                    patch.name = None;
                }
                patch.own_size = self.own_sizes.contains(guid);
                if !patch.is_empty() {
                    layers.insert(*guid, patch);
                }
            }
        }
        let mut deleted = self.deleted_layers();
        let edits_main = placed.iter().any(|p| self.component_around(p.parent).is_some() || self.was_inside_main(p.guid))
            || deleted.iter().any(|g| self.was_inside_main(*g));
        let is_known = |g: &Guid| known.contains(g) || deleted.contains(g);
        placed.extend(self.orphan_places.iter().filter(|p| !is_known(&p.guid)).cloned());
        deleted.extend(&self.orphan_deletions);
        let mut libraries = Vec::new();
        for (&session, library) in &self.libraries {
            if placed.iter().any(|p| p.component.is_some_and(|c| c.session_id == session)) {
                let mut link = library.link.clone();
                link.path = relative_to(path, &link.path)?;
                libraries.push(link);
            }
        }
        let version = if edits_main || self.missing_component_edits || placed.iter().any(|p| p.component.is_some()) {
            VERSION
        } else if placed.iter().any(SavedPlace::is_around_others) || layers.values().any(NodePatch::has_looks) {
            VERSION_WITH_GROUPS
        } else if layers.values().any(NodePatch::has_settings) {
            VERSION_WITH_SETTINGS
        } else if source.is_none() {
            VERSION_WITHOUT_FIG
        } else if !placed.is_empty() || !deleted.is_empty() {
            VERSION_WITH_LAYERS
        } else {
            VERSION_WITHOUT_LAYERS
        };
        let saved = SavedDocument {
            format: FORMAT.into(),
            version,
            source,
            libraries,
            layers: layers.into_values().collect(),
            placed,
            deleted: deleted.iter().map(Guid::to_string).collect(),
        };
        let mut text = serde_json::to_string_pretty(&saved)?;
        text.push('\n');
        if text.len() as u64 > MAX_SAVED_BYTES {
            return Err(PonteError::LimitExceeded(format!(
                "{}: the edits are larger than {} MB, which a checkpoint cannot keep",
                path.display(),
                MAX_SAVED_BYTES / 1024 / 1024
            )));
        }
        // Never replace a file by one that cannot be opened again.
        parse(path, &text)?;
        replace_file(path, text.as_bytes())?;
        self.is_at(path);
        self.on_disk = Some(fingerprint(&text));
        self.mark_saved();
        Ok(())
    }

    /// Where to save: the current file, or a free name next to the `.fig`. A design without either
    /// needs a name first.
    pub fn default_path(&self) -> Option<PathBuf> {
        if self.path.is_some() {
            return self.path.clone();
        }
        let fig = &self.source.as_ref()?.path;
        let stem = fig.file_stem()?.to_string_lossy().into_owned();
        (1..1000)
            .map(|n| match n {
                1 => format!("{stem}.{DOCUMENT_EXTENSION}"),
                n => format!("{stem}-{n}.{DOCUMENT_EXTENSION}"),
            })
            .map(|name| fig.with_file_name(name))
            .find(|p| fs::symlink_metadata(p).is_err())
    }
}

/// The file that a link points at, so that it can be replaced without replacing the link. Other
/// paths, and links that lead nowhere, stay as they are.
pub fn follow_link(path: &Path) -> PathBuf {
    let is_link = fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    match is_link.then(|| fs::canonicalize(path)) {
        Some(Ok(target)) => target,
        _ => path.to_path_buf(),
    }
}

/// Whether two paths lead to the same place, however they are written.
fn is_same_file(a: &Path, b: &Path) -> bool {
    let whole = |path: &Path| fs::canonicalize(path).or_else(|_| std::path::absolute(path)).ok();
    whole(a).is_some_and(|a| whole(b) == Some(a))
}

const DESIGN_CHANGED: &str = "the design changed since the edits were saved";

/// Whether opening failed because the design was exported again, which [`Document::open`] accepts
/// when the design is named.
pub fn is_design_changed(error: &PonteError) -> bool {
    matches!(error, PonteError::Document(why) if why.ends_with(DESIGN_CHANGED))
}

fn open_source(
    path: &Path,
    expected_crc32: Option<u32>,
    measurer: Box<dyn TextMeasurer + Send + Sync>,
) -> Result<(Document, FigArchive)> {
    // Check the revision before decoding anything.
    let canvas_crc32 = FigArchive::open(path)?.canvas_crc32()?;
    if expected_crc32.is_some_and(|e| e != canvas_crc32) {
        return Err(invalid(path, DESIGN_CHANGED));
    }
    let (fig, archive) = FigDocument::open_with_archive(path)?;
    let mut document = Document::new(fig, measurer);
    document.source = Some(Source {
        path: fs::canonicalize(path)?,
        canvas_crc32,
    });
    Ok((document, archive))
}

/// Tells whether a file still holds what was last read from or written to it.
fn fingerprint(text: &str) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(text)
}

fn read_text(path: &Path) -> Result<String> {
    let mut text = String::new();
    File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(PonteError::LimitExceeded(format!(
            "{} exceeds {MAX_FILE_BYTES} bytes",
            path.display()
        )));
    }
    Ok(text)
}

/// Every number is read into an `f32` or smaller. One that does not fit would turn into infinity
/// and then silently into zero.
fn check_numbers(value: &serde_json::Value) -> std::result::Result<(), String> {
    use serde_json::Value;
    match value {
        Value::Number(n) if n.as_f64().is_some_and(|v| !(v as f32).is_finite()) => {
            Err(format!("the number {n} is out of range"))
        }
        Value::Array(items) => items.iter().try_for_each(check_numbers),
        Value::Object(fields) => fields.values().try_for_each(check_numbers),
        _ => Ok(()),
    }
}

fn read_if_there(path: &Path) -> Result<Option<String>> {
    match read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(PonteError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn parse_layers(saved: SavedDocument) -> Result<SavedLayers> {
    Ok(SavedLayers {
        components: saved.version >= VERSION,
        patches: saved.layers.into_iter().map(|p| Ok((p.guid.parse()?, p))).collect::<Result<_>>()?,
        placed: saved.placed,
        deleted: saved.deleted.iter().map(|g| g.parse()).collect::<Result<_>>()?,
    })
}

fn source_crc32(path: &Path, source: &SavedSource) -> Result<u32> {
    u32::from_str_radix(&source.canvas_crc32, 16)
        .map_err(|_| invalid(path, "the source checksum is malformed"))
}

fn parse(path: &Path, text: &str) -> Result<(SavedDocument, u64)> {
    let header: Header = serde_json::from_str(text).map_err(|e| invalid(path, e))?;
    if header.format != FORMAT {
        return Err(invalid(path, "not a Ponte document"));
    }
    if !(VERSION_WITHOUT_LAYERS..=VERSION).contains(&header.version) {
        return Err(invalid(
            path,
            format!("version {} needs a newer Ponte", header.version),
        ));
    }
    let value = serde_json::from_str(text).map_err(|e| invalid(path, e))?;
    check_numbers(&value).map_err(|why| invalid(path, why))?;
    let saved: SavedDocument = serde_json::from_str(text).map_err(|e| invalid(path, e))?;
    let has_layers = !saved.placed.is_empty() || !saved.deleted.is_empty();
    if header.version < VERSION_WITH_LAYERS && has_layers {
        return Err(invalid(path, format!("created and deleted layers need version {VERSION_WITH_LAYERS}")));
    }
    if header.version < VERSION_WITH_SETTINGS && saved.source.is_none() != (header.version == VERSION_WITHOUT_FIG) {
        let why = format!("version {VERSION_WITHOUT_FIG} is for designs without a .fig, and older ones need one");
        return Err(invalid(path, why));
    }
    if header.version < VERSION_WITH_SETTINGS && saved.layers.iter().any(NodePatch::has_settings) {
        let why = format!("names, strokes, clipping and text styles need version {VERSION_WITH_SETTINGS}");
        return Err(invalid(path, why));
    }
    let is_new = saved.placed.iter().any(SavedPlace::is_around_others) || saved.layers.iter().any(NodePatch::has_looks);
    if header.version < VERSION_WITH_GROUPS && is_new {
        let why = format!("new groups and boolean shapes, turns, effects and copies with a size of their own need version {VERSION_WITH_GROUPS}");
        return Err(invalid(path, why));
    }
    if (header.version < VERSION && !saved.libraries.is_empty()) || saved.libraries.len() > crate::library::LIMIT {
        return Err(invalid(path, "library links require version 6 and at most 16 libraries"));
    }
    for link in &saved.libraries {
        if !saved.placed.iter().any(|p| p.component.is_some_and(|g| g.session_id == link.session)) {
            return Err(invalid(path, "unused library link"));
        }
    }
    if saved.placed.iter().any(|p| p.component.is_some()) {
        if header.version < VERSION || (saved.source.is_none() && saved.libraries.is_empty()) {
            return Err(invalid(path, "placed components need version 6 or later and a design or library"));
        }
        for p in saved.placed.iter().filter(|p| p.component.is_some()) {
            if p.kind.is_some() || p.copy_of.is_some() || p.name.is_some()
                || ![p.x, p.y].iter().all(|v| v.is_some_and(|v| v.abs() <= ponte_core::MAX_LENGTH)) {
                return Err(invalid(path, "invalid component placement"));
            }
        }
    }
    if saved.placed.iter().any(|p| p.kind.is_some() && p.copy_of.is_some()) {
        return Err(invalid(path, "a layer is both new and a copy"));
    }
    Ok((saved, fingerprint(text)))
}

/// `target` as seen from the directory of `document`. Absolute if they share no root.
fn relative_to(document: &Path, target: &Path) -> Result<PathBuf> {
    let dir = fs::canonicalize(folder_of(document))?;
    let shared = dir
        .components()
        .zip(target.components())
        .take_while(|(a, b)| a == b)
        .count();
    if shared == 0 {
        return Ok(target.to_path_buf());
    }
    let up = dir.components().skip(shared).map(|_| Component::ParentDir);
    Ok(up.chain(target.components().skip(shared)).collect())
}

fn folder_of(path: &Path) -> &Path {
    match path.parent() {
        Some(d) if d != Path::new("") => d,
        _ => Path::new("."),
    }
}

/// Write next to `path` first, so that a crash or a full disk cannot damage the existing file.
fn replace_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let name = path.file_name().unwrap_or(OsStr::new("document"));
    // Random, so that a file left behind by a crash does not stand in the way.
    let mut temporary = OsStr::new(".").to_os_string();
    temporary.push(name);
    temporary.push(format!(".{:016x}.tmp", RandomState::new().hash_one(std::process::id())));
    let temporary = path.with_file_name(temporary);
    let permissions = fs::metadata(path).ok().map(|m| m.permissions());
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .and_then(|mut file| {
            // Who could read the file before can read it now, and nobody else.
            if let Some(permissions) = permissions {
                file.set_permissions(permissions)?;
            }
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, path)
        });
    if let Err(e) = written {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            let _ = fs::remove_file(&temporary);
        }
        return Err(e.into());
    }
    Ok(())
}
