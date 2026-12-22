//! The real components for one page of a design, kept up to date while the code changes.

use std::collections::HashMap;
use std::sync::Arc;

use ponte_code::DesignSystemWorkspace;
use ponte_core::{Guid, Rect};
use ponte_fig::{FigDocument, LibraryIndex};
use ponte_verify::LaunchOptions;

use crate::links::{design_options, Catalog, DesignComponent, Link, Sizes};
use crate::storybook::{Location, Picture, PictureOptions, Shot};
use crate::worker::{Event, Worker};

/// Memory for pictures that are not on screen.
const MAX_BYTES: usize = 512 << 20;
/// Longest side of a picture that is asked for, in pixels.
const MAX_SIDE: f32 = 4096.0;
/// Layers that are searched for copies of components.
const MAX_LAYERS: usize = 1_000_000;

/// What the page shows for a copy of a component.
#[derive(Debug, Clone, PartialEq)]
pub enum CopyState {
    /// Waiting for a picture of the code as it is now.
    Loading,
    Live,
    /// The code has no counterpart, or none is known. Says why.
    Unlinked(String),
    /// The story does not work. Says why.
    Failed(String),
}

/// A copy of a component on the page.
pub struct LiveCopy {
    pub guid: Guid,
    /// `None` until the stories are known.
    pub link: Option<Link>,
    shot: Option<(String, Shot)>,
    /// The picture that was shown last, until the one for `shot` is there.
    shown: Option<String>,
}

struct Taken {
    /// The last picture that worked, and its pixels per CSS pixel.
    picture: Option<(Arc<Picture>, f32)>,
    /// The scale of the last attempt.
    tried: f32,
    error: Option<String>,
    /// Whether it shows the code as it is now.
    fresh: bool,
    used: u64,
}

impl Taken {
    fn bytes(&self) -> usize {
        self.picture.as_ref().map_or(0, |(p, scale)| {
            // The margin counts little.
            (p.component.width * p.component.height * scale * scale * 4.0) as usize
        })
    }
}

/// What changed since the last call of [`LivePage::update`].
#[derive(Debug, Default)]
pub struct Update {
    /// Other pictures or states are to be shown.
    pub redraw: bool,
    /// The connection ended, and why.
    pub stopped: Option<String>,
}

pub struct LivePage {
    worker: Worker,
    catalog: Option<Catalog>,
    /// Whether the links fit the stories and the design as they are now.
    matched: bool,
    copies: Vec<LiveCopy>,
    places: HashMap<Guid, usize>,
    taken: HashMap<String, Taken>,
    /// The pictures that were asked for, with their scale.
    asked: Vec<(String, f32)>,
    waits_for_details: bool,
    now: u64,
}

impl LivePage {
    /// Starts a browser with the Storybook. `wake` is called whenever [`LivePage::update`] has
    /// something to do.
    pub fn start(location: Location, wake: impl Fn() + Send + 'static) -> Self {
        Self::start_with(location, LaunchOptions::default(), wake)
    }

    pub fn start_with(location: Location, launch: LaunchOptions, wake: impl Fn() + Send + 'static) -> Self {
        Self {
            worker: Worker::start(location, launch, wake),
            catalog: None,
            matched: false,
            copies: Vec::new(),
            places: HashMap::new(),
            taken: HashMap::new(),
            asked: Vec::new(),
            waits_for_details: false,
            now: 0,
        }
    }

    /// Whether the Storybook has answered.
    pub fn is_connected(&self) -> bool {
        self.catalog.is_some()
    }

    /// Takes in what the browser reported. Never waits.
    pub fn update(&mut self) -> Update {
        let mut update = Update::default();
        for event in self.worker.events().collect::<Vec<_>>() {
            update.redraw = true;
            match event {
                Event::Stories(stories) => {
                    self.catalog = Some(Catalog::new(stories));
                    self.taken.values_mut().for_each(|t| t.fresh = false);
                    self.asked.clear();
                    self.waits_for_details = false;
                    self.matched = false;
                }
                Event::Details(good, bad) => {
                    self.waits_for_details = false;
                    if let Some(catalog) = &mut self.catalog {
                        catalog.add(good, bad);
                    }
                }
                Event::Picture(shot, result) => self.keep(&shot, result),
                Event::Stopped(why) => update.stopped = Some(why),
            }
        }
        update
    }

    fn keep(&mut self, shot: &Shot, result: Result<Picture, String>) {
        let (key, scale) = (key(shot), shot.options.scale);
        self.asked.retain(|a| *a != (key.clone(), scale));
        let (picture, error) = match result {
            Ok(picture) => (Some((Arc::new(picture), scale)), None),
            // What was there before stays.
            Err(why) => (self.taken.get(&key).and_then(|t| t.picture.clone()), Some(why)),
        };
        self.now += 1;
        self.taken.insert(key, Taken { picture, tried: scale, error, fresh: true, used: self.now });
    }

    /// The design or the links changed, or another page is shown.
    pub fn design_changed(&mut self) {
        self.matched = false;
    }

    /// Finds the story for every copy on the page, if anything changed. Call it after
    /// [`LivePage::update`]. Returns whether it did.
    pub fn find_stories(
        &mut self,
        doc: &FigDocument,
        libs: &LibraryIndex,
        ws: &mut DesignSystemWorkspace,
        page: Guid,
    ) -> bool {
        if self.matched || self.waits_for_details {
            return false;
        }
        let Some(catalog) = &self.catalog else {
            return false;
        };
        let components: Vec<DesignComponent> =
            copies_on(doc, page).into_iter().filter_map(|g| DesignComponent::of(doc, libs, g)).collect();
        let unknown = catalog.unknown(doc, &components, ws);
        if !unknown.is_empty() {
            self.worker.load_details(unknown);
            self.waits_for_details = true;
            return false;
        }
        self.matched = true;
        let links = catalog.links(doc, &components, ws);
        let mut before: HashMap<Guid, LiveCopy> =
            std::mem::take(&mut self.copies).into_iter().map(|c| (c.guid, c)).collect();
        for (component, link) in components.iter().zip(links) {
            let guid = component.uses[0].guid;
            let shot = link.picks.first().and_then(|pick| {
                let options = PictureOptions { scale: 1.0, ..design_options(doc, doc.get_node(&guid)?) };
                let (story, args) = (pick.choice.story.clone(), pick.choice.args.clone());
                let shot = Shot { story, args, options };
                Some((key(&shot), shot))
            });
            let shown = before.remove(&guid).and_then(|c| match c.shot {
                Some((key, _)) if self.taken.get(&key).is_some_and(|t| t.picture.is_some()) => Some(key),
                _ => c.shown,
            });
            let shown = shown.filter(|_| shot.is_some());
            self.copies.push(LiveCopy { guid, link: Some(link), shot, shown });
        }
        self.places = self.copies.iter().enumerate().map(|(i, c)| (c.guid, i)).collect();
        true
    }

    /// Asks for the pictures of `view`, a part of the page, that are missing or out of date.
    /// `scale` is the number of screen pixels per pixel of the design.
    pub fn show(&mut self, doc: &FigDocument, view: Rect, scale: f32) {
        if !self.matched {
            return;
        }
        self.now += 1;
        let mut wanted: Vec<(f32, String, Shot)> = Vec::new();
        for copy in &self.copies {
            let (Some((key, shot)), Some(node)) = (&copy.shot, doc.get_node(&copy.guid)) else {
                continue;
            };
            let b = node.abs_bounds;
            let is_near = b.right() >= view.x && b.x <= view.right() && b.bottom() >= view.y && b.y <= view.bottom();
            if !is_near {
                continue;
            }
            let fits = MAX_SIDE / node.width.max(node.height).max(1.0);
            let scale = if scale <= 1.0 || fits < 2.0 {
                1.0
            } else if scale <= 2.0 || fits < 4.0 {
                2.0
            } else {
                4.0
            };
            for key in [Some(key), copy.shown.as_ref()].into_iter().flatten() {
                if let Some(taken) = self.taken.get_mut(key) {
                    taken.used = self.now;
                }
            }
            let is_there = self.taken.get(key).is_some_and(|t| t.fresh && t.tried >= scale);
            if is_there {
                continue;
            }
            let away = (b.center_x() - view.center_x()).hypot(b.center_y() - view.center_y());
            let mut shot = shot.clone();
            shot.options.scale = scale;
            match wanted.iter_mut().find(|(_, k, _)| k == key) {
                Some(same) => {
                    same.0 = same.0.min(away);
                    same.2.options.scale = same.2.options.scale.max(scale);
                }
                None => wanted.push((away, key.clone(), shot)),
            }
        }
        wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let same = wanted.len() == self.asked.len()
            && wanted.iter().all(|(_, key, shot)| {
                self.asked.iter().any(|(k, s)| k == key && *s == shot.options.scale)
            });
        if !same {
            self.asked = wanted.iter().map(|(_, key, shot)| (key.clone(), shot.options.scale)).collect();
            self.worker.take_pictures(wanted.into_iter().map(|(_, _, shot)| shot).collect());
        }
        self.forget_pictures();
    }

    fn forget_pictures(&mut self) {
        let mut total: usize = self.taken.values().map(Taken::bytes).sum();
        while total > MAX_BYTES {
            let unused = self.taken.iter().filter(|(_, t)| t.used < self.now && t.bytes() > 0);
            let Some(key) = unused.min_by_key(|(_, t)| t.used).map(|(key, _)| key.clone()) else {
                return;
            };
            total -= self.taken.remove(&key).map_or(0, |t| t.bytes());
        }
    }

    pub fn copies(&self) -> &[LiveCopy] {
        &self.copies
    }

    pub fn copy(&self, guid: Guid) -> Option<&LiveCopy> {
        self.copies.get(*self.places.get(&guid)?)
    }

    /// The picture for a copy and its pixels per CSS pixel. It may be out of date; see
    /// [`LivePage::state`].
    pub fn picture(&self, copy: &LiveCopy) -> Option<(&Arc<Picture>, f32)> {
        let keys = [copy.shot.as_ref().map(|(key, _)| key), copy.shown.as_ref()];
        keys.into_iter().flatten().find_map(|key| {
            let (picture, scale) = self.taken.get(key)?.picture.as_ref()?;
            Some((picture, *scale))
        })
    }

    pub fn state(&self, copy: &LiveCopy) -> CopyState {
        let Some((key, _)) = &copy.shot else {
            return copy.link.as_ref().map_or(CopyState::Loading, |l| CopyState::Unlinked(l.problem()));
        };
        match self.taken.get(key).filter(|t| t.fresh) {
            None => CopyState::Loading,
            Some(Taken { error: Some(why), .. }) => CopyState::Failed(why.clone()),
            Some(_) => CopyState::Live,
        }
    }

    /// How large the copy is in the design and in the code, once there is a picture.
    pub fn sizes(&self, doc: &FigDocument, copy: &LiveCopy) -> Option<Sizes> {
        let node = doc.get_node(&copy.guid)?;
        let (picture, _) = self.picture(copy)?;
        let code = [picture.component.width, picture.component.height];
        Some(Sizes { design: [node.width, node.height], code })
    }
}

/// Names a picture. Copies that look the same share one, at any scale.
fn key(shot: &Shot) -> String {
    let PictureOptions { window, width, height, .. } = &shot.options;
    let args = serde_json::Value::Object(shot.args.clone());
    format!("{} {window:?} {width:?} {height:?} {args}", shot.story)
}

/// The visible copies of components on a page, without those inside other copies.
fn copies_on(doc: &FigDocument, page: Guid) -> Vec<Guid> {
    let mut found = Vec::new();
    let mut next = vec![page];
    for _ in 0..MAX_LAYERS {
        let Some(guid) = next.pop() else {
            break;
        };
        let Some(node) = doc.get_node(&guid).filter(|n| n.visible) else {
            continue;
        };
        if node.node_type == "INSTANCE" {
            found.push(guid);
        } else {
            next.extend(node.children.iter().rev());
        }
    }
    found
}
