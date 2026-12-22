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
}

/// A [`LivePicture`] on its way from the thread that decoded it. Large ones take a while.
pub struct DecodedPicture {
    image: Sendable<Image>,
    place: SkRect,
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
        Some(Self { image: image.wrap_send().ok()?, place })
    }
}

impl From<DecodedPicture> for LivePicture {
    fn from(decoded: DecodedPicture) -> Self {
        Self { image: decoded.image.into_inner(), place: decoded.place }
    }
}

impl LivePicture {
    pub(crate) fn draw(&self, canvas: &Canvas, paint: &Paint) {
        let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear);
        canvas.draw_image_rect_with_sampling_options(&self.image, None, self.place, sampling, paint);
    }
}

/// What [`crate::render_live_viewport_rgba`] draws instead of the design.
#[derive(Default)]
pub struct LivePictures {
    pub pictures: HashMap<Guid, Rc<LivePicture>>,
    /// Only draw them to the right of this distance from the left edge of the view.
    pub right_of: Option<f32>,
}
