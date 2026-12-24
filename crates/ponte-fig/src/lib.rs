pub mod archive;
pub mod diff;
pub mod evidence;
mod fitted;
pub mod instance;
pub mod kiwi;
pub mod library;
pub mod scene;
pub mod svg;
pub mod variables;
pub mod vector_network;

pub use archive::{FigArchive, FigMeta, MediaEntry, MediaStats};
pub use diff::{diff_documents, diff_subtrees, DesignDiff, NodeFieldDiff};
pub use evidence::export_chroma_evidence;
pub use instance::{
    apply_override_chain_with_props, apply_overrides, apply_overrides_with_props,
    child_override_id, instance_contents, layer_component_props, ComponentPropMap, EffectiveProps,
    InstanceContents, InstanceOverrideMap, OverrideChain, MAX_INSTANCE_DEPTH,
};
pub use library::{LibraryIndex, LibrarySymbolEntry, ResolvedInstance};
pub use scene::{sanitize_node, FigDocument, LoadTimings, MeasurementResult, OutlineItem, FIRST_PAGE};
pub use svg::{decode_commands_blob, export_node_svg, export_node_svg_with, SvgShape};
pub use variables::{VariableDef, VariableMode, VariableSet, VariableTable, VariableValue};
pub use vector_network::{
    decode_vector_network_blob, vector_network_to_svg_paths, VectorNetwork, VnRegion, VnSegment,
    VnVertex,
};
