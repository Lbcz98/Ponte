use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

use ponte_agent::Session;
use ponte_code::DesignSystemWorkspace;
use ponte_core::{PonteError, Result};
use ponte_doc::Document;
use ponte_fig::{FigArchive, FigDocument, LibraryIndex};
use ponte_render::{GlyphPathCache, ImageCache, SkiaTextMeasurer};

/// Shared state served by `ponte mcp` over stdio or loopback HTTP.
pub struct McpState {
    /// Always locked before [`McpState::session`].
    doc: RwLock<Document>,
    /// Present when the agent may edit the design.
    session: Option<Mutex<Session>>,
    manifest: OnceLock<String>,
    pub archive: Option<Mutex<FigArchive>>,
    pub image_cache: Mutex<ImageCache>,
    pub glyph_cache: Mutex<GlyphPathCache>,
    pub libs: LibraryIndex,
    pub ds: DesignSystemWorkspace,
    pub export_dir: PathBuf,
    pub allowed_diff_dirs: Vec<PathBuf>,
}

/// What `ponte mcp` serves.
pub struct McpOptions {
    /// A `.fig`, or a `.ponte` document.
    pub fig: PathBuf,
    /// Where the agent's edits go. Without it, the design is read-only.
    pub edits: Option<PathBuf>,
    /// Use `edits` although they were saved for another export of the design.
    pub accept_new_export: bool,
    pub libs: LibraryIndex,
    pub ds: DesignSystemWorkspace,
    pub export_dir: Option<PathBuf>,
    /// The user's folder for app data by default.
    pub checkpoint_store: Option<PathBuf>,
}

fn poisoned<T>(_: T) -> PonteError {
    PonteError::Internal("Document lock poisoned".into())
}

impl McpState {
    pub fn open(options: McpOptions) -> Result<Arc<Self>> {
        let measurer = Box::new(SkiaTextMeasurer);
        let (opened, session) = match &options.edits {
            None => (Document::open(&options.fig, None, measurer)?, None),
            Some(file) => {
                let file = ponte_doc::follow_link(&std::path::absolute(file)?);
                let store = match options.checkpoint_store {
                    Some(store) => store,
                    None => ponte_agent::default_store()?,
                };
                let accept = options.accept_new_export;
                let opened = Document::open_with_edits(&options.fig, &file, accept, measurer)?;
                (opened, Some(Session::new(&file, &store)?))
            }
        };
        if opened.new_export {
            eprintln!("ponte-mcp: the edits were saved for another export of this design");
        }
        if !opened.missing.is_empty() {
            eprintln!(
                "ponte-mcp: {} edited layers are not in this design; their edits are kept",
                opened.missing.len()
            );
        }
        Ok(Self::build(
            opened.document,
            session,
            Some(opened.archive),
            options.libs,
            options.ds,
            options.export_dir,
            Vec::new(),
        ))
    }

    /// The design as it is now.
    pub fn doc(&self) -> Result<RwLockReadGuard<'_, Document>> {
        self.doc.read().map_err(poisoned)
    }

    pub(crate) fn can_edit(&self) -> bool {
        self.session.is_some()
    }

    /// Run `f` with exclusive access to the design and the agent's session.
    pub(crate) fn edit<T>(
        &self,
        f: impl FnOnce(&mut Session, &mut Document) -> Result<T>,
    ) -> Result<T> {
        let session = self.session.as_ref().ok_or_else(|| {
            PonteError::Unsupported("this server was started without --edits, so it only reads".into())
        })?;
        let mut doc = self.doc_mut()?;
        let mut session = session.lock().map_err(poisoned)?;
        f(&mut session, &mut doc)
    }

    /// Follow changes that another program, such as the desktop app, made to the `.ponte` file.
    pub(crate) fn sync(&self) -> Result<()> {
        if !self.doc()?.changed_on_disk()? {
            return Ok(());
        }
        let was_missing = self.doc()?.file_missing();
        if self.can_edit() {
            self.edit(|session, doc| session.sync(doc))?;
        } else {
            self.doc_mut()?.reload()?;
        }
        if !was_missing && self.doc()?.file_missing() {
            eprintln!("ponte-mcp: the .ponte file is gone; its edits are kept until it is saved again");
        }
        Ok(())
    }

    pub(crate) fn manifest(&self) -> &str {
        self.manifest.get_or_init(|| ponte_agent::manifest(&self.ds))
    }

    fn doc_mut(&self) -> Result<RwLockWriteGuard<'_, Document>> {
        self.doc.write().map_err(poisoned)
    }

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
        allowed_diff_dirs: Vec<PathBuf>,
    ) -> Arc<Self> {
        let doc = Document::new(doc, Box::new(SkiaTextMeasurer));
        Self::build(doc, None, archive, libs, ds, export_dir, allowed_diff_dirs)
    }

    fn build(
        doc: Document,
        session: Option<Session>,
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
            doc: RwLock::new(doc),
            session: session.map(Mutex::new),
            manifest: OnceLock::new(),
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
