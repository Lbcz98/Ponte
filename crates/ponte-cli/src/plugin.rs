//! `ponte plugin`: programs by others that propose edits to a design.

use std::path::PathBuf;

use clap::Subcommand;
use ponte_core::{Guid, PonteError, Result};
use ponte_fig::LibraryIndex;
use ponte_mcp::{call_tool, McpOptions, McpState};
use ponte_plugin::Plugin;
use serde_json::{json, Value};

use crate::{load_ds, print_json, DsArgs};

#[derive(Subcommand)]
pub enum PluginCommands {
    /// Let a plugin look at layers, and show what it would change. Nothing is saved without --apply
    ///
    /// The plugin is a WebAssembly file. It sees only these layers, and cannot reach files, the
    /// network or anything else on this computer.
    Run {
        plugin: PathBuf,
        /// A .fig design. It is never changed
        #[arg(long)]
        fig: PathBuf,
        /// The file with the edits of the design. It is created when needed
        #[arg(long, value_name = "FILE.ponte")]
        edits: PathBuf,
        /// This layer and what is in it. Can be given more than once
        #[arg(long = "node", required = true)]
        nodes: Vec<Guid>,
        /// A text for the plugin. What it may say depends on the plugin
        #[arg(long, default_value = "")]
        options: String,
        /// Save the changes in the --edits file, after a checkpoint
        #[arg(long)]
        apply: bool,
        #[command(flatten)]
        ds: DsArgs,
        #[arg(long)]
        json: bool,
    },
}

pub fn run(command: PluginCommands) -> Result<()> {
    let PluginCommands::Run { plugin, fig, edits, nodes, options, apply, ds, json } = command;
    let program = Plugin::open(&plugin)?;
    let state = McpState::open(McpOptions {
        fig,
        edits: Some(edits.clone()),
        accept_new_export: false,
        code: None,
        libs: LibraryIndex::new(),
        ds: load_ds(&ds)?,
        export_dir: None,
        checkpoint_store: None,
    })?;
    let answer = {
        let doc = state.doc()?;
        program.run(&nodes, |guid| doc.get_node(guid), &options)?
    };
    if !json && !answer.message.is_empty() {
        say!("The plugin says: {}", answer.message);
    }
    if answer.edits.is_empty() {
        if json {
            print_json(&json!({ "message": answer.message, "edits": [] }))?;
        } else {
            println!("It changes nothing.");
        }
        return Ok(());
    }

    let call = |tool: &str, args: Value| -> Result<Value> { Ok(serde_json::from_str(&call_tool(&state, tool, &args)?)?) };
    let name = plugin.file_stem().unwrap_or_default().to_string_lossy();
    let review = call("ponte_propose_edits", json!({ "edits": answer.edits, "reason": format!("plugin {name}") }))?;
    if !json {
        print_review(&answer.edits, &review);
    }
    let applied = match review["proposal_id"].as_str() {
        Some(id) if apply => Some(call("ponte_apply_edits", json!({ "proposal_id": id }))?),
        _ => None,
    };
    if json {
        print_json(&json!({ "message": answer.message, "edits": answer.edits, "review": review, "applied": applied }))?;
    } else if let Some(applied) = &applied {
        let folder = std::path::absolute(&edits)?.parent().map(PathBuf::from).unwrap_or_default();
        let id = applied["checkpoint"]["id"].as_str().and_then(|id| id.get(..10)).unwrap_or_default();
        say!("Saved in {}.", edits.display());
        say!("To take it back: ponte checkpoint --root '{}' restore {id}", folder.display());
    }
    if review["can_apply"] != true {
        return Err(PonteError::InvalidArgument("the changes of the plugin cannot be made, so nothing was saved".into()));
    }
    if !json && applied.is_none() {
        println!("Nothing was saved. Add --apply to save it.");
    }
    Ok(())
}

fn print_review(edits: &[Value], review: &Value) {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let show = |finding: &Value| {
        let text = |key: &str| finding[key].as_str().unwrap_or_default().to_string();
        say!("  {}  {}: {}", text("guid"), text("severity"), text("message"));
    };
    println!("{} edits, {} layers change:", edits.len(), review["layers_total"]);
    for edit in edits {
        say!("  {edit}");
    }
    for edit in list(&review["edits"]) {
        println!("About edit {}:", edit["index"].as_u64().unwrap_or_default() + 1);
        list(&edit["findings"]).iter().for_each(show);
        if let Some(error) = edit["error"].as_str() {
            say!("  error: {error}");
        }
    }
    let layout = list(&review["layout_findings"]);
    if !layout.is_empty() {
        println!("{} new problems in the layout:", review["layout_findings_total"]);
        layout.iter().for_each(show);
    }
}
