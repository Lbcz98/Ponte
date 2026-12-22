//! A design and a folder with code for it.
// Not every test file needs all of it.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;

use ponte_code::source::{Answer, How, Places, Plan, Source, Value, Wish};
use ponte_code::{load_generic_repo, CodeConnectRule, DesignSystemWorkspace};
use ponte_core::{AutoLayout, AutoLayoutDirection, Color, DesignNode, Guid, Paint, TextStyle};

pub struct Design(pub Vec<DesignNode>);

impl Design {
    pub fn add(&mut self, parent: Option<u32>, kind: &str, name: &str, size: (f32, f32)) -> &mut DesignNode {
        let id = self.0.len() as u32 + 1;
        let mut node = DesignNode::empty(Guid::new(1, id), kind);
        (node.name, node.width, node.height) = (name.into(), size.0, size.1);
        node.parent = parent.map(|p| Guid::new(1, p));
        if let Some(parent) = parent {
            self.0[parent as usize - 1].children.push(Guid::new(1, id));
        }
        self.0.push(node);
        self.0.last_mut().unwrap()
    }

    pub fn text(&mut self, parent: u32, text: &str, size: f32, hex: &str) {
        let node = self.add(Some(parent), "TEXT", "Label", (80.0, size * 1.2));
        node.text = Some(text.into());
        let auto_resize = Some("WIDTH_AND_HEIGHT".into());
        node.text_style = Some(TextStyle { font_size: Some(size), auto_resize, ..TextStyle::default() });
        node.fills = vec![solid(hex)];
    }
}

pub fn solid(hex: &str) -> Paint {
    let color = Color::from_hex(hex).unwrap();
    Paint::Solid { color, opacity: 1.0, visible: true, blend_mode: None, variable_ref: None }
}

pub fn column(spacing: f32, padding: f32) -> Option<AutoLayout> {
    let sizing = Some("FIXED".to_string());
    Some(AutoLayout {
        direction: AutoLayoutDirection::Vertical,
        spacing,
        padding: [padding; 4],
        counter_sizing: sizing,
        ..AutoLayout::default()
    })
}

pub fn read(name: &str, files: &[(&str, &str)], rules: Vec<CodeConnectRule>) -> Source {
    let root = std::env::temp_dir().join(format!("ponte-source-{name}-{}", std::process::id()));
    for (path, src) in files {
        let path: PathBuf = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, src).unwrap();
    }
    let mut ws = DesignSystemWorkspace::new();
    load_generic_repo(&root, &mut ws).unwrap();
    ws.code_connect.rules = rules;
    let source = Source::read(&root, &ws).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    source
}

pub fn places(source: &Source, design: &Design) -> Places {
    let nodes: HashMap<Guid, &DesignNode> = design.0.iter().map(|n| (n.guid, n)).collect();
    let roots: Vec<Guid> = design.0.iter().filter(|n| n.parent.is_none()).map(|n| n.guid).collect();
    source.places(&roots, &|guid| nodes.get(guid).copied()).unwrap()
}

/// `file:line code`, with `=` when the code has the value of the design.
pub fn answer(places: &Places, id: u32, value: Value) -> String {
    let placed = places.values.iter().find(|p| p.guid == Guid::new(1, id) && p.value == value);
    match &placed.unwrap_or_else(|| panic!("{id} has no {value:?}")).answer {
        Answer::Found { spots, agrees } => {
            let spot = |s: &ponte_code::source::Spot| {
                let code = match &s.how {
                    How::NewProp { prop, default } => format!("+{prop}={default}"),
                    _ => s.code.clone(),
                };
                format!("{}:{} {code}", s.file.rsplit('/').next().unwrap(), s.line)
            };
            let spots: Vec<String> = spots.iter().map(spot).collect();
            format!("{}{}", if *agrees { "= " } else { "≠ " }, spots.join(", "))
        }
        Answer::NotSet { element } => format!("not set at line {}", element.line),
        Answer::Refused { why } => format!("{why:?}"),
    }
}

/// Applies a change to a design and writes the plan for it as `file:line before -> after` lines.
pub fn planned(source: &Source, design: &Design, wishes: &[(u32, Value)], edit: impl FnOnce(&mut Design)) -> (Vec<String>, Plan) {
    let places = places(source, design);
    let mut edited = Design(design.0.clone());
    edit(&mut edited);
    let wish = |(id, value): &(u32, Value)| Wish { guid: Guid::new(1, *id), value: *value, to: &edited.0[*id as usize - 1] };
    let plan = source.plan(&places, &wishes.iter().map(wish).collect::<Vec<_>>()).unwrap();
    let name = |file: &str| file.rsplit('/').next().unwrap().to_string();
    let changes = plan.changes.iter().map(|c| format!("{}:{} {} -> {}", name(&c.file), c.line, c.before, c.after));
    let refused = plan.refused.iter().map(|r| format!("no: {}", r.why));
    let same = plan.same.iter().map(|s| format!("same: {:?}", s.value));
    (changes.chain(refused).chain(same).collect(), plan)
}

/// The lines that a plan changes in a file.
pub fn new_lines(plan: &Plan, file: &str) -> Vec<String> {
    let file = plan.files.iter().find(|f| f.path.ends_with(file)).unwrap();
    let old: Vec<&str> = file.before.lines().collect();
    file.after.lines().filter(|l| !old.contains(l)).map(|l| l.trim().to_string()).collect()
}

pub fn padding(design: &mut Design, id: usize, padding: [f32; 4]) {
    design.0[id - 1].auto_layout.as_mut().unwrap().padding = padding;
}
