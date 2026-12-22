//! Finds the place in the source code that sets what a layer of the design shows. Only reads.
//!
//! [`syntax`] reads the files, [`project`] follows their imports, [`eval`] works out what each
//! component shows, [`parts`] turns that into boxes with their styles, [`fit`] lays the design over
//! them, and [`place`] answers for every value.

mod classes;
mod eval;
mod fit;
mod parts;
mod place;
mod project;
mod syntax;

pub use place::{Answer, How, Match, Placed, Places, Refusal, Shared, Source, Spot, Value};
