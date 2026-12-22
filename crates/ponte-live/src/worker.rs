//! A Storybook that takes pictures beside the app, so that the app never waits for it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryIter};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ponte_core::Result;
use ponte_verify::{Browser, LaunchOptions, Stopper};

use crate::matching::StoryDetails;
use crate::storybook::{
    failed, finish_picture, BrokenStory, Loading, Location, Picture, Shot, Story, Storybook, Watch,
};

/// Stories that load at the same time.
const AT_ONCE: usize = 4;
/// How often to look whether the code changed. A change is reported once it was seen twice.
const LOOK: Duration = Duration::from_millis(200);

enum Request {
    Details(Vec<String>),
    Pictures(Vec<Shot>),
}

pub(crate) enum Event {
    /// The stories, at first and whenever the code changed. What was known before is out of date.
    Stories(Vec<Story>),
    Details(Vec<StoryDetails>, Vec<BrokenStory>),
    Picture(Shot, std::result::Result<Picture, String>),
    /// Nothing more will come.
    Stopped(String),
}

#[derive(Default)]
struct Ending {
    requested: AtomicBool,
    browser: Mutex<Option<Stopper>>,
}

/// Dropping it ends the browser.
pub(crate) struct Worker {
    requests: Option<Sender<Request>>,
    events: Receiver<Event>,
    ending: Arc<Ending>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// `wake` is called whenever there are new events.
    pub fn start(location: Location, launch: LaunchOptions, wake: impl Fn() + Send + 'static) -> Self {
        let (requests, asked) = channel();
        let (send, events) = channel();
        let ending = Arc::new(Ending::default());
        let end = ending.clone();
        let thread = std::thread::spawn(move || {
            let tell = |event| {
                // The app may have closed it meanwhile.
                let _ = send.send(event);
                wake();
            };
            if let Err(e) = work(&location, &launch, &asked, &end, &tell) {
                tell(Event::Stopped(e.to_string()));
            }
        });
        Self { requests: Some(requests), events, ending, thread: Some(thread) }
    }

    pub fn events(&self) -> TryIter<'_, Event> {
        self.events.try_iter()
    }

    pub fn load_details(&self, ids: Vec<String>) {
        self.ask(Request::Details(ids));
    }

    /// The pictures to take, most important first. They replace those that were asked for before,
    /// except the few that are already being taken.
    pub fn take_pictures(&self, shots: Vec<Shot>) {
        self.ask(Request::Pictures(shots));
    }

    fn ask(&self, request: Request) {
        if let Some(requests) = &self.requests {
            // When the thread has ended, an event says so.
            let _ = requests.send(request);
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.ending.requested.store(true, Ordering::SeqCst);
        self.requests = None;
        // A story may take a minute to load. Without its browser, the thread ends at once.
        if let Some(browser) = &*self.ending.browser.lock().unwrap_or_else(PoisonError::into_inner) {
            browser.stop();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Runs until the app closes it (`Ok`) or the browser is gone.
fn work(
    location: &Location,
    launch: &LaunchOptions,
    requests: &Receiver<Request>,
    ending: &Ending,
    tell: &impl Fn(Event),
) -> Result<()> {
    let mut browser = Browser::launch(launch)?;
    *ending.browser.lock().unwrap_or_else(PoisonError::into_inner) = Some(browser.stopper());
    if ending.requested.load(Ordering::SeqCst) {
        return Ok(());
    }
    let mut storybook = Storybook::open(&mut browser, location)?;
    let mut watch = storybook.watch(&mut browser)?;
    tell(Event::Stories(storybook.stories.clone()));

    let mut details: Vec<String> = Vec::new();
    let mut shots: VecDeque<Shot> = VecDeque::new();
    let mut loading: Vec<(Shot, Loading)> = Vec::new();
    let mut next_look = Instant::now() + LOOK;
    loop {
        let can_start = !shots.is_empty() && loading.len() < AT_ONCE;
        let wait = if can_start || !details.is_empty() {
            Duration::ZERO
        } else if loading.is_empty() {
            next_look.saturating_duration_since(Instant::now())
        } else {
            Duration::from_millis(10)
        };
        let mut next = requests.recv_timeout(wait);
        loop {
            match next {
                Ok(Request::Details(ids)) => details = ids,
                Ok(Request::Pictures(wanted)) => {
                    shots = wanted.into_iter().filter(|s| loading.iter().all(|(l, _)| l != s)).collect();
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
            next = requests.recv_timeout(Duration::ZERO);
        }
        if ending.requested.load(Ordering::SeqCst) {
            return Ok(());
        }

        if Instant::now() >= next_look {
            if code_changed(&storybook, &mut browser, &mut watch)? {
                details.clear();
                shots.clear();
                for (_, story) in loading.drain(..) {
                    let _ = story.close(&mut browser);
                }
                // While its list has a mistake, Storybook does not give any. The stories then
                // say themselves what is wrong.
                let _ = storybook.read_stories(&mut browser);
                tell(Event::Stories(storybook.stories.clone()));
            }
            next_look = Instant::now() + LOOK;
        }
        if !details.is_empty() {
            let ids = std::mem::take(&mut details);
            let (answer, reason) = match storybook.details(&mut browser, &ids) {
                Ok(answer) => (answer, "Storybook knows nothing about it".to_string()),
                Err(e) => (Default::default(), e.to_string()),
            };
            check(&browser)?;
            let (good, mut bad) = answer;
            // Every story gets an answer, or the page would ask again and again.
            for id in ids {
                if good.iter().all(|d| d.id != id) && bad.iter().all(|b| b.id != id) {
                    bad.push(BrokenStory { id, reason: reason.clone() });
                }
            }
            tell(Event::Details(good, bad));
        }
        while loading.len() < AT_ONCE
            && let Some(shot) = shots.pop_front()
        {
            match storybook.start_picture(&mut browser, &shot) {
                Ok(story) => loading.push((shot, story)),
                Err(e) => {
                    check(&browser)?;
                    tell(Event::Picture(shot, Err(e.to_string())));
                }
            }
        }
        for (shot, story) in std::mem::take(&mut loading) {
            match finish_picture(&mut browser, &story, &shot) {
                None => loading.push((shot, story)),
                Some(picture) => {
                    let _ = story.close(&mut browser);
                    check(&browser)?;
                    tell(Event::Picture(shot, picture.map_err(|e| e.to_string())));
                }
            }
        }
    }
}

fn code_changed(storybook: &Storybook, browser: &mut Browser, watch: &mut Watch) -> Result<bool> {
    let changed = storybook.changed(browser, watch);
    check(browser)?;
    Ok(changed.unwrap_or(false))
}

fn check(browser: &Browser) -> Result<()> {
    if browser.is_running() { Ok(()) } else { Err(failed("the browser was closed")) }
}
