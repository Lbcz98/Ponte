//! Which state of the design the code has.
//!
//! The code follows a design only as far as someone wrote it there, so each write is kept with the
//! values that the code has after it. The note belongs to the checkpoint of the write: the app, the
//! tools for agents and the command line share it, and a write that is taken back takes it along.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use ponte_code::source::{NewFile, Value};
use ponte_core::{CornerRadii, DesignNode, Guid, Paint, PonteError, Result};
use ponte_git::fingerprint;
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

/// Tells designs apart. Layers of two files can have the same ids.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DesignId {
    /// The key that Figma gave the file. A copy of the file on disk has it, too.
    key: Option<String>,
    path: String,
}

impl DesignId {
    pub fn new(key: Option<&str>, path: &str) -> Self {
        let absolute = Path::new(path).canonicalize().or_else(|_| std::path::absolute(path));
        let path = absolute.map_or(path.into(), |p| p.to_string_lossy().into_owned());
        Self { key: key.filter(|key| !key.is_empty()).map(Into::into), path }
    }

    fn is_same(&self, other: &Self) -> bool {
        match (&self.key, &other.key) {
            (Some(a), Some(b)) => a == b,
            _ => self.path == other.path,
        }
    }
}

/// Values of a layer that the code has.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Values {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fills: Option<Vec<Paint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    corner_radii: Option<CornerRadii>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    padding: Option<[f32; 4]>,
}

impl Values {
    fn of(value: Value, node: &DesignNode) -> Self {
        let mut one = Self::default();
        match value {
            Value::Text => one.text = node.text.clone(),
            Value::TextColor | Value::Fill => one.fills = Some(node.fills.clone()),
            Value::CornerRadius => one.corner_radii = Some(node.corner_radii),
            Value::Padding => one.padding = node.auto_layout.as_ref().map(|al| al.padding),
            Value::Opacity | Value::Width | Value::Height | Value::Spacing => {}
        }
        one
    }

    fn has(&self, value: Value) -> bool {
        match value {
            Value::Text => self.text.is_some(),
            // A layer has only one of the two.
            Value::TextColor | Value::Fill => self.fills.is_some(),
            Value::CornerRadius => self.corner_radii.is_some(),
            Value::Padding => self.padding.is_some(),
            Value::Opacity | Value::Width | Value::Height | Value::Spacing => false,
        }
    }

    fn set(&self, node: &mut DesignNode) {
        if self.text.is_some() {
            node.text.clone_from(&self.text);
        }
        if let Some(fills) = &self.fills {
            node.fills.clone_from(fills);
        }
        if let Some(radii) = self.corner_radii {
            node.corner_radii = radii;
        }
        if let (Some(padding), Some(al)) = (self.padding, &mut node.auto_layout) {
            al.padding = padding;
        }
    }
}

/// One value that the code has after a write.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Written {
    guid: Guid,
    /// It was asked for, and did not only change along with another layer.
    is_asked: bool,
    /// The files that set it. None if the code had it already.
    files: Vec<String>,
    values: Values,
}

impl Written {
    pub fn new(guid: Guid, value: Value, node: &DesignNode, is_asked: bool, files: Vec<String>) -> Self {
        Self { guid, is_asked, files, values: Values::of(value, node) }
    }
}

/// A file before and after a write.
#[derive(Debug, Serialize, Deserialize)]
struct FileNote {
    path: String,
    before: String,
    after: String,
}

#[derive(Serialize, Deserialize)]
struct Note {
    version: u32,
    design: DesignId,
    files: Vec<FileNote>,
    written: Vec<Written>,
}

/// What to keep with a write.
pub(crate) fn note(design: &DesignId, files: &[NewFile], written: &[Written]) -> Result<String> {
    let print = |text: &str| fingerprint(text.as_bytes());
    let files = files.iter().map(|f| FileNote { path: f.path.clone(), before: print(&f.before), after: print(&f.after) });
    let note = Note { version: VERSION, design: design.clone(), files: files.collect(), written: written.to_vec() };
    Ok(serde_json::to_string(&note)?)
}

/// What the code has of one design, as far as it was written there.
#[derive(Debug, Default)]
pub(crate) struct Known {
    layers: HashMap<Guid, Vec<(bool, Values)>>,
    /// What was written to a file and is still there, the oldest first.
    written: Vec<Written>,
    /// The same for what was taken back. The latest of those can have been in the wrong place.
    taken_back: Vec<Written>,
    root: PathBuf,
}

/// Where a value was written to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WrittenTo<'a> {
    pub files: &'a [String],
    /// If the write is not there any more, how early it was among those.
    pub taken_back: Option<usize>,
}

impl Known {
    /// From the notes of all writes in the folder `root`, the oldest first.
    pub fn read(notes: &[ponte_git::Note], design: &DesignId, root: &Path) -> Result<Self> {
        let read = |note: &ponte_git::Note| match serde_json::from_str::<Note>(&note.text) {
            Ok(read) if read.version == VERSION => Ok((read, note.is_undone)),
            _ => Err(PonteError::Unsupported("another version of Ponte wrote in this folder: use the newest one".into())),
        };
        let notes: Vec<(Note, bool)> = notes.iter().map(read).collect::<Result<_>>()?;
        let gone = gone(&notes, root);
        let mut known = Self { root: root.into(), ..Self::default() };
        for (index, (note, _)) in notes.iter().enumerate().filter(|(_, (note, _))| note.design.is_same(design)) {
            let is_gone = |path: &String| gone.contains(&(path.as_str(), index));
            let is_all_gone = note.files.iter().all(|f| is_gone(&f.path));
            for one in &note.written {
                let is_there = !is_all_gone && !one.files.iter().any(is_gone);
                if is_there {
                    known.layers.entry(one.guid).or_default().push((one.is_asked, one.values.clone()));
                }
                if !one.files.is_empty() {
                    if is_there { &mut known.written } else { &mut known.taken_back }.push(one.clone());
                }
            }
        }
        Ok(known)
    }

    /// Where a value was last written to. If every write of it was taken back, that is the first one.
    /// `None` if all of its files were removed or renamed.
    pub fn written_to(&self, guid: Guid, value: Value) -> Option<WrittenTo<'_>> {
        let is_it = |one: &Written| one.guid == guid && one.values.has(value);
        let there = self.written.iter().rev().find(|one| is_it(one));
        let place = there.map(|one| WrittenTo { files: &one.files, taken_back: None }).or_else(|| {
            let index = self.taken_back.iter().position(is_it)?;
            Some(WrittenTo { files: &self.taken_back[index].files, taken_back: Some(index) })
        })?;
        place.files.iter().any(|file| self.root.join(file).exists()).then_some(place)
    }

    pub fn layers(&self) -> impl Iterator<Item = &Guid> {
        self.layers.keys()
    }

    /// A layer as the code has it. `before` is how it was before all edits. Without the values that
    /// only changed along with another layer, if they are not wanted.
    pub fn as_written(&self, before: &DesignNode, now: &DesignNode, with_others: bool) -> DesignNode {
        let mut node = before.clone();
        for (is_asked, values) in self.layers.get(&now.guid).into_iter().flatten() {
            if *is_asked || with_others {
                values.set(&mut node);
            } else {
                // Nobody asked for the value that the code has now, so it is not an edit.
                let kept = Values {
                    text: values.text.as_ref().and(now.text.clone()),
                    fills: values.fills.as_ref().map(|_| now.fills.clone()),
                    corner_radii: values.corner_radii.map(|_| now.corner_radii),
                    padding: values.padding.and(now.auto_layout.as_ref().map(|al| al.padding)),
                };
                kept.set(&mut node);
            }
        }
        node
    }
}

/// Which writes are not in a file, by its path and their index in `notes`. Files can also be brought
/// back without Ponte, such as with the project's own git, so what is in them decides. `notes` say
/// whether Ponte took the write back.
fn gone<'n>(notes: &'n [(Note, bool)], root: &Path) -> BTreeSet<(&'n str, usize)> {
    let mut writes: BTreeMap<&str, Vec<(usize, &FileNote)>> = BTreeMap::new();
    for (index, (note, _)) in notes.iter().enumerate() {
        note.files.iter().for_each(|file| writes.entry(&file.path).or_default().push((index, file)));
    }
    let mut gone = BTreeSet::new();
    for (path, mut writes) in writes {
        let now = std::fs::read(root.join(path)).map(|text| fingerprint(&text)).unwrap_or_default();
        // From the file as it is, back to what each write has found.
        let mut text = now.as_str();
        while let Some(last) = writes.len().checked_sub(1) {
            let known = writes.iter().rposition(|(_, file)| file.after == text || file.before == text);
            let at = known.unwrap_or(last);
            // Someone may also have worked on the file. Then the latest write counts as still there.
            let is_there = known.map_or(!notes[writes[at].0].1, |at| writes[at].1.after == text);
            gone.extend(writes[at + usize::from(is_there)..].iter().map(|(index, _)| (path, *index)));
            if is_there {
                text = &writes[at].1.before;
            }
            writes.truncate(at);
        }
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_design_is_known_by_its_key_or_else_by_its_place() {
        let id = |key: Option<&str>, path: &str| DesignId::new(key, path);
        assert!(id(Some("k"), "a.fig").is_same(&id(Some("k"), "b.fig")));
        assert!(!id(Some("k"), "a.fig").is_same(&id(Some("l"), "a.fig")));
        assert!(id(None, "a.fig").is_same(&id(Some("k"), "./a.fig")));
        assert!(!id(Some(""), "a.fig").is_same(&id(Some(""), "b.fig")));
    }

    #[test]
    fn notes_of_another_version_are_not_passed_over() {
        let design = DesignId::new(None, "a.fig");
        let good = note(&design, &[], &[]).unwrap();
        let told = |text| ponte_git::Note { text, is_undone: false };
        let root = Path::new("/nowhere");
        assert!(Known::read(&[told(good.clone())], &design, root).is_ok());
        for bad in [good.replace("\"version\":1", "\"version\":2"), "{}".into()] {
            let why = Known::read(&[told(bad)], &design, root).unwrap_err().to_string();
            assert!(why.contains("another version of Ponte"), "{why}");
        }
    }

    /// `writes` are texts before and after, and whether Ponte took it back. `there` are those that count.
    #[test]
    fn the_file_tells_which_writes_are_there() {
        let dir = std::env::temp_dir().join(format!("ponte-sync-gone-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let print = |text: &str| fingerprint(text.as_bytes());
        type Case<'a> = (&'a str, &'a [(&'a str, &'a str, bool)], &'a [usize]);
        let cases: [Case<'_>; 9] = [
            ("b", &[("a", "b", false)], &[0]),
            ("a", &[("a", "b", false)], &[]),
            // Someone worked on it.
            ("x", &[("a", "b", false), ("b", "c", false)], &[0, 1]),
            ("c", &[("a", "b", false), ("x", "c", false)], &[0, 1]),
            ("x", &[("a", "b", true)], &[]),
            // Brought back by one step, and written again after that.
            ("b", &[("a", "b", false), ("b", "c", false)], &[0]),
            ("c", &[("a", "b", false), ("a", "c", false)], &[1]),
            // Brought back before an older one was undone.
            ("a", &[("a", "b", true), ("b", "c", false)], &[]),
            // Undone, and brought back again.
            ("b", &[("a", "b", true)], &[0]),
        ];
        for (now, writes, there) in cases {
            std::fs::write(dir.join("a.css"), now).unwrap();
            let one = |(before, after, is_undone): &(&str, &str, bool)| {
                let files = vec![FileNote { path: "a.css".into(), before: print(before), after: print(after) }];
                (Note { version: VERSION, design: DesignId::default(), files, written: Vec::new() }, *is_undone)
            };
            let notes: Vec<_> = writes.iter().map(one).collect();
            let gone = gone(&notes, &dir);
            let left: Vec<usize> = (0..notes.len()).filter(|index| !gone.contains(&("a.css", *index))).collect();
            assert_eq!(left, there, "{now}: {writes:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn values_that_the_code_had_already_go_with_their_write() {
        let dir = std::env::temp_dir().join(format!("ponte-sync-same-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let design = DesignId::new(None, "a.fig");
        let node = DesignNode::empty(Guid::new(1, 2), "FRAME");
        let print = |text: &str| fingerprint(text.as_bytes());
        let note = Note {
            version: VERSION,
            design: design.clone(),
            files: vec![FileNote { path: "a.css".into(), before: print("a"), after: print("b") }],
            written: vec![Written::new(node.guid, Value::CornerRadius, &node, true, Vec::new())],
        };
        let notes = [ponte_git::Note { text: serde_json::to_string(&note).unwrap(), is_undone: false }];
        // Without the file, it may have moved.
        for (now, is_known) in [(Some("b"), true), (Some("a"), false), (None, true)] {
            let _ = std::fs::remove_file(dir.join("a.css"));
            now.map_or(Ok(()), |now| std::fs::write(dir.join("a.css"), now)).unwrap();
            assert_eq!(Known::read(&notes, &design, &dir).unwrap().layers().count() == 1, is_known, "{now:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
