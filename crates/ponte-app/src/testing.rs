//! Uses a part of the app without its window.

use egui::{Event, Rect};

pub struct Hand {
    pub ctx: egui::Context,
    pub size: egui::Vec2,
    time: f64,
    /// What the last frame wrote on the screen, and where.
    pub texts: Vec<(String, Rect)>,
    /// What was put on the clipboard last.
    pub copied: Option<String>,
}

impl Hand {
    pub fn new(width: f32, height: f32) -> Self {
        Self { ctx: egui::Context::default(), size: egui::vec2(width, height), time: 0.0, texts: Vec::new(), copied: None }
    }

    pub fn frame(&mut self, events: Vec<Event>, show: impl FnMut(&mut egui::Ui)) {
        self.time += 0.1;
        let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, self.size));
        let output = self.ctx.run_ui(egui::RawInput { time: Some(self.time), events, screen_rect, ..Default::default() }, show);
        self.texts.clear();
        for clipped in &output.shapes {
            add_texts(&clipped.shape, &mut self.texts);
        }
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text.clone());
            }
        }
        output.drop_without_applying_deltas();
    }

    pub fn find(&self, text: &str) -> Rect {
        let found = self.texts.iter().find(|(t, _)| t.contains(text));
        found.unwrap_or_else(|| panic!("{text} is not in {:?}", self.texts)).1
    }

    pub fn has(&self, text: &str) -> bool {
        self.texts.iter().any(|(t, _)| t.contains(text))
    }

    /// The events of a click on a text, one frame after the other.
    pub fn click(&self, text: &str) -> [Vec<Event>; 3] {
        self.click_at(self.find(text).center())
    }

    pub fn click_at(&self, pos: egui::Pos2) -> [Vec<Event>; 3] {
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        [vec![Event::PointerMoved(pos)], vec![button(true)], vec![button(false)]]
    }
}

fn add_texts(shape: &egui::Shape, texts: &mut Vec<(String, Rect)>) {
    match shape {
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| add_texts(s, texts)),
        egui::Shape::Text(t) => texts.push((t.galley.text().to_string(), t.visual_bounding_rect())),
        _ => {}
    }
}
