//! Measuring pages in a real browser.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;

use ponte_core::Rect;
use ponte_verify::{check_url, find_browser, Browser, LaunchOptions, Page, DEFAULT_ATTRIBUTE};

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

#[test]
fn measures_html_and_local_pages() {
    let Some(mut browser) = launch() else { return };
    let html = r#"<!doctype html><style>body{margin:0;padding:10px}</style>
        <div data-node-id="1:1" style="width:50%;height:20.5px"><b>x</b></div>
        <div data-other="a:b" style="width:7px;height:2000px"></div>"#;
    let found = browser.measure(Page::Html(html), [420, 300], DEFAULT_ATTRIBUTE).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].id.as_str(), found[0].rect), ("1:1", Rect::new(10.0, 10.0, 200.0, 20.5)));
    let other = browser.measure(Page::Html(html), [420, 300], "data-other").unwrap();
    assert_eq!(other[0].rect.height, 2000.0);
    assert!(browser.measure(Page::Html("<p>"), [420, 300], DEFAULT_ATTRIBUTE).unwrap().is_empty());
    assert!(browser.measure(Page::Html(html), [420, 300], "a] *").is_err());

    // A page that adds its content later, and then moves it.
    let page = r#"<body style="margin:0"><script>setTimeout(() => {
        document.body.innerHTML = '<div data-node-id="1:2" style="width:30px;height:5px"></div>';
        let n = 0; const t = setInterval(() => { document.body.style.paddingTop = ++n + 'px'; if (n == 12) clearInterval(t) }, 40);
    }, 300)</script>"#;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", page.len());
            let _ = stream.write_all((head + page).as_bytes());
        }
    });
    let url = format!("http://127.0.0.1:{port}/story");
    let found = browser.measure(Page::Url(&url), [420, 300], DEFAULT_ATTRIBUTE).unwrap();
    assert_eq!(found[0].rect, Rect::new(0.0, 12.0, 30.0, 5.0));

    // Port 1 is never a web server.
    let error = browser.measure(Page::Url("http://127.0.0.1:1/"), [420, 300], DEFAULT_ATTRIBUTE).unwrap_err();
    assert!(error.to_string().contains("did not load"), "{error}");
}

#[test]
fn nothing_is_left_behind() {
    let ours = || {
        let start = format!("ponte-browser-{}-", std::process::id());
        let all = fs::read_dir(std::env::temp_dir()).unwrap();
        all.filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with(&start)).count()
    };
    // A program that ends at once, as a broken browser would.
    let options = LaunchOptions {
        executable: Some(std::env::current_exe().unwrap()),
        no_sandbox: false,
    };
    let error = Browser::launch(&options).err().expect("not a browser");
    assert!(error.to_string().contains("stopped right away"), "{error}");
    let options = LaunchOptions {
        executable: Some("/does/not/exist".into()),
        no_sandbox: false,
    };
    assert!(Browser::launch(&options).is_err());
    // The other test may be running a browser of its own.
    assert!(ours() <= 1);
}

#[test]
fn only_pages_on_this_machine() {
    for good in ["http://localhost", "http://LOCALHOST:6006/iframe.html?id=a", "https://127.0.0.1:1/#x", "http://[::1]:80/", "file:///tmp/a.html"] {
        assert!(check_url(good).is_ok(), "{good}");
    }
    for bad in [
        "http://example.com", "http://localhost.example.com", "http://localhost@example.com",
        "http://localhost:80@example.com", "http://localhost:/", "http://localhost\\@example.com",
        "file://server/share", "javascript:alert(1)", "chrome://settings", "localhost:6006", "",
    ] {
        assert!(check_url(bad).is_err(), "{bad}");
    }
}
