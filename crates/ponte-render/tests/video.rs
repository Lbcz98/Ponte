//! First frames of videos that ffmpeg makes for the test.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use fig::design::{write_fig_with, Node};
use ponte_core::{Color, Guid};
use ponte_fig::{FigArchive, FigDocument};
use ponte_render::{find_ffmpeg, render_node_to_png, GlyphPathCache, ImageCache};
use skia_safe::{surfaces, Data, Image};

/// `None` on a developer's machine without ffmpeg. Where `PONTE_TEST_FFMPEG` is set, as on CI,
/// there must be one.
fn ffmpeg() -> Option<PathBuf> {
    let found = find_ffmpeg();
    if found.is_none() {
        assert!(std::env::var_os("PONTE_TEST_FFMPEG").is_none(), "ffmpeg is not installed");
        eprintln!("skipped: ffmpeg is not installed");
    }
    found
}

/// A 64x32 video. The left quarter of its first half second is red; everything else is blue.
fn make_video(ffmpeg: &Path, file: &Path, codec: &[&str]) {
    let done = Command::new(ffmpeg)
        .args(["-loglevel", "error", "-f", "lavfi", "-i", "color=blue:s=64x32:d=1:r=10"])
        .args(["-vf", "drawbox=w=16:h=32:color=red:t=fill:enable='lt(t,0.5)'"])
        .args(codec)
        .arg(file)
        .status()
        .unwrap();
    assert!(done.success());
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-video-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// A page with one 100x100 layer that shows `video`.
    fn design(&self, video: &[u8], scale_mode: &str) -> (FigDocument, FigArchive) {
        let path = self.0.join("design.fig");
        let nodes = vec![
            Node::new(1, None, "CANVAS"),
            Node::new(2, Some(1), "FRAME").pair("size", 100.0, 100.0).video(b"\xab\xc1", scale_mode),
        ];
        write_fig_with(&path, nodes, &[("videos/abc1", video)]);
        FigDocument::open_with_archive(&path).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn render(doc: &FigDocument, archive: &mut FigArchive, cache: &mut ImageCache) -> Image {
    let glyphs = &mut GlyphPathCache::default();
    let black = Color::new(0.0, 0.0, 0.0, 1.0);
    let (png, _) =
        render_node_to_png(doc, Some(archive), cache, glyphs, Guid::new(1, 2), 1.0, black).unwrap();
    Image::from_encoded(Data::new_copy(&png)).unwrap()
}

fn is_red(image: &Image, x: i32, y: i32) -> bool {
    let mut surface = surfaces::raster_n32_premul((image.width(), image.height())).unwrap();
    surface.canvas().draw_image(image, (0, 0), None);
    let c = surface.peek_pixels().unwrap().get_color((x, y));
    c.r() > 200 && c.g() < 60 && c.b() < 60
}

#[test]
fn a_video_shows_its_first_frame() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let dir = Folder::new("frame");
    for (name, codec) in [
        ("a.mp4", &["-c:v", "mpeg4"][..]),
        ("a.webm", &["-c:v", "libvpx", "-b:v", "1M"]),
    ] {
        let file = dir.0.join(name);
        make_video(&ffmpeg, &file, codec);
        let (doc, mut archive) = dir.design(&fs::read(&file).unwrap(), "STRETCH");
        let cache = &mut ImageCache::new();
        let image = render(&doc, &mut archive, cache);
        assert!(is_red(&image, 8, 50) && !is_red(&image, 50, 50), "{name}");
        assert_eq!(cache.decoded_count, 1);
        render(&doc, &mut archive, cache);
        assert_eq!(cache.decoded_count, 1);
    }
}

#[test]
fn the_frame_follows_the_scale_mode() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let dir = Folder::new("scale");
    let file = dir.0.join("a.mp4");
    make_video(&ffmpeg, &file, &["-c:v", "mpeg4"]);
    let bytes = fs::read(&file).unwrap();
    // Where the layer, 100 wide, is red at 8, 20 and 72 from its left.
    for (mode, expected) in [
        ("STRETCH", [true, true, false]),
        ("FILL", [false, false, false]),
        ("TILE", [true, false, true]),
    ] {
        let (doc, mut archive) = dir.design(&bytes, mode);
        let image = render(&doc, &mut archive, &mut ImageCache::new());
        assert_eq!([8, 20, 72].map(|x| is_red(&image, x, 50)), expected, "{mode}");
    }
}

#[test]
fn frames_can_arrive_later() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let dir = Folder::new("background");
    let file = dir.0.join("a.mp4");
    make_video(&ffmpeg, &file, &["-c:v", "mpeg4"]);
    let (doc, mut archive) = dir.design(&fs::read(&file).unwrap(), "STRETCH");
    let mut cache = ImageCache::new().read_videos_in_background();
    assert!(!is_red(&render(&doc, &mut archive, &mut cache), 8, 50));
    assert!(cache.is_reading_videos());
    let start = Instant::now();
    while !cache.new_frames() {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!cache.is_reading_videos());
    assert!(is_red(&render(&doc, &mut archive, &mut cache), 8, 50));
}

#[test]
fn what_is_not_a_video_keeps_the_stand_in() {
    if ffmpeg().is_none() {
        return;
    }
    let dir = Folder::new("broken");
    let secret = dir.0.join("secret.txt");
    fs::write(&secret, "secret").unwrap();
    let playlist = format!("#EXTM3U\n#EXTINF:1,\nfile://{}\n", secret.display());
    for bytes in [playlist.as_bytes(), b"\0\0\0\x20ftypisom broken", b""] {
        let (doc, mut archive) = dir.design(bytes, "FIT");
        let cache = &mut ImageCache::new();
        assert!(!is_red(&render(&doc, &mut archive, cache), 8, 50));
        assert_eq!(cache.decoded_count, 0);
    }
}

#[test]
fn frames_that_do_not_fit_are_not_read_over_and_over() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let dir = Folder::new("budget");
    let file = dir.0.join("a.mp4");
    make_video(&ffmpeg, &file, &["-c:v", "mpeg4"]);
    let bytes = fs::read(&file).unwrap();
    let path = dir.0.join("design.fig");
    let layer = |id, hash| Node::new(id, Some(2), "FRAME").pair("size", 50.0, 50.0).video(hash, "FILL");
    let nodes = vec![
        Node::new(1, None, "CANVAS"),
        Node::new(2, Some(1), "FRAME").pair("size", 100.0, 100.0),
        layer(3, b"\xab\xc1"),
        layer(4, b"\xab\xc2"),
    ];
    write_fig_with(&path, nodes, &[("videos/abc1", &bytes), ("videos/abc2", &bytes)]);
    let (doc, mut archive) = FigDocument::open_with_archive(&path).unwrap();

    // Room for one 64x32 frame of 8192 bytes, not for two.
    let mut cache = ImageCache::with_max_bytes(10_000).read_videos_in_background();
    let mut draw = |cache: &mut ImageCache, node| {
        let glyphs = &mut GlyphPathCache::default();
        let black = Color::new(0.0, 0.0, 0.0, 1.0);
        render_node_to_png(&doc, Some(&mut archive), cache, glyphs, Guid::new(1, node), 1.0, black)
            .unwrap();
    };
    // As the app does: draw again only when frames arrived.
    let mut settle = |cache: &mut ImageCache, node| {
        let start = Instant::now();
        draw(cache, node);
        while cache.is_reading_videos() {
            assert!(start.elapsed() < Duration::from_secs(30), "frames are read forever");
            if cache.new_frames() {
                draw(cache, node);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    settle(&mut cache, 2);
    assert_eq!(cache.decoded_count, 2);
    assert!(cache.out_of_room());
    settle(&mut cache, 2);
    assert_eq!(cache.decoded_count, 2);
    // Zooming in on the one that was left out reads it.
    settle(&mut cache, 4);
    settle(&mut cache, 3);
    assert!(cache.decoded_count >= 3 && !cache.out_of_room());
}

#[test]
fn pixels_that_are_not_square_are_widened() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let dir = Folder::new("sar");
    let file = dir.0.join("a.mp4");
    make_video(&ffmpeg, &file, &["-c:v", "mpeg4"]);
    let wide = dir.0.join("wide.mp4");
    let done = Command::new(&ffmpeg)
        .args(["-loglevel", "error", "-i"])
        .arg(&file)
        .args(["-vf", "setsar=2", "-c:v", "mpeg4"])
        .arg(&wide)
        .status()
        .unwrap();
    assert!(done.success());
    let (_, mut archive) = dir.design(&fs::read(&wide).unwrap(), "FILL");
    let frame = ImageCache::new().video_frame("abc1", Some(&mut archive)).unwrap();
    assert_eq!((frame.width(), frame.height()), (128, 32));
}

#[test]
fn padding_that_would_fill_the_disk_is_not_unpacked() {
    if ffmpeg().is_none() {
        return;
    }
    let dir = Folder::new("padding");
    // A header that looks like a video, in an entry that says it is 1 GB.
    let (_, mut archive) = dir.design(b"\0\0\0\x20ftypisom", "FIT");
    archive.videos.get_mut("abc1").unwrap().size_bytes = 1024 * 1024 * 1024;
    assert!(archive.video_start("abc1").is_err());
}

#[test]
fn a_library_video_uses_its_source_in_both_render_paths() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let dir = Folder::new("library");
    let file = dir.0.join("library.mp4");
    make_video(&ffmpeg, &file, &["-c:v", "mpeg4"]);
    let (_, library) = dir.design(&fs::read(&file).unwrap(), "STRETCH");
    let mut media = FigArchive::none();
    media.mount(42, library);
    let key = "@42:abc1";
    assert!(ImageCache::new().video_frame(key, Some(&mut media)).is_some());
    let mut cache = ImageCache::new().read_videos_in_background();
    assert!(cache.video_frame(key, Some(&mut media)).is_none());
    let start = Instant::now();
    while !cache.new_frames() {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(cache.video_frame(key, Some(&mut media)).is_some());
}
