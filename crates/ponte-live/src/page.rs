//! The real components for one page of a design, kept up to date while the code changes.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use ponte_code::DesignSystemWorkspace;
use ponte_core::{Guid, Rect};
use ponte_fig::{FigDocument, LibraryIndex};
use ponte_verify::LaunchOptions;
use serde_json::{Map, Value};

use crate::links::{design_options, Catalog, DesignComponent, Link, Sizes};
use crate::matching::StoryDetails;
use crate::storybook::{Location, Picture, PictureOptions, Shot};
use crate::variants::{Differences, VariantSet};
use crate::worker::{Event, Worker};

/// Memory for pictures that are not on screen.
const MAX_BYTES: usize = 512 << 20;
/// Longest side of a picture that is asked for, in pixels.
const MAX_SIDE: f32 = 4096.0;
/// Layers that are searched for copies of components.
const MAX_LAYERS: usize = 1_000_000;
/// Picture pixels per CSS pixel for variants, which are not zoomed.
const VARIANT_SCALE: f32 = 2.0;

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

/// A copy of a component on the page, or a variant of one.
pub struct LiveCopy {
    pub guid: Guid,
    /// `None` until its stories are known.
    pub link: Option<Link>,
    shot: Option<(String, Shot)>,
    /// The picture that was shown last, until the one for `shot` is there.
    shown: Option<String>,
    /// How much larger than the design it is shown.
    scale: f32,
}

impl LiveCopy {
    /// The story and the props that it shows now, chosen from the design or by hand.
    pub fn choice(&self) -> Option<(&str, &Map<String, Value>)> {
        self.shot.as_ref().map(|(_, shot)| (shot.story.as_str(), &shot.args))
    }

    /// The last picture stays until there is one for `shot`.
    fn aim(&mut self, shot: Option<Shot>, taken: &HashMap<String, Taken>) {
        let last = self.shot.take().map(|(key, _)| key);
        let last = last.filter(|key| taken.get(key).is_some_and(|t| t.picture.is_some()));
        self.shown = last.or_else(|| self.shown.take()).filter(|_| shot.is_some());
        self.shot = shot.map(|shot| (key(&shot), shot));
    }
}

/// Every variant of a component, next to its stories.
pub struct LiveVariants {
    pub set: VariantSet,
    /// One for each variant.
    pub copies: Vec<LiveCopy>,
    pub differences: Differences,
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
    /// Stories and props that were chosen by hand.
    changes: HashMap<Guid, (String, Map<String, Value>)>,
    /// The copy whose component is shown with all its variants.
    variants_of: Option<Guid>,
    variants: Option<LiveVariants>,
    taken: HashMap<String, Taken>,
    /// The pictures that were asked for, with their scale.
    asked: Vec<(String, f32)>,
    /// Whether the stories that were asked for last have an answer, or are slow.
    waits_for_details: bool,
    /// Stories that were asked for and are not known yet.
    unanswered: BTreeSet<String>,
    /// Stories whose file has a mistake, and which. Until it is put right, Storybook shows none.
    mistakes: HashMap<String, String>,
    /// The same mistake, which may be in a file whose stories are not on the page.
    paused: Option<String>,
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
            changes: HashMap::new(),
            variants_of: None,
            variants: None,
            taken: HashMap::new(),
            asked: Vec::new(),
            waits_for_details: false,
            unanswered: BTreeSet::new(),
            mistakes: HashMap::new(),
            paused: None,
            now: 0,
        }
    }

    /// Whether the Storybook has answered.
    pub fn is_connected(&self) -> bool {
        self.catalog.is_some()
    }

    /// Why no change of the code shows for now, although pictures from before may be there: a mistake
    /// in any file of stories keeps Storybook from showing all of them.
    pub fn paused(&self) -> Option<&str> {
        self.paused.as_deref()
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
                    self.unanswered.clear();
                    self.mistakes.clear();
                    self.paused = None;
                    self.matched = false;
                }
                Event::Mistake(why, stories) => {
                    self.paused = Some(why);
                    self.mistakes = stories.into_iter().map(|b| (b.id, b.reason)).collect();
                }
                Event::Details((good, bad)) => {
                    self.waits_for_details = false;
                    self.matched = false;
                    let ids = good.iter().map(|d| &d.id).chain(bad.iter().map(|b| &b.id));
                    ids.for_each(|id| _ = self.unanswered.remove(id));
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
        if let (Err(_), Some(taken)) = (&result, self.taken.get_mut(&key))
            && taken.fresh && taken.error.is_none()
        {
            // Only a sharper one does not work, and that is not tried again.
            taken.tried = taken.tried.max(scale);
            return;
        }
        let (picture, error) = match result {
            Ok(picture) => {
                let scale = picture.scale;
                (Some((Arc::new(picture), scale)), None)
            }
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
        let Some(catalog) = &mut self.catalog else {
            return false;
        };
        let set = self.variants_of.and_then(|copy| VariantSet::of(doc, libs, copy));
        let mut components: Vec<DesignComponent> =
            copies_on(doc, page).into_iter().filter_map(|g| DesignComponent::of(doc, libs, g)).collect();
        let on_page = components.len();
        components.extend(set.iter().flat_map(|s| s.variants.clone()));
        let mut unknown = catalog.unknown(doc, &components, ws);
        // The others do not wait for one that is slow.
        unknown.retain(|id| !self.unanswered.contains(id));
        if !unknown.is_empty() {
            self.unanswered.extend(unknown.iter().cloned());
            self.worker.load_details(unknown);
            self.waits_for_details = true;
            return false;
        }
        self.matched = true;
        // What was chosen by hand stays while the code still has it, also for other pages.
        self.changes.retain(|_, (story, _)| catalog.has(story));
        let links = catalog.links(doc, &components, ws);
        let variants_before = self.variants.take().map(|v| v.copies).unwrap_or_default();
        let before = std::mem::take(&mut self.copies).into_iter().chain(variants_before);
        let mut before: HashMap<Guid, LiveCopy> = before.map(|c| (c.guid, c)).collect();
        let mut copies: Vec<LiveCopy> = Vec::with_capacity(components.len());
        for (i, (component, link)) in components.iter().zip(links).enumerate() {
            let guid = component.uses[0].guid;
            let set = set.as_ref().filter(|_| i >= on_page);
            let options = match set {
                Some(set) => set.options(doc, guid),
                None => doc.get_node(&guid).map(|node| design_options(doc, node)),
            };
            let designed = link.picks.first().map(|p| (p.choice.story.clone(), p.choice.args.clone()));
            if let Some(by_hand) = self.changes.get_mut(&guid) {
                catalog.drop_unknown(&by_hand.0, &mut by_hand.1);
                // The copy may have become one of another component.
                if !link.listed.contains(&by_hand.0) || designed.as_ref() == Some(by_hand) {
                    self.changes.remove(&guid);
                }
            }
            let choice = designed.map(|designed| self.changes.get(&guid).cloned().unwrap_or(designed));
            let shot = choice.zip(options).map(|((story, args), options)| {
                Shot { story, args, options: PictureOptions { scale: 1.0, ..options } }
            });
            let mut copy = before
                .remove(&guid)
                .unwrap_or(LiveCopy { guid, link: None, shot: None, shown: None, scale: 1.0 });
            copy.scale = set.map_or(1.0, |s| s.scale);
            // While its stories are loaded again, it stays as it was.
            let is_same = copy.link.as_ref().is_some_and(|l| l.design == link.design);
            if !(link.is_loading && is_same) {
                copy.aim(shot, &self.taken);
                copy.link = Some(link).filter(|l| !l.is_loading);
            }
            copies.push(copy);
        }
        self.variants = set.map(|set| {
            let copies = copies.split_off(on_page);
            let links: Vec<Link> = copies.iter().filter_map(|c| c.link.clone()).collect();
            LiveVariants { set, differences: Differences::new(&links, catalog), copies }
        });
        self.copies = copies;
        self.places = self.copies.iter().enumerate().map(|(i, c)| (c.guid, i)).collect();
        true
    }

    /// Shows a copy with another story or other props than the design has, or with `None` as the
    /// design has it. Only the picture changes, never the design or the code.
    pub fn change(&mut self, guid: Guid, choice: Option<(String, Map<String, Value>)>) {
        let Some(copy) = self.places.get(&guid).and_then(|i| self.copies.get_mut(*i)) else {
            return;
        };
        let designed = copy.link.as_ref().and_then(|l| l.picks.first()).map(|p| &p.choice);
        let designed = designed.map(|c| (c.story.clone(), c.args.clone()));
        let choice = choice.filter(|c| Some(c) != designed.as_ref());
        match &choice {
            Some(choice) => _ = self.changes.insert(guid, choice.clone()),
            None => _ = self.changes.remove(&guid),
        }
        let options = copy.shot.as_ref().map(|(_, shot)| shot.options.clone());
        let shot = choice.or(designed).zip(options);
        copy.aim(shot.map(|((story, args), options)| Shot { story, args, options }), &self.taken);
    }

    /// Whether the story or the props were chosen by hand.
    pub fn is_changed(&self, copy: &LiveCopy) -> bool {
        self.changes.contains_key(&copy.guid)
    }

    /// What is known of a story.
    pub fn story(&self, id: &str) -> Option<&StoryDetails> {
        self.catalog.as_ref()?.details(id)
    }

    /// Shows all variants of the component that `copy` is a copy of, or none.
    pub fn show_variants(&mut self, copy: Option<Guid>) {
        if self.variants_of != copy {
            self.variants_of = copy;
            self.matched = false;
        }
    }

    /// The variants of [`LivePage::show_variants`], once the stories are known.
    pub fn variants(&self) -> Option<&LiveVariants> {
        self.variants.as_ref().filter(|v| Some(v.set.copy) == self.variants_of)
    }

    /// Asks for the pictures of `view`, a part of the page, that are missing or out of date.
    /// `scale` is the number of screen pixels per pixel of the design.
    pub fn show(&mut self, doc: &FigDocument, view: Rect, scale: f32) {
        if !self.matched {
            return;
        }
        self.now += 1;
        let mut wanted: Vec<(f32, String, Shot)> = Vec::new();
        // The variants cover the page, so they come first.
        let variants = self.variants.iter().flat_map(|v| &v.copies).enumerate();
        let variants = variants.map(|(i, copy)| (copy, Some(i as f32 - MAX_LAYERS as f32)));
        for (copy, place) in variants.chain(self.copies.iter().map(|copy| (copy, None))) {
            let (Some((key, shot)), Some(node)) = (&copy.shot, doc.get_node(&copy.guid)) else {
                continue;
            };
            let b = node.abs_bounds;
            let is_near = b.right() >= view.x && b.x <= view.right() && b.bottom() >= view.y && b.y <= view.bottom();
            if place.is_none() && !is_near {
                continue;
            }
            let scale = if place.is_some() { VARIANT_SCALE } else { scale };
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
            let away = place.unwrap_or(away);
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
        let Some((key, shot)) = &copy.shot else {
            return copy.link.as_ref().map_or(CopyState::Loading, |l| CopyState::Unlinked(l.problem()));
        };
        if let Some(why) = self.mistakes.get(&shot.story) {
            return CopyState::Failed(why.clone());
        }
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
        Some(Sizes { design: [node.width * copy.scale, node.height * copy.scale], code })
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
