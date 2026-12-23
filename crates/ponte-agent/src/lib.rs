//! Design edits by a coding agent, such as Claude Code or Cursor.
//!
//! The agent proposes edits. They are tried on the document, checked, and undone again. Only a
//! proposal without errors can be applied, only as it was checked, and only after a checkpoint of
//! the `.ponte` file. The `.fig` is never written.

mod edits;
mod manifest;
mod session;

pub use edits::parse_edits;
pub use manifest::manifest;
pub use session::{
    review, Applied, Bounds, EditReview, LayerChange, Review, Session, Undone, MAX_EDITS, MAX_FINDINGS, MAX_LAYERS,
};

/// The default folder for the checkpoints a [`Session`] makes.
pub fn default_store() -> ponte_core::Result<std::path::PathBuf> {
    ponte_git::Checkpoints::default_store()
}
