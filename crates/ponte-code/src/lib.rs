pub mod adapters;
mod box_model;
pub mod code_connect;
pub mod codegen;
mod guard;
pub mod matcher;
mod preview;
pub mod resolver;
pub mod source;
mod tailwind;
pub mod workspace;

pub use adapters::chroma::load_chroma;
pub use adapters::generic::load_generic_repo;
pub use adapters::storybook::load_storybook;
pub use code_connect::{
    load_code_connect, normalize_component_key, normalize_title, read_code_connect, try_load_default_code_connect,
    CodeConnectConfig, CodeConnectRule,
};
pub use box_model::NodeLookup;
pub use codegen::{generate_node_snippets, NodeCodeSnippets};
pub use matcher::{
    delta_e_2000, delta_e_2000_lab, match_color, match_dimension, parse_color, parse_dimension_px,
};
pub use preview::{preview_page, PreviewPage};
pub use resolver::{resolve_component, resolve_component_for_file};
pub use workspace::{DesignSystemWorkspace, PatternSummary, WorkspaceStats};
