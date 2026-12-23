//! Starting a browser and talking to it.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use ponte_core::{PonteError, Result};
use serde_json::{json, Value};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

const START_TIMEOUT: Duration = Duration::from_secs(30);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MESSAGE: usize = 256 << 20;
/// How the name of a profile starts. The id of the process and a number follow.
const PROFILE: &str = "ponte-browser-";
/// Locked in a profile for as long as the process that made it runs, however that ends.
const LOCK_FILE: &str = "ponte-lock";

#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    /// The browser to start. Without it, see [`find_browser`].
    pub executable: Option<PathBuf>,
    /// Chromium refuses to run as root, as in most containers, unless its sandbox is off.
    pub no_sandbox: bool,
}

/// A running browser. Dropping it closes the browser and deletes its profile.
pub struct Browser {
    process: Process,
    socket: WebSocket<TcpStream>,
    next_id: u64,
    /// What was asked without waiting, with the answer once it is there.
    asked: HashMap<u64, Option<Value>>,
}

/// Something that a page was asked. Its answer comes with [`Browser::answer`].
#[derive(Debug)]
pub struct Question {
    id: u64,
    method: &'static str,
}

struct Process {
    child: Stopper,
    profile: PathBuf,
    /// Tells other processes that the profile is in use.
    _lock: File,
}

/// Ends a browser from another thread. Whatever that browser was asked then fails at once.
#[derive(Clone)]
pub struct Stopper(Arc<Mutex<Child>>);

impl Stopper {
    pub fn stop(&self) {
        let mut child = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = child.kill();
        let _ = child.wait();
    }

    fn has_ended(&self) -> bool {
        let mut child = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        !matches!(child.try_wait(), Ok(None))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.child.stop();
        // Helper processes may still be writing for a moment.
        for _ in 0..20 {
            if fs::remove_dir_all(&self.profile).is_ok() || !self.profile.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

pub(crate) fn failed(what: impl Into<String>) -> PonteError {
    PonteError::Browser(what.into())
}

/// Why nothing came from the browser, or could not be sent to it.
fn unanswered(method: &str, error: &tungstenite::Error) -> PonteError {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    match error {
        // What the system says of a timeout, such as "Resource temporarily unavailable", does not tell.
        tungstenite::Error::Io(e) if matches!(e.kind(), WouldBlock | TimedOut) => took_too_long(method),
        _ => failed(format!("{method}: {error}")),
    }
}

fn took_too_long(method: &str) -> PonteError {
    failed(format!("{method}: the browser took too long, more than {} seconds", CALL_TIMEOUT.as_secs()))
}

/// The browser named in `PONTE_CHROME`, or an installed Chrome, Chromium, Edge or Brave.
pub fn find_browser() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PONTE_CHROME").filter(|p| !p.is_empty()) {
        return Some(path.into());
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        for name in ["Google Chrome", "Chromium", "Microsoft Edge", "Brave Browser"] {
            let app = format!("Applications/{name}.app/Contents/MacOS/{name}");
            candidates.push(Path::new("/").join(&app));
            candidates.push(home.join(app));
        }
    } else if cfg!(windows) {
        for base in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            let Some(base) = std::env::var_os(base).map(PathBuf::from) else {
                continue;
            };
            candidates.push(base.join("Google/Chrome/Application/chrome.exe"));
            candidates.push(base.join("Microsoft/Edge/Application/msedge.exe"));
        }
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
        for name in ["google-chrome", "chromium", "chromium-browser", "microsoft-edge", "brave-browser"] {
            candidates.extend(folders.iter().map(|f| f.join(name)));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

impl Browser {
    pub fn launch(options: &LaunchOptions) -> Result<Self> {
        let executable = match &options.executable {
            Some(path) => path.clone(),
            None => find_browser().ok_or_else(|| {
                failed("no Chrome, Chromium, Edge or Brave was found: name one in PONTE_CHROME")
            })?,
        };
        remove_left_behind(&std::env::temp_dir());
        let (profile, lock) = new_profile()?;
        let mut args: Vec<OsString> = [
            "--headless",
            // The browser picks a free port and only listens on this machine.
            "--remote-debugging-port=0",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--disable-sync",
            "--disable-background-networking",
            "--disable-component-update",
            // Keeps macOS from asking for access to the user's keychain.
            "--use-mock-keychain",
            "--password-store=basic",
            "--hide-scrollbars",
            "--mute-audio",
            // On macOS, a page whose window is behind another one would no longer be drawn, and its
            // picture never come.
            "--disable-backgrounding-occluded-windows",
            "--force-device-scale-factor=1",
        ]
        .map(OsString::from)
        .into();
        if options.no_sandbox {
            args.push("--no-sandbox".into());
        }
        let mut user_data = OsString::from("--user-data-dir=");
        user_data.push(&profile);
        args.push(user_data);
        args.push("about:blank".into());

        let log = profile.join("ponte.log");
        let child = File::create(&log).and_then(|log| {
            command(&executable)
                .args(&args)
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
        });
        let mut process = match child {
            Ok(child) => Process { child: Stopper(Arc::new(Mutex::new(child))), profile, _lock: lock },
            Err(e) => {
                let _ = fs::remove_dir_all(&profile);
                return Err(failed(format!("{} did not start: {e}", executable.display())));
            }
        };
        let (port, path) = wait_for_port(&mut process, &log)?;
        let stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_read_timeout(Some(CALL_TIMEOUT))?;
        stream.set_write_timeout(Some(CALL_TIMEOUT))?;
        let url = format!("ws://127.0.0.1:{port}{path}");
        // Pictures come as one message.
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let (socket, _) = tungstenite::client::client_with_config(url, stream, Some(config))
            .map_err(|e| failed(format!("no connection to the browser: {e}")))?;
        Ok(Self {
            process,
            socket,
            next_id: 0,
            asked: HashMap::new(),
        })
    }

    pub fn stopper(&self) -> Stopper {
        self.process.child.clone()
    }

    /// Whether it can still be asked something. When it ends, its connection may close a moment
    /// before its process is gone.
    pub fn is_running(&self) -> bool {
        self.socket.can_read() && !self.process.child.has_ended()
    }

    /// Calls a DevTools method and waits for its result.
    pub(crate) fn call(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        let id = self.send(session, method, params)?;
        let deadline = Instant::now() + CALL_TIMEOUT;
        while Instant::now() < deadline {
            let message = self.socket.read().map_err(|e| unanswered(method, &e))?;
            if let Some((answered, reply)) = self.receive(message)?
                && answered == id
            {
                return result(method, reply);
            }
        }
        Err(took_too_long(method))
    }

    /// Calls a DevTools method without waiting. A page that is busy, such as one with an endless
    /// loop, may never answer, and must not keep the others waiting.
    pub(crate) fn ask(&mut self, session: Option<&str>, method: &'static str, params: Value) -> Result<Question> {
        let id = self.send(session, method, params)?;
        self.asked.insert(id, None);
        Ok(Question { id, method })
    }

    /// The answer to a question, or `None` if it is not there yet. Never waits.
    pub(crate) fn answer_to(&mut self, question: &Question) -> Result<Option<Value>> {
        let method = question.method;
        self.socket.get_mut().set_nonblocking(true)?;
        let received = self.receive_all(method);
        self.socket.get_mut().set_nonblocking(false)?;
        received?;
        match self.asked.get(&question.id) {
            Some(None) => Ok(None),
            Some(Some(_)) => result(method, self.asked.remove(&question.id).flatten().unwrap_or_default()).map(Some),
            None => Err(failed(format!("{method}: was answered before"))),
        }
    }

    /// Its answer no longer matters.
    pub fn forget(&mut self, question: &Question) {
        self.asked.remove(&question.id);
    }

    fn receive_all(&mut self, method: &str) -> Result<()> {
        loop {
            match self.socket.read() {
                Ok(message) => _ = self.receive(message)?,
                Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(unanswered(method, &e)),
            }
        }
    }

    fn send(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<u64> {
        self.next_id += 1;
        let mut request = json!({ "id": self.next_id, "method": method, "params": params });
        if let Some(session) = session {
            request["sessionId"] = session.into();
        }
        self.socket.send(Message::text(request.to_string())).map_err(|e| unanswered(method, &e))?;
        Ok(self.next_id)
    }

    /// A reply with its id, unless it belongs to a question, which keeps it, or is an event.
    fn receive(&mut self, message: Message) -> Result<Option<(u64, Value)>> {
        let Message::Text(text) = message else {
            return Ok(None);
        };
        let reply: Value = serde_json::from_str(&text)?;
        let Some(id) = reply["id"].as_u64() else {
            return Ok(None);
        };
        match self.asked.get_mut(&id) {
            Some(answer) => {
                *answer = Some(reply);
                Ok(None)
            }
            None => Ok(Some((id, reply))),
        }
    }
}

fn result(method: &str, mut reply: Value) -> Result<Value> {
    match reply["error"]["message"].as_str() {
        Some(error) => Err(failed(format!("{method}: {error}"))),
        None => Ok(reply["result"].take()),
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // Lets the browser stop its helper processes. `Process` ends it if it does not.
        if self.call(None, "Browser.close", json!({})).is_ok() {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && self.is_running() {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Starts the browser so that it ends with this process, also if that is killed: it reads from a pipe,
/// and closes when nobody holds the other end any more. It wants that pipe as file 3, which only a
/// shell can give it. Ponte talks to it through the port all the same.
#[cfg(unix)]
fn command(executable: &Path) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", r#"exec "$0" "$@" 3<&0 4>/dev/null </dev/null"#]);
    command.arg(executable).arg("--remote-debugging-pipe").stdin(Stdio::piped());
    command
}

#[cfg(not(unix))]
fn command(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command.stdin(Stdio::null());
    command
}

fn new_profile() -> Result<(PathBuf, File)> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{PROFILE}{}-{n}", std::process::id()));
        match builder.create(&dir) {
            Ok(()) => {
                let lock = File::create(dir.join(LOCK_FILE))?;
                // Where files cannot be locked, nobody takes the profile for one that is left.
                let _ = lock.try_lock();
                return Ok((dir, lock));
            }
            // Left over from an earlier process with the same id.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// Removes the profiles of processes that were stopped before they could do it.
fn remove_left_behind(folder: &Path) {
    let is_ours = |name: &str| {
        let ids = name.strip_prefix(PROFILE).and_then(|ids| ids.split_once('-'));
        ids.is_some_and(|(process, n)| process.parse::<u32>().is_ok() && n.parse::<u32>().is_ok())
    };
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if !entry.file_name().to_str().is_some_and(is_ours) || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let modified = entry.metadata().and_then(|m| m.modified());
        let age = modified.ok().and_then(|t| SystemTime::now().duration_since(t).ok()).unwrap_or_default();
        let lock = entry.path().join(LOCK_FILE);
        let is_left = match fs::symlink_metadata(&lock) {
            // A new one is not locked yet for a moment.
            Ok(m) => age > Duration::from_secs(60) && m.is_file() && File::open(&lock).is_ok_and(|lock| lock.try_lock().is_ok()),
            // From an earlier version, which may still be using it.
            Err(_) => age > Duration::from_secs(24 * 3600),
        };
        if is_left {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// The browser writes its port and address to a file in its profile.
fn wait_for_port(process: &mut Process, log: &Path) -> Result<(u16, String)> {
    let file = process.profile.join("DevToolsActivePort");
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Ok(text) = fs::read_to_string(&file)
            && let Some((port, path)) = text.split_once('\n')
            && let Ok(port) = port.trim().parse()
            && path.starts_with('/')
        {
            return Ok((port, path.trim().to_string()));
        }
        let ended = process.child.has_ended();
        if ended || Instant::now() > deadline {
            let log = fs::read_to_string(log).unwrap_or_default();
            let last = log.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("no message");
            let what = if ended { "stopped right away" } else { "did not get ready" };
            return Err(failed(format!("the browser {what}: {last}")));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use tungstenite::protocol::Role;

    use super::*;

    #[test]
    fn a_browser_that_takes_too_long_is_told_from_one_that_is_gone() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let (browser, _) = listener.accept().unwrap();
        let mut socket = WebSocket::from_raw_socket(stream, Role::Client, None);
        let mut why = || unanswered("Page.enable", &socket.read().unwrap_err()).to_string();
        let slow = why();
        assert!(slow.contains("Page.enable: the browser took too long, more than 30 seconds"), "{slow}");
        drop(browser);
        let gone = why();
        assert!(gone.contains("Page.enable: ") && !gone.contains("too long"), "{gone}");
    }
}
