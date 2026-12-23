//! Fills written in WGSL. Without a GPU, only that this is reported is tested, unless
//! PONTE_TEST_GPU says that there has to be one.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use fig::design::{write_fig, Node};
use ponte_core::{Color, Guid, Paint};
use ponte_fig::FigDocument;
use ponte_render::{render_node_to_png, render_viewport_rgba, Camera2D, GlyphPathCache, ImageCache, RenderStats};

const HALVES: &str = "fn fill(at: vec2f, size: vec2f) -> vec4f {
    return select(vec4f(1, 0, 0, 1), vec4f(0, 0, 1, 0.5), at.x > size.x / 2);
}";

fn shader(source: &str) -> Paint {
    Paint::Shader { source: source.into(), opacity: 1.0, visible: true }
}

fn design(fills: Vec<Paint>) -> FigDocument {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let path = fig::temp_fig_path(&format!("shader-{}", COUNT.fetch_add(1, Ordering::Relaxed)));
    let layer = Node::new(2, Some(1), "RECTANGLE").pair("size", 40.0, 40.0);
    write_fig(&path, vec![Node::new(1, None, "CANVAS"), layer]);
    let doc = FigDocument::open(&path);
    let _ = std::fs::remove_file(&path);
    let mut doc = doc.unwrap();
    doc.nodes[1].fills = fills;
    doc
}

fn view(doc: &FigDocument, cache: &mut ImageCache, zoom: f32) -> (Vec<u8>, RenderStats) {
    let camera = Camera2D { pan_x: 0.0, pan_y: 0.0, zoom };
    let black = Color::new(0.0, 0.0, 0.0, 1.0);
    let glyphs = &mut GlyphPathCache::default();
    render_viewport_rgba(doc, None, cache, glyphs, Guid::new(1, 1), camera, 40, 40, 1.0, black).unwrap()
}

fn rgb(pixels: &[u8], x: usize, y: usize) -> [u8; 3] {
    pixels[(y * 40 + x) * 4..][..3].try_into().unwrap()
}

/// Whether shaders can be drawn here.
fn has_gpu() -> bool {
    let (_, stats) = view(&design(vec![shader(HALVES)]), &mut ImageCache::new(), 1.0);
    let Some(why) = stats.shader_problem else { return true };
    assert!(std::env::var_os("PONTE_TEST_GPU").is_none(), "{why}");
    assert_eq!(stats.paint_failures, 1);
    eprintln!("skipped: {why}");
    false
}

#[test]
fn a_shader_is_a_fill_like_any_other() {
    if !has_gpu() {
        return;
    }
    let white = Paint::Solid {
        color: Color::new(1.0, 1.0, 1.0, 1.0),
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    };
    let cache = &mut ImageCache::new();
    let (pixels, stats) = view(&design(vec![white.clone(), shader(HALVES)]), cache, 1.0);
    assert_eq!((stats.paint_failures, stats.shader_problem), (0, None));
    assert_eq!(rgb(&pixels, 5, 20), [255, 0, 0]);
    let [r, g, b] = rgb(&pixels, 35, 20);
    assert!(r.abs_diff(128) <= 1 && g.abs_diff(128) <= 1 && b == 255, "{r} {g} {b}");
    // The layer is 40 points wide at any zoom.
    let (pixels, _) = view(&design(vec![shader(HALVES)]), cache, 0.5);
    assert_eq!((rgb(&pixels, 5, 10), rgb(&pixels, 30, 10)), ([255, 0, 0], [0, 0, 0]));

    let half = Paint::Shader { source: HALVES.into(), opacity: 0.5, visible: true };
    let (pixels, _) = view(&design(vec![half]), cache, 1.0);
    assert!(rgb(&pixels, 5, 20)[0].abs_diff(128) <= 1);
    let hidden = Paint::Shader { source: "nonsense".into(), opacity: 1.0, visible: false };
    let (_, stats) = view(&design(vec![white, hidden]), cache, 1.0);
    assert_eq!((stats.paint_failures, stats.shader_problem), (0, None));
}

#[test]
fn a_shader_that_cannot_be_drawn_is_reported() {
    let doc = design(vec![shader("fn fill(at: vec2f, size: vec2f) -> vec4f {\n return nope;\n}")]);
    let black = Color::new(0.0, 0.0, 0.0, 1.0);
    let (cache, glyphs) = (&mut ImageCache::new(), &mut GlyphPathCache::default());
    // The reason is still known when the failure is.
    for _ in 0..2 {
        let (_, stats) = render_node_to_png(&doc, None, cache, glyphs, Guid::new(1, 2), 1.0, black).unwrap();
        assert_eq!(stats.paint_failures, 1);
        assert!(stats.shader_problem.unwrap().contains("line 2"));
    }
}

#[test]
fn each_shader_has_its_own_problem() {
    let (broken, worse) = ("nonsense", "\nnonsense");
    let cache = &mut ImageCache::new();
    view(&design(vec![shader(broken), shader(worse), shader(HALVES)]), cache, 1.0);
    assert!(cache.problem_of_shader(broken).unwrap().contains("line 1"));
    assert!(cache.problem_of_shader(worse).unwrap().contains("line 2"));
    if has_gpu() {
        assert_eq!(cache.problem_of_shader(HALVES), None);
    }
}

#[test]
fn renders_that_wait_make_room_for_the_next() {
    if !has_gpu() {
        return;
    }
    // Three pictures of 16 MB each time, and room for 256 MB.
    let cache = &mut ImageCache::new();
    for i in 0..7 {
        let fills = (0..3).map(|j| shader(&format!("{HALVES}\n// {i} {j}"))).collect();
        let (_, stats) = view(&design(fills), cache, 51.2);
        assert_eq!(stats.shader_problem, None, "render {i}");
    }
}

#[test]
fn the_app_draws_shaders_in_the_background() {
    if !has_gpu() {
        return;
    }
    let cache = &mut ImageCache::new().read_videos_in_background();
    let wait = |cache: &mut ImageCache| {
        let start = Instant::now();
        while cache.is_drawing_shaders() {
            cache.new_frames();
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let doc = design(vec![shader(HALVES)]);
    assert_eq!(rgb(&view(&doc, cache, 1.0).0, 5, 20), [0; 3]);
    wait(cache);
    assert_eq!(rgb(&view(&doc, cache, 1.0).0, 5, 20), [255, 0, 0]);
    assert!(!cache.is_drawing_shaders());
    // The old picture stands in for the sharper one.
    assert_eq!(rgb(&view(&doc, cache, 4.0).0, 5, 20), [255, 0, 0]);
    assert!(cache.is_drawing_shaders());
    wait(cache);

    // A broken one is tried once, not for ever.
    let broken = design(vec![shader("nonsense")]);
    view(&broken, cache, 1.0);
    wait(cache);
    for _ in 0..20 {
        let (_, stats) = view(&broken, cache, 1.0);
        assert!(stats.shader_problem.is_some() && !cache.is_drawing_shaders());
    }
}
