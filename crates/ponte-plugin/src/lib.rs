//! Plugins: programs in WebAssembly, by anyone, that look at layers and answer with edits.
//!
//! A plugin gets nothing but a text and its own memory: no files, no network, no clock and no
//! randomness. So it has no way out, and gives the same answer each time. It does not change the
//! design either. Whoever runs it decides what becomes of the edits.
//!
//! It exports `memory`, `alloc(size: i32) -> i32` and `run(at: i32, size: i32) -> i64`. Ponte asks
//! `alloc` for room, writes the [input](Layer) there as JSON, and calls `run`. The result is where
//! the answer is, times 2^32, plus its size in bytes. A `start` function and blocks with several
//! values are not allowed.
//!
//! ```json
//! { "edits": [{ "op": "text", "guid": "1:2", "text": "Hello" }], "message": "Changed 1 text" }
//! ```
//!
//! The edits are those of an agent. A plugin that cannot do its work answers with an `error`.

mod input;
mod sandbox;

use std::collections::BTreeSet;
use std::path::Path;

use ponte_core::{printable, DesignNode, Guid, PonteError, Result};
use serde::Deserialize;
use serde_json::Value;

pub use input::{Layer, MAX_LAYERS};
pub use sandbox::{Plugin, MAX_PLUGIN_BYTES};

const MAX_MESSAGE_CHARS: usize = 2000;
/// The fields in which an edit can name a second layer.
const OTHER_LAYERS: [&str; 2] = ["parent", "of"];

/// What a plugin wants. Only that the layers are those it was given has been checked.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    #[serde(default)]
    pub edits: Vec<Value>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    error: Option<String>,
}

impl Plugin {
    /// Refuses files that are too large before reading them.
    pub fn open(path: &Path) -> Result<Self> {
        let file = std::fs::metadata(path)?;
        if !file.is_file() {
            return Err(PonteError::InvalidArgument(format!("{}: not a file", path.display())));
        }
        if file.len() > MAX_PLUGIN_BYTES as u64 {
            return Err(sandbox::too_large());
        }
        Self::new(&std::fs::read(path)?)
    }

    /// Show it these layers and everything in them, with `options` from the user.
    pub fn run<'a>(
        &self,
        layers: &[Guid],
        get: impl Fn(&Guid) -> Option<&'a DesignNode>,
        options: &str,
    ) -> Result<Answer> {
        let layers = input::collect(layers, get)?;
        let answer = self.call(&input::write(&layers, options)?)?;
        let mut answer: Answer = serde_json::from_slice(&answer)
            .map_err(|e| PonteError::InvalidArgument(format!("the answer of the plugin cannot be read: {}", printable(&e.to_string()))))?;
        if let Some(error) = answer.error {
            return Err(PonteError::InvalidArgument(format!("the plugin says: {}", shorten(&error))));
        }
        answer.message = shorten(&answer.message);
        let given: BTreeSet<Guid> = layers.iter().map(|layer| layer.guid).collect();
        for (i, edit) in answer.edits.iter().enumerate() {
            let is_given = |layer: &Value| Guid::deserialize(layer).is_ok_and(|guid| given.contains(&guid));
            let others = OTHER_LAYERS.iter().filter_map(|field| edit.get(field));
            if !edit.get("guid").is_some_and(is_given) || !others.into_iter().all(is_given) {
                return Err(PonteError::InvalidArgument(format!(
                    "edit {i} of the plugin is not for a layer that it was given"
                )));
            }
        }
        Ok(answer)
    }
}

/// On one line: more could look as if Ponte said it.
fn shorten(text: &str) -> String {
    printable(text).chars().take(MAX_MESSAGE_CHARS).collect()
}
