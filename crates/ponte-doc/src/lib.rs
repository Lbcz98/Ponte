//! Editable documents on top of a read-only `.fig`.
//!
//! A [`Document`] applies [`Edit`]s, reflows auto-layout after each one, keeps the undo history,
//! and saves the differences from the original design as a small `.ponte` text file. The `.fig`
//! itself is never written.

mod boolean;
mod derive;
mod document;
mod edit;
mod file;
mod flow;
mod instance;
mod layers;
mod library;

pub use document::{Document, MAX_UNDO_STEPS};
pub use file::{follow_link, is_design_changed, is_document, Opened, DOCUMENT_EXTENSION};
pub use flow::FlowSiblings;
pub use library::LibraryFile;
pub use layers::{Copied, Dragged};
pub use ponte_core::{Edit, LayerKind, NewLayer};
