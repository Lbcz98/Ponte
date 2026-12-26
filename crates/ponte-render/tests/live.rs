//! Pictures of real components inside the design.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::rc::Rc;

use fig::design::{write_fig, Node};
use ponte_core::{Color, Guid, Paint, Rect};
use ponte_fig::FigDocument;
use ponte_render::{
    looks_different, render_live_viewport_rgba, render_node_picture, render_node_with_margin, Camera2D, DecodedPicture, GlyphPathCache, ImageCache, LivePicture, LivePictures,
    Sheet, SheetCell, SheetPlan,
};
use skia_safe::{
    gradient, surfaces, Canvas, Color as SkColor, Color4f, EncodedImageFormat, Paint as SkPaint, PaintStyle,
    Rect as SkRect, TileMode,
};

/// A blue component at 20,20 with a red layer over its lower half.
fn design(name: &str) -> FigDocument {
    let path = fig::temp_fig_path(name);
    write_fig(
        &path,
        vec![
            Node::new(1, None, "CANVAS"),
            Node::new(2, Some(1), "SYMBOL").pair("size", 40.0, 40.0),
            Node::new(3, Some(1), "FRAME").pair("size", 100.0, 100.0),
            Node::new(4, Some(3), "INSTANCE").pair("size", 40.0, 40.0).copy_of(2, &[]),
            Node::new(5, Some(3), "FRAME").pair("size", 40.0, 20.0),
        ],
    );
    let doc = FigDocument::open(&path);
    let _ = std::fs::remove_file(&path);
    let mut doc = doc.unwrap();
    let solid = |r, b| Paint::Solid {
        color: Color::new(r, 0.0, b, 1.0),
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    };
    for node in &mut doc.nodes {
        node.fills.clear();
        match node.guid.local_id {
            4 => {
                (node.transform.m02, node.transform.m12) = (20.0, 20.0);
                node.fills = vec![solid(0.0, 1.0)];
            }
            5 => {
                (node.transform.m02, node.transform.m12) = (20.0, 40.0);
                node.fills = vec![solid(1.0, 0.0)];
            }
            _ => {}
        }
    }
    doc
}

/// Green, 60x40 with a margin of 10, at two pixels per CSS pixel.
fn green() -> LivePicture {
    let mut surface = surfaces::raster_n32_premul((160, 120)).unwrap();
    let mut paint = SkPaint::default();
    paint.set_color(SkColor::GREEN);
    surface.canvas().draw_rect(SkRect::from_xywh(20.0, 20.0, 120.0, 80.0), &paint);
    let png = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
    let png = png.as_bytes().to_vec();
    let decode = move || DecodedPicture::new(&png, Rect::new(10.0, 10.0, 60.0, 40.0), 2.0);
    std::thread::spawn(decode).join().unwrap().unwrap().into()
}

#[test]
fn a_live_picture_takes_the_place_of_its_copy() {
    let mut doc = design("render-live");
    let mut live = LivePictures::default();
    live.pictures.insert(Guid::new(1, 4), Rc::new(green()));
    let draw = |doc: &FigDocument, live: Option<&LivePictures>| {
        // Everything twice as large, on a screen with two pixels per point.
        let camera = Camera2D { zoom: 2.0, ..Camera2D::default() };
        let (pixels, stats) = render_live_viewport_rgba(
            doc,
            None,
            &mut ImageCache::new(),
            &mut GlyphPathCache::default(),
            Guid::new(1, 1),
            camera,
            200,
            200,
            2.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
            live,
        )
        .unwrap();
        assert_eq!(stats.width, 400);
        move |x: usize, y: usize| {
            let at = (y * 4 * 400 + x * 4) * 4;
            [pixels[at], pixels[at + 1], pixels[at + 2]]
        }
    };
    const BLACK: [u8; 3] = [0, 0, 0];
    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 255, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    let pixel = draw(&doc, None);
    assert_eq!([pixel(25, 25), pixel(70, 25), pixel(25, 50)], [BLUE, BLACK, RED]);

    let pixel = draw(&doc, Some(&live));
    assert_eq!(pixel(15, 25), BLACK, "the margin is transparent and not part of the component");
    assert_eq!([pixel(21, 21), pixel(70, 25)], [GREEN, GREEN], "at its own size");
    assert_eq!(pixel(25, 50), RED, "under the layers above it");

    live.right_of = Some(80.0);
    let pixel = draw(&doc, Some(&live));
    assert_eq!([pixel(38, 25), pixel(42, 25)], [BLUE, GREEN], "both beside each other");

    live.right_of = None;
    doc.nodes.iter_mut().find(|n| n.guid == Guid::new(1, 4)).unwrap().opacity = 0.5;
    let pixel = draw(&doc, Some(&live))(25, 25);
    assert!((120..=136).contains(&pixel[1]) && pixel[2] == 0, "{pixel:?}");
    assert!(DecodedPicture::new(b"not a png", Rect::new(0.0, 0.0, 1.0, 1.0), 1.0).is_none());
}

#[test]
fn a_picture_of_the_same_shape_goes_in_the_middle() {
    let mut doc = design("render-live-shape");
    doc.nodes.retain(|n| n.guid.local_id != 5);
    doc.guid_to_idx = doc.nodes.iter().enumerate().map(|(i, n)| (n.guid, i)).collect();
    let mut live = LivePictures::default();
    live.pictures.insert(Guid::new(1, 4), Rc::new(green()));
    // Where the green of 60 x 40 starts on the page.
    let corner = |doc: &mut FigDocument, size: (f32, f32)| {
        let copy = doc.nodes.iter_mut().find(|n| n.guid.local_id == 4).unwrap();
        (copy.width, copy.height) = size;
        (copy.transform.m02, copy.transform.m12) = (0.0, 0.0);
        let (pixels, _) = render_live_viewport_rgba(
            doc,
            None,
            &mut ImageCache::new(),
            &mut GlyphPathCache::default(),
            Guid::new(1, 1),
            Camera2D::default(),
            100,
            100,
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
            Some(&live),
        )
        .unwrap();
        let first = pixels.chunks(4).position(|p| p[1] > 128).unwrap();
        (first % 100, first / 100)
    };
    assert_eq!(corner(&mut doc, (90.0, 60.0)), (15, 10));
    assert_eq!(corner(&mut doc, (90.0, 40.0)), (0, 0));
}

#[test]
fn a_sheet_shows_design_and_code_at_the_same_scale() {
    let cell = |live| SheetCell {
        title: "State=Default".into(),
        notes: Vec::new(),
        difference: None,
        design: Some(live),
        live: None,
        missing: "Loading…".into(),
    };
    let picture = green();
    let cells = [cell(&picture), cell(&picture), cell(&picture)];
    let size = |width| Sheet::draw(&cells, width, 1.0).unwrap().size;
    let (wide, narrow) = (size(2000.0), size(100.0));
    assert!(wide[0] > 2.5 * narrow[0] && wide[1] < 0.5 * narrow[1], "{wide:?} {narrow:?}");

    let sheet = Sheet::draw(&cells[..1], 500.0, 2.0).unwrap();
    let ([w, h], pixels) = sheet.rgba().unwrap();
    assert_eq!([w as f32, h as f32], sheet.size.map(|side| (side * 2.0).ceil()));
    let green = pixels.as_chunks::<4>().0.iter().filter(|p| p[1] > 200 && p[0] < 50 && p[2] < 50).count();
    // 60 by 40, with its margin, at two pixels per point.
    assert!((60 * 40 * 4..=80 * 60 * 4).contains(&green), "{green}");
    assert!(Sheet::draw(&[], 500.0, 1.0).is_ok());
}

const CLEAR: Color = Color::new(0.0, 0.0, 0.0, 0.0);

/// Layer 1:3 with its blue copy moved so that it reaches `reach` pixels past the left edge and as
/// much past the other edges.
fn ringed(name: &str, reach: f32, clips: bool) -> LivePicture {
    let mut doc = design(name);
    doc.nodes.retain(|n| n.guid.local_id != 5);
    doc.guid_to_idx = doc.nodes.iter().enumerate().map(|(i, n)| (n.guid, i)).collect();
    for node in &mut doc.nodes {
        match node.guid.local_id {
            3 => node.clips_content = clips,
            4 => {
                (node.width, node.height) = (100.0 + 2.0 * reach, 100.0 + 2.0 * reach);
                (node.transform.m02, node.transform.m12) = (-reach, -reach);
            }
            _ => {}
        }
    }
    let (images, glyphs) = (&mut ImageCache::new(), &mut GlyphPathCache::default());
    let (png, stats) =
        render_node_with_margin(&doc, None, images, glyphs, Guid::new(1, 3), 2.0, 32.0, CLEAR).unwrap();
    assert_eq!((stats.width, stats.height), (328, 328));
    LivePicture::of_layer(&png, (100.0, 100.0), 32.0).unwrap()
}

#[test]
fn a_layer_looks_the_same_without_the_way_through_a_png() {
    let mut doc = design("render-direct");
    let (images, glyphs) = (&mut ImageCache::new(), &mut GlyphPathCache::default());
    let (guid, scale, dpr, margin) = (Guid::new(1, 3), 1.5, 2.0, 32.0);
    let (png, _) =
        render_node_with_margin(&doc, None, images, glyphs, guid, scale * dpr, margin / scale, CLEAR).unwrap();
    let through_png = LivePicture::of_layer(&png, (150.0, 150.0), margin).unwrap();
    let mut direct = || render_node_picture(&doc, None, images, glyphs, guid, scale, dpr, margin).unwrap();
    let picture = direct();
    assert!(picture.is_same(&through_png) && picture.is_same(&direct()));
    let sheet = |design: &LivePicture| {
        let (title, missing) = (String::new(), String::new());
        let cell = SheetCell { title, notes: Vec::new(), difference: None, design: Some(design), live: None, missing };
        Sheet::draw(&[cell], 800.0, 2.0).unwrap().rgba().unwrap()
    };
    assert!(sheet(&picture) == sheet(&through_png), "in the same place");

    doc.nodes.iter_mut().find(|n| n.guid == Guid::new(1, 4)).unwrap().opacity = 0.9;
    let edited = render_node_picture(&doc, None, images, glyphs, guid, scale, dpr, margin).unwrap();
    assert!(!edited.is_same(&picture));
}

/// The box around all pixels of the sheet that `is_it` accepts, in points.
fn box_of(sheet: &Sheet, is_it: impl Fn(&[u8; 4]) -> bool) -> [f32; 4] {
    let ([w, _], pixels) = sheet.rgba().unwrap();
    let at = pixels.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| is_it(p)).map(|(i, _)| (i % w, i / w));
    let [x0, y0, x1, y1] = at.fold([usize::MAX, usize::MAX, 0, 0], |b, (x, y)| {
        [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)]
    });
    let scale = w as f32 / sheet.size[0];
    [x0, y0, x1, y1].map(|v| v as f32 / scale)
}

#[test]
fn a_ring_larger_than_its_component_is_whole_in_the_sheet() {
    fn cell<'a>(design: Option<&'a LivePicture>, live: Option<&'a LivePicture>) -> SheetCell<'a> {
        let (title, missing) = ("Focus=yes".into(), String::new());
        SheetCell { title, notes: Vec::new(), difference: None, design, live, missing }
    }
    let is_blue = |p: &[u8; 4]| p[2] > 200 && p[0] < 60 && p[1] < 60;
    let blue_box = |picture: &LivePicture| {
        let sheet = Sheet::draw(&[cell(Some(picture), None)], 800.0, 2.0).unwrap();
        let [x0, y0, x1, y1] = box_of(&sheet, is_blue);
        [x1 - x0, y1 - y0]
    };
    let ring = ringed("render-ring", 12.0, false);
    let [w, h] = blue_box(&ring);
    assert!((w - 124.0).abs() <= 1.0 && (h - 124.0).abs() <= 1.0, "{w} x {h}");
    let [w, h] = blue_box(&ringed("render-ring-clipped", 12.0, true));
    assert!((w - 100.0).abs() <= 1.0 && (h - 100.0).abs() <= 1.0, "clipped by its frame: {w} x {h}");

    // Design and live next to each other do not touch.
    let sheet = Sheet::draw(&[cell(Some(&ring), Some(&ring))], 800.0, 2.0).unwrap();
    let ([w, _], pixels) = sheet.rgba().unwrap();
    let middle = pixels.as_chunks::<4>().0.chunks(w).nth((box_of(&sheet, is_blue)[1] * 2.0) as usize + 100).unwrap();
    let starts = middle.windows(2).filter(|p| !is_blue(&p[0]) && is_blue(&p[1])).count();
    assert_eq!(starts, 2);
}

#[test]
fn many_variants_stay_as_sharp_as_a_few() {
    let picture = green();
    let cells = |count: usize| -> Vec<SheetCell> {
        let cell = |i: usize| SheetCell {
            title: format!("State={i}"),
            notes: vec!["Not in the code".into(); if i == 90 { 5 } else { 0 }],
            difference: None,
            design: Some(&picture),
            live: Some(&picture),
            missing: String::new(),
        };
        (0..count).map(cell).collect()
    };
    let many = cells(200);
    let plan = SheetPlan::new(&many, 700.0);
    let (pages, rows) = (plan.pages(2.0), plan.rows().count());
    assert!(pages.len() > 1 && pages[0].start == 0 && pages[pages.len() - 1].end == rows);
    assert!(pages.windows(2).all(|p| p[0].end == p[1].start), "each row is on one page: {pages:?}");
    assert_eq!(plan.rows().map(<[_]>::len).sum::<usize>(), 200);
    for (i, page) in pages.iter().enumerate() {
        let sheet = plan.draw(page.clone(), 2.0).unwrap();
        let ([w, h], _) = sheet.rgba().unwrap();
        assert_eq!([w as f32, h as f32], sheet.size.map(|side| (side * 2.0).ceil()), "page {i}");
        assert!(h <= 8192);
        let is_full = |next: usize| plan.size(page.start..next)[1] * 2.0 > 8192.0;
        assert!(page.end == rows || is_full(page.end + 1), "page {i} has room for more");
    }

    // The pictures of single rows give the same sheet.
    let ([w, h], page) = plan.draw(pages[1].clone(), 2.0).unwrap().rgba().unwrap();
    let mut pasted = vec![0; w * h * 4];
    for row in pages[1].clone() {
        let ([_, rows_h], pixels) = plan.draw(row..row + 1, 2.0).unwrap().rgba().unwrap();
        let start = ((plan.top(row) - plan.top(pages[1].start)) * 2.0) as usize * w * 4;
        pasted[start..start + w * rows_h * 4].copy_from_slice(&pixels);
    }
    assert!(pasted == page);
    assert_eq!(plan.top(0), 0.0);
    let png = surfaces::raster_n32_premul((8, 8)).unwrap().image_snapshot();
    let png = png.encode(None, EncodedImageFormat::PNG, None).unwrap();
    let odd = LivePicture::of_layer(&png, (150.3, 90.7), 0.0).unwrap();
    let odd = [(); 9].map(|_| SheetCell { design: Some(&odd), ..cells(1).remove(0) });
    let plan = SheetPlan::new(&odd, 700.0);
    let sides = [plan.top(1), plan.size(0..1)[0], plan.size(0..1)[1]];
    assert_eq!(sides.map(f32::fract), [0.0; 3], "rows start on whole pixels: {sides:?}");

    // What fits is one picture, as it was before.
    let few = cells(20);
    let plan = SheetPlan::new(&few, 700.0);
    let pages = plan.pages(2.0);
    assert_eq!((pages.len(), &pages[0]), (1, &(0..plan.rows().count())));
    let page = plan.draw(pages[0].clone(), 2.0).unwrap();
    assert!(page.rgba().unwrap() == Sheet::draw(&few, 700.0, 2.0).unwrap().rgba().unwrap());
    let empty = SheetPlan::new(&[], 700.0).pages(2.0);
    assert_eq!((empty.len(), &empty[0]), (1, &(0..0)));
    // Even alone, a row can be too large.
    assert_eq!(SheetPlan::new(&few[..2], 1.0).pages(200.0), [0..1, 1..2]);
}

/// A white disc of 104 in a component of 128, with a ring around it that leaves the component.
fn disc(side: f32, letters: f32, ring: impl Fn(&mut SkPaint)) -> LivePicture {
    let mut surface = surfaces::raster_n32_premul((400, 400)).unwrap();
    let canvas: &Canvas = surface.canvas();
    canvas.translate((200.0, 200.0)).scale((side / 64.0, side / 64.0));
    let mut paint = SkPaint::default();
    paint.set_anti_alias(true).set_color(SkColor::WHITE);
    canvas.draw_circle((0.0, 0.0), 52.0, &paint);
    // Fine detail, like letters.
    paint.set_color(SkColor::BLACK);
    for i in -4..=4 {
        canvas.draw_rect(SkRect::from_xywh(i as f32 * 8.0 + letters, -8.0, 2.0, 16.0), &paint);
    }
    ring(&mut paint);
    paint.set_style(PaintStyle::Stroke).set_stroke_width(12.0);
    canvas.draw_circle((0.0, 0.0), 68.0, &paint);
    let png = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
    let component = Rect::new((200.0 - side) / 2.0, (200.0 - side) / 2.0, side, side);
    DecodedPicture::new(&png, component, 2.0).unwrap().into()
}

fn blue(paint: &mut SkPaint) {
    paint.set_color(SkColor::from_rgb(65, 79, 253));
}

fn rainbow(paint: &mut SkPaint) {
    let colors = [0xed6001, 0xe7c300, 0x00e879, 0xeeddfe, 0x35c7f3, 0x414ffd]
        .map(|c: u32| Color4f::from(SkColor::new(0xff00_0000 | c)));
    let colors = gradient::Colors::new(&colors, None, TileMode::Clamp, None);
    let shades = gradient::Gradient::new(colors, gradient::Interpolation::default());
    paint.set_shader(gradient::shaders::linear_gradient(((-68.0, 0.0), (68.0, 0.0)), &shades, None));
}

#[test]
fn only_what_looks_different_is_noted() {
    let design = disc(64.0, 0.0, blue);
    let share = design.difference(&disc(64.0, 0.0, rainbow));
    assert!((0.1..0.6).contains(&share), "another ring: {share}");
    assert!(looks_different(share).unwrap().starts_with("Looks different ("));

    let nearly = [
        ("the same", disc(64.0, 0.0, blue)),
        ("a little smaller", disc(61.0, 0.0, blue)),
        ("letters drawn by another program", disc(64.0, 0.6, blue)),
        ("a slightly other blue", disc(64.0, 0.0, |p| _ = p.set_color(SkColor::from_rgb(75, 85, 240)))),
    ];
    for (what, other) in &nearly {
        let share = design.difference(other);
        assert!(looks_different(share).is_none() && share < 0.05, "{what}: {share}");
    }
    let nothing = || {
        let png = surfaces::raster_n32_premul((8, 8)).unwrap().image_snapshot();
        let png = png.encode(None, EncodedImageFormat::PNG, None).unwrap();
        LivePicture::of_layer(&png, (8.0, 8.0), 0.0).unwrap()
    };
    assert_eq!([design.difference(&nothing()), nothing().difference(&nothing())], [1.0, 0.0]);
}

#[test]
fn every_note_has_a_line_of_its_own() {
    let picture = green();
    let cell = |notes: &[&str], difference| SheetCell {
        title: "Style=Avatar".into(),
        notes: notes.iter().map(|n| n.to_string()).collect(),
        difference,
        design: Some(&picture),
        live: Some(&picture),
        missing: String::new(),
    };
    let height = |cell: SheetCell| Sheet::draw(&[cell], 800.0, 1.0).unwrap().size[1];
    let one = height(cell(&["Not in the code: Style=Avatar"], Some(0.02)));
    assert_eq!(one, height(cell(&[], None)), "room for one note is always there");
    let all = height(cell(&["Not in the code: Style=Avatar", "Other size: 4 × 4"], Some(0.34)));
    assert_eq!(all - one, 2.0 * 17.0);
}

/// A line or an outline at two pixels per CSS pixel, `size` large in CSS pixels, with room around it.
fn drawn_at(size: (f32, f32), down: f32, draw: impl Fn(&Canvas, SkRect)) -> LivePicture {
    let margin = 32.0;
    let pixels = |side: f32| ((side + 2.0 * margin) * 2.0) as i32;
    let mut surface = surfaces::raster_n32_premul((pixels(size.0), pixels(size.1))).unwrap();
    surface.canvas().scale((2.0, 2.0)).translate((margin, margin + down));
    draw(surface.canvas(), SkRect::from_wh(size.0, size.1));
    let png = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
    LivePicture::of_layer(&png, size, margin).unwrap()
}

#[test]
fn thin_lines_are_compared() {
    let line = |size, down, color| {
        drawn_at(size, down, |canvas, rect| {
            let mut paint = SkPaint::default();
            paint.set_anti_alias(true).set_color(color);
            canvas.draw_rect(rect, &paint);
        })
    };
    let (gray, blue) = (SkColor::from_rgb(200, 200, 200), SkColor::from_rgb(65, 79, 253));
    for size in [(320.0, 1.0), (1920.0, 1.0), (1920.0, 2.0), (3000.0, 1.0), (1.0, 700.0), (300.0, 0.5), (600.0, 4.0)] {
        let design = line(size, 0.0, SkColor::WHITE);
        for (what, other) in [
            ("red", line(size, 0.0, SkColor::RED)),
            ("gray", line(size, 0.0, gray)),
            ("blue", line(size, 0.0, blue)),
            ("other way", line((size.1, size.0), 0.0, SkColor::WHITE)),
            ("nothing", line(size, 0.0, SkColor::TRANSPARENT)),
        ] {
            let share = design.difference(&other);
            assert!(share > 0.9, "{size:?} {what}: {share}");
        }
        let see_through = |color: SkColor| line(size, 0.0, color.with_a(120));
        let share = see_through(SkColor::WHITE).difference(&see_through(SkColor::RED));
        assert!(share > 0.9, "{size:?} see-through: {share}");
        // Between two pixels, and a bit thicker.
        let thicker = if size.0 > size.1 { (size.0, size.1 + 1.0) } else { (size.0 + 1.0, size.1) };
        for (what, other) in [
            ("same", line(size, 0.0, SkColor::WHITE)),
            ("moved", line(size, 0.25, SkColor::WHITE)),
            ("thicker", line(thicker, 0.0, SkColor::WHITE)),
            ("nearly white", line(size, 0.0, SkColor::from_rgb(240, 240, 240))),
        ] {
            let shares = [design.difference(&other), other.difference(&design)];
            assert!(shares.iter().all(|s| *s < 0.05), "{size:?} {what}: {shares:?}");
        }
    }
}

#[test]
fn only_the_lines_themselves_are_compared() {
    let line = |size, from: f32, thick: f32, glow: u8| {
        drawn_at(size, 0.0, |canvas, rect| {
            let mut paint = SkPaint::default();
            paint.set_color(SkColor::WHITE);
            let line = SkRect::from_xywh(0.0, from, rect.width(), thick);
            canvas.draw_rect(line, &paint);
            paint.set_color(SkColor::from_argb(glow, 255, 0, 0));
            canvas.draw_rect(line.with_outset((0.0, 12.0)), &paint);
        })
    };
    let design = line((320.0, 1.0), 0.0, 1.0, 0);
    for (what, other) in [
        ("four times as thick", line((320.0, 4.0), 0.0, 4.0, 0)),
        ("at the bottom of a box", line((320.0, 600.0), 599.0, 1.0, 0)),
        ("a glow that can hardly be seen", line((320.0, 1.0), 0.0, 1.0, 5)),
    ] {
        let shares = [design.difference(&other), other.difference(&design)];
        assert!(shares.iter().all(|s| *s < 0.05), "{what}: {shares:?}");
    }
    // Next to something stronger, only some places between the pixels leave enough of an outline.
    let with_letters = |by: f32| {
        drawn_at((732.0, 37.0), by, |canvas, rect| {
            let mut paint = SkPaint::default();
            paint.set_anti_alias(true).set_color(SkColor::WHITE);
            for i in 0..358 {
                canvas.draw_rect(SkRect::from_xywh(8.0 + 2.0 * i as f32 + by, 10.0, 1.25, 8.0), &paint);
            }
            paint.set_style(PaintStyle::Stroke).set_stroke_width(0.5);
            canvas.draw_rect(rect.with_offset((by, 0.0)), &paint);
        })
    };
    let design = with_letters(0.0);
    for by in [0.17, 0.34, 0.51, 0.68, 0.85] {
        let share = design.difference(&with_letters(by));
        assert!(share < 0.05, "moved by {by}: {share}");
    }
}

#[test]
fn thin_outlines_of_large_boxes_are_compared() {
    let outline = |color, down| {
        drawn_at((1920.0, 1000.0), down, |canvas, rect| {
            let mut paint = SkPaint::default();
            paint.set_anti_alias(true).set_color(color).set_style(PaintStyle::Stroke).set_stroke_width(1.0);
            canvas.draw_rect(rect.with_inset((0.5, 0.5)), &paint);
        })
    };
    let design = outline(SkColor::WHITE, 0.0);
    let share = design.difference(&outline(SkColor::RED, 0.0));
    assert!(share > 0.9, "{share}");
    for down in [0.1, 0.3, 0.5, 0.8] {
        let share = design.difference(&outline(SkColor::WHITE, down));
        assert!(share < 0.05, "{down}: {share}");
    }
}

#[test]
fn previews_keep_equal_image_hashes_in_different_archives_separate() {
    let mut archive = ponte_fig::FigArchive::none();
    let mut images = ImageCache::new();
    let mut doc = design("linked-previews");
    let mut files = Vec::new();
    for (id, color) in [(1, SkColor::RED), (2, SkColor::BLUE)] {
        let mut surface = surfaces::raster_n32_premul((8, 8)).unwrap();
        surface.canvas().clear(color);
        let png = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
        let path = fig::temp_fig_path(&format!("linked-image-{id}"));
        fig::design::write_fig_with(&path, vec![Node::new(1, None, "CANVAS")], &[("images/ab", png.as_bytes())]);
        archive.mount(id, ponte_fig::FigArchive::open(&path).unwrap());
        files.push(path);
    }
    let guid = Guid::new(1, 2);
    let idx = doc.guid_to_idx[&guid];
    for (id, expected) in [(1, [255, 0, 0, 255]), (2, [0, 0, 255, 255]), (1, [255, 0, 0, 255])] {
        doc.nodes[idx].fills = vec![Paint::Image {
            hash: Some(format!("@{id}:ab")), visible: true, opacity: 1.0, transform: None, scale_mode: None,
        }];
        let (rgba, stats) = ponte_render::render_thumbnail(&doc, &mut archive, &mut images, guid).unwrap();
        let mid = (stats.height / 2 * stats.width + stats.width / 2) as usize * 4;
        assert_eq!(&rgba[mid..mid + 4], &expected);
    }
    assert_eq!(images.decoded_count, 2);
    drop(archive);
    for file in files {
        std::fs::remove_file(file).unwrap();
    }
}
