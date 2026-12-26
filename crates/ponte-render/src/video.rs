//! The first frame of an embedded video, read by an `ffmpeg` that the user has installed.
//!
//! A `.fig` may come from anyone, so ffmpeg is told which of two container formats to expect and
//! may only open the one file it is given: a playlist posing as a video could otherwise make it
//! read other files or go online.

use std::collections::{HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex, Once, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use ponte_core::{PonteError, Result};
use ponte_fig::FigArchive;

/// For one video.
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;
/// What Figma takes, and the MPEG-4 and ProRes that older exports hold. A `.fig` cannot reach the
/// other decoders of the user's ffmpeg.
const CODECS: &str = "h264,hevc,vp8,vp9,av1,libdav1d,libaom-av1,libvpx,libvpx-vp9,mpeg4,prores";
/// 8192 pixels a side.
const MAX_PIXELS: &str = "67108864";
/// Widen pixels that are not square, then fit in 2048 pixels a side.
const SCALE: &str = "scale=w='if(gt(sar,0),max(1,min(8192,trunc(iw*sar))),iw)':h=ih,setsar=1,\
    scale=w='min(2048,iw)':h='min(2048,ih)':force_original_aspect_ratio=decrease";

/// The program named in `PONTE_FFMPEG`, or an installed ffmpeg.
pub fn find_ffmpeg() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PONTE_FFMPEG").filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path);
        // A bare name is looked up in the PATH when it runs. A path must lead to a program.
        let bare = path.components().count() == 1 && !path.has_root();
        return (bare || is_program(&path)).then_some(path);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    // An app that is started from the Finder does not get the PATH of the user's shell.
    let usual = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"].map(PathBuf::from);
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    std::env::split_paths(&path)
        .chain(usual)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|file| is_program(file))
}

fn is_program(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    let runs = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    let runs = true;
    meta.is_file() && runs
}

/// The container formats Figma accepts, by ffmpeg's name for them.
fn container(start: &[u8]) -> Option<&'static str> {
    match start {
        [0x1a, 0x45, 0xdf, 0xa3, ..] => Some("matroska"),
        [_, _, _, _, kind @ ..]
            if [b"ftyp", b"moov", b"mdat", b"wide", b"free", b"skip"]
                .iter()
                .any(|k| kind.starts_with(*k)) =>
        {
            Some("mov")
        }
        _ => None,
    }
}

/// A private file that is removed again.
struct TemporaryFile(PathBuf);

impl TemporaryFile {
    fn create() -> Result<(Self, File)> {
        static SWEEP: Once = Once::new();
        SWEEP.call_once(|| remove_left_behind(&std::env::temp_dir(), Duration::from_secs(3600)));
        let random = RandomState::new().hash_one(std::process::id());
        let path = std::env::temp_dir().join(format!("ponte-video-{random:016x}"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(&path)?;
        Ok((Self(path), file))
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Remove the videos that a process left when it was stopped while reading them.
fn remove_left_behind(folder: &Path, older_than: Duration) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry.file_name().to_str().is_some_and(|name| {
            name.strip_prefix("ponte-video-")
                .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        });
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|age| age >= older_than));
        if ours && old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// How long a video may still take, and whether anyone still wants it.
pub(crate) struct Limits<'a> {
    /// When the caller runs out of time for all its videos, if it has such a limit.
    pub budget: Option<Instant>,
    pub cancel: &'a AtomicBool,
}

impl Limits<'_> {
    fn over(&self, deadline: Instant) -> bool {
        self.cancel.load(Ordering::Relaxed) || Instant::now() >= deadline
    }
}

/// Stops a copy that takes too long.
struct Watched<'a, 'b> {
    file: File,
    limits: &'a Limits<'b>,
    deadline: Instant,
}

impl Write for Watched<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.limits.over(self.deadline) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Stop ffmpeg, and what it started if it is a script.
fn stop(child: &mut Child) {
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// The first frame as a PNG of at most 2048 pixels a side. An [`PonteError::Io`] may not happen
/// again; other errors say that this video cannot be shown.
pub(crate) fn first_frame(
    ffmpeg: &Path,
    archive: &mut FigArchive,
    hash: &str,
    limits: &Limits<'_>,
) -> Result<Vec<u8>> {
    let failed = |why: &str| PonteError::Render(format!("video {hash}: {why}"));
    let own = Instant::now() + TIMEOUT;
    let deadline = limits.budget.map_or(own, |budget| budget.min(own));
    // Running out of the caller's time says nothing about the video.
    let too_long = || {
        if deadline < own {
            PonteError::Io(io::ErrorKind::TimedOut.into())
        } else {
            failed("it took too long")
        }
    };
    if limits.over(deadline) {
        return Err(PonteError::Io(io::ErrorKind::TimedOut.into()));
    }
    // Before anything is written.
    let format = container(&archive.video_start(hash)?)
        .ok_or_else(|| failed("not an MP4, MOV or WebM file"))?;
    // The index of an MP4 may be at its end, so ffmpeg needs a file rather than a stream.
    let (video, file) = TemporaryFile::create()?;
    let mut watched = Watched { file, limits, deadline };
    if let Err(e) = archive.copy_video(hash, &mut watched) {
        return Err(if limits.over(deadline) { too_long() } else { e });
    }
    drop(watched);

    let mut input = std::ffi::OsString::from("file:");
    input.push(&video.0);
    let mut command = Command::new(ffmpeg);
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-threads", "2"])
        .args(["-max_pixels", MAX_PIXELS, "-codec_whitelist", CODECS])
        .args(["-protocol_whitelist", "file", "-f", format, "-i"])
        .arg(input)
        // The first real video track: a cover picture is not one.
        .args(["-map", "0:V:0", "-frames:v", "1"])
        .args(["-vf", SCALE])
        .args(["-f", "image2pipe", "-c:v", "png", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // A group of its own, so that it can be stopped as a whole.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    let output = child.stdout.take().ok_or_else(|| failed("no output"))?;
    let (sent, read) = channel();
    std::thread::spawn(move || {
        let mut png = Vec::new();
        let result = output.take(MAX_FRAME_BYTES).read_to_end(&mut png).map(|_| png);
        let _ = sent.send(result);
    });
    let mut status = None;
    let mut png = None;
    // Both, within the time: a script may end while what it started keeps the output open.
    let (status, png) = loop {
        if status.is_none() {
            status = child.try_wait()?;
        }
        if png.is_none() {
            png = read.try_recv().ok();
        }
        if let (Some(status), true) = (status, png.is_some()) {
            break (status, png.take().ok_or_else(|| failed("reading the frame failed"))??);
        }
        if limits.over(deadline) {
            stop(&mut child);
            return Err(too_long());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if !status.success() || png.is_empty() {
        return Err(failed("ffmpeg could not read it"));
    }
    Ok(png)
}

#[derive(Default)]
struct Jobs {
    queue: VecDeque<(PathBuf, String)>,
    closed: bool,
}

/// Reads frames on a thread of its own, one after the other.
pub(crate) struct Worker {
    jobs: Arc<(Mutex<Jobs>, Condvar)>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    frames: Receiver<(String, Result<Vec<u8>>)>,
    waiting: HashSet<String>,
}

impl Worker {
    pub fn start(ffmpeg: PathBuf) -> Self {
        let jobs = Arc::new((Mutex::new(Jobs::default()), Condvar::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (outbox, frames) = channel();
        let thread = std::thread::spawn({
            let (jobs, cancel) = (Arc::clone(&jobs), Arc::clone(&cancel));
            move || loop {
                let (lock, arrived) = &*jobs;
                let mut waiting = lock.lock().unwrap_or_else(PoisonError::into_inner);
                while waiting.queue.is_empty() && !waiting.closed {
                    waiting = arrived.wait(waiting).unwrap_or_else(PoisonError::into_inner);
                }
                let job = waiting.queue.pop_front();
                let closed = waiting.closed;
                drop(waiting);
                let Some((path, hash)) = job.filter(|_| !closed) else {
                    break;
                };
                let limits = Limits { budget: None, cancel: &cancel };
                let frame = FigArchive::open(&path)
                    .and_then(|mut archive| first_frame(&ffmpeg, &mut archive, hash.rsplit_once(':').map_or(&hash, |(_, local)| local), &limits));
                if outbox.send((hash, frame)).is_err() {
                    break;
                }
            }
        });
        Self {
            jobs,
            cancel,
            thread: Some(thread),
            frames,
            waiting: HashSet::new(),
        }
    }

    fn jobs(&self) -> std::sync::MutexGuard<'_, Jobs> {
        self.jobs.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn request(&mut self, archive: &Path, hash: &str) {
        if self.waiting.insert(hash.to_string()) {
            self.jobs().queue.push_back((archive.to_path_buf(), hash.to_string()));
            self.jobs.1.notify_one();
        }
    }

    /// Forget the videos that are queued and no longer on screen.
    pub fn keep_only(&mut self, shown: &HashSet<String>) {
        let mut dropped = Vec::new();
        self.jobs().queue.retain(|(_, hash)| {
            let keep = shown.contains(hash);
            if !keep {
                dropped.push(hash.clone());
            }
            keep
        });
        for hash in dropped {
            self.waiting.remove(&hash);
        }
    }

    pub fn finished(&mut self) -> Vec<(String, Result<Vec<u8>>)> {
        let done: Vec<_> = self.frames.try_iter().collect();
        for (hash, _) in &done {
            self.waiting.remove(hash);
        }
        done
    }

    pub fn is_busy(&self) -> bool {
        !self.waiting.is_empty()
    }
}

/// Waits for the thread, which stops ffmpeg and removes its file: the process may end next.
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.jobs().closed = true;
        self.jobs.1.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_containers_reach_ffmpeg() {
        assert_eq!(container(b"\0\0\0\x20ftypisom"), Some("mov"));
        assert_eq!(container(b"\0\0\0\x08wide\0\0"), Some("mov"));
        assert_eq!(container(b"\x1a\x45\xdf\xa3\x01"), Some("matroska"));
        for other in [&b"#EXTM3U\nfile:///etc/passwd"[..], b"ffconcat version 1.0", b"RIFF", b""] {
            assert_eq!(container(other), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stuck_script_and_what_it_started_are_stopped() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ponte-wrapper-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("ffmpeg");
        // Ends at once, while its child keeps the output open.
        fs::write(&script, "#!/bin/sh\nsleep 60 &\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let mut command = Command::new(&script);
        command.stdout(Stdio::piped());
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn().unwrap();
        let mut output = child.stdout.take().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let start = Instant::now();
        stop(&mut child);
        output.read_to_end(&mut Vec::new()).unwrap();
        assert!(start.elapsed() < Duration::from_secs(20), "the child still runs");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_old_videos_of_ours_are_swept() {
        let dir = std::env::temp_dir().join(format!("ponte-sweep-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (ours, other) = (dir.join("ponte-video-0123456789abcdef"), dir.join("ponte-video-notes"));
        for file in [&ours, &other] {
            fs::write(file, "x").unwrap();
        }
        remove_left_behind(&dir, Duration::from_secs(3600));
        assert!(ours.exists());
        remove_left_behind(&dir, Duration::ZERO);
        assert!(!ours.exists() && other.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
