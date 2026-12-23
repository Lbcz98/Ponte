//! A Storybook on this machine: its list of stories, their props, and pictures of them.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime};

use ponte_code::{normalize_component_key, normalize_title, DesignSystemWorkspace};
use ponte_core::{CodeComponent, PonteError, Rect, Result, StoryRef};
use ponte_verify::{check_url, Browser, Question, Tab};
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};

use crate::matching::{last_part, StoryDetails};
use crate::serve::FolderServer;

/// A development server may first have to compile the story.
const LOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a page may take to answer. Until then, its scripts may be busy.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
/// When a page that loads several stories does not answer for so long, others load a part each.
const SPLIT_AFTER: Duration = Duration::from_secs(5);
/// Pages that load the details of stories at the same time.
const MAX_BATCHES: usize = 8;
const LOOK_AGAIN: Duration = Duration::from_millis(20);
const NO_ANSWER: &str = "the story keeps its page busy, as with an endless loop";
const NOT_LOADED: &str = "the story did not finish loading";
/// Marks the components of a workspace that only the list of stories knows.
const FROM_LIST: &str = "storybook-list";
/// Largest side of a picture in pixels.
const MAX_PICTURE: f32 = 8192.0;

pub(crate) fn failed(what: impl Into<String>) -> PonteError {
    PonteError::Browser(what.into())
}

pub(crate) fn check_runs(browser: &Browser) -> Result<()> {
    if browser.is_running() { Ok(()) } else { Err(failed("the browser was closed")) }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Story {
    pub id: String,
    pub name: String,
    pub title: String,
    /// Path of the story file, as Storybook names it.
    pub file: String,
    /// Path of the component's file, in newer versions of Storybook.
    pub component_file: Option<String>,
}

/// A story that does not load.
#[derive(Debug, Clone)]
pub struct BrokenStory {
    pub id: String,
    pub reason: String,
}

/// Where a Storybook is: a running one on this machine, such as `http://localhost:6006`, or a
/// folder made by `storybook build`.
#[derive(Debug, Clone)]
pub enum Location {
    Url(String),
    Folder(PathBuf),
}

impl FromStr for Location {
    type Err = PonteError;

    fn from_str(source: &str) -> Result<Self> {
        if source.contains("://") {
            check_url(source)?;
            if source.to_ascii_lowercase().starts_with("file:") {
                return Err(PonteError::InvalidArgument(format!("{source}: name the folder instead")));
            }
            Ok(Self::Url(base_url(source).to_string()))
        } else {
            built_folder(Path::new(source)).map(Self::Folder)
        }
    }
}

pub struct Storybook {
    url: String,
    pub stories: Vec<Story>,
    folder: Option<(PathBuf, FolderServer)>,
}

/// Notices that the code behind a Storybook changed.
pub(crate) struct Watch {
    /// A page of the running Storybook, which is told about saved files.
    tab: Option<Tab>,
    seen: Option<String>,
    /// Seen once: more may still follow.
    changing: Option<String>,
}

/// What to take a picture of.
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub story: String,
    /// Values that replace the story's own.
    pub args: Map<String, Value>,
    pub options: PictureOptions,
}

/// What Storybook answers when it is asked for its stories.
pub(crate) enum List {
    New,
    /// While one file of stories has a mistake, Storybook shows none at all, also not those of other
    /// files. Has what is wrong, and the stories of the file.
    Mistake(String, Vec<BrokenStory>),
}

/// Stories with their props, and those that do not load.
pub type Details = (Vec<StoryDetails>, Vec<BrokenStory>);

/// A page with a story, which is asked one thing after the other. It may be busy for ever.
struct Page {
    tab: Tab,
    since: Instant,
    /// What it was asked last, and when.
    question: Option<(Question, Instant)>,
}

/// A picture that is being taken.
pub(crate) struct Loading {
    page: Page,
    step: Step,
}

/// What the page of a picture is asked.
enum Step {
    /// Whether it shows the story yet.
    Shows,
    /// To show it with other props.
    Props,
    /// Whether its problem is an error in the story.
    HasFailed(String),
    /// To come to rest, and where the component is then.
    Settles,
    /// For the picture, with the component's box in it and its scale.
    Paints(Rect, f32),
}

/// The details of stories that are still being loaded.
#[derive(Default)]
pub(crate) struct LoadingDetails {
    /// Stories that no page was opened for yet.
    waiting: VecDeque<Vec<String>>,
    batches: Vec<Batch>,
}

/// Stories that one page loads.
struct Batch {
    ids: Vec<String>,
    page: Page,
    /// Whether the page can be asked for stories.
    is_ready: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PictureOptions {
    /// Size of the browser window, which breakpoints and the size of a rem depend on.
    pub window: [u32; 2],
    /// Pixels of the picture per CSS pixel. A large component gets as many as fit.
    pub scale: f32,
    /// The width that the design gives the component. Without it, the component decides.
    pub width: Option<f32>,
    /// The height in the design. A component that has the same shape at its own size keeps that
    /// size, because the width alone would distort it.
    pub height: Option<f32>,
    /// Space around the component in CSS pixels, for shadows and focus rings outside its box.
    pub margin: f32,
}

impl Default for PictureOptions {
    fn default() -> Self {
        Self { window: [1280, 720], scale: 2.0, width: None, height: None, margin: 32.0 }
    }
}

#[derive(Debug, Clone)]
pub struct Picture {
    /// Transparent where the component does not paint.
    pub png: Vec<u8>,
    /// The component's box inside the picture, in CSS pixels.
    pub component: Rect,
    /// Its pixels per CSS pixel, which may be fewer than were asked for.
    pub scale: f32,
}

#[derive(Deserialize)]
struct Index {
    #[serde(deserialize_with = "in_order")]
    entries: Vec<Entry>,
}

/// The values of an object in their own order, which is the order of the story files. One that is
/// not as it should be says nothing about the others, so it is left out.
fn in_order<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Vec<Entry>, D::Error> {
    struct Entries;
    impl<'de> Visitor<'de> for Entries {
        type Value = Vec<Entry>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object with stories")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Vec<Entry>, A::Error> {
            let mut entries = Vec::new();
            while let Some((_, entry)) = map.next_entry::<IgnoredAny, Value>()? {
                entries.extend(serde_json::from_value::<Entry>(entry).ok());
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_map(Entries)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    name: String,
    title: String,
    import_path: Option<String>,
    component_path: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    subtype: Option<String>,
}

fn stories(index: &str) -> Result<Vec<Story>> {
    let index: Index = serde_json::from_str(index)
        .map_err(|e| failed(format!("the list of stories cannot be read: {e}")))?;
    let stories: Vec<Story> = index
        .entries
        .into_iter()
        .filter(|e| e.kind == "story" && e.subtype.as_deref().is_none_or(|s| s == "story"))
        .map(|e| Story {
            id: e.id,
            name: e.name,
            title: e.title,
            file: e.import_path.unwrap_or_default(),
            component_file: e.component_path,
        })
        .collect();
    if stories.is_empty() {
        return Err(failed("this Storybook has no stories"));
    }
    Ok(stories)
}

/// The address without the page or story that was open when it was copied.
fn base_url(url: &str) -> &str {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    let base = ["index.html", "iframe.html", "index.json"]
        .iter()
        .find_map(|page| base.strip_suffix(page))
        .unwrap_or(base);
    base.trim_end_matches('/')
}

/// The folder of a built Storybook, also when its project was named.
fn built_folder(folder: &Path) -> Result<PathBuf> {
    [folder.to_path_buf(), folder.join("storybook-static")]
        .into_iter()
        .find(|f| f.join("index.json").is_file() && f.join("iframe.html").is_file())
        .ok_or_else(|| {
            PonteError::InvalidArgument(format!(
                "{} is not a built Storybook: `storybook build` (version 7 or later) makes a \
                 folder with index.json and iframe.html",
                folder.display()
            ))
        })
}

impl Storybook {
    pub fn open(browser: &mut Browser, location: &Location) -> Result<Self> {
        let (url, folder) = match location {
            Location::Url(url) => (url.clone(), None),
            Location::Folder(folder) => {
                let server = FolderServer::start(folder)?;
                (server.url(), Some((folder.clone(), server)))
            }
        };
        let mut storybook = Self { url, stories: Vec::new(), folder };
        storybook.read_stories(browser)?;
        Ok(storybook)
    }

    /// Reads the list of stories again. It stays as it was if there is no new one.
    pub(crate) fn read_stories(&mut self, browser: &mut Browser) -> Result<List> {
        let tab = browser.open_tab([800, 600], 1.0)?;
        let answer = ask_index(browser, &tab, &self.url);
        browser.close_tab(tab)?;
        match answer? {
            (500, text) => {
                let first = text.lines().position(|line| line.starts_with("- ")).unwrap_or(0);
                Ok(List::Mistake(mistake(text.lines().skip(first)), self.stories_named_in(&text)))
            }
            (_, text) => {
                self.stories = stories(&text)?;
                Ok(List::New)
            }
        }
    }

    /// The stories whose file an error names, with what it says about the file.
    fn stories_named_in(&self, error: &str) -> Vec<BrokenStory> {
        let names = |line: &str, file: &str| {
            line.find(file).is_some_and(|i| !line[i + file.len()..].starts_with(|c: char| c.is_alphanumeric()))
        };
        let broken = |story: &Story| {
            let mut lines = error.lines().skip_while(|line| !names(line, &story.file)).peekable();
            lines.peek()?;
            Some(BrokenStory { id: story.id.clone(), reason: mistake(lines) })
        };
        self.stories.iter().filter(|s| !s.file.is_empty()).filter_map(broken).collect()
    }

    pub(crate) fn watch(&self, browser: &mut Browser) -> Result<Watch> {
        let tab = match self.folder {
            Some(_) => None,
            None => Some(self.open_page(browser, "", [800, 600], 1.0)?),
        };
        let mut watch = Watch { tab, seen: None, changing: None };
        let deadline = Instant::now() + LOAD_TIMEOUT;
        while watch.seen.is_none() && Instant::now() < deadline {
            watch.seen = self.version(browser, &watch)?;
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(watch)
    }

    /// Whether the code changed since the last time that the answer was yes, and is quiet since
    /// the last call.
    pub(crate) fn changed(&self, browser: &mut Browser, watch: &mut Watch) -> Result<bool> {
        // There is none while a folder is being built.
        let Some(now) = self.version(browser, watch)? else {
            return Ok(false);
        };
        if watch.seen.as_ref() == Some(&now) {
            return Ok(false);
        }
        if watch.changing.as_ref() != Some(&now) {
            watch.changing = Some(now);
            return Ok(false);
        }
        watch.seen = watch.changing.take();
        Ok(true)
    }

    /// Differs after every change of the code.
    fn version(&self, browser: &mut Browser, watch: &Watch) -> Result<Option<String>> {
        if let Some(tab) = &watch.tab {
            let version = browser.evaluate(tab, "window.__ponte?.version() ?? null")?;
            return Ok(version.and_then(|v| v.as_str().map(String::from)));
        }
        let Some((folder, _)) = &self.folder else {
            return Ok(None);
        };
        let state = |file: &str| -> Option<(SystemTime, u64)> {
            let about = std::fs::metadata(folder.join(file)).ok()?;
            Some((about.modified().ok()?, about.len()))
        };
        let files = [state("index.json"), state("iframe.html")];
        Ok(files.iter().all(Option::is_some).then(|| format!("{files:?}")))
    }

    /// Fails if the Storybook does not answer any more.
    pub fn check_answer(&self, browser: &mut Browser) -> Result<()> {
        let tab = browser.open_tab([800, 600], 1.0)?;
        let index = read_index(browser, &tab, &self.url);
        browser.close_tab(tab)?;
        index.map(|_| ())
    }

    pub fn story(&self, id: &str) -> Result<&Story> {
        self.stories
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| PonteError::InvalidArgument(format!("this Storybook has no story {id}")))
    }

    /// Props and values of the given stories. Stories that do not load are listed
    /// separately. Fails if the browser ends, because that says nothing about the stories.
    pub fn details(&self, browser: &mut Browser, ids: &[String]) -> Result<Details> {
        let mut loading = LoadingDetails::default();
        loading.add(ids.to_vec());
        let mut found = Details::default();
        while !loading.is_done() {
            loading.look(self, browser, &mut found);
            check_runs(browser)?;
            std::thread::sleep(LOOK_AGAIN);
        }
        Ok(found)
    }

    /// A picture of a story with `args` instead of its own values. Animations are stopped: endless
    /// ones at their start, others at their end.
    pub fn picture(
        &self,
        browser: &mut Browser,
        id: &str,
        args: &Map<String, Value>,
        options: &PictureOptions,
    ) -> Result<Picture> {
        let shot = Shot { story: id.into(), args: args.clone(), options: options.clone() };
        let mut loading = self.start_picture(browser, &shot)?;
        let picture = loop {
            if let Some(picture) = loading.look(browser, &shot).transpose() {
                break picture;
            }
            std::thread::sleep(LOOK_AGAIN);
        };
        loading.close(browser)?;
        picture.map_err(|e| match e {
            PonteError::Browser(why) => failed(format!("{id}: {why}")),
            PonteError::Story(why) => PonteError::Story(format!("{id}: {why}")),
            other => other,
        })
    }

    /// A picture, or why the story has none. Fails only when the browser has ended, because then
    /// nothing is known about the story.
    pub fn picture_or_reason(
        &self,
        browser: &mut Browser,
        id: &str,
        args: &Map<String, Value>,
        options: &PictureOptions,
    ) -> Result<std::result::Result<Picture, String>> {
        let picture = self.picture(browser, id, args, options);
        if picture.is_err() {
            check_runs(browser)?;
        }
        Ok(picture.map_err(|e| e.to_string()))
    }

    pub(crate) fn start_picture(&self, browser: &mut Browser, shot: &Shot) -> Result<Loading> {
        self.story(&shot.story)?;
        let page = Page::new(self.open_story(browser, &shot.story, shot.options.window, shot.options.scale)?);
        Ok(Loading { page, step: Step::Shows })
    }

    fn open_story(&self, browser: &mut Browser, id: &str, window: [u32; 2], scale: f32) -> Result<Tab> {
        let mut query = String::new();
        for b in id.bytes() {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
                query.push(char::from(b));
            } else {
                query.push_str(&format!("%{b:02X}"));
            }
        }
        self.open_page(browser, &format!("&id={query}"), window, scale)
    }

    fn open_page(&self, browser: &mut Browser, query: &str, window: [u32; 2], scale: f32) -> Result<Tab> {
        let tab = browser.open_tab(window, scale)?;
        browser.run_first(&tab, include_str!("first.js"))?;
        match browser.go_to(&tab, &format!("{}/iframe.html?viewMode=story{query}", self.url)) {
            Ok(()) => Ok(tab),
            Err(e) => {
                browser.close_tab(tab)?;
                Err(e)
            }
        }
    }
}

impl Page {
    fn new(tab: Tab) -> Self {
        Self { tab, since: Instant::now(), question: None }
    }

    /// The answer to `script`, which is asked again after every answer. `None` if there is none
    /// yet; the inner one is [`Browser::evaluate`]'s.
    fn ask(&mut self, browser: &mut Browser, script: &str) -> Result<Option<Option<Value>>> {
        let Some((question, _)) = &self.question else {
            self.question = Some((browser.start_evaluate(&self.tab, script)?, Instant::now()));
            return Ok(None);
        };
        let answer = browser.evaluated(question);
        if !matches!(answer, Ok(None)) {
            self.question = None;
        }
        answer
    }

    /// How long the page has not answered.
    fn silence(&self) -> Duration {
        self.question.as_ref().map_or(Duration::ZERO, |(_, since)| since.elapsed())
    }

    fn close(self, browser: &mut Browser) -> Result<()> {
        if let Some((question, _)) = &self.question {
            browser.forget(question);
        }
        browser.close_tab(self.tab)
    }

    /// Whether the story is shown yet, and then what went wrong with it, if anything.
    fn shows(&mut self, browser: &mut Browser) -> Result<Option<Option<String>>> {
        let state = self.ask(browser, "window.__ponte?.problem() ?? null")?.flatten();
        if let Some(problem) = state.as_ref().and_then(Value::as_str) {
            return Ok(Some((!problem.is_empty()).then(|| first_line(problem))));
        }
        if self.since.elapsed() > LOAD_TIMEOUT {
            return Err(failed(NOT_LOADED));
        }
        Ok(None)
    }
}

impl LoadingDetails {
    /// Loads more stories.
    pub fn add(&mut self, mut ids: Vec<String>) {
        ids.retain(|id| self.waiting.iter().chain(self.batches.iter().map(|b| &b.ids)).all(|known| !known.contains(id)));
        if !ids.is_empty() {
            self.waiting.push_back(ids);
        }
    }

    pub fn is_done(&self) -> bool {
        self.waiting.is_empty() && self.batches.is_empty()
    }

    /// Adds the stories that have loaded since the last call to `found`, and those that will not.
    /// Never waits for a story.
    pub fn look(&mut self, storybook: &Storybook, browser: &mut Browser, found: &mut Details) {
        let broken = |ids: Vec<String>, reason: &str| {
            ids.into_iter().map(|id| BrokenStory { id, reason: reason.into() }).collect::<Vec<_>>()
        };
        while self.batches.len() < MAX_BATCHES
            && let Some(ids) = self.waiting.pop_front()
        {
            // Without a story of its own, because that one could keep the page busy.
            match storybook.open_page(browser, "", [1280, 720], 1.0) {
                Ok(tab) => self.batches.push(Batch { ids, page: Page::new(tab), is_ready: false }),
                Err(e) => found.1.extend(broken(ids, &e.to_string())),
            }
        }
        for mut batch in std::mem::take(&mut self.batches) {
            let answer = batch.look(storybook, browser, found);
            let silence = batch.page.silence();
            let why = match answer {
                Err(e) => e.to_string(),
                Ok(()) if batch.is_ready && batch.ids.len() > 1 && silence > SPLIT_AFTER => {
                    // One of them keeps the page busy. The others load without it.
                    let half = batch.ids.split_off(batch.ids.len() / 2);
                    self.waiting.extend([batch.ids, half]);
                    let _ = batch.page.close(browser);
                    continue;
                }
                Ok(()) if silence > ANSWER_TIMEOUT => NO_ANSWER.into(),
                Ok(()) if batch.page.since.elapsed() > LOAD_TIMEOUT => NOT_LOADED.into(),
                Ok(()) if !batch.ids.is_empty() => {
                    self.batches.push(batch);
                    continue;
                }
                Ok(()) => String::new(),
            };
            let _ = batch.page.close(browser);
            found.1.extend(broken(batch.ids, &why));
        }
    }

    /// The code changed, so nothing of it matters any more.
    pub fn stop(&mut self, browser: &mut Browser) {
        self.waiting.clear();
        for batch in self.batches.drain(..) {
            let _ = batch.page.close(browser);
        }
    }
}

impl Batch {
    /// Moves the stories that have an answer to `found`.
    fn look(&mut self, storybook: &Storybook, browser: &mut Browser, found: &mut Details) -> Result<()> {
        if !self.is_ready {
            // That it shows no story does not matter.
            self.is_ready = self.page.shows(browser)?.is_some();
            return Ok(());
        }
        let Some(answer) = self.page.ask(browser, &format!("window.__ponte?.details({}) ?? null", json!(self.ids)))? else {
            return Ok(());
        };
        let list = match answer {
            Some(Value::Array(list)) => list,
            Some(_) => return Err(failed("this version of Storybook does not list the props of its stories")),
            // The page was loaded again.
            None => {
                self.is_ready = false;
                return Ok(());
            }
        };
        for story in list {
            let id = story["id"].as_str().unwrap_or("").to_string();
            self.ids.retain(|known| *known != id);
            match story["error"].as_str() {
                Some(why) => found.1.push(BrokenStory { id, reason: first_line(why) }),
                // One that cannot be read must not take the others with it.
                None => match serde_json::from_value::<StoryDetails>(story) {
                    Ok(mut story) => {
                        story.name = storybook.story(&id)?.name.clone();
                        found.0.push(story);
                    }
                    Err(e) => found.1.push(BrokenStory { id, reason: format!("its props cannot be read: {e}") }),
                },
            }
        }
        Ok(())
    }
}

impl Loading {
    /// The picture, once it is there. Never waits for the page.
    pub fn look(&mut self, browser: &mut Browser, Shot { story: id, args, options }: &Shot) -> Result<Option<Picture>> {
        if self.page.silence() > ANSWER_TIMEOUT {
            return Err(failed(NO_ANSWER));
        }
        let page = &mut self.page;
        match &self.step {
            Step::Shows => {
                let Some(problem) = page.shows(browser)? else {
                    return Ok(None);
                };
                // A story may only work with the props of the design.
                self.step = match problem {
                    _ if !args.is_empty() => Step::Props,
                    Some(why) => Step::HasFailed(why),
                    None => Step::Settles,
                };
            }
            Step::Props => {
                let Some(answer) = page.ask(browser, &format!("__ponte.setProps({}, {})", json!(id), json!(args)))? else {
                    return Ok(None);
                };
                self.step = match answer.as_ref().and_then(Value::as_str) {
                    Some("") => Step::Settles,
                    Some(why) => Step::HasFailed(first_line(why)),
                    None => Step::HasFailed("the page was reloaded".into()),
                };
            }
            Step::HasFailed(why) => {
                let Some(answer) = page.ask(browser, "window.__ponte?.hasFailed() ?? false")? else {
                    return Ok(None);
                };
                let why = why.clone();
                return Err(if answer == Some(Value::Bool(true)) { PonteError::Story(why) } else { failed(why) });
            }
            Step::Settles => {
                let PictureOptions { width, height, margin, .. } = options;
                let script = format!("__ponte.settle({}, {}, {margin})", json!(width), json!(height));
                let Some(shown) = page.ask(browser, &script)? else {
                    return Ok(None);
                };
                let (area, component, scale) = area(&shown.unwrap_or_default(), options)?;
                let picture = browser.start_picture(&page.tab, area, scale / options.scale)?;
                page.question = Some((picture, Instant::now()));
                self.step = Step::Paints(component, scale);
            }
            Step::Paints(component, scale) => {
                let Some((question, _)) = &page.question else {
                    return Err(failed("the picture was taken already"));
                };
                let Some(png) = browser.taken(question)? else {
                    return Ok(None);
                };
                page.question = None;
                return Ok(Some(Picture { png, component: *component, scale: *scale }));
            }
        }
        Ok(None)
    }

    pub fn age(&self) -> Duration {
        self.page.since.elapsed()
    }

    pub fn close(self, browser: &mut Browser) -> Result<()> {
        self.page.close(browser)
    }
}

/// The components of a Storybook.
#[derive(Debug, Clone, Default)]
pub struct Components {
    /// The stories of each, by the name that the workspace has for it. Components that share a name
    /// have their full title instead, such as `Atoms/Button` and `Molecules/Button`.
    pub stories: BTreeMap<String, Vec<Story>>,
    /// The titles behind each shared name, which is written as [`name_key`] does.
    shared: BTreeMap<String, Vec<String>>,
}

impl Components {
    /// The titles of the components that share this name.
    pub(crate) fn sharing(&self, name: &str) -> Option<&Vec<String>> {
        self.shared.get(&name_key(name))
    }

    /// The stories of each component with this name.
    pub(crate) fn called(&self, name: &str) -> Vec<&Vec<Story>> {
        match self.sharing(name) {
            Some(titles) => titles.iter().filter_map(|title| self.stories.get(title)).collect(),
            None => self.stories.get(name).into_iter().collect(),
        }
    }

    /// The component with a story that `is_it`, if there is only one.
    pub(crate) fn only(&self, is_it: impl Fn(&Story) -> bool) -> Option<&String> {
        let mut found = self.stories.iter().filter(|(_, own)| own.iter().any(&is_it));
        found.next().filter(|_| found.next().is_none()).map(|(name, _)| name)
    }
}

/// Finds the components of `stories`. Those that `ws` does not know are added to it, and those of an
/// earlier list are removed.
pub fn by_component(stories: &[Story], ws: &mut DesignSystemWorkspace) -> Components {
    // Stories may have been renamed or deleted since.
    ws.components.retain(|_, component| component.source != FROM_LIST);
    let mut files: Vec<(String, String)> = Vec::new();
    for component in ws.components.values() {
        for story in &component.stories {
            files.push((story.file.clone(), component.name.clone()));
        }
    }
    // The components of each name, with the name as it is written.
    let mut named: BTreeMap<String, Vec<(String, Vec<&Story>)>> = BTreeMap::new();
    for story in stories {
        let known = files.iter().filter(|(f, _)| same_file(f, &story.file));
        let name = known.max_by_key(|(f, _)| f.len()).map(|(_, name)| name.clone());
        let name = name.unwrap_or_else(|| component_name(story));
        let same_name = named.entry(name_key(&name)).or_default();
        match same_name.iter_mut().find(|(_, own)| own.iter().any(|s| is_same_component(s, story))) {
            Some((_, own)) => own.push(story),
            None => same_name.push((name, vec![story])),
        }
    }
    let mut found = Components::default();
    for (key, same_name) in named {
        let is_shared = same_name.len() > 1;
        for (name, own) in same_name {
            let title = &own[0].title;
            if is_shared {
                add_component(ws, title, Some(own[0]));
                found.shared.entry(key.clone()).or_default().push(title.clone());
            }
            // Links still find the shared name, and are told that it is not enough.
            add_component(ws, &name, (!is_shared).then_some(own[0]));
            let name = if is_shared { title.clone() } else { name };
            found.stories.entry(name).or_default().extend(own.into_iter().cloned());
        }
    }
    found
}

/// Adds a component that `ws` does not know. Without a `story`, only its name is certain.
fn add_component(ws: &mut DesignSystemWorkspace, name: &str, story: Option<&Story>) {
    if ws.components.contains_key(name) {
        return;
    }
    ws.upsert_component(CodeComponent {
        name: name.into(),
        file: story.and_then(|s| s.component_file.clone()),
        styles: None,
        summary: story.map(|s| format!("Storybook: {}", s.title)),
        when_to_use: Vec::new(),
        when_not_to_use: Vec::new(),
        props: Vec::new(),
        states: Vec::new(),
        stories: story.map(story_ref).into_iter().collect(),
        anti_patterns: Vec::new(),
        source: FROM_LIST.into(),
    });
}

fn story_ref(story: &Story) -> StoryRef {
    StoryRef {
        name: story.name.clone(),
        title: story.title.clone(),
        file: story.file.clone(),
        figma_node_ids: Vec::new(),
        figma_file_key: None,
    }
}

/// Whether two stories whose components have the same name show the same one.
fn is_same_component(a: &Story, b: &Story) -> bool {
    if normalize_title(&a.title) == normalize_title(&b.title) {
        return true;
    }
    match (&a.component_file, &b.component_file) {
        (Some(a), Some(b)) => a == b,
        // Without the files, only the code can have given two different titles the same name.
        _ => name_key(last_part(&a.title)) != name_key(last_part(&b.title)),
    }
}

/// A name as links compare it. One without any letters stays as it is, also as a part of a title.
fn name_key(name: &str) -> String {
    let key = normalize_component_key(name);
    if key.is_empty() || name.contains('/') { name.into() } else { key }
}

fn read_index(browser: &mut Browser, tab: &Tab, url: &str) -> Result<String> {
    match ask_index(browser, tab, url)? {
        (500, text) => Err(failed(format!("Storybook cannot list its stories: {}", first_line(&text)))),
        (_, text) => Ok(text),
    }
}

/// The list of stories with status 200, or with 500 what is wrong with it.
fn ask_index(browser: &mut Browser, tab: &Tab, url: &str) -> Result<(u64, String)> {
    let address = format!("{url}/index.json");
    browser.go_to(tab, &address).map_err(|_| {
        failed(format!("no Storybook answers at {url}. Is it running on this machine?"))
    })?;
    let script = "fetch(location.href).then(async r => [r.status, await r.text()])";
    let answer = browser.evaluate(tab, script)?.unwrap_or_default();
    match (answer[0].as_u64(), answer[1].as_str()) {
        (Some(200), Some(text)) if text.trim_start().starts_with('{') => Ok((200, text.to_string())),
        (Some(500), Some(text)) => Ok((500, text.to_string())),
        _ => Err(failed(format!(
            "{address} is not a list of stories. Ponte needs Storybook 7 or later"
        ))),
    }
}

/// The part of the page to take a picture of, the component's box in it, and the scale that fits.
fn area(shown: &Value, options: &PictureOptions) -> Result<(Rect, Rect, f32)> {
    let number = |i: usize| shown[i].as_f64().map(|n| n as f32);
    let (Some(x), Some(y), Some(width), Some(height)) = (number(0), number(1), number(2), number(3))
    else {
        return Err(failed("the story shows nothing in its own area of the page"));
    };
    // Browsers shift and shrink pictures that begin before the page does.
    let [left, top] = [x, y].map(|v| (v - options.margin).floor().max(0.0));
    let right = (x + width + options.margin).ceil();
    let bottom = (y + height + options.margin).ceil();
    if x + width <= 0.0 || y + height <= 0.0 {
        return Err(failed("the story shows the component outside the page"));
    }
    let area = Rect::new(left, top, right - left, bottom - top);
    // How large the component is in the code is only known now.
    let fits = (MAX_PICTURE / area.width.max(area.height) * 100.0).floor() / 100.0;
    if fits < options.scale.min(1.0) {
        return Err(failed(format!(
            "a picture of {:.0} × {:.0} at scale {} is too large",
            area.width,
            area.height,
            options.scale.min(1.0)
        )));
    }
    Ok((area, Rect::new(x - left, y - top, width, height), options.scale.min(fits)))
}

/// What Storybook says about a file, in one line instead of two.
fn mistake<'a>(mut lines: impl Iterator<Item = &'a str>) -> String {
    let [file, why] = [0; 2].map(|_| lines.next().unwrap_or("").trim());
    first_line(&format!("{} {why}", file.trim_start_matches("- ")))
}

fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("unknown error");
    line.chars().take(300).collect()
}

/// Whether two paths name the same file, seen from different folders.
pub(crate) fn same_file(a: &str, b: &str) -> bool {
    let [a, b] = [a, b].map(|p| p.trim_start_matches("./"));
    let ends = |long: &str, short: &str| {
        !short.is_empty()
            && long.strip_suffix(short).is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
    };
    ends(a, b) || ends(b, a)
}

fn component_name(story: &Story) -> String {
    let name: String = last_part(&story.title).chars().filter(|c| c.is_alphanumeric()).collect();
    if name.is_empty() { story.title.clone() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_files_are_recognized() {
        for url in [
            "http://localhost:6006",
            "http://localhost:6006/",
            "http://localhost:6006/?path=/story/a--b",
            "http://localhost:6006/iframe.html?id=a--b",
        ] {
            assert_eq!(base_url(url), "http://localhost:6006");
        }
        for url in ["https://example.com", "http://localhost.example.com:6006", "file:///tmp"] {
            assert!(url.parse::<Location>().is_err(), "{url}");
        }
        assert!("/no/such/folder".parse::<Location>().is_err());
        assert!(same_file("packages/ui/src/A.stories.tsx", "./src/A.stories.tsx"));
        assert!(!same_file("src/DataA.stories.tsx", "./A.stories.tsx"));
    }

    #[test]
    fn a_mistake_belongs_to_the_stories_of_its_file() {
        let story = |id: &str, file: &str| Story {
            id: id.into(),
            name: String::new(),
            title: String::new(),
            file: file.into(),
            component_file: None,
        };
        let stories = vec![story("a", "./src/A.stories.ts"), story("b", "./src/A.stories.tsx"), story("c", "")];
        let storybook = Storybook { url: String::new(), stories, folder: None };
        let broken = storybook.stories_named_in("Unable to index files:\n- ./src/A.stories.tsx:\n  Oops (2:7)\n  at x");
        let broken: Vec<_> = broken.iter().map(|b| (b.id.as_str(), b.reason.as_str())).collect();
        assert_eq!(broken, [("b", "./src/A.stories.tsx: Oops (2:7)")]);
    }

    #[test]
    fn only_stories_are_listed() {
        let index = r#"{ "v": 5, "entries": {
            "a--docs": { "type": "docs", "id": "a--docs", "name": "Docs", "title": "A" },
            "b--first": { "type": "story", "id": "b--first", "name": "First", "title": "B" },
            "a--one": { "type": "story", "id": "a--one", "name": "One", "title": "A", "importPath": "./a.stories.tsx" },
            "a--one:t": { "type": "story", "subtype": "test", "id": "a--one:t", "name": "t", "title": "A" }
        } }"#;
        let found = stories(index).unwrap();
        let ids: Vec<_> = found.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["b--first", "a--one"], "in the order of the file");
        assert_eq!(found[1].file, "./a.stories.tsx");
        assert!(stories(r#"{ "v": 5, "entries": {} }"#).is_err());
    }

    #[test]
    fn a_bad_entry_is_left_out() {
        let list = |entry: &str| {
            let good = r#""b--one": { "type": "story", "id": "b--one", "name": "One", "title": "B" }"#;
            let found = stories(&format!(r#"{{ "v": 5, "entries": {{ "a--one": {entry}, {good} }} }}"#));
            found.unwrap().into_iter().map(|s| s.id).collect::<Vec<_>>()
        };
        for bad in [
            r#"{ "type": "story", "id": "a--one", "name": null, "title": "A" }"#,
            r#"{ "type": "story", "id": "a--one", "name": "One" }"#,
            r#"{ "id": "a--one", "name": "One", "title": "A" }"#,
            r#"{ "type": "story", "id": 1, "name": "One", "title": "A" }"#,
            "null", "[]", "\"text\"",
        ] {
            assert_eq!(list(bad), ["b--one"], "{bad}");
        }
        // Without its file, a story still works.
        let no_file = r#"{ "type": "story", "id": "a--one", "name": "One", "title": "A", "importPath": null }"#;
        assert_eq!(list(no_file), ["a--one", "b--one"]);
        assert!(stories(r#"{ "v": 5, "entries": { "a": null } }"#).is_err(), "no story at all");
        assert!(stories(r#"{ "v": 5 }"#).is_err() && stories("{ cut").is_err());
    }
}
