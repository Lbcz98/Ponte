use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ponte_code::DesignSystemWorkspace;
use ponte_fig::{FigArchive, FigDocument, LibraryIndex};
use ponte_render::{GlyphPathCache, ImageCache};

/// Shared state served by `ponte mcp` over stdio or loopback HTTP.
pub struct McpState {
    pub doc: FigDocument,
    pub archive: Option<Mutex<FigArchive>>,
    pub image_cache: Mutex<ImageCache>,
    pub glyph_cache: Mutex<GlyphPathCache>,
    pub libs: LibraryIndex,
    pub ds: DesignSystemWorkspace,
    pub export_dir: PathBuf,
    pub allowed_diff_dirs: Vec<PathBuf>,
}

impl McpState {
    pub fn new(
        doc: FigDocument,
        archive: Option<FigArchive>,
        libs: LibraryIndex,
        ds: DesignSystemWorkspace,
    ) -> Arc<Self> {
        Self::with_dirs(doc, archive, libs, ds, None, Vec::new())
    }

    pub fn with_dirs(
        doc: FigDocument,
        archive: Option<FigArchive>,
        libs: LibraryIndex,
        ds: DesignSystemWorkspace,
        export_dir: Option<PathBuf>,
        mut allowed_diff_dirs: Vec<PathBuf>,
    ) -> Arc<Self> {
        let export_dir = export_dir.unwrap_or_else(|| {
            // Not guessable, so no other user of a shared temp folder can create it first.
            let random = RandomState::new().hash_one(std::process::id());
            std::env::temp_dir().join(format!("ponte-exports-{random:016x}"))
        });
        if allowed_diff_dirs.is_empty()
            && let Some(parent) = Path::new(&doc.path).parent()
        {
            let resolved = if parent.as_os_str().is_empty() {
                std::env::current_dir().ok()
            } else {
                parent.canonicalize().ok()
            };
            if let Some(dir) = resolved {
                allowed_diff_dirs.push(dir);
            }
        }
        Arc::new(Self {
            doc,
            archive: archive.map(Mutex::new),
            image_cache: Mutex::new(ImageCache::new()),
            glyph_cache: Mutex::new(GlyphPathCache::default()),
            libs,
            ds,
            export_dir,
            allowed_diff_dirs,
        })
    }
}
