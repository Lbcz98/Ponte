//! Copied layers, and where they go when they are pasted.

use std::collections::BTreeSet;

use ponte_core::{why_not_a_parent, Guid, Rect, Result};
use ponte_doc::{Copied, Document};

use crate::draw;

/// How far out to look for a layer that others can be put into.
const MAX_ANCESTORS: usize = 256;

pub struct Clipboard {
    copied: Copied,
    /// Other layers that show the same: those that were pasted, and duplicates of them or of the copied
    /// ones. Without those inside them.
    same: BTreeSet<Guid>,
    /// What the clipboard of the system has meanwhile. It says nothing about the design, and tells
    /// whether something else was copied since.
    marker: String,
}

impl Clipboard {
    /// Copy layers that are not inside each other.
    pub fn new(doc: &mut Document, layers: &[Guid]) -> Result<Self> {
        let copied = doc.copy(layers)?;
        // No other copy has that number, from this window or another one.
        Ok(Self { copied, same: BTreeSet::new(), marker: format!("Ponte layers {}", doc.new_guid()) })
    }

    pub fn marker(&self) -> &str {
        &self.marker
    }

    /// Whether `text` from the clipboard of the system stands for the copied layers.
    pub fn is_meant(&self, text: &str) -> bool {
        self.marker == text
    }

    /// Add the copied layers where [`place`] says. Returns the new ones, without those inside them.
    pub fn paste(&mut self, doc: &mut Document, page: Guid, selected: &[Guid], view: Rect) -> Result<Vec<Guid>> {
        let Place { parent, index, by } = place(doc, page, selected, self, view);
        let new = doc.paste(&self.copied, parent, index, by)?;
        self.same.extend(&new);
        Ok(new)
    }

    /// `layers` were duplicated, and the `new` ones are in the same order.
    pub fn duplicated(&mut self, layers: &[Guid], new: &[Guid]) {
        let same: Vec<Guid> = layers.iter().zip(new).filter(|(of, _)| self.shows(of)).map(|(_, new)| *new).collect();
        self.same.extend(same);
    }

    /// Whether `guid` was copied, or shows the same as a copied layer.
    fn shows(&self, guid: &Guid) -> bool {
        self.copied.has(guid) || self.same.contains(guid)
    }
}

/// Where layers are pasted.
struct Place {
    parent: Guid,
    index: Option<usize>,
    /// How far from their old place on the page.
    by: (f32, f32),
}

/// Into the selected frame, or else right above the layer that was selected last, or else onto the
/// page. `view` is the part of the page that can be seen.
fn place(doc: &Document, page: Guid, selected: &[Guid], clipboard: &Clipboard, view: Rect) -> Place {
    let (parent, index) = parent_for(doc, page, selected, clipboard);
    let bounds = clipboard.copied.bounds();
    let inside = doc.get_node(&parent).filter(|n| !n.is_page()).map(|n| n.abs_bounds);
    let seen = match inside {
        Some(inside) => common(inside, view).unwrap_or(inside),
        None => view,
    };
    let by = match common(bounds, seen) {
        Some(_) => (0.0, 0.0),
        None => ((seen.center_x() - bounds.center_x()).round(), (seen.center_y() - bounds.center_y()).round()),
    };
    Place { parent, index, by }
}

fn parent_for(doc: &Document, page: Guid, selected: &[Guid], clipboard: &Clipboard) -> (Guid, Option<usize>) {
    let can_hold = |guid: &Guid| {
        doc.get_node(guid).is_some_and(|n| why_not_a_parent(n, |g| doc.get_node(g)).is_none())
            && doc.why_recursive_paste(&clipboard.copied, *guid).is_none()
    };
    let parent_of = |guid: &Guid| doc.get_node(guid).and_then(|n| n.parent);
    let Some(last) = selected.last().copied() else { return (page, None) };
    // From the inside out.
    let way: Vec<Guid> = std::iter::successors(Some(last), parent_of).take(MAX_ANCESTORS).collect();
    if !way.contains(&page) {
        return (page, None);
    }
    let is_frame = |guid: &Guid| doc.get_node(guid).is_some_and(draw::is_frame);
    // A frame that was copied gets the new one next to it. So does one that was pasted or duplicated,
    // because it is selected then: pasting again would put each frame into the one before it.
    if selected.len() == 1 && is_frame(&last) && can_hold(&last) && !clipboard.shows(&last) {
        return (last, None);
    }
    let next_to = way.windows(2).find(|pair| can_hold(&pair[1]));
    next_to.map_or((page, None), |pair| {
        let siblings = doc.get_node(&pair[1]).map(|n| n.children.as_slice()).unwrap_or_default();
        (pair[1], siblings.iter().position(|g| *g == pair[0]).map(|i| i + 1))
    })
}

/// What two boxes have in common, if they overlap.
fn common(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (width, height) = (a.right().min(b.right()) - x, a.bottom().min(b.bottom()) - y);
    (width >= 0.0 && height >= 0.0).then(|| Rect::new(x, y, width, height))
}

#[cfg(test)]
mod tests {
    use ponte_core::{LayerKind, NewLayer};
    use ponte_doc::Edit;

    use super::*;

    const VIEW: Rect = Rect::new(0.0, 0.0, 1000.0, 800.0);

    fn add(doc: &mut Document, parent: Guid, kind: LayerKind, [x, y, w, h]: [f32; 4]) -> Guid {
        let guid = doc.new_guid();
        let layer = NewLayer { x, y, width: Some(w), height: Some(h), ..NewLayer::new(kind) };
        doc.edit(&Edit::Create { guid, parent, index: None, layer }).unwrap();
        guid
    }

    #[test]
    fn layers_go_where_the_selection_is_and_can_be_seen() {
        let mut doc = Document::blank(None, Box::new(ponte_render::SkiaTextMeasurer));
        let page = doc.visible_pages()[0].guid;
        let frame = add(&mut doc, page, LayerKind::Frame, [100.0, 100.0, 300.0, 200.0]);
        let inner = add(&mut doc, frame, LayerKind::Rectangle, [10.0, 10.0, 20.0, 20.0]);
        add(&mut doc, frame, LayerKind::Rectangle, [40.0, 10.0, 20.0, 20.0]);
        let far = add(&mut doc, page, LayerKind::Frame, [2000.0, 0.0, 100.0, 100.0]);
        let copied = Clipboard::new(&mut doc, &[inner]).unwrap();
        let copied_frame = Clipboard::new(&mut doc, &[frame]).unwrap();
        let at = |selected: &[Guid], copied: &Clipboard, view| {
            let Place { parent, index, by } = place(&doc, page, selected, copied, view);
            (parent, index, by)
        };
        assert_eq!(at(&[], &copied, VIEW), (page, None, (0.0, 0.0)));
        assert_eq!(at(&[frame], &copied, VIEW), (frame, None, (0.0, 0.0)));
        // Next to the layer, right above it.
        assert_eq!(at(&[inner], &copied, VIEW), (frame, Some(1), (0.0, 0.0)));
        // The copied layer has its middle at 120, 120.
        assert_eq!(at(&[], &copied, Rect::new(500.0, 0.0, 200.0, 100.0)), (page, None, (480.0, -70.0)));
        // Into a frame that cannot be seen, or only in part.
        assert_eq!(at(&[far], &copied, VIEW), (far, None, (1930.0, -70.0)));
        assert_eq!(at(&[far], &copied, Rect::new(1900.0, 0.0, 120.0, 800.0)), (far, None, (1890.0, -70.0)));
        // A frame that was just copied is not put into itself.
        assert_eq!(at(&[frame], &copied_frame, VIEW), (page, Some(1), (0.0, 0.0)));
        assert_eq!(at(&[inner], &copied_frame, VIEW), (frame, Some(1), (0.0, 0.0)));
    }

    #[test]
    fn a_pasted_frame_gets_the_next_one_next_to_it() {
        let mut doc = Document::blank(None, Box::new(ponte_render::SkiaTextMeasurer));
        let page = doc.visible_pages()[0].guid;
        let frame = add(&mut doc, page, LayerKind::Frame, [100.0, 100.0, 300.0, 200.0]);
        let layer = add(&mut doc, page, LayerKind::Rectangle, [500.0, 100.0, 20.0, 20.0]);
        let mut frames = Clipboard::new(&mut doc, &[frame]).unwrap();
        let paste = |doc: &mut Document, clipboard: &mut Clipboard, selected: &[Guid]| {
            clipboard.paste(doc, page, selected, VIEW).unwrap()[0]
        };
        let first = paste(&mut doc, &mut frames, &[frame]);
        let second = paste(&mut doc, &mut frames, &[first]);
        // Also next to one that was pasted earlier.
        let third = paste(&mut doc, &mut frames, &[first]);
        let on_page = |doc: &Document| doc.get_node(&page).unwrap().children.clone();
        assert_eq!(on_page(&doc), [frame, first, third, second, layer]);
        // Other layers still go into it.
        let mut layers = Clipboard::new(&mut doc, &[layer]).unwrap();
        let inside = paste(&mut doc, &mut layers, &[first]);
        assert_eq!(doc.get_node(&first).unwrap().children, [inside]);
        // And frames into others.
        let other = add(&mut doc, page, LayerKind::Frame, [600.0, 100.0, 300.0, 200.0]);
        let inside = paste(&mut doc, &mut frames, &[other]);
        assert_eq!(doc.get_node(&other).unwrap().children, [inside]);
        // Also into duplicates, unless they are of the same frame.
        let both = [other, third];
        let new = doc.duplicate(&both).unwrap();
        frames.duplicated(&both, &new);
        let [inside, next_to] = [new[0], new[1]].map(|guid| paste(&mut doc, &mut frames, &[guid]));
        assert_eq!(doc.get_node(&new[0]).unwrap().children.last(), Some(&inside));
        assert!(doc.get_node(&new[1]).unwrap().children.is_empty() && on_page(&doc).contains(&next_to));
    }

    #[test]
    fn only_its_own_marker_stands_for_the_layers() {
        let mut doc = Document::blank(None, Box::new(ponte_render::SkiaTextMeasurer));
        let page = doc.visible_pages()[0].guid;
        let layer = add(&mut doc, page, LayerKind::Rectangle, [0.0, 0.0, 10.0, 10.0]);
        let [first, second] = [0, 1].map(|_| Clipboard::new(&mut doc, &[layer]).unwrap());
        assert!(first.is_meant(first.marker()));
        assert!(!first.is_meant(second.marker()) && !first.is_meant(""));
        assert!(!first.marker().contains("Rectangle"));
    }
}
