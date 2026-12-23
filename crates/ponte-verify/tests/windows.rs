//! Pages in several windows. On its own, because `browser.rs` counts the browsers that it runs.

use std::time::{Duration, Instant};

use ponte_verify::{find_browser, Browser, LaunchOptions};

/// `None` on a developer's machine without a browser. CI must have one.
fn launch() -> Option<Browser> {
    if find_browser().is_none() && std::env::var_os("CI").is_none() {
        eprintln!("NOT TESTED: no browser found, name one in PONTE_CHROME");
        return None;
    }
    let options = LaunchOptions {
        no_sandbox: std::env::var_os("PONTE_CHROME_NO_SANDBOX").is_some(),
        ..LaunchOptions::default()
    };
    Some(Browser::launch(&options).unwrap())
}

/// macOS tells a browser which of its windows are covered by others, a moment after they open.
#[test]
fn pages_behind_others_are_drawn() {
    let Some(mut browser) = launch() else { return };
    let tabs: Vec<_> = (0..12).map(|_| browser.open_tab([1280, 720], 1.0).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(1500));
    let drawn = "Promise.race([
        new Promise((done) => requestAnimationFrame(() => done(document.visibilityState))),
        new Promise((done) => setTimeout(() => done('not drawn'), 5000)),
    ])";
    let questions: Vec<_> = tabs.iter().map(|tab| browser.start_evaluate(tab, drawn).unwrap()).collect();
    for question in &questions {
        let deadline = Instant::now() + Duration::from_secs(20);
        let answer = loop {
            if let Some(answer) = browser.evaluated(question).unwrap() {
                break answer;
            }
            assert!(Instant::now() < deadline, "no answer");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(answer, Some("visible".into()));
    }
}
