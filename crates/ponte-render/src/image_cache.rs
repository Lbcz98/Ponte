use std::collections::HashMap;

use ponte_fig::FigArchive;
use skia_safe::{Data, Image};

/// Lazily extracts and caches decoded Skia images from a `.fig` archive.
#[derive(Default)]
pub struct ImageCache {
    map: HashMap<String, Option<Image>>,
    pub decoded_count: usize,
}

impl ImageCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get_or_load(&mut self, hash: &str, archive: Option<&mut FigArchive>) -> Option<Image> {
        if let Some(cached) = self.map.get(hash) {
            return cached.clone();
        }
        let archive = archive?;
        let loaded = match archive.extract_media(hash) {
            Ok((_path, bytes)) => {
                let data = Data::new_copy(&bytes);
                let img = Image::from_encoded(data);
                if img.is_some() {
                    self.decoded_count += 1;
                }
                img
            }
            Err(_) => None,
        };
        self.map.insert(hash.to_string(), loaded.clone());
        loaded
    }
}
