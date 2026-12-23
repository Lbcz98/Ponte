//! Code that looks as if a value could simply be replaced, but where that would do something else.

mod project;

use ponte_code::source::Value;
use ponte_code::CodeConnectRule;
use ponte_core::{AutoLayoutDirection, CornerRadii};
use project::{column, new_lines, padding, planned, read, solid, Design};

const PACKAGE: (&str, &str) = ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#);

/// A page with two white texts, and a padding on all sides.
fn page(space: f32) -> Design {
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Page", (400.0, 300.0)).auto_layout = column(0.0, space);
    design.text(1, "Welcome to the page", 16.0, "#FFFFFF");
    design.text(1, "Another text here", 16.0, "#FFFFFF");
    design
}

/// The code of that page, with these attributes on the element with the padding, and on the first text.
fn code(root: &str, text: &str) -> String {
    format!(
        "import \"./page.css\";\nexport const Page = (props) => (\n  <main {root}>\n    <p {text}>Welcome to the page</p>\n    <p className=\"text-white\">Another text here</p>\n  </main>\n);\n"
    )
}

/// What happens to the code for another padding.
fn pad(name: &str, files: &[(&str, &str)], from: f32, to: f32) -> String {
    // A file that is there twice counts as it is last.
    let source = read(name, &[&[PACKAGE, ("src/page.css", "")], files].concat(), Vec::new());
    planned(&source, &page(from), &[(1, Value::Padding)], |d| padding(d, 1, [to; 4])).0.join("; ")
}

/// What happens to the code for another color of the first text.
fn color(name: &str, files: &[(&str, &str)], hex: &str) -> String {
    // A file that is there twice counts as it is last.
    let source = read(name, &[&[PACKAGE, ("src/page.css", "")], files].concat(), Vec::new());
    planned(&source, &page(16.0), &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid(hex)]).0.join("; ")
}

/// For any reason.
const UNCLEAR: &str = "no: ";
const CANNOT_READ: &str = "no: the code also sets it in a way that Ponte cannot read, such as only in some windows or in a stylesheet that no file loads";

#[test]
fn a_value_that_something_else_overrules_stays() {
    let cases = [
        ("className=\"p-4\"", "Page.jsx:3 p-4 -> p-6"),
        ("className=\"p-4 hover:p-2 unknown-thing flex\"", "Page.jsx:3 p-4 -> p-6"),
        ("className=\"p-4 md:p-6\"", CANNOT_READ),
        ("className=\"p-4 lg:px-2\"", "no: something else in the code overrules this value"),
        ("className=\"p-4 !p-2\"", "no: `!p-2` is written so that it overrules everything else"),
        ("className=\"!p-4\"", "no: `!p-4` is written so that it overrules everything else"),
        ("className=\"p-4 p-2\"", "no: more than one place could set it"),
        ("className=\"p-4 px-[calc(1rem+2px)]\"", CANNOT_READ),
        ("className=\"p-4 pl-[var(--missing)]\"", CANNOT_READ),
        ("className=\"p-4\" style={{ padding: props.pad }}", CANNOT_READ),
        ("className=\"p-4\" style={{ paddingLeft: `${props.pad}px` }}", CANNOT_READ),
        ("className=\"p-4\" style={{ padding: \"calc(1rem + 2px)\" }}", CANNOT_READ),
        ("className=\"p-4\" style={{ padding: 16, ...props.style }}", CANNOT_READ),
        ("className=\"p-4\" style={{ padding: 16, [props.side]: 8 }}", CANNOT_READ),
        ("className=\"p-4\" style={{ padding: 16, ...(props.isWide ? window.more : {}) }}", CANNOT_READ),
        // Whoever uses the component may always add something.
        ("className=\"p-4\" style={props.style}", "Page.jsx:3 p-4 -> p-6"),
        ("className={`p-4 ${props.className}`}", "Page.jsx:3 p-4 -> p-6"),
        ("className={`p-4 ${props.isWide ? \"px-8\" : \"\"}`}", "Page.jsx:3 p-4 -> p-6"),
    ];
    let mut wrong = Vec::new();
    for (i, (root, expected)) in cases.into_iter().enumerate() {
        let found = pad(&format!("overruled-{i}"), &[("src/Page.jsx", &code(root, "className=\"text-white\""))], 16.0, 24.0);
        if found != expected {
            wrong.push(format!("{root}: {found}"));
        }
        println!("{root}: {found}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // Props that are not known could set what the code does not.
    let nothing = "no: nothing sets this in the code";
    for (i, (root, is_open)) in [
        ("id=\"a\"", false), ("{...(props.isWide ? { id: \"a\" } : {})}", false),
        ("{...window.more}", true), ("{...(props.isWide ? window.more : {})}", true),
    ].into_iter().enumerate() {
        let found = pad(&format!("open-{i}"), &[("src/Page.jsx", &code(root, "className=\"text-white\""))], 16.0, 24.0);
        assert!(found.starts_with("no: "), "{root}: {found}");
        assert_eq!(!found.starts_with(nothing), is_open, "{root}: {found}");
    }

    // One of two states is what the design shows. That is said.
    let page = code("className={props.isWide ? \"p-4\" : \"p-8\"}", "className=\"text-white\"");
    let source = read("states", &[PACKAGE, ("src/page.css", ""), ("src/Page.jsx", &page)], Vec::new());
    let (lines, plan) = planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4]));
    assert_eq!(lines, ["Page.jsx:3 p-4 -> p-6"]);
    assert!(plan.changes[0].is_conditional);
}

#[test]
fn colors_of_a_text_that_can_look_different_stay() {
    let theme = r##"module.exports = { theme: { extend: { colors: { "white-30": "rgba(255, 255, 255, 0.3)", "white-60": "rgba(255, 255, 255, 0.6)" } } } };"##;
    let own = "Page.jsx:4 text-white -> text-white-30";
    for (i, (css, expected)) in [
        ("p { color: red }", own), (".page p { color: red }", UNCLEAR), ("#app p { color: red }", UNCLEAR), (".page h1 { color: red }", own),
        ("p { color: red !important }", UNCLEAR), (".page p:hover { color: red }", own), (".page { p { color: red } }", UNCLEAR),
        // The text would inherit it, but has its own.
        (".page main { color: red }", own), ("main { color: red !important }", own),
    ].into_iter().enumerate() {
        let page = code("className=\"p-4\"", "className=\"text-white\"");
        let files = [("tailwind.config.js", theme), ("src/page.css", css), ("src/Page.jsx", &page)];
        let found = color(&format!("tags-{i}"), &files, "#FFFFFF4D");
        assert!(found.starts_with(expected), "{css}: {found}");
    }
    let cases = [
        ("className=\"text-white\"", "#FFFFFF4D", "Page.jsx:4 text-white -> text-white-30"),
        // The element is only transparent sometimes.
        ("className={`text-white ${props.isOff ? \"opacity-50\" : \"\"}`}", "#FFFFFF4D", "Page.jsx:4 text-white -> text-white-30"),
        ("className=\"text-white opacity-50\"", "#FFFFFF4D", "Page.jsx:4 text-white -> text-white-60"),
        ("className={`text-white ${props.isOff ? \"text-opacity-50\" : \"\"}`}", "#000000", UNCLEAR),
        ("className={twMerge(\"text-white\", \"text-black\")}", "#FFFFFF4D", UNCLEAR),
        ("className={clsx(\"text-white\", props.isOff && \"text-black\")}", "#FFFFFF4D", "Page.jsx:4 text-white -> text-white-30"),
        ("className={cx({ \"text-white\": true, \"text-black\": props.isOff })}", "#FFFFFF4D", "Page.jsx:4 text-white -> text-white-30"),
        ("className=\"text-white dark:text-black\"", "#FFFFFF4D", "Page.jsx:4 text-white -> text-white-30"),
    ];
    let mut wrong = Vec::new();
    for (i, (text, hex, expected)) in cases.into_iter().enumerate() {
        let files = [("tailwind.config.js", theme), ("src/Page.jsx", &code("className=\"p-4\"", text))];
        let found = color(&format!("looks-{i}"), &files, hex);
        if !found.starts_with(expected) || (expected != UNCLEAR && found != expected) {
            wrong.push(format!("{text}: {found}"));
        }
        println!("{text}: {found}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn values_that_others_use_too_stay() {
    let page = code("className=\"p-4\"", "className={tone}");
    let with = |import: &str| format!("{import}\n{page}");
    let theme = r##"module.exports = { theme: { extend: { colors: { ink: "#112233" } } } };"##;
    let config = ("tailwind.config.js", theme);
    // Two files import the same text.
    let shared = [
        config,
        ("src/tone.js", "export const tone = \"text-white\";\n"),
        ("src/Page.jsx", &with("import { tone } from \"./tone\";")),
        ("src/Other.jsx", "import { tone } from \"./tone\";\nexport const Other = () => <aside className={tone}>Something else</aside>;\n"),
    ];
    assert_eq!(color("shared-1", &shared, "#112233"), "no: it would also change the text color of Other");
    assert_eq!(color("shared-2", &shared[..3], "#112233"), "tone.js:1 text-white -> text-ink");
    // Twice in the same component.
    let twice = page.replace("<p className=\"text-white\">", "<p className={tone}>");
    let own = [config, ("src/Page.jsx", &format!("const tone = \"text-white\";\n{twice}"))];
    assert_eq!(color("shared-3", &own, "#112233"), "no: it would also change the text color of Page");

    // Another component around the same text takes the colour from it.
    let around = |file: &str| [
        config,
        ("src/tone.js", "export const tone = \"text-white\";\n"),
        ("src/Page.jsx", "import { tone } from \"./tone\";\nexport const Page = () => <main className=\"p-4\"><p className={tone}>Welcome to the page</p><p className=\"text-white\">Another text here</p></main>;\n"),
        ("src/Other.jsx", if file.is_empty() { "" } else { "import { tone } from \"./tone\";\nexport const Other = () => <aside className={tone}><p>Something else</p></aside>;\n" }),
    ];
    assert_eq!(color("shared-4", &around("other"), "#112233"), "no: it would also change the text color of Other");
    assert_eq!(color("shared-5", &around(""), "#112233"), "tone.js:1 text-white -> text-ink");

    // One option sets the padding, and in another table a shadow, a border and capital letters.
    let box_file = r#"const pads = { a: "p-4", b: "p-6" };
const looks = { a: "shadow-sm", b: "LOOK" };
export const Box = ({ size = "a", children }) => <section className={`${pads[size]} ${looks[size]}`}>{children}</section>;
"#;
    let page = "import { Box } from \"./Box\";\nexport const Page = () => <Box><p className=\"text-white\">Welcome to the page</p><p className=\"text-white\">Another text here</p></Box>;\n";
    for (i, look) in ["shadow-lg", "shadow-sm border-2", "shadow-sm uppercase", "shadow-sm md:flex", "shadow-sm custom"].iter().enumerate() {
        let files = [("src/Box.jsx", &*box_file.replace("LOOK", look)), ("src/Page.jsx", page)];
        assert_eq!(pad(&format!("mates-{i}"), &files, 16.0, 24.0), "no: it would also change the look of Page", "{look}");
    }
    let files = [("src/Box.jsx", &*box_file.replace("LOOK", "shadow-sm")), ("src/Page.jsx", page)];
    assert_eq!(pad("mates", &files, 16.0, 24.0), "Page.jsx:2 `a` by default -> size=\"b\"");
    // It also sets something that is not a style.
    let other = box_file.replace("LOOK", "shadow-sm").replace("<section ", "<section aria-label={size} ");
    let files = [("src/Box.jsx", &*other), ("src/Page.jsx", page)];
    assert_eq!(pad("mates-other", &files, 16.0, 24.0), "no: it would also change the behaviour of Page");
}

#[test]
fn styles_of_other_packages_are_not_those_of_a_component() {
    let page = "import \"./page.css\";\nexport const Page = () => <main className=\"card\"><p>Welcome to the page</p><p>Another text here</p></main>;\n";
    let css = ".card { padding: 16px; }";
    let run = |name: &str, more: &[(&str, &str)]| pad(name, &[&[("src/Page.jsx", page)], more].concat(), 16.0, 24.0);
    assert_eq!(run("css-own", &[("src/page.css", css)]), "page.css:1 16px -> 24px");
    // The same name in a file that only another page loads.
    let own = ("src/page.css", css);
    let other = ("other/src/Other.jsx", "import \"./other.css\";\nexport const Other = () => <p className=\"card\">Other</p>;\n");
    let its = ("other/src/other.css", ".card { padding: 16px; }");
    assert_eq!(run("css-other", &[own, other, its]), "page.css:1 16px -> 24px");
    // One that nothing loads could come from a page outside the code.
    for (name, files) in [("css-page", &[own, its][..]), ("css-page-only", &[its]), ("css-lost", &[other, its])] {
        assert!(run(name, files).starts_with("no: "), "{name}: {}", run(name, files));
    }
    assert!(run("css-module", &[("src/page.module.css", css)]).starts_with("no: nothing sets this in the code"));
    // The one that counts is changed.
    assert_eq!(run("css-wins", &[("src/page.css", &format!("{css}\n.card {{ padding: 8px !important }}"))]), "page.css:2 8px -> 24px");
    assert_eq!(run("css-later", &[("src/page.css", &format!("{css}\n.card {{ padding: 8px }}"))]), "page.css:2 8px -> 24px");
    // A class wins over these.
    for (i, more) in ["main { padding: 8px }", "* { padding: 0 }", "p { padding: 8px !important }", "#app p { padding: 8px }"].iter().enumerate() {
        let found = run(&format!("css-less-{i}"), &[("src/page.css", &format!("{css}\n{more}"))]);
        assert_eq!(found, "page.css:1 16px -> 24px", "{more}");
    }
    // Something more special, or only for some screens.
    for (i, more) in [
        "main .card { padding: 8px; }", ".card.card { padding: 8px }", "@media (min-width: 9px) { .card { padding: 8px } }",
        ".card { padding: calc(1px + 2px) }", "main { padding: 8px !important }",
        ".page main { padding: 8px }", "#app main { padding: 8px }", "* { padding: 0 !important }", ".list > .card { padding: 8px }", ".card:not(.x) { padding: 8px }",
        ".card { & { padding: 8px } }", ".card { &.x, &.y { padding: 8px } }",
    ].iter().enumerate() {
        let found = run(&format!("css-more-{i}"), &[("src/page.css", &format!("{css}\n{more}"))]);
        println!("{more}: {found}");
        assert!(found.starts_with("no: "), "{more}: {found}");
    }
}

#[test]
fn the_design_system_is_the_one_of_the_file() {
    let page = code("className=\"p-4\"", "className=\"text-white\"");
    let package = |version: &str| format!(r#"{{"name":"demo","devDependencies":{{"tailwindcss":"{version}"}}}}"#);
    let text = |name: &str, version: &str, hex: &str| {
        color(name, &[("package.json", &*package(version)), ("src/Page.jsx", &page)], hex)
    };
    assert_eq!(text("v2", "2.2.16", "#10B981"), "Page.jsx:4 text-white -> text-green-500");
    assert_eq!(text("v3", "3.4.1", "#10B981"), "Page.jsx:4 text-white -> text-emerald-500");
    assert_eq!(text("v3-range", "^3.4.1", "#22C55E"), "Page.jsx:4 text-white -> text-green-500");
    assert_eq!(text("v3-alias", "npm:tailwindcss@3.4.1", "#10B981"), "Page.jsx:4 text-white -> text-emerald-500");
    for (name, version) in [("v4", "4.1.0"), ("v-any", "*"), ("v1", "1.9.6")] {
        assert!(text(name, version, "#10B981").starts_with("no: "), "{version}: {}", text(name, version, "#10B981"));
    }

    // Two packages with an own theme each, and one that takes most of it from elsewhere.
    let config = |steps: &str| format!("module.exports = {{ theme: {{ spacing: {{ {steps} }} }} }};");
    let (a, b) = (config("4: \"16px\", 6: \"24px\""), config("4: \"16px\", 9: \"24px\""));
    let two = [("a/package.json", PACKAGE.1), ("a/tailwind.config.js", &*a), ("b/package.json", PACKAGE.1), ("b/tailwind.config.js", &*b)];
    for (folder, expected) in [("a", "Page.jsx:3 p-4 -> p-6"), ("b", "Page.jsx:3 p-4 -> p-9")] {
        let own = ["Page.jsx", "page.css"].map(|file| format!("{folder}/src/{file}"));
        let files = [&two[..], &[(&*own[0], &*page), (&*own[1], "")]].concat();
        assert_eq!(pad(&format!("theme-{folder}"), &files, 16.0, 24.0), expected);
    }
    // It is in neither of the two.
    let found = pad("theme-none", &[&two[..], &[("src/Page.jsx", &page)]].concat(), 16.0, 24.0);
    assert!(found.starts_with("no: "), "{found}");
    // A variable counts as it is in the default theme, but there can be only one of those.
    let page_with_variable = code("className=\"card\"", "className=\"text-white\"");
    for (i, (more, is_known)) in [("", true), (".light { --pad: 8px }", true), (":root { --pad: 8px }", false)].into_iter().enumerate() {
        let css = ":root { --pad: 16px; --more: 24px }\n.card { padding: var(--pad) }";
        let files = [("src/page.css", css), ("src/other.css", more), ("src/Page.jsx", &page_with_variable)];
        let found = pad(&format!("variable-{i}"), &files, 16.0, 24.0);
        assert_eq!(found == "page.css:2 var(--pad) -> var(--more)", is_known, "{found}");
        assert_eq!(found.starts_with("no: "), !is_known, "{found}");
    }
    let preset = "module.exports = { presets: [require(\"elsewhere\")] };";
    let found = pad("preset", &[("tailwind.config.js", preset), ("src/Page.jsx", &page)], 16.0, 24.0);
    assert!(found.starts_with("no: "), "{found}");
}

/// Each of these gives the classes another meaning, or could.
#[test]
fn configurations_that_are_not_understood_leave_the_classes_unknown() {
    let page = code("className=\"p-4\"", "className=\"text-white\"");
    let run = |name: &str, config: &str| {
        let base = ("shared/tailwind.config.js", "module.exports = { theme: { spacing: { 4: \"16px\", 9: \"24px\" } } };");
        pad(name, &[base, ("tailwind.config.js", config), ("src/Page.jsx", &page)], 16.0, 24.0)
    };
    for (i, config) in [
        "module.exports = { content: [\"./src/**/*.jsx\"] };",
        "module.exports = { prefix: \"\", important: false, separator: \":\" };",
        "module.exports = { presets: [require(\"./shared/tailwind.config\")] };",
        "const base = require(\"./shared/tailwind.config\");\nmodule.exports = { ...base };",
    ].iter().enumerate() {
        // The one that it is based on has another step for this.
        let step = if config.contains("shared") { "p-9" } else { "p-6" };
        assert_eq!(run(&format!("config-known-{i}"), config), format!("Page.jsx:3 p-4 -> {step}"), "{config}");
    }
    for (i, config) in [
        "module.exports = { prefix: \"tw-\" };",
        "module.exports = { important: true };",
        "module.exports = { important: \"#app\" };",
        "module.exports = { separator: \"_\" };",
        "module.exports = { corePlugins: { padding: false } };",
        "module.exports = { corePlugins: [\"margin\"] };",
        // The theme of one replaces that of the other.
        "module.exports = { ...require(\"./shared/tailwind.config\"), theme: { extend: {} } };",
        "module.exports = { ...require(\"elsewhere\") };",
        "module.exports = { ...window.config };",
        "module.exports = { presets: window.presets };",
        // Only files with the name of a configuration are read.
        "module.exports = { presets: [require(\"./shared/theme\")] };",
        "module.exports = { presets: [] };",
        "module.exports = { theme: window.theme };",
        "module.exports = withMore({ content: [] });",
        "module.exports = makeConfig();",
    ].iter().enumerate() {
        let found = run(&format!("config-unknown-{i}"), config);
        assert!(found.starts_with("no: "), "{config}: {found}");
    }
}

/// The version is not always written in the `package.json` of the project.
#[test]
fn the_version_of_tailwind_is_found_where_it_is_written() {
    let page = code("className=\"p-4\"", "className=\"text-white\"");
    let run = |name: &str, version: &str, more: &[(&str, &str)]| {
        let package = format!(r#"{{"name":"demo","devDependencies":{{"tailwindcss":"{version}"}}}}"#);
        color(name, &[&[("package.json", &*package), ("src/Page.jsx", &page)], more].concat(), "#10B981")
    };
    let installed = |version| (("node_modules/tailwindcss/package.json"), version);
    let (v2, v3) = ("Page.jsx:4 text-white -> text-green-500", "Page.jsx:4 text-white -> text-emerald-500");
    assert_eq!(run("installed-2", "latest", &[installed(r#"{"version":"2.2.19"}"#)]), v2);
    assert_eq!(run("installed-3", ">=2", &[installed(r#"{"version":"3.4.1"}"#)]), v3);
    assert_eq!(run("catalog-2", "catalog:", &[("pnpm-workspace.yaml", "catalog:\n  tailwindcss: ^2.2.16\n  react: 18.0.0\n")]), v2);
    assert_eq!(run("catalog-3", "catalog:", &[("pnpm-workspace.yaml", "catalog:\n  'tailwindcss': \"3.4.1\" # the last one\n")]), v3);
    // Two versions, and none at all.
    let two = "catalogs:\n  old:\n    tailwindcss: 2.2.16\n  new:\n    tailwindcss: 3.4.1\n";
    for (i, more) in [&[("pnpm-workspace.yaml", two)][..], &[]].iter().enumerate() {
        let found = run(&format!("catalog-none-{i}"), "catalog:", more);
        assert!(found.starts_with("no: "), "{found}");
    }
}

#[test]
fn the_size_of_a_rem_is_the_one_of_the_page() {
    let page = code("className=\"p-4\"", "className=\"text-white\"");
    let run = |name: &str, css: &str, from: f32, to: f32| pad(name, &[("src/page.css", css), ("src/Page.jsx", &page)], from, to);
    for (i, css) in ["html { font-size: 62.5%; }", "html { font: 62.5%/1.5 sans-serif; }", ":root { font: normal 10px Arial }"].iter().enumerate() {
        assert_eq!(run(&format!("rem-{i}"), css, 10.0, 20.0), "Page.jsx:3 p-4 -> p-8", "{css}");
    }
    let found = run("rem-unclear", "html { font-size: calc(10px + 1vw); }", 16.0, 24.0);
    assert!(found.starts_with("no: "), "{found}");
    // Tailwind 4 has one variable for all steps.
    let v4 = ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"4.1.0"}}"#);
    let css = "@import \"tailwindcss\";\n@theme { --spacing: 5px; }";
    let files = [v4, ("src/page.css", css), ("src/Page.jsx", &page)];
    assert_eq!(pad("spacing", &files, 20.0, 30.0), "Page.jsx:3 p-4 -> p-6");
}

/// A text of the design that has other words than any in the code.
#[test]
fn other_texts_are_only_the_same_if_nothing_else_fits() {
    let run = |name: &str, body: &str| {
        let page = format!("export const Page = ({{ error, items }}) => (\n<main className=\"p-4\">\n<h1 className=\"text-xl\">Welcome to the page</h1>\n{body}\n<p className=\"text-sm\">All rights reserved</p>\n</main>\n);\n");
        let source = read(name, &[PACKAGE, ("src/Page.jsx", &page)], Vec::new());
        let mut design = Design(Vec::new());
        design.add(None, "FRAME", "Page", (400.0, 300.0)).auto_layout = column(0.0, 16.0);
        design.text(1, "Welcome to the page", 20.0, "#FFFFFF");
        design.text(1, "New: weekly report", 16.0, "#FFFFFF");
        design.text(1, "All rights reserved", 14.0, "#FFFFFF");
        planned(&source, &design, &[(3, Value::Text)], |_| ()).0.join("; ")
    };
    assert_eq!(run("words-one", "<p>Old: monthly report</p>"), "Page.jsx:4 Old: monthly report -> New: weekly report");
    for (i, body) in [
        "{error && <p>Something went wrong</p>}",
        "{error ? <p>Something went wrong</p> : null}",
        "{items.map((item) => <p>Something went wrong</p>)}",
        "<button>Delete account</button>",
        "<a href=\"/\">Delete account</a>",
        "<label>Delete account</label>",
        "<p className=\"sr-only\">Only for readers</p>",
        "<p className=\"hidden\">Only for readers</p>",
        "<div className=\"opacity-0\"><p>Only for readers</p></div>",
        "<p>One line</p><p>Two lines</p>",
        "<p className=\"text-xs\">Much smaller</p>",
        "<p>Hello {items.length}</p>",
    ].iter().enumerate() {
        let found = run(&format!("words-{i}"), body);
        assert!(found.starts_with("no: "), "{body}: {found}");
    }
}

#[test]
fn texts_with_characters_that_nobody_sees_are_not_written() {
    let source = read("unseen", &[PACKAGE, ("src/page.css", ""), ("src/Page.jsx", &code("className=\"p-4\"", ""))], Vec::new());
    for hidden in ['\u{1b}', '\u{7f}', '\u{200b}', '\u{202e}', '\u{2066}', '\u{feff}', '\u{e0041}', '\0'] {
        let words = format!("Welcome{hidden} back");
        let (lines, plan) = planned(&source, &page(16.0), &[(2, Value::Text)], |d| d.0[1].text = Some(words));
        assert_eq!(lines, ["no: it has characters that cannot be seen"], "{hidden:?}");
        assert!(plan.files.is_empty());
    }
    let (_, plan) = planned(&source, &page(16.0), &[(2, Value::Text)], |d| d.0[1].text = Some("Olá, coração 👋".into()));
    assert_eq!(new_lines(&plan, "Page.jsx"), ["<p >Olá, coração 👋</p>"]);
}

#[test]
fn code_that_changes_its_own_values_is_not_guessed() {
    let page = |before: &str, root: &str| {
        format!("{before}\nexport const Page = (props) => {{\n  return <main className={root}><p>Welcome to the page</p><p>Another text here</p></main>;\n}};\n")
    };
    for (i, (before, root)) in [
        ("let pad = \"p-4\";\nif (window.isWide) pad = \"p-8\";", "{pad}"),
        ("const pads = { a: \"p-4\" };\npads.a = window.pad;", "{pads.a}"),
        ("const pads = { a: \"p-4\" };\nObject.assign(pads, window.pads);", "{pads.a}"),
    ].iter().enumerate() {
        let found = pad(&format!("changed-{i}"), &[("src/Page.jsx", &page(before, root))], 16.0, 24.0);
        assert!(found.starts_with("no: "), "{before}: {found}");
    }
    // One of several values is what the design shows. That is said.
    for (i, (before, root)) in [
        ("const pads = { a: \"p-4\", ...window.pads };", "{pads.a}"),
        ("const pick = (x) => { switch (x) { case 1: return \"p-4\"; default: return \"p-8\"; } };", "{pick(props.x)}"),
        ("const pick = (x) => { switch (x) { case 1: case 2: return \"p-4\"; } return \"p-8\"; };", "{pick(props.x)}"),
        ("const pick = (x) => { if (x) return \"p-4\"; return \"p-8\"; };", "{pick(props.x)}"),
    ].iter().enumerate() {
        let files = [PACKAGE, ("src/page.css", ""), ("src/Page.jsx", &page(before, root))];
        let source = read(&format!("changed-one-{i}"), &files, Vec::new());
        let (lines, plan) = planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4]));
        assert_eq!(lines, ["Page.jsx:1 p-4 -> p-6"], "{before}");
        assert!(plan.changes[0].is_conditional, "{before}");
    }
    // Nothing is shown after an error.
    let throws = page("const pick = (x) => { if (x) return \"p-4\"; throw new Error(x); };", "{pick(props.x)}");
    let source = read("throws", &[PACKAGE, ("src/page.css", ""), ("src/Page.jsx", &throws)], Vec::new());
    let (lines, plan) = planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4]));
    assert_eq!(lines, ["Page.jsx:1 p-4 -> p-6"]);
    assert!(!plan.changes[0].is_conditional);
    // A prop that the element does not have can still get a value.
    let boxed = |more: &str| format!(
        "const Box = (props) => <main className={{props.pad || \"p-4\"}}>{{props.children}}</main>;\n{more}\n\
         export const Page = () => <Box><p>Welcome to the page</p><p>Another text here</p></Box>;\n"
    );
    for (more, is_conditional) in [("", false), ("Box.defaultProps = { pad: \"p-8\" };", true)] {
        let source = read(&format!("defaults-{is_conditional}"), &[PACKAGE, ("src/Page.jsx", &boxed(more))], Vec::new());
        let (lines, plan) = planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4]));
        assert_eq!(lines, ["Page.jsx:1 p-4 -> p-6"]);
        assert_eq!(plan.changes[0].is_conditional, is_conditional, "{more}");
    }
}

#[test]
fn sides_without_a_padding_count() {
    let page = code("className=\"p-4 pt-0\"", "className=\"text-white\"");
    let source = read("zero", &[PACKAGE, ("src/page.css", ""), ("src/Page.jsx", &page)], Vec::new());
    let mut design = page_with([0.0, 16.0, 16.0, 16.0]);
    let sides = |d: &Design, sides| planned(&source, d, &[(1, Value::Padding)], |d| padding(d, 1, sides)).0.join("; ");
    assert_eq!(sides(&design, [0.0, 16.0, 16.0, 16.0]), "same: Padding");
    let found = sides(&design, [16.0; 4]);
    assert!(found.contains("pt-0 -> pt-4") || found.starts_with("no: "), "{found}");
    // The corners as well.
    design.0[0].corner_radii = CornerRadii::uniform(8.0);
    let found = planned(&source, &design, &[(1, Value::CornerRadius)], |_| ()).0.join("; ");
    assert!(found.starts_with("no: "), "{found}");
}

/// The last row of a card has the space below it, and a gap to the text above. That gap is not at the edge of the card.
#[test]
fn a_gap_inside_is_not_the_padding_around() {
    let page = "import \"./page.css\";\nexport const Page = () => (\n  <main>\n    <p>Welcome to the page</p>\n    \
                <div className=\"flex pt-1 pb-3\">\n      <p>Another text here</p>\n      <p>And one more</p>\n    </div>\n  </main>\n);\n";
    let source = read("gap", &[PACKAGE, ("src/page.css", ""), ("src/Page.jsx", page)], Vec::new());
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Card", (400.0, 100.0)).auto_layout = column(0.0, 0.0);
    padding(&mut design, 1, [0.0, 0.0, 12.0, 0.0]);
    design.text(1, "Welcome to the page", 16.0, "#FFFFFF");
    design.add(Some(1), "FRAME", "Row", (400.0, 20.0)).auto_layout = column(0.0, 0.0);
    design.0[2].auto_layout.as_mut().unwrap().direction = AutoLayoutDirection::Horizontal;
    design.text(3, "Another text here", 16.0, "#FFFFFF");
    design.text(3, "And one more", 16.0, "#FFFFFF");
    let sides = |below| planned(&source, &design, &[(1, Value::Padding)], |d| padding(d, 1, [0.0, 0.0, below, 0.0])).0.join("; ");
    assert_eq!(sides(12.0), "same: Padding");
    assert_eq!(sides(16.0), "Page.jsx:5 pb-3 -> pb-4");
    // An element around everything that is in the card is at all of its edges.
    let page = "import \"./page.css\";\nexport const Page = () => <main><div className=\"pt-1 pb-3\"><p>Welcome to the page</p>\
                <div><p>Another text here</p><p>And one more</p></div></div></main>;\n";
    let source = read("gap-around", &[PACKAGE, ("src/page.css", ""), ("src/Page.jsx", page)], Vec::new());
    let found = planned(&source, &design, &[(1, Value::Padding)], |_| ()).0.join("; ");
    assert_eq!(found, "Page.jsx:2 pt-1 -> pt-0");
    // The same if nothing in it is known one by one.
    let page = "import \"./page.css\";\nexport const Tag = () => <main className=\"w-10 h-5 rounded-lg bg-white\"><div className=\"pt-1 pb-3\"><i>x</i></div></main>;\n\
                export const Page = () => <section><p>Welcome to the page</p><p>Another text here</p><Tag /></section>;\n";
    let rules = vec![CodeConnectRule { figma_component: "Tag".into(), code_component: "Tag".into(), prop_map: Default::default(), default_props: Default::default() }];
    let source = read("gap-whole", &[PACKAGE, ("src/page.css", ""), ("src/Page.jsx", page)], rules);
    let mut design = page_with([0.0; 4]);
    design.add(Some(1), "INSTANCE", "Tag", (40.0, 20.0)).auto_layout = column(0.0, 0.0);
    let id = design.0.len();
    padding(&mut design, id, [0.0, 0.0, 12.0, 0.0]);
    design.0[id - 1].corner_radii = CornerRadii::uniform(8.0);
    design.0[id - 1].fills = vec![solid("#FFFFFF")];
    let found = planned(&source, &design, &[(id as u32, Value::Padding)], |_| ()).0.join("; ");
    assert_eq!(found, "Page.jsx:2 pt-1 -> pt-0");
}

fn page_with(sides: [f32; 4]) -> Design {
    let mut design = page(16.0);
    padding(&mut design, 1, sides);
    design
}

#[test]
fn each_refusal_says_why() {
    let tables = |body: &str| format!("const pads = {{ a: \"p-4\", b: \"p-6\" }};\nconst Box = ({{ size = \"a\", children }}) => (\n  {body}\n);\nexport const Page = () => <Box><p>Welcome to the page</p><p>Another text here</p></Box>;\n");
    // The option also decides about something else.
    for (i, (body, why)) in [
        ("<main className={pads[size]}>{children}</main>", "Page.jsx:5 `a` by default -> size=\"b\""),
        ("<main className={pads[size]}>{size === \"a\" && <hr />}{children}</main>", "no: it would also change what else Page shows"),
        ("<main className={pads[size]}><i>{size}</i>{children}</main>", "no: it would also change the text of Page"),
        ("<main className={pads[size]} title={size}>{children}</main>", "no: it would also change the behaviour of Page"),
        ("<main className={pads[size]}>{children}<hr className={pads[size]} /></main>", "no: it would also change the padding top of Page"),
    ].into_iter().enumerate() {
        let found = pad(&format!("why-{i}"), &[("src/Page.jsx", &tables(body))], 16.0, 24.0);
        assert_eq!(found, why, "{body}");
    }
    let plain = code("className=\"p-4\"", "className=\"text-white\"");
    let run = |name: &str, page: &str, value: Value, edit: &dyn Fn(&mut Design)| {
        let source = read(name, &[PACKAGE, ("src/page.css", ""), ("src/Page.jsx", page)], Vec::new());
        let layer = if matches!(value, Value::Text | Value::TextColor) { 2 } else { 1 };
        planned(&source, &page_with([16.0; 4]), &[(layer, value)], edit).0.join("; ")
    };
    let say = |words: &'static str| move |d: &mut Design| d.0[1].text = Some(words.into());
    for (i, (page, words, why)) in [
        (&*plain, "", "no: an empty text cannot be written"),
        (&*plain, "Welcome\nback", "no: it has more than one line"),
        (&*plain, "Welcome &amp; hello", "no: it has characters with a meaning of their own in code"),
        (&*plain, "Welcome {you}", "no: `Welcome {you}` has characters with a meaning of their own in code"),
        (&*plain, "WELCOME  to the page", "same: Text"),
        (&*plain.replace("Welcome to the page", "{\"Welcome\\u0020to the page\"}"), "Hello", "no: it is written in another form in the code"),
    ].into_iter().enumerate() {
        assert_eq!(run(&format!("words-why-{i}"), page, Value::Text, &say(words)), why, "{words}");
    }
    let calculated = "no: it is calculated or loaded while the page runs";
    let open = code("className={props.look}", "className=\"text-white\"");
    assert_eq!(run("why-open", &open, Value::Padding, &|d| padding(d, 1, [24.0; 4])), calculated);
    let closed = code("", "className=\"text-white\"");
    let nothing = "no: nothing sets this in the code, see src/Page.jsx:3";
    assert_eq!(run("why-none", &closed, Value::Padding, &|d| padding(d, 1, [24.0; 4])), nothing);
    let gradient = |d: &mut Design| d.0[1].fills = vec![solid("#FFFFFF"), solid("#112233")];
    assert_eq!(run("why-fills", &plain, Value::TextColor, &gradient), "no: it is a gradient, a picture, a shader or several fills");
    let sizes = code("className=\"p-4 space-y-2\"", "className=\"text-white\"");
    let source = read("why-gap", &[PACKAGE, ("src/page.css", ""), ("src/Page.jsx", &sizes)], Vec::new());
    let mut design = page(16.0);
    design.0[0].auto_layout = column(8.0, 16.0);
    let (lines, _) = planned(&source, &design, &[(1, Value::Spacing)], |d| d.0[0].auto_layout = column(16.0, 16.0));
    assert_eq!(lines, ["no: only texts, colours, corners and padding can be written so far"]);
}

#[test]
fn an_opacity_from_a_table_and_two_wishes_for_one_place_are_refused() {
    let page = "const looks = { a: \"text-opacity-50\", b: \"text-opacity-75\" };\nconst Words = ({ look = \"a\", children }) => <p className={`text-white ${looks[look]}`}>{children}</p>;\nexport const Page = () => <main className=\"p-4\"><Words>Welcome to the page</Words><p className=\"text-white\">Another text here</p></main>;\n";
    let source = read("table-opacity", &[PACKAGE, ("src/Page.jsx", page)], Vec::new());
    let mut design = self::page(16.0);
    design.0[1].fills = vec![solid("#FFFFFF80")];
    let (lines, _) = planned(&source, &design, &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid("#FFFFFFBF")]);
    assert_eq!(lines, ["no: its opacity is not a plain class"]);

    // Both texts are the same element of the code.
    let page = "export const Page = ({ items }) => <main className=\"p-4\">{items.map((item) => <p className=\"text-white\">{item.name}</p>)}<h1>Welcome to the page</h1><h2>Another text here</h2></main>;\n";
    let source = read("two-wishes", &[PACKAGE, ("src/Page.jsx", page)], Vec::new());
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Page", (400.0, 300.0)).auto_layout = column(0.0, 16.0);
    for words in ["Monday", "Tuesday", "Welcome to the page", "Another text here"] {
        design.text(1, words, 16.0, "#FFFFFF");
    }
    let (lines, _) = planned(&source, &design, &[(2, Value::TextColor), (3, Value::TextColor)], |d| {
        d.0[1].fills = vec![solid("#000000")];
        d.0[2].fills = vec![solid("#EF4444")];
    });
    assert_eq!(lines, ["Page.jsx:1 text-white -> text-black", "no: another layer wants a different value at the same place of the code"]);
}

#[test]
fn few_common_words_do_not_make_a_component() {
    let page = "export const Dialog = () => <div className=\"p-4\"><p className=\"text-white\">OK</p></div>;\n";
    let source = read("few", &[PACKAGE, ("src/Dialog.jsx", page)], Vec::new());
    let mut design = Design(Vec::new());
    design.add(None, "FRAME", "Something", (400.0, 300.0)).auto_layout = column(0.0, 16.0);
    design.text(1, "OK", 16.0, "#FFFFFF");
    let (lines, _) = planned(&source, &design, &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4]));
    assert_eq!(lines, ["no: no component in the code shows this part of the design"]);
}

#[test]
fn similar_looks_alone_do_not_say_which_element_it_is() {
    // In the design the first text has other words, and nothing next to it is in the code either.
    let find = |name: &str, body: &str, words: &[&str]| {
        let page = format!("export const Page = ({{ title }}) => <main className=\"p-4\">{body}</main>;\n");
        let source = read(name, &[PACKAGE, ("src/Page.jsx", &page)], Vec::new());
        let mut design = Design(Vec::new());
        design.add(None, "FRAME", "Page", (400.0, 300.0)).auto_layout = column(0.0, 16.0);
        words.iter().for_each(|words| { design.text(1, words, 16.0, "#FFFFFF"); });
        planned(&source, &design, &[(2, Value::Text)], |d| d.0[1].text = Some("Changed".into())).0.join("; ")
    };
    let element = "no: the component is known, but not which of its elements this is";
    let calculated = "no: it is calculated or loaded while the page runs";
    let rest = "<p>Welcome to the page</p>";
    assert_eq!(find("near-1", &format!("<p>First of all</p>{rest}"), &["Something", "Welcome to the page"]), "Page.jsx:1 First of all -> Changed");
    // A text that is loaded can say anything, but not in another size.
    assert_eq!(find("near-2", &format!("<p className=\"text-base\">{{title}}</p>{rest}"), &["Something", "Welcome to the page"]), calculated);
    assert_eq!(find("near-3", &format!("<p className=\"text-4xl\">{{title}}</p>{rest}"), &["Something", "Welcome to the page"]), element);
    // Scripts and styles show nothing.
    assert_eq!(find("near-4", &format!("<style>First of all</style>{rest}"), &["Something", "Welcome to the page"]), element);
    // Numbers and single letters are everywhere.
    let few = "no: no component in the code shows this part of the design";
    assert_eq!(find("near-5", "<p>1</p><p>22</p><p>AB</p>", &["1", "22", "AB"]), few);
}

#[test]
fn a_class_of_a_shared_text_and_large_files_are_known() {
    // The same text goes into two templates, so one of its classes is not where the text starts.
    let page = "const both = \"text-white p-4\";\nexport const Page = () => <main className={both}><p>Welcome to the page</p><p>Another text here</p></main>;\n";
    assert_eq!(pad("inner-class", &[("src/Page.jsx", page)], 16.0, 24.0), "Page.jsx:1 p-4 -> p-6");
    // Half of a class comes from somewhere else.
    let page = "const step = \"4\";\nexport const Page = () => <main className={`p-${step}`}><p>Welcome to the page</p><p>Another text here</p></main>;\n";
    let found = pad("half-class", &[("src/Page.jsx", page)], 16.0, 24.0);
    assert!(found.starts_with("no: "), "{found}");
    // Files that no person wrote are not read.
    let page = code("className=\"p-4\"", "className=\"text-white\"");
    let large = format!("{page}// {}\n", "x".repeat(2 * 1024 * 1024));
    assert_eq!(pad("large", &[("src/Page.jsx", &large)], 16.0, 24.0), "no: no component in the code shows this part of the design");
}

/// Libraries put the parts of a component on it: `Card.Item`.
#[test]
fn a_component_with_others_on_it_stays_the_same() {
    let boxed = |more: &str| format!(
        "const Item = () => <i>x</i>;\nconst Root = ({{ pad = \"p-4\", children }}) => <main className={{pad}}>{{children}}</main>;\n{more}\n\
         export const Page = () => <Card><p>Welcome to the page</p><p>Another text here</p></Card>;\n"
    );
    let run = |name: &str, more: &str| {
        let source = read(name, &[PACKAGE, ("src/Page.jsx", &boxed(more))], Vec::new());
        planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4]))
    };
    for (i, more) in [
        "const Card = Object.assign(Root, { Item });",
        "const Card = Object.assign(Root, { Item, displayName: \"Card\" });",
        "const _Root = Root;\nconst Card = Object.assign(_Root, { Item });",
    ].iter().enumerate() {
        let (lines, plan) = run(&format!("assign-{i}"), more);
        assert_eq!(lines.len(), 1, "{more}: {lines:?}");
        assert!(lines[0].ends_with("`p-4` by default -> pad=\"p-6\""), "{more}: {lines:?}");
        assert!(!plan.changes[0].is_conditional, "{more}");
    }
    // Its props can have other values then.
    for (i, more) in [
        "const Card = Object.assign(Root, { defaultProps: { pad: \"p-8\" } });",
        "const Card = Object.assign(Root, { Item }, { defaultProps: { pad: \"p-8\" } });",
        "const Card = Object.assign(Root, window.more);",
        "const Card = Object.assign(Root, { ...window.more });",
    ].iter().enumerate() {
        let (lines, plan) = run(&format!("assign-props-{i}"), more);
        assert!(lines[0].starts_with("no: ") || plan.changes[0].is_conditional, "{more}: {lines:?}");
    }
    let inside = "export const Page = (props) => {\n  const Pads = { a: \"p-4\" };\n  Pads.a = props.pad;\n  \
                  return <main className={Pads.a}><p>Welcome to the page</p><p>Another text here</p></main>;\n};\n";
    assert!(pad("assign-inside", &[("src/Page.jsx", inside)], 16.0, 24.0).starts_with("no: "));
    // A table is not a component.
    for (i, more) in ["Object.assign(PADS, window.pads);", "PADS.a = window.pad;", "Object.assign(_Pads, window.pads);"].iter().enumerate() {
        let name = if more.contains("PADS") { "PADS" } else { "_Pads" };
        let page = format!("const {name} = {{ a: \"p-4\" }};\n{more}\nexport const Page = () => <main className={{{name}.a}}><p>Welcome to the page</p><p>Another text here</p></main>;\n");
        let found = pad(&format!("assign-table-{i}"), &[("src/Page.jsx", &page)], 16.0, 24.0);
        assert!(found.starts_with("no: "), "{more}: {found}");
    }
}

/// `.p-card` can be a class of the project, which only has a name like one of Tailwind.
#[test]
fn own_classes_with_names_like_those_of_tailwind_are_known() {
    let css = ".p-card { padding: 16px }\n.text-title { color: #FFFFFF }";
    let page = code("className=\"p-card\"", "className=\"text-title\"");
    let plain = ("package.json", r#"{"name":"demo"}"#);
    let files = |package, css| [package, ("src/page.css", css), ("src/Page.jsx", &*page)];
    for (i, package) in [plain, PACKAGE].into_iter().enumerate() {
        assert_eq!(pad(&format!("own-pad-{i}"), &files(package, css), 16.0, 24.0), "page.css:1 16px -> 24px");
        assert_eq!(color(&format!("own-color-{i}"), &files(package, css), "#112233"), "page.css:2 #FFFFFF -> #112233");
    }
    // Next to a class that is known.
    let both = code("className=\"p-4 text-title\"", "className=\"text-white\"");
    assert_eq!(pad("own-next", &[("src/page.css", css), ("src/Page.jsx", &both)], 16.0, 24.0), "Page.jsx:3 p-4 -> p-6");
    // Tailwind could have a class with this name as well, or the rule may not count here.
    let config = |src| ("tailwind.config.js", src);
    for (i, (config, css)) in [
        (config("module.exports = { presets: [require(\"elsewhere\")] };"), css),
        (config("module.exports = { prefix: \"tw-\" };"), css),
        (config("module.exports = { theme: { extend: { spacing: { card: \"8px\" } } } };"), css),
        (config("module.exports = {};"), ""),
        (config("module.exports = {};"), "main .p-card { padding: 16px }"),
        (config("module.exports = {};"), "@media (min-width: 9px) { .p-card { padding: 16px } }"),
    ].into_iter().enumerate() {
        let found = pad(&format!("own-unclear-{i}"), &[config, ("src/page.css", css), ("src/Page.jsx", &page)], 16.0, 24.0);
        assert!(found.starts_with("no: "), "{}, {css}: {found}", config.1);
    }
    // In Tailwind 4 a variable makes such a class.
    let v4 = ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"4.1.0"}}"#);
    let with_variable = format!("@theme {{ --spacing-card: 8px }}\n{css}");
    for (css, is_known) in [(css, true), (&*with_variable, false)] {
        let found = pad(&format!("own-v4-{is_known}"), &[v4, ("src/page.css", css), ("src/Page.jsx", &page)], 16.0, 24.0);
        assert_eq!(found.contains("16px -> 24px"), is_known, "{found}");
    }
    // Whatever else the rule sets.
    let both = code("className=\"p-4 p-card\"", "className=\"text-white\"");
    let found = pad("own-other", &[("src/page.css", ".p-card { cursor: pointer }"), ("src/Page.jsx", &both)], 16.0, 24.0);
    assert_eq!(found, "Page.jsx:3 p-4 -> p-6");
    let lost = [("src/lost.css", ".p-card { cursor: pointer }"), ("src/Page.jsx", &both)];
    assert_eq!(pad("own-lost", &lost, 16.0, 24.0), CANNOT_READ);
    // The class next to it, which nothing is known about.
    let both = code("className=\"p-4 p-card\"", "className=\"text-white\"");
    assert_eq!(pad("own-unknown", &[("src/Page.jsx", &both)], 16.0, 24.0), CANNOT_READ);
}

/// One package has its theme in CSS, and only another one has a configuration.
#[test]
fn the_configuration_of_another_package_does_not_count() {
    let page = code("className=\"p-card\"", "className=\"text-brand\"");
    let package = |version: &str| format!(r#"{{"name":"demo","devDependencies":{{"tailwindcss":"{version}"}}}}"#);
    let (v2, v3, v4) = (package("2.2.16"), package("3.4.1"), package("4.1.0"));
    let css = "@import \"tailwindcss\";\n@theme { --spacing-card: 16px; --spacing-wide: 24px; --color-brand: #FFFFFF; --color-ink: #112233; }";
    let docs = "module.exports = { theme: { extend: { spacing: { card: \"16px\", roomy: \"24px\" }, colors: { brand: \"#FFFFFF\", deep: \"#112233\" } } } };";
    let run = |name: &str, web: &str, css: &str, page: &str, more: &[(&str, &str)]| {
        let files = [&[("web/package.json", web), ("web/src/page.css", css), ("web/src/Page.jsx", page), ("docs/tailwind.config.js", docs)], more].concat();
        let source = read(name, &files, Vec::new());
        let pads = planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4])).0;
        let colors = planned(&source, &page_with([16.0; 4]), &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid("#112233")]).0;
        [pads, colors].concat().join("; ")
    };
    let plain = code("className=\"p-4\"", "className=\"text-brand\"");
    for (i, docs) in [&v4, &v3].into_iter().enumerate() {
        // What is in `@theme` is not read yet.
        let found = run(&format!("other-{i}"), &v4, css, &page, &[("docs/package.json", docs)]);
        assert!(!found.contains("->"), "{found}");
        // The steps of Tailwind itself are there.
        let found = run(&format!("other-plain-{i}"), &v4, css, &plain, &[("docs/package.json", docs)]);
        assert!(found.starts_with("Page.jsx:3 p-4 -> p-6; no: "), "{found}");
    }
    // The configuration is asked for.
    let asks = "@config \"../../docs/tailwind.config.js\";";
    let found = run("other-asks", &v4, asks, &page, &[("docs/package.json", &v4)]);
    assert!(found.starts_with("Page.jsx:3 p-card -> p-roomy"), "{found}");
    // It has one itself.
    let own = [("package.json", &*v4), ("src/page.css", "@config \"../tailwind.config.js\";"), ("src/Page.jsx", &page), ("tailwind.config.js", docs)];
    assert_eq!(pad("other-own", &own, 16.0, 24.0), "Page.jsx:3 p-card -> p-roomy");
    // One version cannot use what is made for the other.
    let found = run("other-v2", &v2, "", &page, &[("docs/package.json", &v3)]);
    assert!(!found.contains("->"), "{found}");
    // A package without a configuration can be shown by the one that has it.
    let found = run("other-same", &v3, "", &page, &[("docs/package.json", &v3)]);
    assert_eq!(found, "Page.jsx:3 p-card -> p-roomy; Page.jsx:4 text-brand -> text-deep");
    // It is in a folder of the same package.
    let root = [("package.json", &*v3), ("src/page.css", ""), ("src/Page.jsx", &page), ("config/tailwind.config.js", docs)];
    assert_eq!(pad("other-folder", &root, 16.0, 24.0), "Page.jsx:3 p-card -> p-roomy");
    // The nearest one counts, and not the one of the whole repository.
    let near = "module.exports = { theme: { extend: { spacing: { card: \"16px\", near: \"24px\" } } } };";
    let files = [
        ("package.json", &*v3), ("tailwind.config.js", docs), ("web/tailwind.config.js", near),
        ("web/src/page.css", ""), ("web/src/Page.jsx", &page),
    ];
    assert_eq!(pad("other-near", &files, 16.0, 24.0), "Page.jsx:3 p-card -> p-near");
}

/// The light colour changes, and that the dark one stays is said.
#[test]
fn a_colour_for_dark_mode_stays_and_is_named() {
    let theme = r##"module.exports = { darkMode: "class", theme: { extend: { colors: { ink: "#112233" } } } };"##;
    let run = |name: &str, css: &str, text: &str, from: &str, to: &str| {
        let page = code("className=\"p-4 bg-white dark:bg-black\"", text);
        let files = [PACKAGE, ("tailwind.config.js", theme), ("src/page.css", css), ("src/Page.jsx", &page)];
        let mut design = page_with([16.0; 4]);
        design.0[0].fills = vec![solid("#FFFFFF")];
        design.0[1].fills = vec![solid(from)];
        planned(&read(name, &files, Vec::new()), &design, &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid(to)])
    };
    let (white, black, ink) = ("#FFFFFF", "#000000", "#112233");
    let dark = "dark:text-black";
    for (i, (css, text, note)) in [
        ("", "className=\"text-white dark:text-black\"", Some(dark)),
        ("", "className=\"dark:text-black text-white\"", Some(dark)),
        ("", "className=\"text-white dark:hover:text-black\"", None),
        ("", "className=\"text-white\"", None),
        ("", "className=\"text-white dark:text-white\"", Some("dark:text-white")),
        ("", "className=\"text-white dark:bg-black\"", None),
        ("", "className=\"text-white dark:p-4\"", None),
        ("@media (prefers-color-scheme: dark) { .title { color: black } }", "className=\"text-white title\"", Some("black")),
        (".dark .title { color: black }", "className=\"text-white title\"", Some("black")),
        (".dark p { color: black }", "className=\"text-white\"", Some("black")),
    ].into_iter().enumerate() {
        let (lines, plan) = run(&format!("dark-{i}"), css, text, white, ink);
        assert_eq!(lines, ["Page.jsx:4 text-white -> text-ink"], "{css} {text}");
        assert_eq!(plan.changes[0].dark.as_deref(), note, "{css} {text}");
        assert!(plan.files.iter().all(|f| f.after.matches("dark").count() == f.before.matches("dark").count()));
    }
    // The stylesheet has both.
    let css = ".title { color: white }\n@media (prefers-color-scheme: dark) { .title { color: black } }";
    let (lines, plan) = run("dark-css", css, "className=\"title\"", white, ink);
    assert_eq!(lines, ["page.css:1 white -> #112233"]);
    assert_eq!(plan.changes[0].dark.as_deref(), Some("black"));
    // The design shows the dark one, before or after.
    let both = "className=\"text-white dark:text-black\"";
    for (from, to) in [(black, ink), (white, black), (black, black)] {
        let (lines, _) = run(&format!("dark-shown-{from}-{to}"), "", both, from, to);
        assert_eq!(lines, ["no: the design shows the colour for dark mode, which stays as it is"], "{from} {to}");
    }
    // Something else is also asked for, or it is not a colour.
    for (i, (css, text)) in [
        ("", "className=\"text-white md:text-black\""),
        ("", "className=\"text-white dark:md:text-black\""),
        ("", "className=\"text-white md:dark:text-black\""),
        ("", "className=\"text-white dark:text-black md:text-black\""),
        ("@media (prefers-color-scheme: dark) and (min-width: 9px) { .title { color: black } }", "className=\"text-white title\""),
        ("@media (min-width: 9px) { .dark .title { color: black } }", "className=\"text-white title\""),
        (".page .dark .title { color: black }", "className=\"text-white title\""),
        (".dark .page .title { color: black }", "className=\"text-white title\""),
        (".dark p:first-child { color: black }", "className=\"text-white\""),
        ("@media (min-width: 9px) { @media (prefers-color-scheme: dark) { .title { color: black } } }", "className=\"text-white title\""),
    ].into_iter().enumerate() {
        let (lines, _) = run(&format!("dark-more-{i}"), css, text, white, ink);
        assert!(lines[0].starts_with("no: "), "{css} {text}: {lines:?}");
    }
    // `.dark` is only a name if the project does not turn on dark mode with it, and a stylesheet may not be loaded.
    let titled = code("className=\"p-4\"", "className=\"text-white title\"");
    let named = (".dark .title { color: black }", "");
    for (i, (config, (css, lost))) in [
        ("module.exports = {};", named),
        ("module.exports = { darkMode: \"media\" };", named),
        ("module.exports = { darkMode: [\"class\", \"[data-mode=dark]\"] };", named),
        ("module.exports = { darkMode: \"class\" };", (named.1, named.0)),
    ].into_iter().enumerate() {
        let files = [("tailwind.config.js", config), ("src/page.css", css), ("src/lost.css", lost), ("src/Page.jsx", &titled)];
        assert!(color(&format!("dark-class-{i}"), &files, "#000000").starts_with("no: the code also"), "{config}");
    }
    for (i, config) in ["\"class\"", "[\"class\"]", "\"selector\""].iter().enumerate() {
        let config = format!("module.exports = {{ darkMode: {config} }};");
        let files = [("tailwind.config.js", &*config), ("src/page.css", named.0), ("src/Page.jsx", &titled)];
        assert_eq!(color(&format!("dark-class-on-{i}"), &files, "#EF4444"), "Page.jsx:4 text-white -> text-red-500");
    }
    // Tailwind 4 has it in CSS.
    let v4 = ("package.json", r#"{"name":"demo","devDependencies":{"tailwindcss":"4.1.0"}}"#);
    for (css, is_known) in [("@custom-variant dark (&:where(.dark, .dark *));", true), ("@custom-variant dark (&:where([data-dark] *));", false)] {
        let css = format!("{css}\n.dark .title {{ color: red }}");
        let files = [v4, ("src/page.css", &*css), ("src/Page.jsx", &titled)];
        let found = color(&format!("dark-variant-{is_known}"), &files, "#000000");
        assert_eq!(found == "Page.jsx:4 text-white -> text-black", is_known, "{found}");
    }
    // The opacity is that of both colours.
    let half = "className=\"text-white text-opacity-50 dark:text-black\"";
    assert_eq!(run("dark-half", "", half, "#FFFFFF80", "#00000080").0, ["no: the design shows the colour for dark mode, which stays as it is"]);
    // Another option of a component, with the same dark colour.
    let page = "import { Tone } from \"./Tone\";\nexport const Page = () => <main><Tone>Welcome to the page</Tone><p>Another text here</p></main>;\n";
    let tone = "const tones = { a: \"text-white dark:text-red-500\", b: \"text-black dark:text-red-500\", c: \"text-black dark:text-white\" };\n\
                export const Tone = ({ tone = \"a\", children }) => <p className={tones[tone]}>{children}</p>;\n";
    let files = [("src/Tone.jsx", tone), ("src/Page.jsx", page)];
    assert_eq!(color("dark-option", &files, "#000000"), "Page.jsx:2 `a` by default -> tone=\"b\"");
    let css = "@media (prefers-color-scheme: dark) { .title { padding: 8px } }";
    let files = [("src/page.css", css), ("src/Page.jsx", &*code("className=\"p-4 title\"", ""))];
    assert_eq!(pad("dark-pad-css", &files, 16.0, 24.0), CANNOT_READ);
    assert!(pad("dark-pad", &[("src/Page.jsx", &code("className=\"p-4 dark:p-6\"", ""))], 16.0, 24.0).starts_with("no: "));
    // The dark colour is set on the text, and the light one around it.
    let (lines, _) = run("dark-around", "", "className=\"dark:text-black\"", white, ink);
    assert!(lines[0].starts_with("no: "), "{lines:?}");
}

/// `Card.Item.displayName = "Item"` changes the item, and not the card.
#[test]
fn a_name_for_a_piece_of_a_component_does_not_change_it() {
    let page = "import Box from \"./Box\";\nexport const Page = () => <Box><p>Welcome to the page</p><p>Another text here</p></Box>;\n";
    let run = |name: &str, more: &str| {
        let is_memo = name.ends_with(['1', '3']);
        let code = format!(
            "import {{ memo }} from \"react\";\nconst Item = () => <i>x</i>;\nconst Root = ({{ pad = \"p-4\", children }}) => <main className={{pad}}>{{children}}</main>;\n\
             Root.Item = Item;\n{more}\nexport default {};\n", if is_memo { "memo(Root)" } else { "Root" }
        );
        let source = read(name, &[PACKAGE, ("src/Box.jsx", &code), ("src/Page.jsx", page)], Vec::new());
        planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4]))
    };
    for (i, more) in [
        "Root.Item.displayName = \"Root.Item\";",
        "Object.assign(Root.Item, { displayName: \"Root.Item\" });",
        "Object.assign(Root.Item, window.more);",
        "delete Root.Item.displayName;",
        "Root.Item.defaultProps = { pad: \"p-8\" };",
    ].iter().enumerate() {
        let (lines, plan) = run(&format!("piece-{i}"), more);
        assert!(lines[0].ends_with("`p-4` by default -> pad=\"p-6\""), "{more}: {lines:?}");
        assert!(!plan.changes[0].is_conditional, "{more}");
    }
    for (i, more) in [
        "Root.defaultProps = {};\nRoot.defaultProps.pad = \"p-8\";",
        "Root.defaultProps.pad = \"p-8\";",
        "Root[\"defaultProps\"].pad = \"p-8\";",
        "Object.assign(Root.defaultProps, { pad: \"p-8\" });",
        "Root[window.name].pad = \"p-8\";",
    ].iter().enumerate() {
        let (lines, plan) = run(&format!("piece-props-{i}"), more);
        assert!(lines[0].starts_with("no: ") || plan.changes[0].is_conditional, "{more}: {lines:?}");
    }
    let table = "const PADS = { box: { a: \"p-4\" } };\nPADS.box.a = window.pad;\nexport const Page = () => <main className={PADS.box.a}><p>Welcome to the page</p><p>Another text here</p></main>;\n";
    let other = "const pads = { a: \"p-4\" };\nconst all = pads;\nall.a = window.pad;\nexport const Page = () => <main className={all.a}><p>Welcome to the page</p><p>Another text here</p></main>;\n";
    assert!(pad("piece-other-name", &[("src/Page.jsx", other)], 16.0, 24.0).starts_with("no: "));
    assert!(pad("piece-table", &[("src/Page.jsx", table)], 16.0, 24.0).starts_with("no: "));
}

/// Tailwind 4 has its theme in CSS, and reads a configuration only where a stylesheet names it.
#[test]
fn the_theme_of_tailwind_4_is_the_one_in_css() {
    let package = |version: &str| format!(r#"{{"name":"demo","devDependencies":{{"tailwindcss":"{version}"}}}}"#);
    let (v3, v4, latest) = (package("3.4.1"), package("4.1.0"), package("latest"));
    let config = "module.exports = { theme: { extend: { spacing: { card: \"16px\", roomy: \"24px\", 4: \"99px\" } } } };";
    let [plain, card] = ["p-4", "p-card"].map(|class| code(&format!("className=\"{class}\""), "className=\"text-white\""));
    let own = "Page.jsx:3 p-4 -> p-6";
    // The steps of Tailwind itself, with something else in `@theme`.
    for (i, (css, expected)) in [
        ("@import \"tailwindcss\";", own),
        ("@theme { --color-ink: red; --radius-6: 1px; }", own),
        ("@theme { --color-*: initial; }", own),
        (":root { --other: 4px }", own),
        ("@theme { --spacing-4: 20px; }", UNCLEAR),
        ("@theme inline { --spacing-4: var(--four); }", UNCLEAR),
        ("@theme { --spacing-6: var(--six); }", UNCLEAR),
        ("@theme { --spacing-*: initial; }", UNCLEAR),
        ("@theme { --*: initial; }", UNCLEAR),
    ].into_iter().enumerate() {
        let files = [("package.json", &*v4), ("src/page.css", css), ("src/Page.jsx", &plain)];
        let found = pad(&format!("theme-{i}"), &files, 16.0, 24.0);
        assert!(found == expected || expected == UNCLEAR && found.starts_with(UNCLEAR), "{css}: {found}");
    }
    for (i, (css, is_known)) in [
        ("", true), ("@theme { --spacing-white: 4px }", true), ("@theme { --color-white: var(--light) }", false),
        ("@theme { --color-black: var(--dark) }", false), ("@theme { --color-*: initial }", false), ("@theme { --spacing-*: initial }", true),
    ].into_iter().enumerate() {
        let found = color(&format!("theme-color-{i}"), &[("package.json", &v4), ("src/page.css", css), ("src/Page.jsx", &plain)], "#000000");
        assert_eq!(found == "Page.jsx:4 text-white -> text-black", is_known, "{css}: {found}");
    }
    // Without a configuration, or with one that is not found.
    for (i, (css, expected)) in [
        ("@import 'tailwindcss' prefix(tw);", UNCLEAR), ("@import \"tailwindcss/utilities.css\" layer(utilities)\n  prefix(tw);", UNCLEAR),
        ("@import \"tailwindcss\"; @import \"./other.css\" prefix(tw);", own), ("/* @import \"tailwindcss\" prefix(tw); */", own),
        ("@config \"./lost.js\";", UNCLEAR),
    ].into_iter().enumerate() {
        let found = pad(&format!("prefix-{i}"), &[("package.json", &v4), ("src/page.css", css), ("src/Page.jsx", &plain)], 16.0, 24.0);
        assert!(found == expected || expected == UNCLEAR && found.starts_with(UNCLEAR), "{css}: {found}");
    }
    // The name of a corner can have none after it.
    let round = code("className=\"p-4 rounded\"", "");
    let source = read("theme-round", &[("package.json", &v4), ("src/page.css", "@theme { --radius: 1px }"), ("src/Page.jsx", &round)], Vec::new());
    let mut design = page_with([16.0; 4]);
    design.0[0].corner_radii = CornerRadii::uniform(4.0);
    let found = planned(&source, &design, &[(1, Value::CornerRadius)], |d| d.0[0].corner_radii = CornerRadii::uniform(8.0)).0;
    assert!(found[0].starts_with("no: "), "{found:?}");

    // A configuration that no stylesheet names does not count, also if it is in the same package.
    let with = |css: &'static str| [("package.json", &*v4), ("tailwind.config.js", config), ("src/page.css", css)];
    let named = "@config \"../tailwind.config.js\";";
    for (i, (css, page, expected)) in [
        ("", &plain, own), ("", &card, UNCLEAR), (named, &card, "Page.jsx:3 p-card -> p-roomy"), (named, &plain, "Page.jsx:3 p-4 -> p-roomy"),
        ("@config '../tailwind.config';", &card, "Page.jsx:3 p-card -> p-roomy"), ("@config \"../other.js\";", &plain, UNCLEAR),
        ("/* @config \"../tailwind.config.js\"; */", &plain, own),
        // All classes have another name.
        ("@import \"tailwindcss\" prefix(tw);", &plain, UNCLEAR),
    ].into_iter().enumerate() {
        let found = pad(&format!("config-{i}"), &[&with(css)[..], &[("src/Page.jsx", page)]].concat(), 16.0, 24.0);
        assert!(found == expected || expected == UNCLEAR && found.starts_with(UNCLEAR), "{css} {page}: {found}");
    }
    // Another package gives the classes other names, or names a configuration that is not found.
    let import = "@import \"tailwindcss\";";
    let more = "\"tw-animate-css\":\"1.0.0\",\"@from/npm\":\"^2\",\"@demo/ui\":\"*\",\"other-name\":\"file:../ui\",\"tailwindcss\"";
    let npm = v4.replace("\"tailwindcss\"", more);
    for (i, (version, css, expected)) in [
        (&v3, "", own), (&v4, import, own), (&v4, "@import url('tailwindcss') layer(x); @import './more.css';", own),
        (&npm, "@import \"tailwindcss\"; @import \"tw-animate-css\"; @import \"~@from/npm/a.css\"; @import \"more.css\";", own),
        (&v4, "@import \"tailwindcss\"; @import url(\"https://example.com/font.css\"); @import url(//example.com/font.css);", own),
        (&v4, "@import \"tailwindcss\"; @import url(./more.css); @import url( 'more.css' );", own),
        // It may load that stylesheet.
        (&v4, "", UNCLEAR), (&v4, "@import './more.css';", UNCLEAR), (&v4, "@import 'tailwindcss'; @import '../../ui/a.css';", UNCLEAR),
        (&v4, "@import 'tailwindcss'; @import '@demo/ui/a.css';", UNCLEAR), (&v3, "@import '@demo/ui/a.css';", UNCLEAR),
        (&v4, "@import 'tailwindcss' prefix(tw);", UNCLEAR), (&v4, "@import 'tailwindcss'; @config './lost.js';", UNCLEAR),
        // A name that is no package can stand for a folder.
        (&v4, "@import 'tailwindcss'; @import '@ui/a.css';", UNCLEAR), (&v4, "@import 'tailwindcss'; @import '~@ui/a.css';", UNCLEAR),
        (&v4, "@import 'tailwindcss'; @import url(../../ui/a.css);", UNCLEAR), (&npm, "@import 'tailwindcss'; @import 'ui/a.css';", UNCLEAR),
        (&npm, "@import 'tailwindcss'; @import '@demo/ui/a.css';", UNCLEAR), (&npm, "@import 'tailwindcss'; @import 'other-name/a.css';", UNCLEAR),
        (&v3, "@config './lost.js';", UNCLEAR), (&latest, import, UNCLEAR),
    ].into_iter().enumerate() {
        let ui = v4.replace("\"demo\"", "\"@demo/ui\"");
        for (j, other) in ["@import \"tailwindcss\" prefix(ui);", "@import \"tailwindcss\"; @config \"./lost.js\";"].into_iter().enumerate() {
            let files = [
                ("package.json", "{\"name\":\"mono\"}"), ("ui/package.json", &*ui), ("ui/a.css", other), ("web/package.json", version),
                ("web/src/page.css", css), ("web/src/more.css", "p { margin: 0 }"), ("web/src/Page.jsx", &plain), ("docs/package.json", &v4), ("docs/tailwind.config.js", config),
            ];
            // Also with a configuration that is not for this package.
            for (name, files) in [("none", &files[..7]), ("docs", &files[..])] {
                let source = read(&format!("packages-{i}-{j}-{name}"), files, Vec::new());
                let found = planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4])).0.join("; ");
                // Tailwind 3 makes no classes without a configuration, so it is not known which one it has.
                let expected = if name == "docs" && version == &v3 { UNCLEAR } else { expected };
                let is_same = found == expected || expected == UNCLEAR && found.starts_with("no: ");
                assert!(is_same, "{version} {css} next to {other}, {name}: {found}");
            }
        }
    }
    // It can be named in Sass, which is not read otherwise.
    let files = [&with("")[..], &[("src/app.scss", named), ("src/Page.jsx", &card)]].concat();
    assert_eq!(pad("config-sass", &files, 16.0, 24.0), "Page.jsx:3 p-card -> p-roomy");

    // Only one of two packages names it. The other one may load that stylesheet, or not.
    let two = |version: &str, css: &str, page: &str| {
        let files = [
            ("web/package.json", version), ("web/src/page.css", css), ("web/src/Page.jsx", page),
            ("docs/package.json", &v4), ("docs/tailwind.config.js", config), ("docs/app.css", "@config \"./tailwind.config.js\";"),
        ];
        let source = read("config-two", &files, Vec::new());
        planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4])).0.join("; ")
    };
    assert!(two(&v4, "", &card).starts_with("no: "), "{}", two(&v4, "", &card));
    assert!(two(&v4, "", &plain).starts_with("no: "), "{}", two(&v4, "", &plain));
    assert_eq!(two(&v4, "@config \"../../docs/tailwind.config.js\";", &card), "Page.jsx:3 p-card -> p-roomy");
    // One that names two of them.
    let both = "@config \"../../docs/tailwind.config.js\";\n@config \"../tailwind.config.js\";";
    assert!(two(&v4, both, &card).starts_with("no: "));

    // One that is made for another version.
    let old = [
        ("web/package.json", &*v4), ("web/src/page.css", "@config \"../../docs/tailwind.config.js\";"), ("web/src/Page.jsx", &card),
        ("docs/package.json", &v3), ("docs/tailwind.config.js", config),
    ];
    let source = read("config-old", &old, Vec::new());
    let found = planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4])).0;
    assert!(found[0].starts_with("no: "), "{found:?}");

    // A version that cannot be read can be any.
    for (i, (web, is_known)) in [(&latest, false), (&v3, true)].into_iter().enumerate() {
        let files = [
            ("web/package.json", &**web), ("web/src/page.css", ""), ("web/src/Page.jsx", &card),
            ("docs/package.json", &v3), ("docs/tailwind.config.js", config),
        ];
        let source = read(&format!("version-{i}"), &files, Vec::new());
        let found = planned(&source, &page_with([16.0; 4]), &[(1, Value::Padding)], |d| padding(d, 1, [24.0; 4])).0;
        assert_eq!(found == ["Page.jsx:3 p-card -> p-roomy"], is_known, "{web}: {found:?}");
    }
}

/// Not only `.jsx` files have elements.
#[test]
fn elements_in_js_files_are_read() {
    let text = code("className=\"p-4\"", "className=\"text-white\"");
    for name in ["Page.js", "Page.mjs", "Page.jsx", "Page.tsx"] {
        assert_eq!(pad("js", &[(&format!("src/{name}"), &text)], 16.0, 24.0), format!("{name}:3 p-4 -> p-6"));
    }
    // A copy that a compiler has made of it.
    let copy = [("src/Page.jsx", &*text), ("lib/Page.js", &*text), ("lib/Page.d.ts", "export declare const Page: () => unknown;\n")];
    assert_eq!(pad("js-copy", &copy, 16.0, 24.0), "Page.jsx:3 p-4 -> p-6");
    // `<Page>x` is a type there.
    assert!(pad("ts", &[("src/Page.ts", &text)], 16.0, 24.0).starts_with("no: no component"));
}

/// What an element sets for those in it, and a stylesheet that perhaps only an HTML page loads.
fn layout_in(folder: &str) -> (String, String) {
    (format!("{folder}/layout.jsx"), "export default function Layout({ children, side }) { return <div>{children}{side}</div>; }\n".into())
}

#[test]
fn styles_from_elements_around_count() {
    let run = |name: &str, root: &str, text: &str, files: &[(&str, &str)]| {
        let page = code(root, text);
        color(name, &[files, &[("src/Page.jsx", &*page)]].concat(), "#000000")
    };
    let own = "Page.jsx:4 text-white -> text-black";
    let white = "className=\"text-white\"";
    for (i, (class, expected)) in [
        ("[&>p]:text-red-500", UNCLEAR), ("[&_p]:text-red-500", UNCLEAR), ("*:text-red-500", UNCLEAR), ("**:text-red-500", UNCLEAR),
        ("[&>*]:text-red-500", UNCLEAR), ("[&_.title]:text-red-500", UNCLEAR), ("md:[&>p]:text-red-500", UNCLEAR), ("[&>p]:!text-red-500", UNCLEAR),
        ("[&_p:first-child]:text-red-500", UNCLEAR), ("[&>div>p]:text-red-500", UNCLEAR), ("[&>h1,&>p]:text-red-500", UNCLEAR),
        ("[&_h1+p]:text-red-500", UNCLEAR), ("[.x_&_p]:text-red-500", UNCLEAR), ("[&_p+svg]:text-red-500", own),
        ("[&_svg]:text-red-500", own), ("[&>p]:p-2", own), ("[&>p]:hover:text-red-500", own), ("[&_p:hover]:text-red-500", own),
        ("text-red-500", own),
    ].into_iter().enumerate() {
        let found = run(&format!("inner-{i}"), &format!("className=\"p-4 {class}\""), white, &[]);
        assert!(found == expected || expected == UNCLEAR && found.starts_with(UNCLEAR), "{class}: {found}");
    }
    // It says nothing about the element itself.
    for (i, (class, expected)) in [
        ("[&>p]:p-2", "Page.jsx:3 p-4 -> p-6"), ("*:p-2", "Page.jsx:3 p-4 -> p-6"),
        ("[&.x]:p-2", UNCLEAR), ("[.x_&]:p-2", UNCLEAR), ("[&:nth-child(3)]:p-2", UNCLEAR), ("[&>p,&]:p-2", UNCLEAR),
    ].into_iter().enumerate() {
        let found = pad(&format!("inner-own-{i}"), &[("src/Page.jsx", &code(&format!("className=\"p-4 {class}\""), white))], 16.0, 24.0);
        assert!(found == expected || expected == UNCLEAR && found.starts_with(UNCLEAR), "{class}: {found}");
    }

    let page = "className=\"p-4 page\"";
    for (i, (css, expected)) in [
        (".page p { color: red }", UNCLEAR), (".page > p { color: red }", UNCLEAR), (".page { p { color: red } }", UNCLEAR),
        (".page .x p { color: red }", UNCLEAR), ("p { color: red }", own), (".page p { padding: 1px }", own), (".page h1 { color: red }", own),
        (":not(.sidebar) p { color: red }", UNCLEAR), ("[data-look] p { color: red }", UNCLEAR),
        // Nothing has this class.
        (".sidebar p { color: red }", own), (".sidebar { p { color: red } }", own),
    ].into_iter().enumerate() {
        let found = run(&format!("lost-{i}"), page, white, &[("public/app.css", css)]);
        assert!(found == expected || expected == UNCLEAR && found.starts_with(UNCLEAR), "{css}: {found}");
    }
    // Only another component has this class, and the text is not in it.
    let modal = "export const Modal = ({ children }) => <div className=\"modal\">{children}</div>;\n";
    let css = ("public/app.css", ".modal p { color: red } .modal[open] p { color: red }");
    let files = [css, ("src/Modal.jsx", modal)];
    assert_eq!(run("lost-modal", page, white, &files), own);
    // It is next to it.
    let next = format!("import {{ Modal }} from \"./Modal\";\n{}", code(page, white)).replace("    <p className=\"text-white\">Welcome", "    <Modal><i>x</i></Modal>\n    <p className=\"text-white\">Welcome");
    assert_eq!(color("lost-next", &[css, files[1], ("src/Page.jsx", &next)], "#000000"), "Page.jsx:6 text-white -> text-black");
    // It is in it, by the page, or by a page that uses it.
    let used = format!("import {{ Modal }} from \"./Modal\";\n{}", code(page, white)).replace("<main ", "<Modal><main ").replace("</main>", "</main></Modal>");
    assert!(color("lost-in-modal", &[css, files[1], ("src/Page.jsx", &used)], "#000000").starts_with(UNCLEAR));
    let app = "import { Page } from \"./Page\";\nexport const App = () => <div className=\"modal\"><Page /></div>;\n";
    assert!(run("lost-app", page, white, &[css, ("src/App.jsx", app)]).starts_with(UNCLEAR));

    // Something around the page has this class. Who puts the page there is in other files.
    let css = ("public/app.css", ".shell p { color: red } .shell-wide p { color: red } .md\\:shell p { color: red }");
    let shell = |class: &str| format!("import {{ NAME }} from \"./names\";\nexport const Shell = ({{ children, kind }}) => <div className={class}>{{children}}</div>;\n");
    let app = |from: &str| format!("import {{ Shell }} from \"{from}\";\nimport {{ Page }} from \"./Page\";\nexport const App = () => <Shell><Page /></Shell>;\n");
    let (names, index) = (("src/names.js", "export const NAME = \"shell\";\n"), ("src/parts/index.js", "export * from \"../Shell\";\n"));
    for (i, (class, from, expected)) in [
        ("\"shell\"", "./Shell", UNCLEAR), ("\"shell\"", "./parts", UNCLEAR), ("{NAME}", "./Shell", UNCLEAR), ("{NAME}", "./parts", UNCLEAR),
        ("{clsx({ shell: true })}", "./Shell", UNCLEAR), ("{clsx({kind,shell:true})}", "./Shell", UNCLEAR), ("{clsx({kind,shell})}", "./Shell", UNCLEAR),
        ("{`shell-${kind}`}", "./Shell", UNCLEAR), ("\"md:shell\"", "./Shell", UNCLEAR),
        ("{\"shell-\" + kind}", "./Shell", UNCLEAR), ("{\"shell-\".concat(kind)}", "./Shell", UNCLEAR), ("{\"s-\" + kind}", "./Shell", own),
        ("\"other\"", "./Shell", own), ("\"shells\"", "./Shell", own), ("{`s-${kind}`}", "./Shell", own),
    ].into_iter().enumerate() {
        let is_named = class == "{NAME}";
        let (shell, app) = (shell(class), app(from));
        let files = [css, ("src/Shell.jsx", &*shell), ("src/App.jsx", &app), index, if is_named { names } else { ("src/names.js", "export const NAME = 1;\n") }];
        let found = run(&format!("lost-shell-{i}"), page, white, &files);
        assert!(found == expected || expected == UNCLEAR && found.starts_with(UNCLEAR), "{class} {from}: {found}");
    }
    // One rule around several.
    for (i, (css, expected)) in [
        (".sidebar, .page { p { color: red } }", UNCLEAR), (".page, .sidebar { p { color: red } }", UNCLEAR), (".sidebar { p { color: red } }", own),
    ].into_iter().enumerate() {
        let found = run(&format!("lost-list-{i}"), page, white, &[("public/app.css", css)]);
        assert!(found == expected || expected == UNCLEAR && found.starts_with(UNCLEAR), "{css}: {found}");
    }

    // Next.js puts a page into the layouts of the folders around it, and into `_app`, without an import.
    let layout = "import \"./app.css\";\nexport default function Layout({ children }) { return <body className=\"shell\">{children}</body>; }\n";
    let text = code(page, white).replace("\"./page.css\"", "\"react\"");
    for (i, (layout_at, css_at, page_at, expected)) in [
        ("app/layout.jsx", "app/app.css", "app/page.jsx", UNCLEAR), ("app/layout.tsx", "app/app.css", "app/(shop)/cart/page.tsx", UNCLEAR),
        ("src/pages/_app.js", "src/pages/app.css", "src/pages/cart/index.js", UNCLEAR),
        ("app/shop/layout.jsx", "app/shop/app.css", "app/page.jsx", own), ("app/Layout.jsx", "app/app.css", "app/page.jsx", own),
        ("docs/pages/_app.js", "docs/pages/app.css", "web/pages/index.js", own), ("src/_app.js", "src/app.css", "src/cart/index.js", own),
        ("app/template.jsx", "app/app.css", "app/page.jsx", UNCLEAR), ("app/template.jsx", "app/app.css", "app/shop/page.jsx", UNCLEAR),
        ("app/shop/template.jsx", "app/shop/app.css", "app/page.jsx", own),
    ].into_iter().enumerate() {
        for (j, css) in [".shell p { color: red }", "p { color: red !important }"].into_iter().enumerate() {
            let files = [PACKAGE, (layout_at, layout), (css_at, css), (page_at, &*text)];
            let source = read(&format!("next-{i}-{j}"), &files, Vec::new());
            let found = planned(&source, &self::page(16.0), &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid("#000000")]).0.join("; ");
            let is_own = found.ends_with(":4 text-white -> text-black");
            assert_eq!(is_own, expected == own, "{layout_at} {page_at} {css}: {found}");
            assert!(is_own || found.contains("the code also"), "{found}");
        }
    }
    // A page in a folder below has all layouts on the way.
    let files = [
        PACKAGE, ("app/layout.jsx", layout), ("app/app.css", "p { color: red !important }"), ("app/shop/page.jsx", &*text),
        ("app/shop/layout.jsx", "export default function Shop({ children }) { return <i>{children}</i>; }\n"),
    ];
    let source = read("next-two", &files, Vec::new());
    assert!(planned(&source, &self::page(16.0), &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid("#000000")]).0[0].starts_with(UNCLEAR));

    // The class is in a stylesheet that nothing loads, and only the template has it, inside of a layout.
    let files = [
        PACKAGE, ("app/layout.jsx", "export default function Layout({ children }) { return <body>{children}</body>; }\n"),
        ("app/template.jsx", "export default function Template({ children }) { return <div className=\"shell\">{children}</div>; }\n"),
        ("app/shop/layout.jsx", "export default function Shop({ children }) { return <i>{children}</i>; }\n"),
        ("public/app.css", ".shell p { color: red }"), ("app/shop/page.jsx", &*text),
    ];
    let next = |name: &str, files: &[(&str, &str)]| {
        planned(&read(name, files, Vec::new()), &self::page(16.0), &[(2, Value::TextColor)], |d| d.0[1].fills = vec![solid("#000000")]).0.join("; ")
    };
    assert!(next("next-template", &files).starts_with(UNCLEAR));
    // What the layout around the template loads counts, too.
    let files = [PACKAGE, ("app/layout.jsx", layout), ("app/app.css", "p { color: red !important }"), files[2], files[5]];
    assert!(next("next-template-in-layout", &files).starts_with(UNCLEAR));
    // The stylesheet of a page does not count for the others in the same layout, but for what the layout shows.
    let home = "import \"./home.css\";\nexport default function Home() { return <i>Other page</i>; }\n";
    let around = "import { Page } from \"../src/Page\";\nexport default function Layout({ children }) { return <body><Page />{children}</body>; }\n";
    for (i, (layout, page_at, is_own)) in [(files[1].1, "app/shop/page.jsx", true), (around, "src/Page.jsx", false)].into_iter().enumerate() {
        let files = [PACKAGE, ("app/layout.jsx", layout), ("app/page.jsx", home), ("app/home.css", "p { color: red !important }"), (page_at, &*text)];
        let found = next(&format!("next-pages-{i}"), &files);
        assert_eq!(found.ends_with(":4 text-white -> text-black"), is_own, "{page_at}: {found}");
    }
    // Pages in a folder such as `@side` are shown together with the others.
    let root = layout_in("app");
    for (i, (css_at, page_at, is_own)) in [
        ("app/@side", "app", false), ("app", "app/@side", false), ("app/@side/deep", "app/shop", false), ("app/shop", "app/@side", false),
        ("app/shop/@side", "app/shop/more", false), ("app/shop/@side", "app", true),
    ].into_iter().enumerate() {
        let [home_at, home_css, shown_at] = [format!("{css_at}/page.jsx"), format!("{css_at}/home.css"), format!("{page_at}/page.jsx")];
        let shop = layout_in("app/shop");
        let files = [PACKAGE, (&*root.0, &*root.1), (&*shop.0, &*shop.1), (&*home_at, home), (&*home_css, "p { color: red !important }"), (&*shown_at, &*text)];
        let found = next(&format!("next-side-{i}"), &files);
        assert_eq!(found.ends_with(":4 text-white -> text-black"), is_own, "{css_at} {page_at}: {found}");
    }
    // The name of a package around all of it is something else.
    let scoped = layout_in("@demo/web/app");
    let files = [PACKAGE, (&*scoped.0, &*scoped.1), ("@demo/web/app/page.jsx", home), ("@demo/web/app/home.css", "p { color: red !important }"), ("@demo/web/app/shop/page.jsx", &*text)];
    assert!(next("next-scope", &files).ends_with(":4 text-white -> text-black"));

    // It belongs to another page.
    let other = [("public/app.css", ".page h1 { color: red }"), ("src/other.css", ".page p { color: red }"), ("src/Other.jsx", "import \"./other.css\";\nexport const Other = () => <i>Other</i>;\n")];
    assert_eq!(run("lost-other", page, white, &other), own);
    // Very many of them.
    let many: String = (0..3000).map(|i| format!(".s{i} p {{ color: red }}\n")).collect();
    assert!(run("lost-many", page, white, &[("public/app.css", &many)]).starts_with(UNCLEAR));

    // One for dark mode, which nothing loads.
    let dark = [
        ("tailwind.config.js", "module.exports = { darkMode: \"class\" };"), ("public/app.css", ".dark p { color: black }"),
        ("src/dark.js", "import { Page } from \"./Page\";\ndocument.body.className = \"dark\";\n"),
    ];
    assert!(run("lost-dark", page, white, &dark).starts_with("no: the code also"));

    // One for dark mode that is loaded does not hide the next one.
    let dark = [dark[0], ("src/page.css", ".dark p { color: green } .page p { color: red }")];
    let found = run("loaded-dark", page, white, &dark);
    assert!(found.starts_with("no: the code also"), "{found}");

    // Always in dark mode.
    let both = "className=\"text-white dark:text-red-500\"";
    for (i, (root, expected)) in [("p-4", own), ("p-4 dark", UNCLEAR), ("p-4 darker", own)].into_iter().enumerate() {
        let found = run(&format!("always-dark-{i}"), &format!("className=\"{root}\""), both, &[]);
        assert!(found == expected || expected == UNCLEAR && found.starts_with(UNCLEAR), "{root}: {found}");
    }
    assert_eq!(run("always-dark-only", "className=\"p-4 dark\"", white, &[]), own);
}
