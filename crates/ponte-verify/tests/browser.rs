//! Measuring pages in a real browser.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant, SystemTime};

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

/// Only does something in the processes that the next test starts: it uses a browser until it is killed.
#[test]
fn holds_a_browser() {
    if std::env::var_os("PONTE_TEST_HOLD").is_some() {
        let _browser = launch();
        std::thread::sleep(Duration::from_secs(120));
    }
}

#[cfg(unix)]
#[test]
fn what_a_killed_program_leaves_is_cleaned_up() {
    use std::net::TcpStream;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};

    /// Another process with a browser, the folder of that browser, and its port.
    struct Other(Child, PathBuf, u16);
    impl Drop for Other {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let within = |what: &str, is_done: &mut dyn FnMut() -> bool| {
        let start = Instant::now();
        while !is_done() {
            assert!(start.elapsed() < Duration::from_secs(60), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let start = |temp: &Path| {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "holds_a_browser"]).env("PONTE_TEST_HOLD", "1").env("TMPDIR", temp);
        let child = command.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let folder = temp.join(format!("ponte-browser-{}-0", child.id()));
        let mut other = Other(child, folder, 0);
        within("no browser was started", &mut || {
            let port = fs::read_to_string(other.1.join("DevToolsActivePort")).unwrap_or_default();
            other.2 = port.lines().next().and_then(|port| port.parse().ok()).unwrap_or(0);
            other.2 != 0
        });
        other
    };
    // As if it was made some time ago.
    let make_old = |folder: &Path, seconds: u64| {
        fs::File::open(folder).unwrap().set_modified(SystemTime::now() - Duration::from_secs(seconds)).unwrap();
    };
    // A browser writes to its folder while it starts and ends, which makes it new again.
    let make_old_for_good = |folder: &Path| {
        within("the folder still changes", &mut || {
            make_old(folder, 100);
            std::thread::sleep(Duration::from_millis(500));
            fs::metadata(folder).unwrap().modified().unwrap().elapsed().unwrap() > Duration::from_secs(90)
        });
    };

    if find_browser().is_none() && std::env::var_os("CI").is_none() {
        eprintln!("NOT TESTED: no browser found, name one in PONTE_CHROME");
        return;
    }
    let temp = std::env::temp_dir().join(format!("ponte-killed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    // Folders without a lock are from an earlier version, which may be using the recent one.
    let names = ["ponte-browser-1-0", "ponte-browser-1-1", "ponte-browser-my-notes", "ponte-browser-1-2"];
    let [earlier, recent, notes, new] = names.map(|name| temp.join(name));
    [&earlier, &recent, &notes, &new].iter().for_each(|folder| fs::create_dir_all(folder).unwrap());
    // Made just now, and not locked yet.
    fs::write(new.join("ponte-lock"), "").unwrap();
    make_old(&earlier, 100_000);
    make_old(&recent, 3600);
    make_old(&notes, 100_000);

    let first = start(&temp);
    assert!(!earlier.exists() && recent.exists() && notes.exists() && new.exists());
    // One that is in use stays.
    make_old_for_good(&first.1);
    let second = start(&temp);
    assert!(first.1.exists());

    let (folder, port) = (first.1.clone(), first.2);
    drop(first);
    within("the browser still runs", &mut || TcpStream::connect(("127.0.0.1", port)).is_err());
    assert!(folder.exists());
    make_old_for_good(&folder);
    let third = start(&temp);
    assert!(!folder.exists() && second.1.exists());
    drop((second, third));
    // The last browsers may make it once more while they end.
    within("the test's folder comes back", &mut || {
        let _ = fs::remove_dir_all(&temp);
        std::thread::sleep(Duration::from_millis(500));
        !temp.exists()
    });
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
