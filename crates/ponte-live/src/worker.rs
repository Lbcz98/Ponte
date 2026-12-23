//! A Storybook that takes pictures beside the app, so that the app never waits for it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryIter};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ponte_core::Result;
use ponte_verify::{Browser, LaunchOptions, Stopper};

use crate::storybook::{
    failed, BrokenStory, Details, List, Loading, LoadingDetails, Location, Picture, Shot, Story, Storybook, Watch,
};

/// Stories that load at the same time.
const AT_ONCE: usize = 4;
/// The same with those that are slow, which others do not wait for.
const MOST: usize = 16;
const SLOW: Duration = Duration::from_secs(5);
/// How long to wait for the details of all stories, before giving those that are there.
const PATIENCE: Duration = Duration::from_secs(2);
/// How often to look whether the code changed. A change is reported once it was seen twice.
const LOOK: Duration = Duration::from_millis(200);
/// How often to ask for the list of stories while it has a mistake.
const ASK_AGAIN: Duration = Duration::from_secs(1);

enum Request {
    Details(Vec<String>),
    Pictures(Vec<Shot>),
}

pub(crate) enum Event {
    /// The stories, at first and whenever the code changed. What was known before is out of date.
    Stories(Vec<Story>),
    /// Storybook shows nothing until these are put right. Then [`Event::Stories`] follows.
    Mistake(Vec<BrokenStory>),
    /// What is known of the stories that were asked for. More may follow, if some are slow.
    Details(Details),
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

    /// Asks for more stories.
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

    let (mut details, mut found) = (LoadingDetails::default(), Details::default());
    // When to give the details that are there. `None` while nobody waits.
    let mut give_at: Option<Instant> = None;
    let mut shots: VecDeque<Shot> = VecDeque::new();
    let mut loading: Vec<(Shot, Loading)> = Vec::new();
    let mut next_look = Instant::now() + LOOK;
    // Whether Storybook shows nothing because of a mistake, and when to look at its list again.
    let mut ask_again: Option<Instant> = None;
    loop {
        let wait = if ask_again.is_none() && can_start(&loading) && !shots.is_empty() {
            Duration::ZERO
        } else if loading.is_empty() && details.is_done() {
            next_look.saturating_duration_since(Instant::now())
        } else {
            Duration::from_millis(10)
        };
        let mut next = requests.recv_timeout(wait);
        loop {
            match next {
                Ok(Request::Details(ids)) => {
                    details.add(ids);
                    give_at = Some(Instant::now() + PATIENCE);
                }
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
            // Not every change is reported, so a mistake may be gone without a word.
            let is_due = ask_again.is_some_and(|at| Instant::now() >= at);
            if code_changed(&storybook, &mut browser, &mut watch)? || is_due {
                details.stop(&mut browser);
                (found, give_at) = (Details::default(), None);
                shots.clear();
                for (_, story) in loading.drain(..) {
                    let _ = story.close(&mut browser);
                }
                // Without an answer, the stories say themselves what is wrong.
                match storybook.read_stories(&mut browser) {
                    Ok(List::Mistake(stories)) => {
                        ask_again = Some(Instant::now() + ASK_AGAIN);
                        tell(Event::Mistake(stories));
                    }
                    Ok(List::New) | Err(_) => {
                        ask_again = None;
                        tell(Event::Stories(storybook.stories.clone()));
                    }
                }
            }
            next_look = Instant::now() + LOOK;
        }
        if ask_again.is_some() {
            continue;
        }
        details.look(&storybook, &mut browser, &mut found);
        check(&browser)?;
        if !(found.0.is_empty() && found.1.is_empty()) {
            give_at = give_at.or_else(|| Some(Instant::now() + LOOK));
        }
        if give_at.is_some_and(|at| details.is_done() || Instant::now() >= at) {
            give_at = None;
            tell(Event::Details(std::mem::take(&mut found)));
        }
        while can_start(&loading)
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
        for (shot, mut story) in std::mem::take(&mut loading) {
            match story.look(&mut browser, &shot).transpose() {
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

fn can_start(loading: &[(Shot, Loading)]) -> bool {
    loading.len() < MOST && loading.iter().filter(|(_, story)| story.age() < SLOW).count() < AT_ONCE
}

fn code_changed(storybook: &Storybook, browser: &mut Browser, watch: &mut Watch) -> Result<bool> {
    let changed = storybook.changed(browser, watch);
    check(browser)?;
    Ok(changed.unwrap_or(false))
}

fn check(browser: &Browser) -> Result<()> {
    if browser.is_running() { Ok(()) } else { Err(failed("the browser was closed")) }
}
