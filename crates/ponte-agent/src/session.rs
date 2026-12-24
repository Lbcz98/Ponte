use std::collections::{BTreeSet, HashSet, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};

use ponte_code::DesignSystemWorkspace;
use ponte_core::{guid_as_text, printable, DesignNode, Edit, Guid, PonteError, Result};
use ponte_doc::{Document, MAX_UNDO_STEPS};
use ponte_git::{Checkpoint, Checkpoints};
use ponte_lint::{lint_edit, lint_geometry, Finding, GeometryOptions, Severity, TextFit};
use serde::Serialize;

pub const MAX_EDITS: usize = 100;
/// Longest lists in a [`Review`]. The counts next to them are always complete.
pub const MAX_FINDINGS: usize = 40;
pub const MAX_LAYERS: usize = 40;
const MAX_PROPOSALS: usize = 20;
const MAX_REASON_CHARS: usize = 200;

/// The edits an agent makes to one document, which is passed to every call.
pub struct Session {
    file: PathBuf,
    checkpoints: Checkpoints,
    /// Goes up whenever the design changes, which makes earlier proposals out of date.
    revision: u64,
    next_id: u64,
    /// Sets this session's proposal ids apart from those of an earlier one.
    id_suffix: u32,
    proposals: VecDeque<Proposal>,
    /// Each applied proposal and how many undo steps it took, oldest first.
    applied: Vec<(String, usize)>,
}

struct Proposal {
    id: String,
    revision: u64,
    edits: Vec<Edit>,
    reason: String,
}

/// What a proposal would do.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Review {
    /// Missing when the proposal cannot be applied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<String>,
    pub can_apply: bool,
    /// Edits that have something to report. The others are fine.
    pub edits: Vec<EditReview>,
    /// Layout problems that are not there now.
    pub layout_findings: Vec<Finding>,
    pub layout_findings_total: usize,
    /// Layers that would change, including those that auto-layout moves.
    pub layers: Vec<LayerChange>,
    pub layers_total: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EditReview {
    /// Position in the list of edits, from 0.
    pub index: usize,
    pub findings: Vec<Finding>,
    /// Why the edit cannot be made, when no finding says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A position in the parent, and a size.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayerChange {
    #[serde(serialize_with = "guid_as_text")]
    pub guid: Guid,
    pub before: Bounds,
    /// Missing when only something else changed, such as the color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Bounds>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Applied {
    pub saved_to: PathBuf,
    pub layers_changed: usize,
    /// The `.ponte` file from just before.
    pub checkpoint: Checkpoint,
    /// The file had been removed, and was written again with all edits, not only these.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restored_missing_file: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Undone {
    pub saved_to: PathBuf,
    pub checkpoint: Checkpoint,
    /// Applied proposals that can still be undone.
    pub remaining: usize,
    /// The file had been removed, and was written again with all remaining edits.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restored_missing_file: bool,
}

impl Session {
    /// `file` is the `.ponte` file of the document, and `store` the folder for checkpoints.
    pub fn new(file: &Path, store: &Path) -> Result<Self> {
        let file = std::path::absolute(file)?;
        let folder = file
            .parent()
            .ok_or_else(|| PonteError::InvalidArgument(format!("{}: not a file", file.display())))?;
        Ok(Self {
            checkpoints: Checkpoints::open(folder, store)?,
            file,
            revision: 0,
            next_id: 1,
            id_suffix: RandomState::new().hash_one(std::process::id()) as u32,
            proposals: VecDeque::new(),
            applied: Vec::new(),
        })
    }

    /// Follow changes that another program, such as the desktop app, made to the file. Returns
    /// whether the edits were replaced. A removed file replaces nothing: the next save writes it
    /// again.
    pub fn sync(&mut self, doc: &mut Document) -> Result<bool> {
        if !doc.changed_on_disk()? {
            return Ok(false);
        }
        let replaced = doc.times_replaced();
        doc.reload()?;
        if doc.times_replaced() == replaced {
            return Ok(false);
        }
        self.design_changed();
        self.applied.clear();
        Ok(true)
    }

    /// Go back to what the file holds, after a panic left the document in an unknown state.
    pub fn recover(&mut self, doc: &mut Document) -> Result<()> {
        self.design_changed();
        self.applied.clear();
        self.proposals.clear();
        doc.reload().map(drop)
    }

    /// Try the edits in order, check the result, and leave the document as it was. `fit` measures
    /// text, see [`lint_geometry`].
    pub fn propose(
        &mut self,
        doc: &mut Document,
        ws: &DesignSystemWorkspace,
        edits: Vec<Edit>,
        reason: &str,
        fit: TextFit<'_>,
    ) -> Result<Review> {
        self.sync(doc)?;

        let mut review = review(doc, ws, &edits, fit)?;
        review.proposal_id = review.can_apply.then(|| self.remember(edits, reason));
        Ok(review)
    }

    /// Make the edits of a proposal and save them, after a checkpoint of the file. On error, the
    /// document and the file stay as they were.
    pub fn apply(&mut self, doc: &mut Document, proposal_id: &str) -> Result<Applied> {
        self.sync(doc)?;
        let proposal = self
            .proposals
            .iter()
            .find(|p| p.id == proposal_id)
            .ok_or_else(|| {
                PonteError::InvalidArgument(format!("there is no proposal '{proposal_id}'"))
            })?;
        if proposal.revision != self.revision {
            return Err(PonteError::InvalidArgument(format!(
                "the design changed after proposal '{proposal_id}' was checked: propose the edits again"
            )));
        }
        let checkpoint = self.checkpoint(&format!("Before agent edit: {}", proposal.reason))?;
        let restored_missing_file = doc.file_missing();
        let mut steps = 0;
        let mut result = Ok(());
        for edit in &proposal.edits {
            match doc.edit(edit) {
                Ok(changed) => steps += usize::from(changed),
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        if let Err(e) = result.and_then(|()| doc.save(&self.file)) {
            for _ in 0..steps {
                doc.undo();
            }
            return Err(e);
        }
        let layers_changed = doc.changed_layers(steps).len();
        self.design_changed();
        self.applied.push((proposal_id.to_string(), steps));
        // Trying a proposal can push the oldest steps out of the history.
        while self.applied.iter().map(|a| a.1).sum::<usize>() > MAX_UNDO_STEPS - MAX_EDITS {
            self.applied.remove(0);
        }
        Ok(Applied {
            saved_to: self.file.clone(),
            layers_changed,
            checkpoint,
            restored_missing_file,
        })
    }

    /// Take back the latest applied proposal, unless the file was changed by someone else since.
    /// With `expected`, only if that is the proposal.
    pub fn undo(&mut self, doc: &mut Document, expected: Option<&str>) -> Result<Undone> {
        let reloaded = self.sync(doc)?;
        if let (Some(expected), Some((latest, _))) = (expected, self.applied.last())
            && expected != latest
        {
            return Err(PonteError::InvalidArgument(format!(
                "cannot undo '{expected}': the latest applied proposal is '{latest}'"
            )));
        }
        let Some(&(_, steps)) = self.applied.last() else {
            let why = if reloaded {
                "the file was changed by another program, so its latest state is not the agent's"
            } else {
                "nothing was applied since the server started or the file last changed"
            };
            return Err(PonteError::InvalidArgument(format!(
                "cannot undo: {why}. `ponte checkpoint list` shows the earlier states"
            )));
        };
        let checkpoint = self.checkpoint("Before undoing an agent edit")?;
        let restored_missing_file = doc.file_missing();
        for _ in 0..steps {
            doc.undo();
        }
        if let Err(e) = doc.save(&self.file) {
            for _ in 0..steps {
                doc.redo();
            }
            return Err(e);
        }
        self.applied.pop();
        self.design_changed();
        Ok(Undone {
            saved_to: self.file.clone(),
            checkpoint,
            remaining: self.applied.len(),
            restored_missing_file,
        })
    }

    fn checkpoint(&self, message: &str) -> Result<Checkpoint> {
        Ok(self.checkpoints.create(&[&self.file], message)?.0)
    }

    fn design_changed(&mut self) {
        self.revision += 1;
    }

    fn remember(&mut self, edits: Vec<Edit>, reason: &str) -> String {
        let id = format!("p{}-{:08x}", self.next_id, self.id_suffix);
        self.next_id += 1;
        if self.proposals.len() == MAX_PROPOSALS {
            self.proposals.pop_front();
        }
        let reason: String = printable(reason).chars().take(MAX_REASON_CHARS).collect();
        self.proposals.push_back(Proposal {
            id: id.clone(),
            revision: self.revision,
            edits,
            reason: if reason.is_empty() { id.clone() } else { reason },
        });
        id
    }
}

/// Try the edits in order and check the result. The document stays as it was. The review has no
/// `proposal_id`.
pub fn review(doc: &mut Document, ws: &DesignSystemWorkspace, edits: &[Edit], fit: TextFit<'_>) -> Result<Review> {
    if edits.is_empty() || edits.len() > MAX_EDITS {
        return Err(PonteError::InvalidArgument(format!("a proposal has 1 to {MAX_EDITS} edits")));
    }
    let mut reviews = Vec::new();
    let (changed, pages, after, mut layout_findings) = doc.attempt(|doc| {
        let mut steps = 0;
        for (index, edit) in edits.iter().enumerate() {
            let findings = lint_edit(edit, |g| doc.get_node(g), |n| doc.layout_of(n), ws);
            let mut error = None;
            // The edits after a broken one are still checked, as far as possible.
            if !findings.iter().any(|f| f.severity == Severity::Error) {
                match doc.edit(edit) {
                    Ok(changed) => steps += usize::from(changed),
                    Err(e) => error = Some(e.to_string()),
                }
            }
            if !findings.is_empty() || error.is_some() {
                reviews.push(EditReview { index, findings, error });
            }
        }
        let changed = doc.changed_layers(steps);
        let pages: BTreeSet<Guid> = changed.iter().filter_map(|g| page_of(doc, *g)).collect();
        let after: Vec<_> = changed.iter().filter_map(|g| doc.get_node(g).map(bounds)).collect();
        let findings = lint_pages(doc, &pages, &mut *fit);
        (changed, pages, after, findings)
    });
    let known: HashSet<Finding> = lint_pages(doc, &pages, fit).into_iter().collect();
    layout_findings.retain(|f| !known.contains(f));
    // Errors first: the list may be cut.
    layout_findings.sort_by_key(|f| f.severity);

    let is_error = |f: &Finding| f.severity == Severity::Error;
    let can_apply = !changed.is_empty()
        && !layout_findings.iter().any(is_error)
        && reviews.iter().all(|r| r.error.is_none() && !r.findings.iter().any(is_error));
    let layers = changed
        .iter()
        .filter_map(|g| doc.get_node(g))
        .zip(after)
        .take(MAX_LAYERS)
        .map(|(node, after)| {
            let before = bounds(node);
            LayerChange { guid: node.guid, before, after: (after != before).then_some(after) }
        })
        .collect();
    let layout_findings_total = layout_findings.len();
    layout_findings.truncate(MAX_FINDINGS);
    Ok(Review {
        proposal_id: None,
        can_apply,
        edits: reviews,
        layout_findings,
        layout_findings_total,
        layers,
        layers_total: changed.len(),
    })
}

fn bounds(node: &DesignNode) -> Bounds {
    Bounds {
        x: node.transform.m02,
        y: node.transform.m12,
        width: node.width,
        height: node.height,
    }
}

fn page_of(doc: &Document, guid: Guid) -> Option<Guid> {
    let mut node = doc.get_node(&guid)?;
    for _ in 0..256 {
        if node.is_page() {
            return Some(node.guid);
        }
        node = doc.get_node(&node.parent?)?;
    }
    None
}

/// Whole pages: a page's color is the background of its layers.
fn lint_pages(doc: &Document, pages: &BTreeSet<Guid>, fit: TextFit<'_>) -> Vec<Finding> {
    let options = GeometryOptions::default();
    pages
        .iter()
        .flat_map(|page| lint_geometry(*page, |g| doc.get_node(g), None, &options, fit))
        .collect()
}
