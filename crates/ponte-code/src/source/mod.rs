//! Finds the place in the source code that sets what a layer of the design shows, and works out how
//! to change it. Nothing is written to the disk.
//!
//! [`syntax`] reads the files, [`project`] follows their imports, [`eval`] works out what each
//! component shows, [`parts`] turns that into boxes with their styles, [`fit`] lays the design over
//! them, and [`place`] answers for every value. [`write`] has the new text for other values.

mod classes;
mod eval;
mod fit;
mod parts;
mod place;
mod project;
mod syntax;
mod write;

pub use place::{Answer, How, Match, Placed, Places, Refusal, Shared, Source, Spot, Value};
pub use write::{Change, Named, NewFile, NotChanged, Plan, Wish};
