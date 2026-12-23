//! A Storybook on this machine: its list of stories, their props, and pictures of them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime};

use ponte_code::DesignSystemWorkspace;
use ponte_core::{CodeComponent, PonteError, Rect, Result, StoryRef};
use ponte_verify::{check_url, Browser, Tab};
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};

use crate::matching::StoryDetails;
use crate::serve::FolderServer;

/// A development server may first have to compile the story.
const LOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// Largest side of a picture in pixels.
const MAX_PICTURE: f32 = 8192.0;

pub(crate) fn failed(what: impl Into<String>) -> PonteError {
    PonteError::Browser(what.into())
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

/// A picture whose story is still loading.
pub(crate) struct Loading {
    tab: Tab,
    since: Instant,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PictureOptions {
    /// Size of the browser window, which breakpoints and the size of a rem depend on.
    pub window: [u32; 2],
    /// Pixels of the picture per CSS pixel.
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
}

#[derive(Deserialize)]
struct Index {
    #[serde(deserialize_with = "in_order")]
    entries: Vec<Entry>,
}

/// The values of an object in their own order, which is the order of the story files.
fn in_order<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Vec<Entry>, D::Error> {
    struct Entries;
    impl<'de> Visitor<'de> for Entries {
        type Value = Vec<Entry>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object with stories")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Vec<Entry>, A::Error> {
            let mut entries = Vec::new();
            while let Some((_, entry)) = map.next_entry::<IgnoredAny, Entry>()? {
                entries.push(entry);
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
    #[serde(default)]
    import_path: String,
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
            file: e.import_path,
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

    /// Reads the list of stories again. It stays as it was if that fails.
    pub(crate) fn read_stories(&mut self, browser: &mut Browser) -> Result<()> {
        let tab = browser.open_tab([800, 600], 1.0)?;
        let index = read_index(browser, &tab, &self.url);
        browser.close_tab(tab)?;
        self.stories = stories(&index?)?;
        Ok(())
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
    /// separately.
    pub fn details(
        &self,
        browser: &mut Browser,
        ids: &[String],
    ) -> Result<(Vec<StoryDetails>, Vec<BrokenStory>)> {
        let Some(first) = ids.first() else {
            return Ok(Default::default());
        };
        let tab = self.open_story(browser, first, [1280, 720], 1.0)?;
        // Which story is shown does not matter here, nor whether it works.
        let answer = wait_for_story(browser, &tab)
            .and_then(|()| browser.evaluate(&tab, &format!("__ponte.details({})", json!(ids))));
        browser.close_tab(tab)?;
        let answer = answer?.unwrap_or_default();
        let Value::Array(list) = answer else {
            return Err(failed("this version of Storybook does not list the props of its stories"));
        };
        let (mut good, mut bad) = (Vec::new(), Vec::new());
        for story in list {
            match story["error"].as_str() {
                Some(why) => bad.push(BrokenStory {
                    id: story["id"].as_str().unwrap_or("").into(),
                    reason: first_line(why),
                }),
                None => good.push(serde_json::from_value(story)?),
            }
        }
        for story in &mut good {
            let story: &mut StoryDetails = story;
            story.name = self.story(&story.id)?.name.clone();
        }
        Ok((good, bad))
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
        let loading = self.start_picture(browser, &shot)?;
        let picture = loop {
            if let Some(picture) = finish_picture(browser, &loading, &shot) {
                break picture;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        loading.close(browser)?;
        picture.map_err(|e| match e {
            PonteError::Browser(why) => failed(format!("{id}: {why}")),
            PonteError::Story(why) => PonteError::Story(format!("{id}: {why}")),
            other => other,
        })
    }

    pub(crate) fn start_picture(&self, browser: &mut Browser, shot: &Shot) -> Result<Loading> {
        self.story(&shot.story)?;
        let tab = self.open_story(browser, &shot.story, shot.options.window, shot.options.scale)?;
        Ok(Loading { tab, since: Instant::now() })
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

impl Loading {
    pub fn close(self, browser: &mut Browser) -> Result<()> {
        browser.close_tab(self.tab)
    }
}

/// The stories of each component, by the name that `ws` uses for it. A component that is only
/// known from the stories is added to `ws`.
pub fn by_component<'a>(
    stories: &'a [Story],
    ws: &mut DesignSystemWorkspace,
) -> BTreeMap<String, Vec<&'a Story>> {
    let mut files: Vec<(String, String)> = Vec::new();
    for component in ws.components.values() {
        for story in &component.stories {
            files.push((story.file.clone(), component.name.clone()));
        }
    }
    let mut found: BTreeMap<String, Vec<&Story>> = BTreeMap::new();
    for story in stories {
        let known = files.iter().filter(|(f, _)| same_file(f, &story.file));
        let name = known.max_by_key(|(f, _)| f.len()).map(|(_, name)| name.clone());
        let name = name.unwrap_or_else(|| component_name(story));
        if !ws.components.contains_key(&name) {
            ws.upsert_component(CodeComponent {
                name: name.clone(),
                file: story.component_file.clone(),
                styles: None,
                summary: Some(format!("Storybook: {}", story.title)),
                when_to_use: Vec::new(),
                when_not_to_use: Vec::new(),
                props: Vec::new(),
                states: Vec::new(),
                stories: vec![StoryRef {
                    name: story.name.clone(),
                    title: story.title.clone(),
                    file: story.file.clone(),
                    figma_node_ids: Vec::new(),
                    figma_file_key: None,
                }],
                anti_patterns: Vec::new(),
                source: "storybook".into(),
            });
        }
        found.entry(name).or_default().push(story);
    }
    found
}

fn read_index(browser: &mut Browser, tab: &Tab, url: &str) -> Result<String> {
    let address = format!("{url}/index.json");
    browser.go_to(tab, &address).map_err(|_| {
        failed(format!("no Storybook answers at {url}. Is it running on this machine?"))
    })?;
    let script = "fetch(location.href).then(async r => [r.status, await r.text()])";
    let answer = browser.evaluate(tab, script)?.unwrap_or_default();
    match (answer[0].as_u64(), answer[1].as_str()) {
        (Some(200), Some(text)) if text.trim_start().starts_with('{') => Ok(text.to_string()),
        (Some(500), Some(text)) => Err(failed(format!(
            "Storybook cannot list its stories: {}",
            first_line(text)
        ))),
        _ => Err(failed(format!(
            "{address} is not a list of stories. Ponte needs Storybook 7 or later"
        ))),
    }
}

/// Whether the story is shown yet, and then what went wrong with it, if anything.
fn story_state(browser: &mut Browser, tab: &Tab, since: Instant) -> Result<Option<Option<String>>> {
    let state = browser.evaluate(tab, "window.__ponte?.problem() ?? null")?;
    if let Some(problem) = state.as_ref().and_then(Value::as_str) {
        return Ok(Some((!problem.is_empty()).then(|| first_line(problem))));
    }
    if since.elapsed() > LOAD_TIMEOUT {
        return Err(failed("the story did not finish loading"));
    }
    Ok(None)
}

fn wait_for_story(browser: &mut Browser, tab: &Tab) -> Result<()> {
    let since = Instant::now();
    while story_state(browser, tab, since)?.is_none() {
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// The picture, once the story is shown.
pub(crate) fn finish_picture(browser: &mut Browser, loading: &Loading, shot: &Shot) -> Option<Result<Picture>> {
    match story_state(browser, &loading.tab, loading.since) {
        Ok(None) => None,
        Ok(Some(problem)) => Some(take_picture(browser, &loading.tab, shot, problem)),
        Err(e) => Some(Err(e)),
    }
}

fn take_picture(
    browser: &mut Browser,
    tab: &Tab,
    Shot { story: id, args, options }: &Shot,
    mut problem: Option<String>,
) -> Result<Picture> {
    // A story may only work with the props of the design.
    if !args.is_empty() {
        let script = format!("__ponte.setProps({}, {})", json!(id), json!(args));
        let answer = browser.evaluate(tab, &script)?;
        problem = match answer.as_ref().and_then(Value::as_str) {
            Some("") => None,
            Some(why) => Some(first_line(why)),
            None => Some("the page was reloaded".into()),
        };
    }
    if let Some(why) = problem {
        let has_failed = browser.evaluate(tab, "window.__ponte?.hasFailed() ?? false")? == Some(Value::Bool(true));
        return Err(if has_failed { PonteError::Story(why) } else { failed(why) });
    }
    let shown = browser.evaluate(tab, &format!("__ponte.settle({}, {})", json!(options.width), json!(options.height)))?;
    let shown = shown.unwrap_or_default();
    let number = |i: usize| shown[i].as_f64().map(|n| n as f32);
    let (Some(x), Some(y), Some(width), Some(height)) = (number(0), number(1), number(2), number(3))
    else {
        return Err(failed("the story shows nothing in its own area of the page"));
    };
    let [left, top] = [x, y].map(|v| (v - options.margin).floor());
    let right = (x + width + options.margin).ceil();
    let bottom = (y + height + options.margin).ceil();
    let area = Rect::new(left, top, right - left, bottom - top);
    if area.width.max(area.height) * options.scale > MAX_PICTURE {
        return Err(failed(format!(
            "a picture of {:.0} × {:.0} at scale {} is too large",
            area.width, area.height, options.scale
        )));
    }
    Ok(Picture {
        png: browser.picture(tab, area)?,
        component: Rect::new(x - left, y - top, width, height),
    })
}

fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("unknown error");
    line.chars().take(300).collect()
}

/// Whether two paths name the same file, seen from different folders.
fn same_file(a: &str, b: &str) -> bool {
    let [a, b] = [a, b].map(|p| p.trim_start_matches("./"));
    let ends = |long: &str, short: &str| {
        !short.is_empty()
            && long.strip_suffix(short).is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
    };
    ends(a, b) || ends(b, a)
}

fn component_name(story: &Story) -> String {
    let last = story.title.rsplit('/').next().unwrap_or(&story.title);
    let name: String = last.chars().filter(|c| c.is_alphanumeric()).collect();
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
}
