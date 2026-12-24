use std::hash::{BuildHasher, RandomState};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

use ponte_agent::Session;
use ponte_code::DesignSystemWorkspace;
use ponte_core::{PonteError, Result};
use ponte_doc::{Document, DOCUMENT_EXTENSION};
use ponte_fig::{FigArchive, FigDocument, LibraryIndex};
use ponte_render::{GlyphPathCache, ImageCache, SkiaTextMeasurer};
use serde_json::Value;

use crate::code::{CodeAccess, CodeOptions};

/// Shared state served by `ponte mcp` over stdio or loopback HTTP.
pub struct McpState {
    /// Always locked before [`McpState::session`].
    doc: RwLock<Document>,
    /// The design file as it was last seen, when edits are on and there is one.
    fig: Option<Mutex<FigStamp>>,
    /// Present when the agent may edit the design.
    session: Option<Mutex<Session>>,
    /// Present when the agent may write source code. Always locked last.
    code: Option<Mutex<CodeAccess>>,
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
    /// A `.fig`, or a `.ponte` document. The same as `edits` if that file says which design it is for.
    pub fig: PathBuf,
    /// Where the agent's edits go. Without it, the design is read-only.
    pub edits: Option<PathBuf>,
    /// Use `edits` although they were saved for another export of the design.
    pub accept_new_export: bool,
    /// Without it, the agent cannot change source code.
    pub code: Option<CodeOptions>,
    pub libs: LibraryIndex,
    pub ds: DesignSystemWorkspace,
    pub export_dir: Option<PathBuf>,
    /// The user's folder for app data by default.
    pub checkpoint_store: Option<PathBuf>,
}

/// Tells whether the design was exported again since it was opened.
struct FigStamp {
    path: PathBuf,
    modified: Option<(SystemTime, u64)>,
    crc32: u32,
}

impl FigStamp {
    fn new(path: &Path) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let modified = modified(&path);
        let crc32 = FigArchive::open(&path)?.canvas_crc32()?;
        Ok(Self { path, modified, crc32 })
    }
}

fn modified(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn poisoned<T>(_: T) -> PonteError {
    PonteError::Internal("Document lock poisoned".into())
}

impl McpState {
    pub fn open(options: McpOptions) -> Result<Arc<Self>> {
        let code = options.code.as_ref().map(CodeAccess::open).transpose()?;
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
        let fig = match session {
            Some(_) => {
                let is_document = options.fig.extension().is_some_and(|e| e.eq_ignore_ascii_case(DOCUMENT_EXTENSION));
                let design = match is_document {
                    true => Document::design_of(&options.fig)?,
                    false => Some(options.fig.clone()),
                };
                design.map(|path| FigStamp::new(&path).map(Mutex::new)).transpose()?
            }
            None => None,
        };
        Ok(Self::build(
            opened.document,
            session,
            code,
            fig,
            Some(opened.archive),
            options.libs,
            options.ds,
            options.export_dir,
            Vec::new(),
        ))
    }

    /// Refuse to edit a design that has been exported again: saving would tie the edits to the
    /// export that this server still has.
    pub(crate) fn check_design(&self) -> Result<()> {
        let Some(fig) = &self.fig else {
            return Ok(());
        };
        let mut fig = fig.lock().map_err(poisoned)?;
        let now = modified(&fig.path);
        if now == fig.modified {
            return Ok(());
        }
        // Touched or copied over with the same content is fine.
        if FigArchive::open(&fig.path).and_then(|mut a| a.canvas_crc32()).ok() == Some(fig.crc32) {
            fig.modified = now;
            return Ok(());
        }
        Err(PonteError::InvalidArgument(
            "the .fig was exported again or removed; restart the server, with --accept-new-export to keep the edits".into(),
        ))
    }

    /// The design as it is now.
    pub fn doc(&self) -> Result<RwLockReadGuard<'_, Document>> {
        self.doc.read().map_err(poisoned)
    }

    pub(crate) fn can_edit(&self) -> bool {
        self.session.is_some()
    }

    pub(crate) fn can_write_code(&self) -> bool {
        self.code.is_some()
    }

    /// Run one of the tools for source code.
    pub(crate) fn code_tool(&self, name: &str, args: &Value) -> Result<Value> {
        let code = self.code.as_ref().ok_or_else(|| {
            PonteError::Unsupported("this server was started without --write-code, so it changes no source code".into())
        })?;
        let doc = self.doc()?;
        let mut code = code.lock().map_err(|_| PonteError::Internal("the source code lock is poisoned".into()))?;
        // A panic must not leave the lock unusable. Files are only written once all else is done.
        catch_unwind(AssertUnwindSafe(|| code.call(&doc, name, args)))
            .unwrap_or_else(|_| Err(PonteError::Internal("the source code could not be worked out".into())))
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
        // A panic must not leave the locks unusable, or half an edit in the document.
        match catch_unwind(AssertUnwindSafe(|| f(&mut session, &mut doc))) {
            Ok(result) => result,
            Err(_) => {
                session.recover(&mut doc)?;
                Err(PonteError::Internal(
                    "the edit failed unexpectedly; the design is as the file has it".into(),
                ))
            }
        }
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
            // Another request may have reloaded it while this one waited.
            let mut doc = self.doc_mut()?;
            if doc.changed_on_disk()? {
                doc.reload()?;
            }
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
        Self::build(doc, None, None, None, archive, libs, ds, export_dir, allowed_diff_dirs)
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        doc: Document,
        session: Option<Session>,
        code: Option<CodeAccess>,
        fig: Option<Mutex<FigStamp>>,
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
            fig,
            session: session.map(Mutex::new),
            code: code.map(Mutex::new),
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

#[cfg(test)]
#[path = "../../ponte-fig/tests/common/mod.rs"]
pub(crate) mod fig;

#[cfg(test)]
mod tests {
    use super::fig::design::{write_fig, Node};
    use super::*;

    #[test]
    fn a_panic_during_an_edit_leaves_the_server_working() {
        let dir = std::env::temp_dir().join(format!("ponte-mcp-panic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        write_fig(&dir.join("design.fig"), vec![Node::new(1, None, "CANVAS")]);
        let state = McpState::open(McpOptions {
            fig: dir.join("design.fig"),
            edits: Some(dir.join("design.ponte")),
            accept_new_export: false,
            code: None,
            libs: LibraryIndex::new(),
            ds: DesignSystemWorkspace::new(),
            export_dir: None,
            checkpoint_store: Some(dir.join("store")),
        })
        .unwrap();
        let failed: Result<()> = state.edit(|_, _| panic!("test"));
        assert!(failed.is_err());
        assert_eq!(state.doc().unwrap().nodes.len(), 1);
        state.edit(|_, _| Ok(())).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
