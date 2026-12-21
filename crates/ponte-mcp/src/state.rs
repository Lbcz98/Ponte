use std::sync::{Arc, Mutex};

use ponte_code::DesignSystemWorkspace;
use ponte_fig::{FigArchive, FigDocument, LibraryIndex};
use ponte_render::ImageCache;

/// Shared state served by `ponte mcp` over stdio or loopback HTTP.
pub struct McpState {
    pub doc: FigDocument,
    pub archive: Option<Mutex<FigArchive>>,
    pub image_cache: Mutex<ImageCache>,
    pub libs: LibraryIndex,
    pub ds: DesignSystemWorkspace,
}

impl McpState {
    pub fn new(
        doc: FigDocument,
        archive: Option<FigArchive>,
        libs: LibraryIndex,
        ds: DesignSystemWorkspace,
    ) -> Arc<Self> {
        Arc::new(Self {
            doc,
            archive: archive.map(Mutex::new),
            image_cache: Mutex::new(ImageCache::new()),
            libs,
            ds,
        })
    }
}
