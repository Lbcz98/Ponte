use std::collections::BTreeMap;

use ponte_core::{
    CodeComponent, DesignToken, Guid, PlatformRules, StoryRef, TokenTier,
};
use serde::{Deserialize, Serialize};

use crate::code_connect::CodeConnectConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatternSummary {
    pub name: String,
    pub summary: String,
    pub slot_names: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceStats {
    pub tokens_total: usize,
    pub tokens_core: usize,
    pub tokens_semantic: usize,
    pub tokens_component: usize,
    pub components_total: usize,
    pub stories_total: usize,
    pub figma_links_total: usize,
    pub patterns_total: usize,
}

/// Unified design-system context composed from any combination of Chroma, Storybook, and generic repo adapters.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DesignSystemWorkspace {
    pub sources: Vec<String>,
    pub platform: PlatformRules,
    pub tokens: Vec<DesignToken>,
    pub components: BTreeMap<String, CodeComponent>,
    pub patterns: Vec<PatternSummary>,
    pub design_md: Option<String>,
    /// Exact Figma `Guid -> (component_name, story_ref)` links extracted from Storybook addons or annotations.
    pub figma_node_links: BTreeMap<Guid, (String, StoryRef)>,
    pub code_connect: CodeConnectConfig,
    pub storybook_files_scanned: usize,
}

impl DesignSystemWorkspace {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> WorkspaceStats {
        let mut s = WorkspaceStats {
            tokens_total: self.tokens.len(),
            components_total: self.components.len(),
            figma_links_total: self.figma_node_links.len(),
            patterns_total: self.patterns.len(),
            ..WorkspaceStats::default()
        };
        for t in &self.tokens {
            match t.tier {
                TokenTier::Core => s.tokens_core += 1,
                TokenTier::Semantic => s.tokens_semantic += 1,
                TokenTier::Component => s.tokens_component += 1,
            }
        }
        s.stories_total = self.components.values().map(|c| c.stories.len()).sum();
        s
    }

    pub fn upsert_component(&mut self, incoming: CodeComponent) {
        if let Some(existing) = self.components.get_mut(&incoming.name) {
            if existing.file.is_none() {
                existing.file = incoming.file;
            }
            if existing.styles.is_none() {
                existing.styles = incoming.styles;
            }
            if existing.summary.is_none() {
                existing.summary = incoming.summary;
            }
            if existing.props.is_empty() {
                existing.props = incoming.props;
            }
            for w in incoming.when_to_use {
                if !existing.when_to_use.contains(&w) {
                    existing.when_to_use.push(w);
                }
            }
            for w in incoming.when_not_to_use {
                if !existing.when_not_to_use.contains(&w) {
                    existing.when_not_to_use.push(w);
                }
            }
            for st in incoming.states {
                if !existing.states.contains(&st) {
                    existing.states.push(st);
                }
            }
            for st in incoming.stories {
                if !existing
                    .stories
                    .iter()
                    .any(|e| e.name == st.name && e.file == st.file)
                {
                    existing.stories.push(st);
                }
            }
            for ap in incoming.anti_patterns {
                if !existing.anti_patterns.iter().any(|e| e.wrong == ap.wrong) {
                    existing.anti_patterns.push(ap);
                }
            }
        } else {
            self.components.insert(incoming.name.clone(), incoming);
        }
    }
}
