//! Compares the design with what a real browser shows.
//!
//! A Chromium browser already installed on this machine is started without a window, with an empty
//! profile, and controlled through the Chrome DevTools Protocol on a loopback port. The page
//! marks its elements with the ids of the design's layers.
//!
//! [`Tab`] is the lower level: a page that stays open, for scripts and pictures.

mod browser;
mod compare;
mod page;

pub use browser::{find_browser, Browser, LaunchOptions, Question, Stopper};
pub use compare::{compare, expected_boxes, BoxDifference, ExpectedBox, VerifyReport};
pub use page::{check_url, MeasuredBox, Page, Tab, DEFAULT_ATTRIBUTE};
