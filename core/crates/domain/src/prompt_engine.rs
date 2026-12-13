use crate::model::{EntityId, NpcProfile, SceneContext, SubgraphView};
use crate::worldview::extract_worldview_opinions;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::RwLock;

/// Discrete composable prompt block categories (journal#166: Modular Prompt Studio).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptBlockKind {
    Identity,
    Lore,
    Mood,
    Relationships,
    RecentEvents,
    Worldview,
    SpeechStyle,
    LivePerception,
    PasmPhase,
    Directives,
}

/// Override scope precedence: `Npc > Faction > Global`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "scope", content = "target_id", rename_all = "snake_case")]
pub enum PromptOverrideScope {
    #[default]
    Global,
    Faction(EntityId),
    Npc(EntityId),
}

/// A single inspectable, editable prompt template block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptTemplateBlock {
    pub id: String,
    pub kind: PromptBlockKind,
    #[serde(default)]
    pub scope: PromptOverrideScope,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i32,
    pub template: String,
}

fn default_enabled() -> bool {
    true
}

/// A single rendered block after override resolution & `{{var}}` interpolation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedBlock {
    pub id: String,
    pub kind: PromptBlockKind,
    pub scope: PromptOverrideScope,
    pub text: String,
}

/// Complete composed system prompt ready for `LLMPort` or Dashboard Prompt Studio preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedPrompt {
    pub blocks: Vec<RenderedBlock>,
    pub full_text: String,
}

/// Thread-safe Modular Composable Prompt Templating Engine (journal#166).
#[derive(Debug)]
pub struct PromptTemplateEngine {
    blocks: RwLock<Vec<PromptTemplateBlock>>,
}

impl Default for PromptTemplateEngine {
    fn default() -> Self {
        Self::new(default_global_blocks())
    }
}

/// Standard default Global template blocks matching our existing lore + strict ACL system prompt.
pub fn default_global_blocks() -> Vec<PromptTemplateBlock> {
    vec![
        PromptTemplateBlock {
            id: "global_identity".into(),
            kind: PromptBlockKind::Identity,
            scope: PromptOverrideScope::Global,
            enabled: true,
            priority: 10,
            template: "You are {{name}} ({{race}} {{gender}}).\nLocation: {{location}}{{birthsign_line}}\nTraits: {{traits}}".into(),
        },
        PromptTemplateBlock {
            id: "global_relationships".into(),
            kind: PromptBlockKind::Relationships,
            scope: PromptOverrideScope::Global,
            enabled: true,
            priority: 20,
            template: "Relationship with player: {{relationship}}/100".into(),
        },
        PromptTemplateBlock {
            id: "global_lore".into(),
            kind: PromptBlockKind::Lore,
            scope: PromptOverrideScope::Global,
            enabled: true,
            priority: 30,
            template: "Base Lore: {{lore}}{{backstory_line}}".into(),
        },
        PromptTemplateBlock {
            id: "global_speech_style".into(),
            kind: PromptBlockKind::SpeechStyle,
            scope: PromptOverrideScope::Global,
            enabled: true,
            priority: 40,
            template: "{{speech_style_line}}".into(),
        },
        PromptTemplateBlock {
            id: "global_worldview".into(),
            kind: PromptBlockKind::Worldview,
            scope: PromptOverrideScope::Global,
            enabled: true,
            priority: 45,
            template: "{{worldview_line}}".into(),
        },
        PromptTemplateBlock {
            id: "global_recent_events".into(),
            kind: PromptBlockKind::RecentEvents,
            scope: PromptOverrideScope::Global,
            enabled: true,
            priority: 50,
            template: "Your known world facts (STRICT ACL — do not mention anything outside this list):\n{{known_facts}}".into(),
        },
        PromptTemplateBlock {
            id: "global_live_perception".into(),
            kind: PromptBlockKind::LivePerception,
            scope: PromptOverrideScope::Global,
            enabled: true,
            priority: 60,
            template: "{{live_perception}}".into(),
        },
        PromptTemplateBlock {
            id: "global_directives".into(),
            kind: PromptBlockKind::Directives,
            scope: PromptOverrideScope::Global,
            enabled: true,
            priority: 90,
            template: "Directives: {{directives}}".into(),
        },
    ]
}

impl PromptTemplateEngine {
    pub fn new(blocks: Vec<PromptTemplateBlock>) -> Self {
        Self {
            blocks: RwLock::new(blocks),
        }
    }

    /// Lists all configured blocks (Global + Faction + NPC overrides).
    pub fn list_blocks(&self) -> Vec<PromptTemplateBlock> {
        let mut out = self.blocks.read().unwrap().clone();
        out.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
        out
    }

    /// Inserts or replaces a prompt template block (matching by `id` OR `(kind, scope)`).
    pub fn upsert_block(&self, block: PromptTemplateBlock) -> PromptTemplateBlock {
        let mut guard = self.blocks.write().unwrap();
        if let Some(existing) = guard
            .iter_mut()
            .find(|b| b.id == block.id || (b.kind == block.kind && b.scope == block.scope))
        {
            *existing = block.clone();
        } else {
            guard.push(block.clone());
        }
        block
    }

    /// Composes a `RenderedPrompt` for `npc` resolving overrides (`Npc > Faction > Global`),
    /// filtering disabled blocks, sorting by `priority`, and interpolating `{{var}}` placeholders.
    pub fn compose(
        &self,
        npc: &NpcProfile,
        knowledge: &SubgraphView,
        scene: &SceneContext,
        system_directives: &str,
        live_perception_summary: Option<&str>,
    ) -> RenderedPrompt {
        let all = self.blocks.read().unwrap().clone();

        // Resolve winning block per PromptBlockKind with strict precedence: Npc(3) > Faction(2) > Global(1)
        let mut winners: HashMap<PromptBlockKind, (u8, PromptTemplateBlock)> = HashMap::new();
        for blk in all {
            let specificity: u8 = match &blk.scope {
                PromptOverrideScope::Npc(id) if id == &npc.id => 3,
                PromptOverrideScope::Faction(fid) if npc.factions.iter().any(|f| f == fid) => 2,
                PromptOverrideScope::Global => 1,
                _ => 0,
            };
            if specificity == 0 {
                continue;
            }
            match winners.get(&blk.kind) {
                Some((prev_spec, _)) if *prev_spec > specificity => {}
                _ => {
                    winners.insert(blk.kind, (specificity, blk));
                }
            }
        }

        let mut active: Vec<PromptTemplateBlock> = winners
            .into_values()
            .map(|(_, b)| b)
            .filter(|b| b.enabled)
            .collect();
        active.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));

        let facts: String = knowledge
            .nodes
            .iter()
            .map(|n| {
                format!(
                    "- [{}] {}: {}",
                    format!("{:?}", n.kind).to_lowercase(),
                    n.label,
                    n.summary
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let backstory_line = if npc.backstory.trim().is_empty() {
            String::new()
        } else {
            format!("\nBackstory: {}", npc.backstory.trim())
        };
        let birthsign_val = npc.birthsign.as_deref().unwrap_or("").trim().to_string();
        let birthsign_line = if birthsign_val.is_empty() {
            String::new()
        } else {
            format!("\nBirthsign: {birthsign_val}")
        };
        let speech_style_line = if npc.speech_style.trim().is_empty() {
            String::new()
        } else {
            format!("Speech Style: {}", npc.speech_style.trim())
        };
        let motivations = npc.motivations.join("; ");
        let live_line = live_perception_summary.unwrap_or("").trim().to_string();
        let wv_opinions = extract_worldview_opinions(knowledge);
        let worldview_text = wv_opinions
            .iter()
            .map(|n| format!("- {}", n.summary))
            .collect::<Vec<_>>()
            .join("\n");
        let worldview_line = if worldview_text.is_empty() {
            String::new()
        } else {
            format!("Your personal worldview & opinions on recent events:\n{worldview_text}")
        };

        let vars: [(&str, String); 13] = [
            ("{{name}}", npc.name.clone()),
            ("{{race}}", npc.race.clone()),
            ("{{gender}}", npc.gender.clone()),
            ("{{location}}", scene.location_id.clone()),
            ("{{traits}}", npc.traits.join(", ")),
            ("{{relationship}}", format!("{:.1}", npc.player_relationship)),
            ("{{lore}}", npc.base_lore.clone()),
            ("{{backstory}}", npc.backstory.clone()),
            ("{{backstory_line}}", backstory_line),
            ("{{speech_style}}", npc.speech_style.clone()),
            ("{{speech_style_line}}", speech_style_line),
            ("{{known_facts}}", facts),
            ("{{directives}}", system_directives.to_string()),
        ];

        let mut rendered_blocks = Vec::new();
        for blk in active {
            let mut text = blk.template.clone();
            for (k, v) in &vars {
                text = text.replace(k, v);
            }
            text = text.replace("{{motivations}}", &motivations);
            text = text.replace("{{birthsign}}", &birthsign_val);
            text = text.replace("{{birthsign_line}}", &birthsign_line);
            text = text.replace("{{live_perception}}", &live_line);
            text = text.replace("{{worldview}}", &worldview_text);
            text = text.replace("{{worldview_line}}", &worldview_line);
            let trimmed = text.trim().to_string();
            if !trimmed.is_empty() {
                rendered_blocks.push(RenderedBlock {
                    id: blk.id,
                    kind: blk.kind,
                    scope: blk.scope,
                    text: trimmed,
                });
            }
        }

        let full_text = rendered_blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");

        RenderedPrompt {
            blocks: rendered_blocks,
            full_text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_engine_resolves_npc_over_faction_over_global_and_respects_enabled() {
        let engine = PromptTemplateEngine::default();
        let npc = NpcProfile {
            id: "0x0002BF9E".into(),
            name: "Ralof".into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "riverwood".into(),
            factions: vec!["stormcloaks".into()],
            traits: vec!["loyal".into(), "brave".into()],
            base_lore: "Stormcloak soldier from Riverwood.".into(),
            player_relationship: 15.0,
            capabilities: vec![],
            voice_profile: None,
            backstory: "Escaped Helgen with the player.".into(),
            motivations: vec!["Free Skyrim".into()],
            values_and_taboos: vec![],
            speech_style: "Warm Nord cadence.".into(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
            birthsign: Some("The Warrior".into()),
        };
        let knowledge = SubgraphView {
            commit_id: "c1".into(),
            viewed_as_npc: Some(npc.id.clone()),
            npc_profile: Some(npc.clone()),
            nodes: vec![],
            edges: vec![],
            grants: vec![],
            reputation: None,
        };
        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 12.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        // Faction override for Mood
        engine.upsert_block(PromptTemplateBlock {
            id: "faction_stormcloak_mood".into(),
            kind: PromptBlockKind::Mood,
            scope: PromptOverrideScope::Faction("stormcloaks".into()),
            enabled: true,
            priority: 25,
            template: "Mood: Defiant Stormcloak pride.".into(),
        });
        let r1 = engine.compose(&npc, &knowledge, &scene, "Stay in character.", None);
        assert!(r1.full_text.contains("Defiant Stormcloak pride"));
        assert!(r1.full_text.contains("Birthsign: The Warrior"));
        assert_eq!(crate::model::SKYRIM_BIRTHSIGNS.len(), 13);

        // NPC-specific override beats Faction override
        engine.upsert_block(PromptTemplateBlock {
            id: "npc_ralof_mood".into(),
            kind: PromptBlockKind::Mood,
            scope: PromptOverrideScope::Npc(npc.id.clone()),
            enabled: true,
            priority: 25,
            template: "Mood: Warm camaraderie with {{name}}'s ally.".into(),
        });
        let r2 = engine.compose(&npc, &knowledge, &scene, "Stay in character.", None);
        assert!(r2.full_text.contains("Warm camaraderie with Ralof's ally."));
        assert!(!r2.full_text.contains("Defiant Stormcloak pride"));

        // Disabling NPC override suppresses Mood block completely
        engine.upsert_block(PromptTemplateBlock {
            id: "npc_ralof_mood".into(),
            kind: PromptBlockKind::Mood,
            scope: PromptOverrideScope::Npc(npc.id.clone()),
            enabled: false,
            priority: 25,
            template: "Mood: Disabled.".into(),
        });
        let r3 = engine.compose(&npc, &knowledge, &scene, "Stay in character.", None);
        assert!(!r3.full_text.contains("Mood:"));
    }
}
