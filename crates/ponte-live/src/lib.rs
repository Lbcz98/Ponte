//! Shows the team's real components next to the design.
//!
//! A Storybook on this machine, running or built, provides the components. Each copy of a design
//! component gets the story and the props that fit it best, and a picture of the result. Code is
//! only read.

mod links;
mod matching;
mod serve;
mod storybook;

pub use links::{
    design_width, link_report, suggested_config, DesignComponent, DesignUse, Link, LinkStatus, Pick, Suggestion,
};
pub use matching::{choose, Choice, Prop, StoryDetails, Wanted};
pub use storybook::{BrokenStory, Location, Picture, PictureOptions, Story, Storybook};
