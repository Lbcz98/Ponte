//! Serves a folder to the browser on this machine, because browsers refuse to run the modules of
//! a built Storybook from `file://`.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MAX_REQUEST: u64 = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

/// Read-only, on a loopback port that the system picks. It stops when dropped.
pub(crate) struct FolderServer {
    address: SocketAddr,
    stopped: Arc<AtomicBool>,
}

impl FolderServer {
    pub fn start(folder: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(folder)?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = stream else {
                    continue;
                };
                let root = root.clone();
                std::thread::spawn(move || {
                    // The browser may close a connection at any time.
                    let _ = answer(stream, &root, address);
                });
            }
        });
        Ok(Self { address, stopped })
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }
}

impl Drop for FolderServer {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        // Wakes the thread that waits for the next connection.
        let _ = TcpStream::connect(self.address);
    }
}

fn answer(mut stream: TcpStream, root: &Path, address: SocketAddr) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut lines = BufReader::new((&stream).take(MAX_REQUEST)).lines();
    let request = lines.next().transpose()?.unwrap_or_default();
    let mut host = None;
    for line in lines {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("host")
        {
            host = Some(value.trim().to_string());
        }
    }
    // Another site cannot read the folder through a name that points to this machine.
    let file = (host == Some(address.to_string()))
        .then(|| request.strip_prefix("GET ")?.split(' ').next())
        .flatten()
        .and_then(|target| find(root, target));
    let content = file.and_then(|f| Some((content_type(&f), fs::read(&f).ok()?)));
    let (status, kind, body) = match content {
        Some((kind, body)) => ("200 OK", kind, body),
        None => ("404 Not Found", "text/plain", b"not found".to_vec()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body)
}

/// The file for a request, if it is inside `root` once links are followed.
fn find(root: &Path, target: &str) -> Option<PathBuf> {
    let path = target.split(['?', '#']).next()?;
    let path = percent_decode(path.trim_start_matches('/'))?;
    let file = fs::canonicalize(root.join(path)).ok()?;
    (file.starts_with(root) && file.is_file()).then_some(file)
}

fn percent_decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

fn content_type(file: &Path) -> &'static str {
    let extension = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "gif" => "image/gif",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "mp4" => "video/mp4",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(server: &FolderServer, target: &str, host: &str) -> String {
        let mut stream = TcpStream::connect(server.address).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    #[test]
    fn only_files_of_the_folder_are_served_to_this_machine() {
        let base = std::env::temp_dir().join(format!("ponte-serve-{}", std::process::id()));
        fs::create_dir_all(base.join("site/a b")).unwrap();
        fs::write(base.join("secret.txt"), "secret").unwrap();
        fs::write(base.join("site/a b/x.js"), "export {}").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(base.join("secret.txt"), base.join("site/link.txt")).unwrap();
        let server = FolderServer::start(&base.join("site")).unwrap();
        let host = server.address.to_string();

        let found = get(&server, "/a%20b/x.js?v=1", &host);
        assert!(found.starts_with("HTTP/1.1 200"), "{found}");
        assert!(found.contains("text/javascript") && found.ends_with("export {}"), "{found}");
        for target in ["/../secret.txt", "/%2e%2e/secret.txt", "/link.txt", "/a%20b", "/%", "//etc/passwd"] {
            assert!(get(&server, target, &host).starts_with("HTTP/1.1 404"), "{target}");
        }
        assert!(get(&server, "/a%20b/x.js", "evil.example").starts_with("HTTP/1.1 404"));
        drop(server);
        fs::remove_dir_all(&base).unwrap();
    }
}
