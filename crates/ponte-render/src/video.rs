//! The first frame of an embedded video, read by an `ffmpeg` that the user has installed.
//!
//! A `.fig` may come from anyone, so ffmpeg is told which of two container formats to expect and
//! may only open the one file it is given: a playlist posing as a video could otherwise make it
//! read other files or go online.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use ponte_core::{PonteError, Result};
use ponte_fig::FigArchive;

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;

/// The program named in `PONTE_FFMPEG`, or an installed ffmpeg.
pub fn find_ffmpeg() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PONTE_FFMPEG").filter(|p| !p.is_empty()) {
        return Some(path.into());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    // An app that is started from the Finder does not get the PATH of the user's shell.
    let usual = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"].map(PathBuf::from);
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    std::env::split_paths(&path)
        .chain(usual)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|file| file.is_file())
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

/// The first frame as a PNG of at most 2048 pixels a side.
pub(crate) fn first_frame(ffmpeg: &Path, archive: &mut FigArchive, hash: &str) -> Result<Vec<u8>> {
    let failed = |why: &str| PonteError::Render(format!("video {hash}: {why}"));
    // The index of an MP4 may be at its end, so ffmpeg needs a file rather than a stream.
    let (video, mut file) = TemporaryFile::create()?;
    archive.copy_video(hash, &mut file)?;
    drop(file);
    let mut start = Vec::new();
    File::open(&video.0)?.take(16).read_to_end(&mut start)?;
    let format = container(&start).ok_or_else(|| failed("not an MP4, MOV or WebM file"))?;

    let mut input = std::ffi::OsString::from("file:");
    input.push(&video.0);
    let mut child = Command::new(ffmpeg)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-threads", "2"])
        .args(["-protocol_whitelist", "file", "-f", format, "-i"])
        .arg(input)
        // The first real video track: a cover picture is not one.
        .args(["-map", "0:V:0", "-frames:v", "1"])
        .args(["-vf", "scale=w='min(2048,iw)':h='min(2048,ih)':force_original_aspect_ratio=decrease"])
        .args(["-f", "image2pipe", "-c:v", "png", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let output = child.stdout.take().ok_or_else(|| failed("no output"))?;
    let reader = std::thread::spawn(move || {
        let mut png = Vec::new();
        output.take(MAX_FRAME_BYTES).read_to_end(&mut png).map(|_| png)
    });
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed("ffmpeg took too long"));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let png = reader.join().map_err(|_| failed("reading the frame failed"))??;
    if !status.success() || png.is_empty() {
        return Err(failed("ffmpeg could not read it"));
    }
    Ok(png)
}

/// Reads frames on a thread of its own, one after the other.
pub(crate) struct Worker {
    jobs: Sender<(PathBuf, String)>,
    frames: Receiver<(String, Result<Vec<u8>>)>,
    waiting: HashSet<String>,
}

impl Worker {
    pub fn start(ffmpeg: PathBuf) -> Self {
        let (jobs, inbox) = channel::<(PathBuf, String)>();
        let (outbox, frames) = channel();
        std::thread::spawn(move || {
            for (path, hash) in inbox {
                let frame = FigArchive::open(&path)
                    .and_then(|mut archive| first_frame(&ffmpeg, &mut archive, &hash));
                if outbox.send((hash, frame)).is_err() {
                    break;
                }
            }
        });
        Self {
            jobs,
            frames,
            waiting: HashSet::new(),
        }
    }

    pub fn request(&mut self, archive: &Path, hash: &str) {
        if self.waiting.insert(hash.to_string()) {
            let _ = self.jobs.send((archive.to_path_buf(), hash.to_string()));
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
}
