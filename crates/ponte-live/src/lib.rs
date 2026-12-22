//! Shows the team's real components next to the design.
//!
//! A Storybook on this machine, running or built, provides the components. Each copy of a design
//! component gets the story and the props that fit it best, and a picture of the result. Code is
//! only read.

mod links;
mod matching;
mod page;
mod serve;
mod storybook;
mod worker;

pub use links::{
    design_options, is_shown, link_report, suggested_config, Catalog, DesignComponent, DesignUse,
    Link, LinkStatus, Pick, Sizes, Suggestion,
};
pub use matching::{choose, Choice, Prop, StoryDetails, Wanted};
pub use page::{CopyState, LiveCopy, LivePage, Update};
pub use storybook::{
    by_component, BrokenStory, Location, Picture, PictureOptions, Shot, Story, Storybook,
};
