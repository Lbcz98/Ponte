//! `ponte live`: the team's real components, from a Storybook on this machine.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use ponte_code::DesignSystemWorkspace;
use ponte_core::{DesignNode, Guid, PonteError, Result};
use ponte_fig::{FigDocument, LibraryIndex};
use ponte_live::{
    design_width, link_report, suggested_config, DesignComponent, Link, LinkStatus, Location,
    PictureOptions, Storybook,
};
use ponte_verify::{Browser, LaunchOptions};
use serde_json::{json, Map, Value};

use crate::{load_libs, verify::parse_window};

#[derive(Args)]
pub struct Source {
    /// A running Storybook on this machine, or the folder that `storybook build` makes
    #[arg(long, default_value = "http://localhost:6006", value_name = "URL or FOLDER")]
    from: String,
    /// Browser to use [default: PONTE_CHROME, or an installed Chrome, Chromium, Edge or Brave]
    #[arg(long)]
    browser: Option<PathBuf>,
    /// Turn the browser's sandbox off, which it needs when running as root
    #[arg(long = "no-sandbox")]
    no_sandbox: bool,
}

impl Source {
    fn open(&self) -> Result<(Browser, Storybook)> {
        let location: Location = self.from.parse()?;
        let mut browser = Browser::launch(&LaunchOptions {
            executable: self.browser.clone(),
            no_sandbox: self.no_sandbox,
        })?;
        let storybook = Storybook::open(&mut browser, &location)?;
        Ok((browser, storybook))
    }
}

#[derive(Subcommand)]
pub enum LiveCommands {
    /// List the components and stories of a Storybook
    Stories {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        json: bool,
    },
    /// List which components of a design have a story, and what is missing for the others
    Links {
        file: PathBuf,
        #[arg(long = "lib")]
        libs: Vec<PathBuf>,
        /// Only components on pages with this in their name
        #[arg(long)]
        page: Option<String>,
        /// Only components in this layer
        #[arg(long)]
        node: Option<String>,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        ds: crate::DsArgs,
        /// Write the suggested links to a new file, to correct and then use with --code-connect
        #[arg(long = "write-links", value_name = "FILE.json")]
        write_links: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Save a picture of a real component, with the props that a design shows
    Picture {
        /// The design. Without it, name a --story
        #[arg(requires = "node", required_unless_present = "story")]
        file: Option<PathBuf>,
        /// The copy of the component in the design
        #[arg(long, requires = "file")]
        node: Option<String>,
        #[arg(long = "lib")]
        libs: Vec<PathBuf>,
        /// Use this story, such as components-button--default
        #[arg(long)]
        story: Option<String>,
        /// Set a prop, such as isFocused=true. Overrides what the design says
        #[arg(long = "prop", value_name = "NAME=VALUE", value_parser = parse_prop)]
        props: Vec<(String, Value)>,
        /// Window size, such as 1920x1080 [default: the size of the screen in the design]
        #[arg(long, value_parser = parse_window)]
        window: Option<[u32; 2]>,
        /// Width of the component in pixels [default: its width in the design]
        #[arg(long, value_parser = parse_positive)]
        width: Option<f32>,
        /// Picture pixels per CSS pixel
        #[arg(long, default_value_t = 2.0, value_parser = parse_scale)]
        scale: f32,
        #[arg(long, short)]
        out: PathBuf,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        ds: crate::DsArgs,
    },
}

fn parse_prop(text: &str) -> std::result::Result<(String, Value), String> {
    let (name, value) = text
        .split_once('=')
        .filter(|(name, _)| !name.is_empty())
        .ok_or("expected a prop such as isFocused=true")?;
    // Anything that is not a number or a switch is text.
    let typed = serde_json::from_str(value).unwrap_or_else(|_| Value::from(value));
    Ok((name.into(), typed))
}

fn parse_positive(text: &str) -> std::result::Result<f32, String> {
    let number = text.parse().ok().filter(|n: &f32| n.is_finite() && *n > 0.0);
    number.ok_or_else(|| "expected a number above 0".into())
}

fn parse_scale(text: &str) -> std::result::Result<f32, String> {
    parse_positive(text)
        .ok()
        .filter(|n| (0.25..=4.0).contains(n))
        .ok_or_else(|| "expected a number from 0.25 to 4".into())
}

pub fn run(command: LiveCommands) -> Result<()> {
    match command {
        LiveCommands::Stories { source, json } => stories(&source, json),
        LiveCommands::Links { file, libs, page, node, source, ds, write_links, json } => {
            let doc = FigDocument::open(&file)?;
            let libs = load_libs(&libs)?;
            let node = node.map(|n| find(&doc, &n)).transpose()?.map(|n| n.guid);
            let mut ws = crate::load_ds(&ds)?;
            let instances: Vec<Guid> = doc
                .nodes
                .iter()
                .filter(|n| n.node_type == "INSTANCE" && on_page(&doc, n, page.as_deref()))
                .filter(|n| node.is_none_or(|root| is_inside(&doc, n, root)))
                .map(|n| n.guid)
                .collect();
            let components = DesignComponent::all(&doc, &libs, instances);
            let (mut browser, storybook) = source.open()?;
            let links = link_report(&doc, components, &storybook, &mut browser, &mut ws)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&links)?);
            } else {
                print_links(&links);
            }
            if let Some(path) = write_links {
                write_suggestions(&links, &path)?;
            }
            Ok(())
        }
        LiveCommands::Picture {
            file,
            node,
            libs,
            story,
            props,
            window,
            width,
            scale,
            out,
            source,
            ds,
        } => {
            let mut options = PictureOptions { scale, ..PictureOptions::default() };
            let (mut browser, storybook) = source.open()?;
            let (id, mut args) = match (file, node) {
                (Some(file), Some(node)) => {
                    let doc = FigDocument::open(&file)?;
                    let libs = load_libs(&libs)?;
                    let node = find(&doc, &node)?;
                    options.width = design_width(&doc, node);
                    if let Some(screen) = screen_size(&doc, node) {
                        options.window = screen;
                    }
                    match story {
                        Some(story) => (story, Map::new()),
                        None => {
                            let mut ws = crate::load_ds(&ds)?;
                            choose_story(&doc, &libs, node, &storybook, &mut browser, &mut ws)?
                        }
                    }
                }
                (_, _) => (story.unwrap_or_default(), Map::new()),
            };
            args.extend(props);
            options.window = window.unwrap_or(options.window);
            options.width = width.or(options.width);
            let picture = storybook.picture(&mut browser, &id, &args, &options)?;
            fs::write(&out, &picture.png)?;
            println!("{} ({})", out.display(), describe(&id, &args));
            println!(
                "component: {:.0} × {:.0} px in a {} × {} window",
                picture.component.width, picture.component.height, options.window[0], options.window[1]
            );
            Ok(())
        }
    }
}

fn find<'a>(doc: &'a FigDocument, node: &str) -> Result<&'a DesignNode> {
    let guid: Guid = node.parse()?;
    doc.get_node(&guid).ok_or_else(|| PonteError::NodeNotFound(node.into()))
}

fn parents<'a>(doc: &'a FigDocument, node: &'a DesignNode) -> impl Iterator<Item = &'a DesignNode> {
    std::iter::successors(Some(node), |n| n.parent.and_then(|p| doc.get_node(&p))).take(1000)
}

fn is_inside(doc: &FigDocument, node: &DesignNode, root: Guid) -> bool {
    parents(doc, node).any(|n| n.guid == root)
}

fn on_page(doc: &FigDocument, node: &DesignNode, page: Option<&str>) -> bool {
    page.is_none_or(|page| {
        let name = doc.page_of(&node.guid).unwrap_or("").to_lowercase();
        name.contains(&page.to_lowercase())
    })
}

/// The size of the screen that a layer is on, unless what surrounds it is too small for one.
fn screen_size(doc: &FigDocument, node: &DesignNode) -> Option<[u32; 2]> {
    let screen = parents(doc, node)
        .skip(1)
        .take_while(|n| !matches!(n.node_type.as_str(), "CANVAS" | "SECTION" | "DOCUMENT"))
        .last()?;
    let sides = [screen.width, screen.height].map(|side| side.round());
    let fits = sides[0] >= 320.0 && sides[1] >= 240.0 && sides[0].max(sides[1]) <= 8192.0;
    fits.then(|| sides.map(|side| side as u32))
}

fn choose_story(
    doc: &FigDocument,
    libs: &LibraryIndex,
    node: &DesignNode,
    storybook: &Storybook,
    browser: &mut Browser,
    ws: &mut DesignSystemWorkspace,
) -> Result<(String, Map<String, Value>)> {
    let component = DesignComponent::of(doc, libs, node.guid).ok_or_else(|| {
        PonteError::InvalidArgument(format!("{} is not a copy of a component", node.guid))
    })?;
    let mut links = link_report(doc, vec![component], storybook, browser, ws)?;
    let link = links.remove(0);
    let why = problem(&link);
    let pick = link.picks.into_iter().next().ok_or_else(|| {
        PonteError::InvalidArgument(format!("{}: {why}. Name one with --story", link.design))
    })?;
    if !pick.choice.unmatched.is_empty() {
        eprintln!("not in the code: {}", list(&pick.choice.unmatched));
    }
    Ok((pick.choice.story, pick.choice.args))
}

fn problem(link: &Link) -> String {
    match &link.status {
        LinkStatus::Linked { .. } => "no story fits".into(),
        LinkStatus::NoStory { component } => {
            format!("{component} is in the code, but has no story here")
        }
        LinkStatus::Broken { component, reason } => {
            format!("the stories of {component} do not load: {reason}")
        }
        LinkStatus::NoCode if link.suggestions.is_empty() => "nothing similar in the code".into(),
        LinkStatus::NoCode => {
            let names: Vec<&str> = link.suggestions.iter().map(|s| s.component.as_str()).collect();
            format!("no component of this name in the code, maybe {}", names.join(" or "))
        }
    }
}

fn list(values: &BTreeMap<String, String>) -> String {
    values.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ")
}

fn describe(story: &str, args: &Map<String, Value>) -> String {
    if args.is_empty() {
        return story.into();
    }
    let args: Vec<String> = args.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{story} with {}", args.join(", "))
}

fn stories(source: &Source, as_json: bool) -> Result<()> {
    let (_browser, storybook) = source.open()?;
    let mut ws = DesignSystemWorkspace::new();
    let components = storybook.by_component(&mut ws);
    if as_json {
        let ids: BTreeMap<_, Vec<_>> =
            components.iter().map(|(name, s)| (name, s.iter().map(|s| &s.id).collect())).collect();
        println!("{}", serde_json::to_string_pretty(&json!(ids))?);
        return Ok(());
    }
    println!("{} components, {} stories", components.len(), storybook.stories.len());
    for (name, stories) in &components {
        println!("\n{name}");
        for story in stories {
            println!("  {}", story.id);
        }
    }
    Ok(())
}

fn print_links(links: &[Link]) {
    let total: usize = links.iter().map(|l| l.count).sum();
    let linked: Vec<&Link> = links.iter().filter(|l| !l.picks.is_empty()).collect();
    let copies: usize = linked.iter().map(|l| l.count).sum();
    println!(
        "{} of {} components have a story ({copies} of {total} copies)",
        linked.len(),
        links.len()
    );
    for link in &linked {
        let LinkStatus::Linked { component, reason } = &link.status else {
            continue;
        };
        println!("\n{} ×{} -> {component} [{reason}]", link.design, link.count);
        for pick in &link.picks {
            println!("  {} ×{} -> {}", pick.node, pick.count, describe(&pick.choice.story, &pick.choice.args));
            if !pick.choice.unmatched.is_empty() {
                println!("    not in the code: {}", list(&pick.choice.unmatched));
            }
        }
    }
    if linked.len() < links.len() {
        println!("\nWithout a story:");
        for link in links.iter().filter(|l| l.picks.is_empty()) {
            println!("  {} ×{}: {}", link.design, link.count, problem(link));
        }
    }
}

/// Never replaces a file, because the links in it may have been corrected by hand.
fn write_suggestions(links: &[Link], path: &Path) -> Result<()> {
    let config = suggested_config(links);
    if config.is_empty() {
        eprintln!("There are no links to suggest, so {} was not written.", path.display());
        return Ok(());
    }
    let text = serde_json::to_string_pretty(&config)? + "\n";
    let file = fs::OpenOptions::new().write(true).create_new(true).open(path);
    file.and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes())).map_err(|e| {
        PonteError::InvalidArgument(format!("{} was not written: {e}", path.display()))
    })?;
    eprintln!(
        "Wrote {} suggested links to {}. Check each one, delete the wrong ones, and use the file \
         with --code-connect.",
        config.rules.len(),
        path.display()
    );
    Ok(())
}
