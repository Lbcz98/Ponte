//! `ponte live`: the team's real components, from a Storybook on this machine.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use ponte_code::DesignSystemWorkspace;
use ponte_core::{check_png_output, Color, DesignNode, Guid, PonteError, Result};
use ponte_fig::{FigArchive, FigDocument, LibraryIndex};
use ponte_live::{
    by_component, design_options, is_shown, link_report, suggested_config, variant_title, Catalog,
    DesignComponent, Differences, Link, LinkStatus, Location, PictureOptions, Sizes, Storybook, VariantSet,
};
use ponte_render::{
    looks_different, render_node_with_margin, DecodedPicture, GlyphPathCache, ImageCache, LivePicture, Sheet,
    SheetCell, SheetPlan,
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
    pub fn open(&self) -> Result<(Browser, Storybook)> {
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
    /// Compare all variants of a component with its stories, and list what only one side has
    Variants {
        file: PathBuf,
        /// A copy of the component in the design
        #[arg(long)]
        node: String,
        #[arg(long = "lib")]
        libs: Vec<PathBuf>,
        /// Save a picture with every variant, the design next to the real component. Many variants
        /// need more files, which are called FILE-page-2.png and so on
        #[arg(long, short, value_name = "FILE.png")]
        out: Option<PathBuf>,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        ds: crate::DsArgs,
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
                .filter(|n| node.is_none_or(|root| is_inside(&doc, n, root)) && is_shown(&doc, n))
                .map(|n| n.guid)
                .collect();
            let components = DesignComponent::all(&doc, &libs, instances);
            let (mut browser, storybook) = source.open()?;
            let links = link_report(&doc, &components, &storybook, &mut browser, &mut ws)?;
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
        LiveCommands::Variants { file, node, libs, out, source, ds, json } => {
            if let Some(out) = &out {
                check_png_output(out, inputs(Some(&file), &libs, &ds))?;
            }
            let doc = FigDocument::open(&file)?;
            let set = find_set(&doc, &load_libs(&libs)?, &node)?;
            let mut ws = crate::load_ds(&ds)?;
            let (mut browser, storybook) = source.open()?;
            let mut catalog = Catalog::new(storybook.stories.clone());
            catalog.load(&doc, &set.variants, &storybook, &mut browser, &mut ws)?;
            let links = catalog.links(&doc, &set.variants, &mut ws);
            let differences = Differences::new(&links, &catalog);
            let mut archive = FigArchive::open(&file)?;
            let pictures = picture_variants(&doc, &mut archive, &set, &links, &storybook, &mut browser)?;
            if json {
                let mut variants = serde_json::to_value(&links)?;
                for (variant, shown) in variants.as_array_mut().into_iter().flatten().zip(&pictures) {
                    variant["differing_share"] = json!(shown.difference);
                    variant["looks_different"] = json!(shown.difference.map(|d| looks_different(d).is_some()));
                }
                let answer = json!({ "component": set.name, "variants": variants, "differences": differences });
                println!("{}", serde_json::to_string_pretty(&answer)?);
            } else {
                print_variants(&set, &links, &pictures, &differences);
            }
            if let Some(out) = out {
                let cells = variant_cells(&set, &links, &pictures);
                for file in write_sheet(&cells, &out, || inputs(Some(&file), &libs, &ds))? {
                    eprintln!("{}", file.display());
                }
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
            check_png_output(&out, inputs(file.as_ref(), &libs, &ds))?;
            let mut options = PictureOptions { scale, ..PictureOptions::default() };
            let mut design_size = None;
            let (mut browser, storybook) = source.open()?;
            let (id, mut args) = match (file, node) {
                (Some(file), Some(node)) => {
                    let doc = FigDocument::open(&file)?;
                    let libs = load_libs(&libs)?;
                    let node = find(&doc, &node)?;
                    options = PictureOptions { scale, ..design_options(&doc, node) };
                    design_size = Some([node.width, node.height]);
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
            if width.is_some() {
                (options.width, options.height) = (width, None);
            }
            let picture = storybook.picture(&mut browser, &id, &args, &options)?;
            fs::write(&out, &picture.png)?;
            say!("{} ({})", out.display(), describe(&id, &args));
            println!(
                "component: {:.0} × {:.0} px in a {} × {} window",
                picture.component.width, picture.component.height, options.window[0], options.window[1]
            );
            if picture.scale < scale {
                eprintln!("{} picture pixels per CSS pixel, because more would be too large", picture.scale);
            }
            let code = [picture.component.width, picture.component.height];
            if let Some(sizes) = design_size.map(|design| Sizes { design, code })
                && sizes.differ()
            {
                eprintln!("probably not the same component: {sizes}");
            }
            Ok(())
        }
    }
}

/// A story before and after a change of its code.
pub struct Check {
    browser: Browser,
    storybook: Storybook,
    story: String,
    options: PictureOptions,
    before: LivePicture,
    /// Whether it looks the same every time.
    is_steady: bool,
}

/// What a check found.
pub enum Seen {
    Changed(LivePicture),
    /// The change is not in this story, or not yet.
    Same,
    /// The story reports no error, but it looks different every time anyway.
    Unsteady,
}

/// How often to look at a story that has not come to rest yet.
const MAX_LOOKS: usize = 4;
const PAUSE: Duration = Duration::from_millis(500);
/// How long a story must stay the same after a change. An error can come a moment later.
const REST: Duration = Duration::from_secs(2);

impl Check {
    pub fn start(source: &Source, story: &str, doc: &FigDocument, node: &DesignNode) -> Result<Self> {
        let (mut browser, storybook) = source.open()?;
        let options = PictureOptions { scale: SHARP, ..design_options(doc, node) };
        let mut before = Self::picture(&storybook, &mut browser, story, &options)?;
        let mut is_steady = false;
        for _ in 1..MAX_LOOKS {
            let again = Self::picture(&storybook, &mut browser, story, &options)?;
            is_steady = again.is_same(&before);
            before = again;
            if is_steady {
                break;
            }
        }
        Ok(Self { browser, storybook, story: story.into(), options, before, is_steady })
    }

    fn picture(storybook: &Storybook, browser: &mut Browser, story: &str, options: &PictureOptions) -> Result<LivePicture> {
        let picture = storybook.picture(browser, story, &Map::new(), options)?;
        let decoded = DecodedPicture::new(&picture.png, picture.component, picture.scale);
        decoded.map(LivePicture::from).ok_or_else(|| PonteError::Browser(format!("{story}: the picture is empty")))
    }

    /// Waits until the story looks different, for as long as a Storybook may take to build the
    /// changed code. A finished build of a Storybook stays the same. Fails with
    /// [`PonteError::Story`] only if the story itself reports an error, and with another one if it
    /// is not known whether it still works.
    pub fn after(&mut self, wait: Duration) -> Result<Seen> {
        let since = Instant::now();
        // A picture may show a state in between, so only one that stays counts.
        let mut last: Option<(LivePicture, Instant)> = None;
        let (mut has_failed, mut late_errors) = (false, 0);
        loop {
            let picture = Self::picture(&self.storybook, &mut self.browser, &self.story, &self.options);
            let is_late = since.elapsed() > wait;
            match picture {
                Ok(_) if !self.is_steady && is_late => return Ok(Seen::Unsteady),
                Ok(picture) if self.is_steady && !picture.is_same(&self.before) => {
                    has_failed = false;
                    last = match last {
                        Some((same, from)) if same.is_same(&picture) => {
                            if from.elapsed() >= REST {
                                return Ok(Seen::Changed(picture));
                            }
                            Some((same, from))
                        }
                        Some(_) if is_late => return Ok(Seen::Unsteady),
                        _ => Some((picture, Instant::now())),
                    };
                }
                // It may fail while the code is being built, and when the Storybook ends: a page that
                // cannot load its code reports that, too.
                Err(why @ PonteError::Story(_)) if is_late && has_failed => {
                    self.storybook.check_answer(&mut self.browser)?;
                    return Err(why);
                }
                Err(PonteError::Story(why)) => {
                    late_errors += usize::from(is_late);
                    if late_errors == MAX_LOOKS {
                        return Err(PonteError::Browser(format!("the story works only sometimes: {why}")));
                    }
                    (last, has_failed) = (None, true);
                }
                Err(why) if is_late => return Err(why),
                Ok(_) if is_late => return Ok(Seen::Same),
                _ => (last, has_failed) = (None, false),
            }
            std::thread::sleep(PAUSE);
        }
    }

    /// The story before and after, each next to the design.
    pub fn sheet(&self, doc: &FigDocument, archive: &mut FigArchive, node: &DesignNode, after: &LivePicture) -> Result<Vec<u8>> {
        let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
        let (clear, margin) = (Color::new(0.0, 0.0, 0.0, 0.0), self.options.margin);
        let (png, _) = render_node_with_margin(doc, Some(archive), &mut images, &mut glyphs, node.guid, SHARP, margin, clear)?;
        let design = LivePicture::of_layer(&png, (node.width, node.height), margin);
        let cell = |title: &str, live| SheetCell {
            title: title.into(),
            notes: Vec::new(),
            difference: design.as_ref().map(|d| d.difference(live)),
            design: design.as_ref(),
            live: Some(live),
            missing: String::new(),
        };
        Sheet::draw(&[cell("Before", &self.before), cell("After", after)], 1600.0, SHARP)?.png()
    }
}

/// The files that a command reads.
fn inputs<'a>(file: Option<&'a PathBuf>, libs: &'a [PathBuf], ds: &'a crate::DsArgs) -> impl Iterator<Item = &'a Path> {
    file.into_iter().chain(libs).map(PathBuf::as_path).chain(ds.files())
}

fn find<'a>(doc: &'a FigDocument, node: &str) -> Result<&'a DesignNode> {
    let guid: Guid = node.parse()?;
    doc.get_node(&guid).ok_or_else(|| PonteError::NodeNotFound(node.into()))
}

fn find_set(doc: &FigDocument, libs: &LibraryIndex, node: &str) -> Result<VariantSet> {
    let node = find(doc, node)?;
    VariantSet::of(doc, libs, node.guid).ok_or_else(|| {
        PonteError::InvalidArgument(format!("{} is not a copy of a component", node.guid))
    })
}

/// Pixels per point in pictures of variants.
const SHARP: f32 = 2.0;

/// How often to say how many variants are done.
const PROGRESS: Duration = Duration::from_secs(5);

struct VariantPictures {
    design: Option<LivePicture>,
    live: Option<LivePicture>,
    /// Why there is no live picture.
    missing: String,
    difference: Option<f32>,
}

fn picture_variants(
    doc: &FigDocument,
    archive: &mut FigArchive,
    set: &VariantSet,
    links: &[Link],
    storybook: &Storybook,
    browser: &mut Browser,
) -> Result<Vec<VariantPictures>> {
    let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
    let mut pictures = Vec::new();
    let mut last_said = Instant::now();
    for (variant, link) in set.variants.iter().zip(links) {
        if last_said.elapsed() > PROGRESS {
            eprintln!("{} of {} variants", pictures.len(), set.variants.len());
            last_said = Instant::now();
        }
        let node = find(doc, &variant.uses[0].guid.to_string())?;
        let clear = Color::new(0.0, 0.0, 0.0, 0.0);
        let margin = PictureOptions::default().margin;
        let (png, _) = render_node_with_margin(
            doc,
            Some(&mut *archive),
            &mut images,
            &mut glyphs,
            node.guid,
            SHARP * set.scale,
            margin / set.scale,
            clear,
        )?;
        let design = LivePicture::of_layer(&png, (node.width * set.scale, node.height * set.scale), margin);
        let (live, missing) = match link.picks.first().zip(set.options(doc, node.guid)) {
            None => (None, link.problem()),
            Some((pick, options)) => {
                let options = PictureOptions { scale: SHARP, ..options };
                match storybook.picture_or_reason(browser, &pick.choice.story, &pick.choice.args, &options)? {
                    Ok(p) => (DecodedPicture::new(&p.png, p.component, p.scale).map(LivePicture::from), String::new()),
                    Err(why) => (None, why),
                }
            }
        };
        let difference = design.as_ref().zip(live.as_ref()).map(|(design, live)| design.difference(live));
        pictures.push(VariantPictures { design, live, missing, difference });
    }
    Ok(pictures)
}

fn variant_cells<'a>(set: &VariantSet, links: &[Link], pictures: &'a [VariantPictures]) -> Vec<SheetCell<'a>> {
    pictures
        .iter()
        .zip(set.variants.iter().zip(links))
        .map(|(shown, (variant, link))| SheetCell {
            title: variant_title(&variant.uses[0].variants),
            notes: link.picks.first().and_then(|p| p.choice.missing()).into_iter().collect(),
            difference: shown.difference,
            design: shown.design.as_ref(),
            live: shown.live.as_ref(),
            missing: shown.missing.clone(),
        })
        .collect()
}

/// Saves the sheet as `out`. What does not fit into one picture goes into more files beside it.
/// Returns all of them.
fn write_sheet<'a, I: Iterator<Item = &'a Path>>(
    cells: &[SheetCell],
    out: &Path,
    inputs: impl Fn() -> I,
) -> Result<Vec<PathBuf>> {
    let plan = SheetPlan::new(cells, 1600.0);
    let pages = plan.pages(SHARP);
    let name = |page: usize| match page {
        1 => out.to_path_buf(),
        _ => {
            let stem = out.file_stem().unwrap_or_default().to_string_lossy();
            out.with_file_name(format!("{stem}-page-{page}.png"))
        }
    };
    let files: Vec<PathBuf> = (1..=pages.len()).map(name).collect();
    // Nobody has named these.
    files[1..].iter().try_for_each(|file| check_png_output(file, inputs()))?;
    for (rows, file) in pages.into_iter().zip(&files) {
        fs::write(file, plan.draw(rows, SHARP)?.png()?)?;
    }
    Ok(files)
}

fn print_variants(set: &VariantSet, links: &[Link], pictures: &[VariantPictures], differences: &Differences) {
    say!("{}: {} variants", set.name, set.variants.len());
    for ((variant, link), shown) in set.variants.iter().zip(links).zip(pictures) {
        say!("\n{}", variant_title(&variant.uses[0].variants));
        match link.picks.first() {
            None => say!("  {}", link.problem()),
            Some(pick) => {
                say!("  {}", describe(&pick.choice.story, &pick.choice.args));
                if let Some(missing) = pick.choice.missing() {
                    say!("  {missing}");
                }
                if let Some(note) = shown.difference.and_then(looks_different) {
                    println!("  {note}");
                }
                if shown.live.is_none() {
                    say!("  no picture: {}", shown.missing);
                }
            }
        }
    }
    println!();
    for (what, which) in differences.lines() {
        say!("{what}: {which}");
    }
}

fn is_inside(doc: &FigDocument, node: &DesignNode, root: Guid) -> bool {
    std::iter::successors(Some(node), |n| n.parent.and_then(|p| doc.get_node(&p)))
        .take(1000)
        .any(|n| n.guid == root)
}

fn on_page(doc: &FigDocument, node: &DesignNode, page: Option<&str>) -> bool {
    page.is_none_or(|page| {
        let name = doc.page_of(&node.guid).unwrap_or("").to_lowercase();
        name.contains(&page.to_lowercase())
    })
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
    let mut links = link_report(doc, &[component], storybook, browser, ws)?;
    let link = links.remove(0);
    let why = link.problem();
    let pick = link.picks.into_iter().next().ok_or_else(|| {
        PonteError::InvalidArgument(format!("{}: {why}. Name one with --story", link.design))
    })?;
    if !pick.choice.unmatched.is_empty() {
        warn!("not in the code: {}", list(&pick.choice.unmatched));
    }
    Ok((pick.choice.story, pick.choice.args))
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
    let components = by_component(&storybook.stories, &mut ws).stories;
    if as_json {
        let ids: BTreeMap<_, Vec<_>> =
            components.iter().map(|(name, s)| (name, s.iter().map(|s| &s.id).collect())).collect();
        println!("{}", serde_json::to_string_pretty(&json!(ids))?);
        return Ok(());
    }
    println!("{} components, {} stories", components.len(), storybook.stories.len());
    for (name, stories) in &components {
        say!("\n{name}");
        for story in stories {
            say!("  {}", story.id);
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
        say!("\n{} ×{} -> {component} [{reason}]", link.design, link.count);
        if let Some(sizes) = link.sizes.filter(Sizes::differ) {
            println!("  probably not the same component: {sizes}");
        }
        for pick in &link.picks {
            say!("  {} ×{} -> {}", pick.node, pick.count, describe(&pick.choice.story, &pick.choice.args));
            if !pick.choice.unmatched.is_empty() {
                say!("    not in the code: {}", list(&pick.choice.unmatched));
            }
        }
    }
    if linked.len() < links.len() {
        println!("\nWithout a story:");
        for link in links.iter().filter(|l| l.picks.is_empty()) {
            say!("  {} ×{}: {}", link.design, link.count, link.problem());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_variants_are_saved_in_several_files() {
        let dir = std::env::temp_dir().join(format!("ponte-cli-sheet-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cell = |i| SheetCell {
            title: format!("State={i}"),
            notes: Vec::new(),
            difference: None,
            design: None,
            live: None,
            missing: "Not linked".into(),
        };
        let out = dir.join("all.png");
        let save = |count| write_sheet(&(0..count).map(cell).collect::<Vec<_>>(), &out, std::iter::empty);
        let saved = || {
            let mut names: Vec<_> = fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name()).collect();
            names.sort();
            names
        };
        assert_eq!(save(100).unwrap(), std::slice::from_ref(&out));
        assert_eq!(saved(), ["all.png"]);
        let few = fs::read(&out).unwrap();

        // Another file of the user is in the way.
        let second = dir.join("all-page-2.png");
        fs::write(&second, "not a picture").unwrap();
        assert!(save(200).unwrap_err().to_string().contains("all-page-2.png"));
        assert_eq!((fs::read(&out).unwrap() == few, fs::read(&second).unwrap()), (true, b"not a picture".to_vec()));

        fs::remove_file(&second).unwrap();
        for _ in 0..2 {
            assert_eq!(save(200).unwrap(), [out.clone(), second.clone()]);
        }
        assert_eq!(saved(), ["all-page-2.png", "all.png"]);
        assert!([&out, &second].iter().all(|file| fs::read(file).unwrap().starts_with(b"\x89PNG")));
        fs::remove_dir_all(&dir).unwrap();
    }
}
