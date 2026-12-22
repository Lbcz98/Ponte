//! Pictures of real components inside the design.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::rc::Rc;

use fig::design::{write_fig, Node};
use ponte_core::{Color, Guid, Paint, Rect};
use ponte_fig::FigDocument;
use ponte_render::{
    render_live_viewport_rgba, Camera2D, DecodedPicture, GlyphPathCache, ImageCache, LivePicture, LivePictures,
    Sheet, SheetCell,
};
use skia_safe::{surfaces, Color as SkColor, EncodedImageFormat, Paint as SkPaint, Rect as SkRect};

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
        note: None,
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
