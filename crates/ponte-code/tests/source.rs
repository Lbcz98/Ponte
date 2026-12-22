//! Finding the place in the code for the values of a design, on a small made-up project.

use std::collections::HashMap;
use std::path::PathBuf;

use ponte_code::source::{Answer, How, Places, Plan, Refusal, Source, Value, Wish};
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
      <div className="mb-4 rounded-xl p-3">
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
    let shared = |id, value| spots(id, value).shared.map(|s| (s.component, s.uses, s.places));
    // Written where it is used, in a component that nothing else uses.
    assert_eq!(shared(2, Value::TextColor), None);
    assert_eq!(shared(1, Value::Width), None);
    // Inside the card, whose code is only reached through a wrapper.
    assert_eq!(shared(1, Value::Padding), Some(("Card".into(), 2, 2)));
    assert_eq!(shared(1, Value::Fill), Some(("Card".into(), 2, 2)));
    // In a component of the same file, and in the CSS of one.
    assert_eq!(shared(3, Value::Spacing), Some(("Row".into(), 2, 2)));
    assert_eq!(shared(4, Value::Height), Some(("Row".into(), 2, 2)));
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

/// An app whose pages are only named in its routes, next to a panel with many buttons.
const APP: &[(&str, &str)] = &[
    ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#),
    ("tailwind.config.js", r##"module.exports = { theme: { extend: { colors: { "soft-50": "rgba(255, 255, 255, 0.5)", "soft-70": "rgba(255, 255, 255, 0.7)" } } } };"##),
    (
        "src/App.tsx",
        r#"import { Route, Switch } from "some-router";
import { StartPage } from "./StartPage";
import { DebugPanel } from "./DebugPanel";

export function App() {
  const { isDebug } = useDebug();
  return (
    <div className="w-screen h-screen">
      {isDebug && <DebugPanel />}
      <Switch>
        <Route path="/" component={StartPage} />
      </Switch>
    </div>
  );
}
"#,
    ),
    (
        "src/StartPage.tsx",
        r#"import { RoundButton } from "./RoundButton"; import { Icon } from "./Icon";

export function StartPage() {
  const { items } = useItems();
  return (
    <div>
      <nav className="flex space-x-8 bg-white bg-opacity-10">
        <RoundButton icon="user" />
        <RoundButton icon="clock" />
      </nav>
      <div>
        {items.map((item) => {
          if (item.isMain) return <h2 key={item.id} className="text-xl">Main news</h2>;
          return <div key={item.id} className="flex"><p className={`text-base ${item.isNew ? "text-soft-50" : "text-white"}`}>{item.name}</p><div className="w-12 pb-3"><i>{item.age}</i></div><Icon name={item.icon} size="1rem" /></div>;
        })}
        <p className="text-xs text-soft-70">All rights reserved</p>
      </div>
    </div>
  );
}
"#,
    ),
    (
        "src/RoundButton.tsx",
        r#"import { memo } from "react";

function RoundButtonBase({ icon, size = "w-16 h-16" }) {
  return (
    <div className="outline">
      <div className={`rounded-full bg-black ${size}`}><img src={icon} className="w-8 h-8" /></div>
    </div>
  );
}

export const RoundButton = memo(RoundButtonBase);
"#,
    ),
    ("src/Icon.tsx", "const icons = load();\nexport const Icon = ({ name, size = \"2rem\" }) => { const { svg } = icons[name](); return <span style={{ width: size, height: size }}>{svg}</span>; };\n"),
    (
        "src/DebugPanel.tsx",
        "import { Button } from \"./Button\";\nexport const DebugPanel = () => <div className=\"w-20\"><Button label=\"Clear\" /><Button label=\"Copy\" /><Button label=\"Close\" /><p>{log}</p></div>;\n",
    ),
    ("src/Button.tsx", "export const Button = ({ label }) => <button className=\"w-24\">{label}</button>;\n"),
];

fn row() -> Option<AutoLayout> {
    let fixed = || Some("FIXED".to_string());
    Some(AutoLayout { spacing: 32.0, primary_sizing: fixed(), counter_sizing: fixed(), ..AutoLayout::default() })
}

/// The start page. The list and the text after it are grouped in another way than in the code.
fn start_page() -> Design {
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Start", (1280.0, 720.0));
    let nav = design.add(Some(1), "FRAME", "Navigation", (300.0, 64.0));
    nav.auto_layout = row();
    nav.fills = vec![solid("#FFFFFF1A")];
    for x in [0.0, 96.0] {
        let button = design.add(Some(2), "FRAME", "Circle Button", (64.0, 64.0));
        button.transform.m02 = x;
    }
    design.add(Some(1), "FRAME", "Content", (400.0, 300.0)).transform.m12 = 100.0;
    design.text(5, "Main news", 20.0, "#EEEEEE");
    design.add(Some(5), "FRAME", "Others", (400.0, 200.0)).transform.m12 = 60.0;
    for y in [0.0, 60.0] {
        let row = design.add(Some(7), "FRAME", "Row", (400.0, 40.0));
        row.transform.m12 = y;
        row.auto_layout = Some(AutoLayout { padding: [0.0, 0.0, 12.0, 0.0], ..AutoLayout::default() });
        let row = design.0.len() as u32;
        design.text(row, "Something", 16.0, "#FFFFFFB3");
        design.text(row, "3 h", 16.0, "#FFFFFF");
        let age = design.0.last_mut().unwrap();
        age.width = 48.0;
        age.text_style.as_mut().unwrap().auto_resize = None;
        design.add(Some(row), "FRAME", "arrow", (16.0, 16.0));
    }
    let hidden = design.add(Some(1), "FRAME", "Old cards", (300.0, 100.0));
    (hidden.opacity, hidden.transform.m12) = (0.0, 420.0);
    let hidden = design.0.len() as u32;
    design.text(hidden, "All rights reserved", 40.0, "#FF0000");
    design.text(1, "All rights reserved", 12.0, "#FFFFFFB3");
    design.0.last_mut().unwrap().transform.m12 = 600.0;
    design
}

#[test]
fn pages_of_routes_and_grouped_lists_are_followed() {
    let link = CodeConnectRule {
        figma_component: "Circle Button".into(),
        code_component: "RoundButton".into(),
        prop_map: Default::default(),
        default_props: Default::default(),
    };
    let source = read("routes", APP, vec![link]);
    let design = start_page();
    let places = places(&source, &design);
    let last = design.0.len() as u32;
    let found = |id, value| answer(&places, id, value);
    assert_eq!(found(last, Value::Text), "= StartPage.tsx:16 All rights reserved");
    assert_eq!(found(last, Value::TextColor), "= StartPage.tsx:16 text-soft-70");
    assert_eq!(found(6, Value::Text), "= StartPage.tsx:13 Main news");
    assert_eq!(found(2, Value::Spacing), "= StartPage.tsx:7 space-x-8");
    // Both classes make the color.
    assert_eq!(found(2, Value::Fill), "= StartPage.tsx:7 bg-white, StartPage.tsx:7 bg-opacity-10");
    // A component without layers of its own in the design: the size is inside it.
    assert_eq!(found(3, Value::Width), "= StartPage.tsx:8 +size=w-16 h-16");
    // Rows of a list are the same elements: a wrapper around the text, and an icon.
    for row in [8, 12] {
        assert_eq!(found(row + 2, Value::Width), "= StartPage.tsx:14 w-12");
        assert_eq!(found(row + 3, Value::Height), "= StartPage.tsx:14 1rem");
    }
    // Neither of two colors is the one of the design.
    assert_eq!(found(9, Value::TextColor), "Ambiguous");
    // The last text keeps the distance to the edge.
    assert_eq!(found(8, Value::Padding), "= StartPage.tsx:14 pb-3");
    // Nothing is said about layers that cannot be seen.
    assert!(places.values.iter().all(|p| p.guid != Guid::new(1, last - 1)));
}

#[test]
fn a_component_with_the_same_buttons_is_not_enough() {
    let source = read("decoy", APP, Vec::new());
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Screen", (1280.0, 720.0));
    for i in 0..3 {
        design.add(Some(1), "SYMBOL", "Button", (158.0, 122.0)).transform.m02 = 200.0 * i as f32;
    }
    design.text(1, "Tonight at nine", 16.0, "#FFFFFF");
    let places = places(&source, &design);
    let screen = places.values.iter().filter(|p| [1, 5].contains(&p.guid.local_id));
    let answers: Vec<&Answer> = screen.map(|p| &p.answer).collect();
    assert!(answers.iter().all(|a| **a == Answer::Refused { why: Refusal::NoComponent }), "{answers:?}");
}

/// Puts a design into the first layer of another one. Returns the number of its first layer.
fn put_into(design: &mut Design, inner: Design, x: f32) -> u32 {
    let first = design.0.len() as u32;
    let moved = |guid: Guid| Guid::new(1, guid.local_id + first);
    for mut node in inner.0 {
        node.guid = moved(node.guid);
        node.parent = Some(node.parent.map_or(Guid::new(1, 1), moved));
        node.children = node.children.into_iter().map(moved).collect();
        design.0.push(node);
    }
    design.0[0].children.push(Guid::new(1, first + 1));
    (design.0[first as usize].transform.m02, design.0[first as usize].transform.m12) = (x, 100.0);
    first
}

/// The card with its title in a box, that and the rows in one more frame, and with other values
/// than the code. Only the box is just like it.
fn edited_card() -> Design {
    let mut card = design();
    let (title, rows, source) = (Guid::new(1, 2), Guid::new(1, 3), card.0.len() as u32);
    let content = card.add(None, "FRAME", "Content", (224.0, 260.0));
    content.auto_layout = column(12.0, 0.0);
    content.parent = Some(Guid::new(1, 1));
    let content = content.guid;
    let title_box = card.add(None, "FRAME", "Box", (224.0, 60.0));
    title_box.auto_layout = column(0.0, 12.0);
    title_box.corner_radii = CornerRadii::uniform(12.0);
    title_box.children = vec![title];
    title_box.parent = Some(content);
    let title_box = title_box.guid;
    card.0[1].parent = Some(title_box);
    card.0[2].parent = Some(content);
    card.0[content.local_id as usize - 1].children = vec![title_box, rows];
    card.0[0].children = vec![content, Guid::new(1, source)];
    card.0[0].auto_layout = column(4.0, 32.0);
    card.0[0].fills = vec![solid("#FF0000")];
    card
}

#[test]
fn notes_and_frames_around_a_card_are_not_the_card() {
    let source = read("notes", FILES, Vec::new());
    for card in [design(), edited_card()] {
        let mut design = Design(Vec::new());
        design.add(None, "FRAME", "Handoff", (1200.0, 900.0)).corner_radii = CornerRadii::uniform(48.0);
        design.text(1, "The order of the rates never changes", 24.0, "#FFFFFF");
        let first = put_into(&mut design, card, 0.0);
        let places = places(&source, &design);
        assert_eq!(answer(&places, first + 1, Value::CornerRadius), "= Card.tsx:6 rounded-card");
        assert_eq!(answer(&places, first + 2, Value::Text), "= Rates.tsx:15 Exchange rates");
        for (id, value) in [(1, Value::CornerRadius), (2, Value::Text), (2, Value::TextColor)] {
            assert_eq!(answer(&places, id, value), "NoComponent");
        }
    }
}

#[test]
fn an_edited_card_is_still_the_card() {
    let source = read("edited", FILES, Vec::new());
    let mut card = edited_card();
    let places_of_card = places(&source, &card);
    assert_eq!(answer(&places_of_card, 1, Value::Fill), "≠ Card.tsx:6 bg-panel");
    assert_eq!(answer(&places_of_card, 1, Value::Padding), "≠ Card.tsx:7 p-7");
    assert_eq!(answer(&places_of_card, 1, Value::CornerRadius), "= Card.tsx:6 rounded-card");
    assert_eq!(answer(&places_of_card, 2, Value::TextColor), "= Rates.tsx:15 white");
    assert_eq!(answer(&places_of_card, 6, Value::TextColor), "= Rates.tsx:6 white");

    let title_box = card.0.last().unwrap().guid.local_id;
    assert_eq!(answer(&places_of_card, title_box, Value::Padding), "= Rates.tsx:14 p-3");

    // Even if there is nothing else in it than that frame.
    let source_text = card.0[0].children.pop().unwrap();
    card.0.retain(|n| n.guid != source_text);
    let places = places(&source, &card);
    assert_eq!(answer(&places, 1, Value::Fill), "≠ Card.tsx:6 bg-panel");
    assert_eq!(answer(&places, 1, Value::Padding), "≠ Card.tsx:7 p-7");
}

#[test]
fn a_page_with_several_copies_of_a_card_is_not_the_card() {
    let source = read("copies", FILES, Vec::new());
    let mut page = Design(Vec::new());
    page.add(None, "FRAME", "Page", (1280.0, 720.0)).corner_radii = CornerRadii::uniform(48.0);
    let cards = [put_into(&mut page, design(), 0.0), put_into(&mut page, edited_card(), 400.0)];
    let places = places(&source, &page);
    assert_eq!(answer(&places, 1, Value::CornerRadius), "NoComponent");
    for first in cards {
        assert_eq!(answer(&places, first + 1, Value::CornerRadius), "= Card.tsx:6 rounded-card");
        assert_eq!(answer(&places, first + 2, Value::Text), "= Rates.tsx:15 Exchange rates");
        assert_eq!(answer(&places, first + 6, Value::TextColor), "= Rates.tsx:6 white");
    }
    assert_eq!(answer(&places, cards[1] + 1, Value::Fill), "≠ Card.tsx:6 bg-panel");
}

/// Applies a change to a design and writes the plan for it as `file:line before -> after` lines.
fn planned(source: &Source, design: &Design, wishes: &[(u32, Value)], edit: impl FnOnce(&mut Design)) -> (Vec<String>, Plan) {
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
fn new_lines(plan: &Plan, file: &str) -> Vec<String> {
    let file = plan.files.iter().find(|f| f.path.ends_with(file)).unwrap();
    let old: Vec<&str> = file.before.lines().collect();
    file.after.lines().filter(|l| !old.contains(l)).map(|l| l.trim().to_string()).collect()
}

fn padding(design: &mut Design, id: usize, padding: [f32; 4]) {
    design.0[id - 1].auto_layout.as_mut().unwrap().padding = padding;
}

#[test]
fn classes_are_replaced_by_others_of_the_design_system() {
    let source = read("classes", FILES, Vec::new());
    let design = design();
    let (lines, plan) = planned(&source, &design, &[(1, Value::Padding)], |d| padding(d, 1, [32.0; 4]));
    assert_eq!(lines, ["Card.tsx:7 p-7 -> p-8"]);
    assert_eq!(new_lines(&plan, "Card.tsx"), ["<div className={`${widths[size]} p-8`}>{children}</div>"]);
    assert_eq!(plan.changes[0].shared.as_ref().unwrap().component, "Card");
    let diff = "--- a/ui/src/Card.tsx
+++ b/ui/src/Card.tsx
@@ -4,7 +4,7 @@
   const widths = { small: \"w-60\", medium: \"w-72\" };
   return (
     <div className={`${isFocused ? \"ring\" : \"plain-border\"} rounded-card bg-panel`}>
-      <div className={`${widths[size]} p-7`}>{children}</div>
+      <div className={`${widths[size]} p-8`}>{children}</div>
     </div>
   );
 }
";
    assert_eq!(plan.files[0].diff(), diff);

    let sides = |sides| planned(&source, &design, &[(1, Value::Padding)], |d| padding(d, 1, sides)).0;
    assert_eq!(sides([24.0, 32.0, 24.0, 32.0]), ["Card.tsx:7 p-7 -> px-8 py-6"]);
    assert_eq!(sides([24.0, 32.0, 16.0, 32.0]), ["Card.tsx:7 p-7 -> px-8 pt-6 pb-4"]);
    assert_eq!(sides([0.0, 32.0, 0.0, 32.0]), ["Card.tsx:7 p-7 -> px-8"]);
    assert_eq!(sides([28.0; 4]), ["same: Padding"]);
    // No step of the design system.
    let nearest = "the design system has nothing with 30 px. The nearest are `p-7` with 28 px and `p-8` with 32 px";
    assert_eq!(sides([30.0; 4]), [format!("no: {nearest}")]);

    let radius = |r| planned(&source, &design, &[(1, Value::CornerRadius)], |d| d.0[0].corner_radii = CornerRadii::uniform(r)).0;
    assert_eq!(radius(16.0), ["Card.tsx:6 rounded-card -> rounded-2xl"]);
    assert_eq!(radius(200.0), ["Card.tsx:6 rounded-card -> rounded-full"]);
    let fill = |hex: &str| planned(&source, &design, &[(1, Value::Fill)], |d| d.0[0].fills = vec![solid(hex)]).0;
    assert_eq!(fill("#C0C8D0"), ["Card.tsx:6 bg-panel -> bg-ink-soft"]);
    assert_eq!(fill("#FFFFFF80"), ["Card.tsx:6 bg-panel -> bg-white bg-opacity-50"]);
    assert!(fill("#123456")[0].starts_with("no: the design system has nothing with #123456. The nearest are "), "{:?}", fill("#123456"));
}

#[test]
fn options_defaults_and_texts_are_written() {
    let source = read("write-options", FILES, Vec::new());
    let design = design();
    let last = design.0.len() as u32;
    let color = |id: u32, hex: &str| {
        planned(&source, &design, &[(id, Value::TextColor)], |d| d.0[id as usize - 1].fills = vec![solid(hex)])
    };
    assert_eq!(color(2, "#C0C8D0").0, ["Rates.tsx:15 white -> soft"]);
    // A default: the prop is added where it is missing.
    let (lines, plan) = color(5, "#FFFFFF");
    assert_eq!(lines, ["Rates.tsx:5 `soft` by default -> color=\"white\""]);
    assert_eq!(new_lines(&plan, "Rates.tsx"), ["<Text color=\"white\" level=\"small\">{item.name}</Text>"]);
    assert_eq!(color(2, "#FF0000").0, ["no: no option changes only this to #FF0000. There are white, soft"]);

    let text = |id: u32, text: &str| {
        planned(&source, &design, &[(id, Value::Text)], |d| d.0[id as usize - 1].text = Some(text.into()))
    };
    let (lines, plan) = text(2, "Rates of today & tomorrow");
    assert_eq!(lines, ["Rates.tsx:15 Exchange rates -> Rates of today & tomorrow"]);
    assert_eq!(new_lines(&plan, "Rates.tsx"), ["<Text level=\"title\" color=\"white\">Rates of today & tomorrow</Text>"]);
    assert_eq!(text(last, "SOURCE: THE BANK").0, ["same: Text"]);
    assert_eq!(text(5, "Yen").0, ["no: it is calculated or loaded while the page runs"]);
    for strange in ["a < b", "{price}", "say \"hi\"", "two\nlines", "&nbsp;", ""] {
        assert!(text(2, strange).0[0].starts_with("no: "), "{strange}");
    }
}

#[test]
fn rows_of_a_list_are_one_change_and_must_agree() {
    let source = read("rows", FILES, Vec::new());
    let design = design();
    // The prices of the three rows.
    let wishes = [(6, Value::TextColor), (9, Value::TextColor), (12, Value::TextColor)];
    let (_, plan) = planned(&source, &design, &wishes, |d| {
        [5, 8, 11].into_iter().for_each(|i| d.0[i].fills = vec![solid("#C0C8D0")]);
    });
    assert_eq!((plan.changes.len(), plan.files.len(), plan.no_longer_same.len()), (3, 1, 0));
    assert_eq!(new_lines(&plan, "Rates.tsx"), ["<Text level=\"small\" color=\"soft\">{item.price}</Text>"]);

    // Only one of them is asked for: the others change, too, and that is told.
    let (_, plan) = planned(&source, &design, &wishes[..1], |d| d.0[5].fills = vec![solid("#C0C8D0")]);
    let others: Vec<u32> = plan.no_longer_same.iter().map(|n| n.guid.local_id).collect();
    assert_eq!(others, [9, 12]);
}

#[test]
fn css_files_and_props_that_are_passed_on() {
    let files = [
        ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#),
        ("src/Box.css", ":root { --ink: #112233; --paper: #FFFFFF; }\n.box {\n  padding: 0.5rem 16px;\n  background: var(--ink);\n  border-radius: 8px; /* soft */\n}\n.note { color: #112233; }\n"),
        ("src/Box.jsx", r##"import "./Box.css";
const pads = { small: "p-1", large: "p-4" };
const Inner = ({ children, pad = "small" }) => <section className={pads[pad]}>{children}</section>;
export const Outer = ({ children, pad }) => <Inner pad={pad}>{children}</Inner>;
export const Page = () => (
  <div className="box">
    <Outer><p className="note">Welcome to the page</p></Outer>
    <p style={{ color: "#112233", padding: 4 }}>Another text here</p>
  </div>
);
"##),
    ];
    let source = read("css", &files, Vec::new());
    let mut design = Design(Vec::new());
    let page = design.add(None, "FRAME", "Page", (400.0, 300.0));
    page.auto_layout = column(0.0, 0.0);
    page.auto_layout.as_mut().unwrap().padding = [8.0, 16.0, 8.0, 16.0];
    page.corner_radii = CornerRadii::uniform(8.0);
    page.fills = vec![solid("#112233")];
    design.add(Some(1), "FRAME", "Section", (368.0, 60.0)).auto_layout = column(0.0, 4.0);
    design.text(2, "Welcome to the page", 16.0, "#112233");
    design.text(1, "Another text here", 16.0, "#112233");
    let change = |id: u32, value: Value, edit: &dyn Fn(&mut DesignNode)| {
        planned(&source, &design, &[(id, value)], |d| edit(&mut d.0[id as usize - 1])).0
    };
    let pad = |sides: [f32; 4]| move |n: &mut DesignNode| n.auto_layout.as_mut().unwrap().padding = sides;
    assert_eq!(change(1, Value::Padding, &pad([8.0, 24.0, 8.0, 24.0])), ["Box.css:3 0.5rem 16px -> 0.5rem 1.5rem"]);
    assert_eq!(change(1, Value::Fill, &|n| n.fills = vec![solid("#FFFFFF")]), ["Box.css:4 var(--ink) -> var(--paper)"]);
    assert_eq!(change(1, Value::Fill, &|n| n.fills = vec![solid("#FF0000")]), ["no: the design system has no variable with #FF0000"]);
    assert_eq!(change(1, Value::CornerRadius, &|n| n.corner_radii = CornerRadii::uniform(12.0)), ["Box.css:5 8px -> 12px"]);
    // Old browsers do not know `#rrggbbaa`.
    assert_eq!(change(3, Value::TextColor, &|n| n.fills = vec![solid("#FF000080")]), ["Box.css:7 #112233 -> rgba(255, 0, 0, 0.502)"]);
    assert_eq!(change(4, Value::TextColor, &|n| n.fills = vec![solid("#FF0000")]), ["Box.jsx:8 #112233 -> #ff0000"]);
    // `Inner` already has the prop, so it belongs on `Outer`.
    assert_eq!(change(2, Value::Padding, &pad([16.0; 4])), ["Box.jsx:7 `small` by default -> pad=\"large\""]);
}

#[test]
fn a_change_of_anything_else_is_refused() {
    let files = [
        ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#),
        ("src/Badge.jsx", r#"const pads = { small: "p-1", large: "p-4" };
const corners = { small: "rounded", large: "rounded-lg" };
const looks = { calm: "bg-black text-white", loud: "bg-white text-black" };
const Badge = ({ size = "small", look = "calm", children }) => (
  <div className={`${pads[size]} ${corners[size]} ${looks[look]}`}><b>{children}</b><i>new</i></div>
);
export const Page = () => <main><Badge>Only for members</Badge></main>;
"#),
    ];
    let source = read("others", &files, Vec::new());
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Page", (400.0, 300.0));
    let badge = design.add(Some(1), "FRAME", "Badge", (100.0, 24.0));
    badge.auto_layout = column(0.0, 4.0);
    badge.corner_radii = CornerRadii::uniform(4.0);
    badge.fills = vec![solid("#000000")];
    design.text(2, "Only for members", 16.0, "#FFFFFF");
    // `size` sets the corners, too, and `look` the color of the text.
    let (lines, plan) = planned(&source, &design, &[(2, Value::Padding)], |d| padding(d, 2, [16.0; 4]));
    assert_eq!(lines, ["no: it would also change the corner radius of Page"]);
    assert!(plan.files.is_empty());
    let (lines, _) = planned(&source, &design, &[(2, Value::Fill)], |d| d.0[1].fills = vec![solid("#FFFFFF")]);
    assert_eq!(lines, ["no: no option changes only this to #FFFFFF. There are calm, loud"]);
    // The color of the text comes from the badge, for all that is in it.
    let (lines, _) = planned(&source, &design, &[(3, Value::TextColor)], |d| d.0[2].fills = vec![solid("#000000")]);
    assert!(lines[0].starts_with("no: it is set on an element around this one"), "{lines:?}");
}

#[test]
fn a_text_with_other_words_is_found_by_its_place() {
    let source = read("words", FILES, Vec::new());
    let mut design = design();
    design.0[1].text = Some("Currencies".into());
    let change = |design: &Design| planned(&source, design, &[(2, Value::Text)], |_| ()).0;
    assert_eq!(change(&design), ["Rates.tsx:15 Exchange rates -> Currencies"]);

    // A smaller text is something else.
    design.0[1].text_style.as_mut().unwrap().font_size = Some(9.0);
    assert!(change(&design)[0].starts_with("no: "), "{:?}", change(&design));
    design.0[1].text_style.as_mut().unwrap().font_size = Some(20.0);
    // With two of them it is not clear which one it is.
    design.text(1, "Another line", 20.0, "#FFFFFF");
    assert!(change(&design)[0].starts_with("no: "), "{:?}", change(&design));
}

#[test]
fn several_changes_in_one_place_go_together_or_are_refused() {
    let files = [
        ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#),
        ("src/Badge.jsx", r#"const pads = { small: "p-1", large: "p-4" };
const looks = { calm: "bg-black", loud: "bg-white" };
const Badge = ({ size = "small", look = "calm", children }) => (
  <div className={`${pads[size]} ${looks[look]}`}><b>{children}</b><i>new</i></div>
);
export const Page = () => <main><Badge>Only for members</Badge></main>;
"#),
    ];
    let source = read("together", &files, Vec::new());
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Page", (400.0, 300.0));
    let badge = design.add(Some(1), "FRAME", "Badge", (100.0, 24.0));
    badge.auto_layout = column(0.0, 4.0);
    badge.fills = vec![solid("#000000")];
    design.text(2, "Only for members", 16.0, "#FFFFFF");
    // Two props for the same element.
    let (lines, plan) = planned(&source, &design, &[(2, Value::Padding), (2, Value::Fill)], |d| {
        padding(d, 2, [16.0; 4]);
        d.0[1].fills = vec![solid("#FFFFFF")];
    });
    assert_eq!(lines.len(), 2, "{lines:?}");
    let line = &new_lines(&plan, "Badge.jsx")[0];
    assert!(line.contains("size=\"large\"") && line.contains("look=\"loud\""), "{line}");
}

#[test]
fn rows_that_want_different_values_are_not_written_twice() {
    let source = read("clash", FILES, Vec::new());
    let (lines, plan) = planned(&source, &design(), &[(6, Value::TextColor), (5, Value::TextColor), (8, Value::TextColor)], |d| {
        d.0[4].fills = vec![solid("#FFFFFF")];
        d.0[7].fills = vec![solid("#FFFFFF80")];
    });
    assert_eq!(plan.changes.len(), 1, "{lines:?}");
    assert_eq!(new_lines(&plan, "Rates.tsx"), ["<Text color=\"white\" level=\"small\">{item.name}</Text>"]);
}

#[test]
fn a_transparent_element_makes_its_color_transparent() {
    let files = [
        ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#),
        ("tailwind.config.js", r##"module.exports = { theme: { extend: { colors: { "white-70": "rgba(255, 255, 255, 0.7)", "white-50": "rgba(255, 255, 255, 0.5)" } } } };"##),
        ("src/Page.jsx", r#"export const Page = () => (
  <main><p className="text-white" style={{ opacity: 0.7 }}>Paid for by others</p><p className="text-white">Nothing else here</p></main>
);
"#),
    ];
    let source = read("opacity", &files, Vec::new());
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Page", (400.0, 300.0));
    design.text(1, "Paid for by others", 16.0, "#FFFFFFB3");
    design.text(1, "Nothing else here", 16.0, "#FFFFFF");
    let change = |hex: &str| planned(&source, &design, &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid(hex)]).0;
    // White at 70% is what the code shows already, and must not become 70% of 70%.
    assert_eq!(change("#FFFFFFB3"), ["same: TextColor"]);
    assert_eq!(change("#FFFFFF59"), ["Page.jsx:2 text-white -> text-white-50"]);
    assert_eq!(change("#000000"), ["no: the opacity of the whole element is also different in the code"]);
    let shown = places(&source, &design);
    let color = shown.values.iter().find(|p| p.guid.local_id == 2 && p.value == Value::TextColor).unwrap();
    assert!(matches!(color.answer, Answer::Found { agrees: true, .. }), "{:?}", color.answer);
}

#[test]
fn an_element_that_is_only_sometimes_transparent_does_not_change_its_color() {
    let page = |opacity: &str| {
        format!("export const Page = ({{ off }}) => (\n  <main><p {opacity}>Paid for by others</p><p className=\"text-white\">Nothing else here</p></main>\n);\n")
    };
    let config = r##"module.exports = { theme: { extend: { colors: { "white-30": "rgba(255, 255, 255, 0.3)", "white-60": "rgba(255, 255, 255, 0.6)" } } } };"##;
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Page", (400.0, 300.0));
    design.text(1, "Paid for by others", 16.0, "#FFFFFF");
    design.text(1, "Nothing else here", 16.0, "#FFFFFF");
    for opacity in [
        "className={`text-white ${off ? 'opacity-50' : ''}`}",
        "className=\"text-white\" style={{ opacity: off ? 0.5 : 1 }}",
        "className=\"text-white\" style={off ? { opacity: 0.5 } : {}}",
    ] {
        let page = page(opacity);
        let files = [
            ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#),
            ("tailwind.config.js", config),
            ("src/Page.jsx", page.as_str()),
        ];
        let source = read("sometimes", &files, Vec::new());
        let change = planned(&source, &design, &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid("#FFFFFF4D")]).0;
        assert_eq!(change, ["Page.jsx:2 text-white -> text-white-30"], "{opacity}");
    }
}

#[test]
fn a_text_with_other_words_is_not_taken_for_an_unrelated_one() {
    let find = |name: &str, body: &str, words: &[&str]| {
        let page = format!("export const Page = ({{ error, items }}) => (\n  <main className=\"p-4\">\n    {body}\n  </main>\n);\n");
        let files = [("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#), ("src/Page.jsx", page.as_str())];
        let source = read(name, &files, Vec::new());
        let mut design = Design(Vec::new());
        design.add(None, "FRAME", "Page", (400.0, 300.0)).auto_layout = column(0.0, 16.0);
        words.iter().for_each(|words| design.text(1, words, 16.0, "#FFFFFF"));
        let other = words.iter().position(|w| *w == "New: weekly report").unwrap() as u32 + 2;
        let places = places(&source, &design);
        answer(&places, other, Value::Text)
    };
    let (new, first, last) = ("New: weekly report", "Welcome to the page", "Another line of it");
    let (one, two) = ("<h1>Welcome to the page</h1>", "<p>Another line of it</p>");
    let found = find("same-place", &format!("{one}<p>Weekly report</p>{two}"), &[first, new, last]);
    assert!(found.contains("Page.jsx:3") && found.contains("Weekly report"), "{found}");
    for (name, body, words) in [
        ("condition", format!("{one}{{error && <p>Something went wrong, try again</p>}}{two}"), [first, new, last]),
        ("button", format!("{one}<button>Delete account</button>{two}"), [first, new, last]),
        ("inside-button", format!("{one}<button><p>Delete account</p></button>{two}"), [first, new, last]),
        ("repeated", format!("{one}{{items.map((i) => <p key={{i}}>Read more</p>)}}{two}"), [first, new, last]),
        ("other-side", format!("<p>Last updated today</p>{one}{two}"), [first, new, last]),
        ("far-away", format!("{one}{two}<p>Last updated today</p>"), [first, new, last]),
        ("nothing-near", "<p>Last updated today</p>".to_string(), [new, "", ""]),
    ] {
        let words: Vec<&str> = words.into_iter().filter(|w| !w.is_empty()).collect();
        let found = find(name, &body, &words);
        assert!(!found.contains("Page.jsx:"), "{name}: {found}");
    }
}

#[test]
fn an_element_that_is_transparent_in_every_state_has_no_single_color() {
    let page = "export const Page = ({ off }) => (\n  <main><p className={`text-white ${off ? 'opacity-50' : 'opacity-70'}`}>Paid for by others</p><p>Nothing else here</p></main>\n);\n";
    let files = [
        ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#),
        ("tailwind.config.js", r##"module.exports = { theme: { extend: { colors: { "white-30": "rgba(255, 255, 255, 0.3)" } } } };"##),
        ("src/Page.jsx", page),
    ];
    let source = read("always-transparent", &files, Vec::new());
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Page", (400.0, 300.0));
    design.text(1, "Paid for by others", 16.0, "#FFFFFF");
    design.text(1, "Nothing else here", 16.0, "#FFFFFF");
    let change = planned(&source, &design, &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid("#FFFFFF4D")]).0;
    assert_eq!(change, ["no: the opacity of the whole element depends on its state"]);
}
