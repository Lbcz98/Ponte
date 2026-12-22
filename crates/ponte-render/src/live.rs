//! Pictures of real components, drawn in place of their copies in the design.

use std::collections::HashMap;
use std::rc::Rc;

use ponte_core::{Guid, Rect};
use skia_safe::{
    images, Canvas, ConditionallySend, Data, FilterMode, Image, MipmapMode, Paint, Rect as SkRect,
    SamplingOptions, Sendable,
};

pub struct LivePicture {
    image: Image,
    /// Where the image goes, seen from the top left corner of the component.
    place: SkRect,
    /// The component's size.
    size: (f32, f32),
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
    /// The picture of a layer that is `size` large, from [`crate::render_node_to_png`].
    pub fn of_layer(png: &[u8], size: (f32, f32)) -> Option<Self> {
        let image = images::deferred_from_encoded_data(Data::new_copy(png), None)?;
        let image = image.make_raster_image(None, None)?;
        let image = image.with_default_mipmaps().unwrap_or(image);
        Some(Self { image, place: SkRect::from_wh(size.0, size.1), size })
    }
}

impl From<DecodedPicture> for LivePicture {
    fn from(decoded: DecodedPicture) -> Self {
        Self { image: decoded.image.into_inner(), place: decoded.place, size: decoded.size }
    }
}

impl LivePicture {
    /// The component's size.
    pub fn size(&self) -> (f32, f32) {
        self.size
    }

    /// Draws it in place of a copy that is `w` by `h`: from the same corner, or in the middle if it
    /// is the same shape in another size.
    pub(crate) fn draw(&self, canvas: &Canvas, (w, h): (f32, f32), paint: &Paint) {
        let (own_w, own_h) = self.size;
        let is_same_shape = (own_w * h - own_h * w).abs() <= 0.05 * own_h * w;
        let middle = ((w - own_w) * 0.5, (h - own_h) * 0.5);
        let place = if is_same_shape { self.place.with_offset(middle) } else { self.place };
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
