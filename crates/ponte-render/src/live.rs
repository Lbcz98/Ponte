//! Pictures of real components, drawn in place of their copies in the design.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;

use ponte_core::{Guid, Rect};
use skia_safe::{
    images, Canvas, ConditionallySend, Data, FilterMode, Image, MipmapMode, Paint, Rect as SkRect,
    SamplingOptions, Sendable,
};

pub struct LivePicture {
    pub(crate) image: Image,
    /// Where the image goes, seen from the top left corner of the component.
    pub(crate) place: SkRect,
    /// The component's size.
    pub(crate) size: (f32, f32),
    painted: OnceCell<SkRect>,
}

/// A [`LivePicture`] on its way from the thread that decoded it. Large ones take a while.
pub struct DecodedPicture {
    image: Sendable<Image>,
    place: SkRect,
    size: (f32, f32),
}

impl DecodedPicture {
    /// `component` is the component's box inside the picture in CSS pixels, and `scale` the number
    /// of picture pixels per CSS pixel. `None` if the PNG cannot be read.
    pub fn new(png: &[u8], component: Rect, scale: f32) -> Option<Self> {
        let encoded = images::deferred_from_encoded_data(Data::new_copy(png), None)?;
        // Decoded once, and with smaller versions for when the design is zoomed out.
        let image = encoded.make_raster_image(None, None)?;
        let image = image.with_default_mipmaps().unwrap_or(image);
        let [width, height] = [image.width(), image.height()].map(|side| side as f32 / scale);
        let place = SkRect::from_xywh(-component.x, -component.y, width, height);
        let size = (component.width, component.height);
        Some(Self { image: image.wrap_send().ok()?, place, size })
    }
}

impl LivePicture {
    /// The picture of a layer that is `size` large, from [`crate::render_node_with_margin`]. `margin`
    /// is the margin's width at that size.
    pub fn of_layer(png: &[u8], size: (f32, f32), margin: f32) -> Option<Self> {
        let image = images::deferred_from_encoded_data(Data::new_copy(png), None)?;
        Some(Self::of_image(image.make_raster_image(None, None)?, size, margin))
    }

    /// The same for the pixels themselves.
    pub(crate) fn of_image(image: Image, size: (f32, f32), margin: f32) -> Self {
        let image = image.with_default_mipmaps().unwrap_or(image);
        let place = SkRect::from_wh(size.0, size.1).with_outset((margin, margin));
        Self { image, place, size, painted: OnceCell::new() }
    }
}

impl From<DecodedPicture> for LivePicture {
    fn from(decoded: DecodedPicture) -> Self {
        let DecodedPicture { image, place, size } = decoded;
        Self { image: image.into_inner(), place, size, painted: OnceCell::new() }
    }
}

impl LivePicture {
    /// The component's size.
    pub fn size(&self) -> (f32, f32) {
        self.size
    }

    /// What is painted at least this strongly, seen from the corner of the component. `None` if
    /// nothing is.
    pub(crate) fn painted_from(&self, alpha: u8) -> Option<SkRect> {
        let pixels = self.image.peek_pixels()?;
        let (width, row_bytes) = (pixels.width() as usize, pixels.row_bytes());
        let (mut x, mut y) = ([usize::MAX, 0], [usize::MAX, 0]);
        for (row, line) in pixels.bytes()?.chunks(row_bytes).enumerate() {
            // Alpha comes last in both orders that Skia uses for raster images.
            let line = &line.as_chunks::<4>().0[..width];
            let is_painted = |p: &[u8; 4]| p[3] >= alpha;
            if let (Some(first), Some(last)) =
                (line.iter().position(is_painted), line.iter().rposition(is_painted))
            {
                x = [x[0].min(first), x[1].max(last + 1)];
                y = [y[0].min(row), row + 1];
            }
        }
        let scale = [
            self.place.width() / width as f32,
            self.place.height() / pixels.height() as f32,
        ];
        (y[1] > 0).then(|| {
            SkRect::new(
                self.place.left + x[0] as f32 * scale[0],
                self.place.top + y[0] as f32 * scale[1],
                self.place.left + x[1] as f32 * scale[0],
                self.place.top + y[1] as f32 * scale[1],
            )
        })
    }

    /// The space it needs around the middle of the component, with everything it paints outside
    /// the component's box.
    pub(crate) fn room(&self) -> (f32, f32) {
        let (w, h) = self.size;
        let own = SkRect::from_wh(w, h);
        // Weaker than this, the end of a shadow cannot be seen.
        let painted = self.painted.get_or_init(|| self.painted_from(6).unwrap_or(own));
        let reach = |low: f32, high: f32, side: f32| side.max(side - 2.0 * low).max(2.0 * high - side);
        (reach(painted.left, painted.right, w), reach(painted.top, painted.bottom, h))
    }

    pub(crate) fn draw_image(&self, canvas: &Canvas) {
        self.draw(canvas, self.size, &Paint::default());
    }

    /// Where the image goes in place of a copy that is `w` by `h`: from the same corner, or in the
    /// middle if it is the same shape in another size.
    pub(crate) fn place_for(&self, (w, h): (f32, f32)) -> SkRect {
        let (own_w, own_h) = self.size;
        let is_same_shape = (own_w * h - own_h * w).abs() <= 0.05 * own_h * w;
        let middle = ((w - own_w) * 0.5, (h - own_h) * 0.5);
        if is_same_shape { self.place.with_offset(middle) } else { self.place }
    }

    /// Draws it in place of a copy of the given size.
    pub(crate) fn draw(&self, canvas: &Canvas, copy: (f32, f32), paint: &Paint) {
        let place = self.place_for(copy);
        let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear);
        canvas.draw_image_rect_with_sampling_options(&self.image, None, place, sampling, paint);
    }
}

/// What [`crate::render_live_viewport_rgba`] draws instead of the design.
#[derive(Default)]
pub struct LivePictures {
    pub pictures: HashMap<Guid, Rc<LivePicture>>,
    /// Only draw them to the right of this distance from the left edge of the view.
    pub right_of: Option<f32>,
}
