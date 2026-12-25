//! The tools that take values of the design to the source code, in the one folder that the user named.

use std::collections::VecDeque;
use std::path::PathBuf;

use ponte_code::source::NewFile;
use ponte_core::{Guid, PonteError, Result};
use ponte_doc::Document;
use ponte_fig::FigDocument;
use ponte_sync::{Design, DesignId, Edited, Folder, Planned, Scope, CHECK_IT, WRITABLE};
use serde_json::{json, Value};

const PROPOSE: &str = "ponte_propose_code_change";
const WRITE: &str = "ponte_write_code_change";
const UNDO: &str = "ponte_undo_code_change";

/// Earlier proposals are forgotten.
const MAX_PROPOSALS: usize = 20;
const MAX_LAYERS: usize = 100;
/// How many entries of each list are shown.
const MAX_SHOWN: usize = 50;
/// What is written has to be seen first, so a longer diff cannot be written.
const MAX_DIFF: usize = 30_000;

/// Where the code is, for [`crate::McpOptions`].
pub struct CodeOptions {
    /// The agent may change files in this folder, and nowhere else.
    pub folder: PathBuf,
    pub code_connect: Option<PathBuf>,
    /// The user's folder for app data by default.
    pub checkpoint_store: Option<PathBuf>,
}

pub(crate) struct CodeAccess {
    folder: Folder,
    proposals: VecDeque<Proposal>,
    next_id: u64,
    /// The checkpoints of what this server wrote and did not take back.
    written: Vec<String>,
}

struct Proposal {
    id: String,
    scope: Scope,
    name: String,
    files: Vec<NewFile>,
}

pub(crate) fn is_code_tool(name: &str) -> bool {
    [PROPOSE, WRITE, UNDO].contains(&name)
}

/// Whether a tool for source code reads the design.
pub(crate) fn needs_design(name: &str) -> bool {
    [PROPOSE, WRITE].contains(&name)
}

pub(crate) fn definitions() -> [Value; 3] {
    [
        json!({
            "name": PROPOSE,
            "description": "Work out how the source code has to change to have the values of the design: texts, colors, corners and padding. Nothing is written. Returns the diff, what each change is for, what cannot be changed and why, and a proposal_id if there is something to write. Without node_ids, it takes all edits that were made to the design. Look at 'shared' (a component that is used elsewhere changes there, too), 'is_conditional', 'dark' (the dark mode color stays), 'unsure' (it can be the code of another component) and 'no_longer_same'. Show the diff to the user before writing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "node_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": MAX_LAYERS, "description": "Take the values of these layers and of all layers in them, whether they were edited or not." },
                    "only": { "type": "boolean", "description": "Leave out the layers in node_ids' layers." },
                    "values": { "type": "array", "items": { "type": "string", "enum": WRITABLE }, "minItems": 1, "description": "With node_ids: which values. All by default." }
                }
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": WRITE,
            "description": "Write a proposal of ponte_propose_code_change to the files, after a checkpoint. Refused if the code or the design changed so that it would write something else. It never commits and runs nothing: check the result with the project's own tools.",
            "inputSchema": {
                "type": "object",
                "required": ["proposal_id"],
                "properties": { "proposal_id": { "type": "string" } }
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false }
        }),
        json!({
            "name": UNDO,
            "description": "Take back the latest ponte_write_code_change of this server. Call it again for the one before. Refused if its files were changed since.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false }
        }),
    ]
}

impl CodeAccess {
    pub fn open(options: &CodeOptions) -> Result<Self> {
        let folder = Folder::open(&options.folder, options.code_connect.as_deref(), options.checkpoint_store.as_deref())?;
        // An agent should not find out later that nothing can be written.
        folder.checkpoints()?;
        Ok(Self { folder, proposals: VecDeque::new(), next_id: 1, written: Vec::new() })
    }

    pub fn call(&mut self, doc: &Document, name: &str, args: &Value) -> Result<Value> {
        match name {
            PROPOSE => self.propose(doc, args),
            WRITE => {
                let id = args.get("proposal_id").and_then(Value::as_str);
                self.write(doc, id.ok_or_else(|| PonteError::InvalidArgument("Missing 'proposal_id'".into()))?)
            }
            _ => self.undo(),
        }
    }

    /// Without a scope, for all edits.
    fn plan(&self, doc: &Document, scope: Option<Scope>) -> Result<(Planned, Scope)> {
        let fig: &FigDocument = doc;
        let id = DesignId::new(fig.origin_file_key.as_deref(), &fig.path);
        let pages: Vec<Guid> = doc.visible_pages().iter().map(|page| page.guid).collect();
        let (get, created) = (|guid: &Guid| doc.get_node(guid), doc.created_layers());
        let design = Design { id: &id, pages: &pages, get: &get, edited: &doc.edited_layers(), created };
        let scope = scope.map_or_else(|| self.folder.edited(design).map(Scope::Values), Ok)?;
        if matches!(&scope, Scope::Values(values) if values.is_empty()) {
            let new = ponte_sync::left_out(&get, created, None).map_or(String::new(), |told| format!(". {told}"));
            return Err(PonteError::InvalidArgument(format!(
                "no value of the design was edited. Name layers with 'node_ids' to compare them with the code{new}"
            )));
        }
        Ok((self.folder.plan(design, &scope)?, scope))
    }

    fn propose(&mut self, doc: &Document, args: &Value) -> Result<Value> {
        let scope = scope(args)?;
        let edited = scope.is_none().then(|| Edited::of(doc.edited_layers()));
        let not_sent = edited.as_ref().map_or(0, |edited| edited.not_sent);
        let (Planned { plan, .. }, scope) = self.plan(doc, scope)?;
        let first = match &scope {
            Scope::Layers { nodes, .. } => nodes.first(),
            Scope::Values(values) => values.first().map(|(guid, _)| guid),
        };
        let name = first.and_then(|guid| doc.get_node(guid)).map(|n| n.name.clone()).unwrap_or_default();
        let mut answer = json!({
            "changes": shown(&plan.changes)?,
            "refused": shown(&plan.refused)?,
            "no_longer_same": shown(&plan.no_longer_same)?,
            "same_already": plan.same.len(),
            "note": CHECK_IT,
        });
        if not_sent > 0 {
            answer["not_sent"] =
                json!(format!("{not_sent} edited layers changed in {}, which is not sent to code", ponte_sync::NOT_SENT));
        }
        if let Some(told) = ponte_sync::left_out(&|guid| doc.get_node(guid), doc.created_layers(), Some(&scope)) {
            answer["left_out"] = json!(told);
        }
        if let (Some(edited), Scope::Values(all)) = (edited, &scope)
            && let Some(told) = ponte_sync::written_earlier(all.len(), edited.values.len())
        {
            answer["written_earlier"] = json!(told);
        }
        if plan.files.is_empty() {
            return Ok(answer);
        }
        let diff: String = plan.files.iter().map(NewFile::diff).collect();
        if diff.len() > MAX_DIFF {
            answer["too_long"] = json!(format!(
                "the diff has {} characters, and only up to {MAX_DIFF} can be proposed at once: name fewer layers or values",
                diff.len()
            ));
            return Ok(answer);
        }
        let id = format!("code-{}", self.next_id);
        self.next_id += 1;
        (answer["diff"], answer["proposal_id"]) = (json!(diff), json!(id));
        self.proposals.push_back(Proposal { id, scope, name, files: plan.files });
        if self.proposals.len() > MAX_PROPOSALS {
            self.proposals.pop_front();
        }
        Ok(answer)
    }

    fn write(&mut self, doc: &Document, id: &str) -> Result<Value> {
        let at = self.proposals.iter().position(|p| p.id == id);
        let at = at.ok_or_else(|| PonteError::InvalidArgument(format!("there is no proposal '{id}'")))?;
        let proposal = &self.proposals[at];
        let (planned, _) = self.plan(doc, Some(proposal.scope.clone()))?;
        let plan = &planned.plan;
        if !ponte_sync::is_same(&plan.files, &proposal.files) {
            return Err(PonteError::InvalidArgument(format!(
                "the code or the design changed after '{id}' was proposed. Nothing was written: propose it again"
            )));
        }
        let checkpoint = self.folder.write(&planned, &proposal.name)?;
        self.proposals.remove(at);
        self.written.push(checkpoint.id.clone());
        let files: Vec<&str> = plan.files.iter().map(|f| f.path.as_str()).collect();
        Ok(json!({ "written": files, "values": plan.changes.len(), "checkpoint": checkpoint.id, "note": CHECK_IT }))
    }

    fn undo(&mut self) -> Result<Value> {
        while let Some(id) = self.written.last() {
            // Someone may have taken it back in another way.
            let undone = self.folder.undo_write(id)?;
            self.written.pop();
            if let Some(undone) = undone {
                return Ok(json!({ "undone": undone, "can_undo": self.written.len() }));
            }
        }
        Err(PonteError::InvalidArgument("this server has written nothing that is still there".into()))
    }
}

/// What the agent asks for. `None` for all edits.
fn scope(args: &Value) -> Result<Option<Scope>> {
    let invalid = |why: &str| PonteError::InvalidArgument(why.into());
    let list = |key: &str| match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) if !items.is_empty() && items.len() <= MAX_LAYERS => Ok(Some(items)),
        Some(_) => Err(PonteError::InvalidArgument(format!("'{key}' has to be a list with 1 to {MAX_LAYERS} entries"))),
    };
    let only = match args.get("only") {
        None | Some(Value::Null) => false,
        Some(only) => only.as_bool().ok_or_else(|| invalid("'only' has to be true or false"))?,
    };
    let values = list("values")?;
    let Some(nodes) = list("node_ids")? else {
        if only || values.is_some() {
            return Err(invalid("'only' and 'values' need 'node_ids'"));
        }
        return Ok(None);
    };
    let guid = |id: &Value| id.as_str().ok_or_else(|| invalid("'node_ids' has to be a list of texts"))?.parse::<Guid>();
    let nodes = nodes.iter().map(guid).collect::<Result<_>>()?;
    let value = |name: &Value| {
        let known = WRITABLE.into_iter().find(|v| json!(v) == *name);
        known.ok_or_else(|| PonteError::InvalidArgument(format!("{name} is not one of {}", json!(WRITABLE))))
    };
    let values = match values {
        Some(names) => names.iter().map(value).collect::<Result<_>>()?,
        None => WRITABLE.to_vec(),
    };
    Ok(Some(Scope::Layers { nodes, only, values }))
}

/// The first entries, and how many there are if that is not all.
fn shown<T: serde::Serialize>(all: &[T]) -> Result<Value> {
    let first = serde_json::to_value(&all[..all.len().min(MAX_SHOWN)])?;
    Ok(if all.len() > MAX_SHOWN { json!({ "first": first, "all": all.len() }) } else { first })
}
