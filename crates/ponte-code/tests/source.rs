//! Finding the place in the code for the values of a design, on a small made-up project.

use std::collections::HashMap;
use std::path::PathBuf;

use ponte_code::source::{Answer, How, Places, Refusal, Source, Value};
use ponte_code::{load_generic_repo, CodeConnectRule, DesignSystemWorkspace};
use ponte_core::{
    AutoLayout, AutoLayoutDirection, Color, CornerRadii, DesignNode, Guid, Paint, TextStyle,
};

const FILES: &[(&str, &str)] = &[
    ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#),
    ("tailwind.config.js", r##"module.exports = { theme: { extend: { colors: { "ink-soft": "#C0C8D0", "panel": "rgba(20, 30, 40, 0.5)" }, borderRadius: { card: "2.5rem" } } } };"##),
    ("ui/package.json", r#"{"name":"@demo/ui","main":"src/index.ts"}"#),
    ("ui/src/index.ts", "export * from \"./Text\";\nexport { Card } from \"./Card\";\n"),
    (
        "ui/src/Text.tsx",
        r#"const levels: Record<Level, string> = {
  title: "text-xl",
  body: "text-base",
  small: "text-sm",
};
const colors = { white: "text-white", soft: "text-ink-soft" };

export function Text({ children, level = "body", color = "soft", opacity = 1 }: Props) {
  return (
    <p className={`${levels[level]} ${colors[color]} leading-tight`} style={{ opacity }}>
      {children}
    </p>
  );
}
"#,
    ),
    (
        "ui/src/Card.tsx",
        r#"import { withFocus } from "./focus";

function CardBase({ children, isFocused, size = "medium" }) {
  const widths = { small: "w-60", medium: "w-72" };
  return (
    <div className={`${isFocused ? "ring" : "plain-border"} rounded-card bg-panel`}>
      <div className={`${widths[size]} p-7`}>{children}</div>
    </div>
  );
}

export const Card = withFocus(CardBase);
"#,
    ),
    (
        "ui/src/focus.tsx",
        "export function withFocus(Inner) {\n  return function Focusable(props) {\n    const { ref, focused } = useFocusable();\n    return <Inner {...props} isFocused={focused} />;\n  };\n}\n",
    ),
    ("ui/src/styles.css", ".plain-border { border: 1px solid; }\n.rate-row {\n  height: 48px;\n  padding: 0 4px;\n}\n"),
    (
        "app/src/Rates.tsx",
        r#"import { Card, Text } from "@demo/ui";

const Row = ({ item }) => (
  <div className="rate-row flex mb-3">
    <Text level="small">{item.name}</Text>
    <Text level="small" color="white">{item.price}</Text>
  </div>
);

export default function Rates() {
  const { rates } = useRates();
  return (
    <Card>
      <div className="mb-4">
        <Text level="title" color="white">Exchange rates</Text>
      </div>
      <div>
        {rates.map((rate) => <Row key={rate.id} item={rate} />)}
      </div>
      <Text opacity={0.7}>Source: the bank</Text>
    </Card>
  );
}

export const OneRate = ({ rate }) => <Row item={rate} />;
"#,
    ),
    ("app/src/Notice.tsx", "import { Card } from \"@demo/ui\";\nexport const Notice = () => <Card>Closed today</Card>;\n"),
    ("app/src/Rates.test.tsx", "export function Fake() { return <p>Exchange rates</p>; }"),
];

struct Design(Vec<DesignNode>);

impl Design {
    fn add(&mut self, parent: Option<u32>, kind: &str, name: &str, size: (f32, f32)) -> &mut DesignNode {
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

    fn text(&mut self, parent: u32, text: &str, size: f32, hex: &str) {
        let node = self.add(Some(parent), "TEXT", "Label", (80.0, size * 1.2));
        node.text = Some(text.into());
        let auto_resize = Some("WIDTH_AND_HEIGHT".into());
        node.text_style = Some(TextStyle { font_size: Some(size), auto_resize, ..TextStyle::default() });
        node.fills = vec![solid(hex)];
    }
}

fn solid(hex: &str) -> Paint {
    let color = Color::from_hex(hex).unwrap();
    Paint::Solid { color, opacity: 1.0, visible: true, blend_mode: None, variable_ref: None }
}

fn column(spacing: f32, padding: f32) -> Option<AutoLayout> {
    let sizing = Some("FIXED".to_string());
    Some(AutoLayout {
        direction: AutoLayoutDirection::Vertical,
        spacing,
        padding: [padding; 4],
        counter_sizing: sizing,
        ..AutoLayout::default()
    })
}

/// A card with a title, three rows and a source, wrapped in other ways than the code does it.
fn design() -> Design {
    let mut design = Design(Vec::new());
    let card = design.add(None, "FRAME", "Rates card", (288.0, 400.0));
    card.auto_layout = column(16.0, 28.0);
    card.corner_radii = CornerRadii::uniform(40.0);
    card.fills = vec![solid("#141E2880")];
    design.text(1, "Exchange rates", 20.0, "#FFFFFF");
    design.add(Some(1), "FRAME", "Rows", (232.0, 168.0)).auto_layout = column(12.0, 0.0);
    for (name, price) in [("Dollar", "5.10"), ("Euro", "6.02"), ("Pound", "7.15")] {
        let row = design.add(Some(3), "FRAME", "Row", (232.0, 48.0));
        row.auto_layout = Some(AutoLayout { primary_sizing: Some("FIXED".into()), counter_sizing: Some("FIXED".into()), ..AutoLayout::default() });
        row.layout_child.align_self = Some("STRETCH".into());
        let row = design.0.len() as u32;
        design.text(row, name, 14.0, "#C0C8D0");
        design.text(row, price, 14.0, "#FFFFFF");
    }
    design.text(1, "Source: the bank", 16.0, "#C0C8D0");
    design.0.last_mut().unwrap().opacity = 0.7;
    design
}

fn read(name: &str, files: &[(&str, &str)], rules: Vec<CodeConnectRule>) -> Source {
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

fn places(source: &Source, design: &Design) -> Places {
    let nodes: HashMap<Guid, &DesignNode> = design.0.iter().map(|n| (n.guid, n)).collect();
    let roots: Vec<Guid> = design.0.iter().filter(|n| n.parent.is_none()).map(|n| n.guid).collect();
    source.places(&roots, &|guid| nodes.get(guid).copied()).unwrap()
}

/// `file:line code`, with `=` when the code has the value of the design.
fn answer(places: &Places, id: u32, value: Value) -> String {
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

#[test]
fn values_are_found_where_they_are_written() {
    let source = read("found", FILES, Vec::new());
    let design = design();
    let places = places(&source, &design);
    assert_eq!(places.matches[0].component, "Rates");
    let source_text = design.0.len() as u32;
    let expected = [
        (1, Value::Width, "= Rates.tsx:13 +size=medium"),
        (1, Value::Padding, "= Card.tsx:7 p-7"),
        (1, Value::Fill, "= Card.tsx:6 bg-panel"),
        (1, Value::CornerRadius, "= Card.tsx:6 rounded-card"),
        (2, Value::Text, "= Rates.tsx:15 Exchange rates"),
        (2, Value::TextColor, "= Rates.tsx:15 white"),
        // Rows of a list are one place, their texts come from outside.
        (3, Value::Spacing, "= Rates.tsx:4 mb-3"),
        (4, Value::Height, "= styles.css:3 48px"),
        (5, Value::Text, "Calculated"),
        (5, Value::TextColor, "= Rates.tsx:5 +color=soft"),
        (6, Value::TextColor, "= Rates.tsx:6 white"),
        (source_text, Value::Text, "= Rates.tsx:20 Source: the bank"),
        (source_text, Value::Opacity, "= Rates.tsx:20 0.7"),
    ];
    let expected = expected.map(|(id, value, text)| format!("{id} {value:?} {text}"));
    let found = expected.clone().map(|line| {
        let mut words = line.splitn(3, ' ');
        let (id, name) = (words.next().unwrap(), words.next().unwrap());
        let value = places.values.iter().map(|p| p.value).find(|v| format!("{v:?}") == name).unwrap();
        format!("{id} {name} {}", answer(&places, id.parse().unwrap(), value))
    });
    assert_eq!(found.join("\n"), expected.join("\n"));
}

#[test]
fn choices_list_their_options_and_shared_components_are_named() {
    let source = read("options", FILES, Vec::new());
    let places = places(&source, &design());
    let spots = |id: u32, value: Value| {
        let placed = places.values.iter().find(|p| p.guid == Guid::new(1, id) && p.value == value).unwrap();
        let Answer::Found { spots, .. } = &placed.answer else { panic!("{:?}", placed.answer) };
        spots[0].clone()
    };
    let color = spots(2, Value::TextColor);
    let How::Option { options } = &color.how else { panic!("{color:?}") };
    assert_eq!(options["soft"], "text-ink-soft");
    let shared = |id, value| spots(id, value).shared.map(|s| (s.component, s.uses));
    // Written where it is used, in a component that nothing else uses.
    assert_eq!(shared(2, Value::TextColor), None);
    assert_eq!(shared(1, Value::Width), None);
    // Inside the card, whose code is only reached through a wrapper.
    assert_eq!(shared(1, Value::Padding), Some(("Card".into(), 2)));
    assert_eq!(shared(1, Value::Fill), Some(("Card".into(), 2)));
    // In a component of the same file, and in the CSS of one.
    assert_eq!(shared(3, Value::Spacing), Some(("Row".into(), 2)));
    assert_eq!(shared(4, Value::Height), Some(("Row".into(), 2)));
}

#[test]
fn other_designs_and_differences_are_told_apart() {
    let source = read("different", FILES, Vec::new());
    let mut other = design();
    other.0[0].fills = vec![solid("#FF0000")];
    other.0[0].auto_layout = column(16.0, 20.0);
    let places_of_other = places(&source, &other);
    assert_eq!(answer(&places_of_other, 1, Value::Fill), "≠ Card.tsx:6 bg-panel");
    assert_eq!(answer(&places_of_other, 1, Value::Padding), "≠ Card.tsx:7 p-7");

    let mut unknown = Design(Vec::new());
    unknown.add(None, "FRAME", "Login", (300.0, 200.0)).auto_layout = column(8.0, 8.0);
    unknown.text(1, "Welcome back", 20.0, "#FFFFFF");
    unknown.text(1, "Sign in", 16.0, "#FFFFFF");
    let places = places(&source, &unknown);
    assert!(places.matches.is_empty());
    let is_refused = |a: &Answer| *a == Answer::Refused { why: Refusal::NoComponent };
    assert!(places.values.iter().all(|p| is_refused(&p.answer)) && !places.values.is_empty());
}
