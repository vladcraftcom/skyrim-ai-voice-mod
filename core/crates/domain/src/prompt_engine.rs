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

/// Strips internal disambiguation hex suffixes (e.g. `"Whiterun Guard #707B"` -> `"Whiterun Guard"`,
/// `"Солдат #E1"` -> `"Солдат"`) and `(0x...)` FormID tags so NPCs never read debug IDs aloud.
pub fn spoken_npc_name(raw: &str) -> String {
    let trimmed = raw.trim();
    // Strip trailing ` #HEX` (2..=8 hex digits)
    let without_hash = if let Some(idx) = trimmed.rfind('#') {
        let after = &trimmed[idx + 1..];
        let hex_only = !after.is_empty()
            && after.len() <= 8
            && after.chars().all(|c| c.is_ascii_hexdigit());
        if hex_only {
            trimmed[..idx].trim_end_matches(|c: char| c.is_whitespace() || c == '-' || c == '—')
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    // Strip trailing `(0x...)` if present
    let without_paren = if let Some(idx) = without_hash.rfind("(0x") {
        if without_hash.ends_with(')') {
            without_hash[..idx].trim_end()
        } else {
            without_hash
        }
    } else {
        without_hash
    };
    without_paren.trim().to_string()
}

/// Strips accidental markdown stage directions (`*sighs*`, `*хмурится*`) AND leaked internal
/// hex disambiguation identifiers (`#E1`, `#707B`, `0x0003707B`) from spoken NPC dialogue
/// before TTS/display (journal#928, M54-1, live playtest fix).
pub fn strip_stage_directions(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '*' {
            // Look ahead for a matching closing '*' on the same line (bounded to avoid eating whole paragraphs on a stray '*').
            let mut j = i + 1;
            let mut found = None;
            while j < chars.len() && j - i <= 120 {
                if chars[j] == '\n' {
                    break;
                }
                if chars[j] == '*' && j > i + 1 {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = found {
                i = end + 1;
                // Avoid double spaces when a stage direction was between two words.
                if !out.ends_with(' ') && i < chars.len() && chars[i] != ' ' {
                    out.push(' ');
                }
                continue;
            }
        }
        // Strip leaked hex disambiguation tags like `#E1`, `#707B`, `#00F7`, `#FF001234`
        if chars[i] == '#' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_hexdigit() && (j - i) <= 9 {
                j += 1;
            }
            let hex_len = j - (i + 1);
            let boundary_ok = j >= chars.len() || !chars[j].is_alphanumeric();
            if (2..=8).contains(&hex_len) && boundary_ok {
                i = j;
                continue;
            }
        }
        // Strip leaked `0x...` FormID tokens (e.g. `0x0003707B`)
        if chars[i] == '0' && i + 2 < chars.len() && (chars[i + 1] == 'x' || chars[i + 1] == 'X') {
            let mut j = i + 2;
            while j < chars.len() && chars[j].is_ascii_hexdigit() && (j - (i + 2)) <= 10 {
                j += 1;
            }
            let hex_len = j - (i + 2);
            let boundary_ok = j >= chars.len() || !chars[j].is_alphanumeric();
            if (4..=8).contains(&hex_len) && boundary_ok {
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    // Collapse redundant horizontal spaces while preserving single spaces.
    let mut cleaned = String::with_capacity(out.len());
    let mut prev_space = false;
    for ch in out.trim().chars() {
        if ch == ' ' || ch == '\t' {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            if matches!(ch, ',' | '.' | '!' | '?' | ';' | ':') && cleaned.ends_with(' ') {
                cleaned.pop();
            }
            cleaned.push(ch);
            prev_space = false;
        }
    }
    let mut result = cleaned.trim().to_string();
    // Strip theatrical script speaker prefixes that LLMs sometimes mimic in banter,
    // e.g. `Ярл Балгруф: "Что тут происходит?"` or `Солдат: "Эй..."` -> raw spoken text.
    if let Some(colon_idx) = result.find(':') {
        let prefix = result[..colon_idx].trim();
        let after = result[colon_idx + 1..].trim();
        let looks_like_speaker = !prefix.is_empty()
            && prefix.chars().count() <= 40
            && !prefix.contains('.')
            && !prefix.contains('!')
            && !prefix.contains('?')
            && !prefix.contains(',')
            && !after.is_empty()
            && (after.starts_with('"')
                || after.starts_with('«')
                || after.starts_with('\'')
                || prefix.split_whitespace().count() <= 4);
        if looks_like_speaker {
            result = after.to_string();
        }
    }
    // Strip wrapping quotation marks if the entire line was quoted.
    if (result.starts_with('"') && result.ends_with('"') && result.len() >= 2)
        || (result.starts_with('«') && result.ends_with('»') && result.chars().count() >= 2)
    {
        let mut chs = result.chars();
        chs.next();
        chs.next_back();
        result = chs.as_str().trim().to_string();
    }
    result
}

/// Canonical anti-fourth-wall, anti-AI-slop, and natural-epistemic-reaction rules
/// shared across all dialogue lanes (M50-2, journal#884, journal#885, journal#887, journal#890, journal#938).
pub const ANTI_FOURTH_WALL_AND_NATURAL_SPEECH_DIRECTIVE: &str = "\
IMMERSION & HUMAN SPEECH RULES (STRICT):
1. ZERO FOURTH-WALL / ZERO TOOL NARRATION: NEVER speak aloud about tool calls, function names, relationship score changes ('ухудшить отношения', 'увеличить недоверие', 'понизить репутацию', 'adjust_relationship'), memory writes, knowledge-graph checks, or game mechanics. Execute tools silently; spoken words must be 100% raw in-world speech. NEVER output markdown stage directions like *sighs* or *хмурится*.
2. ZERO AI-SLOP PATTERNS: Never sound like a polite chatbot, therapist, HR clerk, or tour guide.
   - Do NOT end every reply with a mandatory follow-up question ('Считаешь, это разумно?', 'Что думаешь?', 'Что ты намерен предпринять дальше?'). Statements, scoffs, warnings, and reactions stand naturally on their own.
   - Ban corporate/therapist filler ('давай разберёмся по порядку', 'удостовериться в достоверности', 'как ты собираешься исправить своё отношение?', 'это тяжёлый вопрос', 'могу я чем-то помочь?').
   - Keep replies punchy, grounded, and human (1-3 spoken sentences unless truly telling a tale).
3. NATURAL REACTION TO SURPRISING NEWS: Your epistemic boundary only stops you from magically knowing unseen distant events on your own. When {{protagonist_name}} directly tells you surprising or personal news (e.g., 'the Jarl fired you'), NEVER robotically parrot 'это слухи, проверяй информацию' in a loop — react like a real person (shock, anger, worry, dry skepticism, or deciding to go check with the person involved).
4. ZERO META-UNIVERSE / ZERO 'PLAYER' WORD: This world is 100% real to you. NEVER call {{protagonist_name}} 'player', 'игрок', 'NPC', or refer to any game or metaverse — neither when speaking to them nor when talking about them to other characters. Always refer to them as {{protagonist_name}} or a natural in-world noun (traveler/stranger/путник/незнакомец).";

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
            template: "Relationship with {{protagonist_name}}: {{relationship}}/100".into(),
        },
        PromptTemplateBlock {
            id: "global_lore".into(),
            kind: PromptBlockKind::Lore,
            scope: PromptOverrideScope::Global,
            enabled: true,
            priority: 30,
            template: "Base Lore: {{lore}}{{backstory_line}}\n{{persona_block}}".into(),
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
            template: "Your known recent events & news (EPISTEMIC BOUNDARY — never claim you already witnessed distant-city events or secret crimes missing from this list; items marked [FACT] you witnessed directly, items marked [RUMOR] are hearsay. IMPORTANT: this boundary only prevents mind-reading unseen world news — when {{protagonist_name}} directly tells you new or shocking personal claims, react naturally like a human with emotion, skepticism, or curiosity instead of robotically dismissing them as 'unverified rumors'):\n{{known_facts}}".into(),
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
            template: "Directives: {{directives}}\n\n{{immersion_rules}}".into(),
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
        self.compose_with_protagonist(
            npc,
            knowledge,
            scene,
            system_directives,
            live_perception_summary,
            None,
        )
    }

    /// Composes a `RenderedPrompt` using the protagonist's real in-world character name
    /// (`protagonist_name`, falling back to `"this traveler"` — NEVER `"player"` or `"игрок"`).
    pub fn compose_with_protagonist(
        &self,
        npc: &NpcProfile,
        knowledge: &SubgraphView,
        scene: &SceneContext,
        system_directives: &str,
        live_perception_summary: Option<&str>,
        protagonist_name: Option<&str>,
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
                // Pick the strongest matching ACL grant for this node so epistemic provenance
                // (saw firsthand, heard through wall, rumor via road/faction, overheard banter)
                // is surfaced directly in the NPC's prompt (journal#217).
                let best_grant = knowledge
                    .grants
                    .iter()
                    .filter(|g| g.node_id == n.id)
                    .max_by(|a, b| {
                        let a_spec = a.provenance.as_ref().is_some_and(|p| {
                            !matches!(p, crate::EpistemicProvenance::CanonicalKnowledge)
                        });
                        let b_spec = b.provenance.as_ref().is_some_and(|p| {
                            !matches!(p, crate::EpistemicProvenance::CanonicalKnowledge)
                        });
                        a_spec.cmp(&b_spec).then_with(|| {
                            a.certainty
                                .partial_cmp(&b.certainty)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                    });

                let epistemic_prefix = match best_grant {
                    Some(g) => match &g.provenance {
                        Some(p) => match p.epistemic_tag() {
                            Some(tag) => format!("[{tag}] "),
                            None => String::new(),
                        },
                        None => String::new(),
                    },
                    None => String::new(),
                };
                let provenance_suffix = match best_grant {
                    Some(g) => match &g.provenance {
                        Some(p) if !matches!(p, crate::EpistemicProvenance::CanonicalKnowledge) => {
                            format!(" [{}]", p.describe_for_prompt(g.certainty))
                        }
                        _ => match &g.distortion_note {
                            Some(note) if !note.trim().is_empty() => format!(" [{}]", note.trim()),
                            _ => String::new(),
                        },
                    },
                    None => String::new(),
                };

                format!(
                    "- {epistemic_prefix}[{}] {}: {}{}",
                    format!("{:?}", n.kind).to_lowercase(),
                    n.label,
                    n.summary,
                    provenance_suffix
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let resolved_persona = crate::personas::resolve_npc_persona(npc);
        let persona_block = resolved_persona.card.format_for_prompt();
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
        let emotional_state = crate::describe_mood_qualitative(npc.mood_score);
        let speech_style_line = if npc.speech_style.trim().is_empty() {
            format!("Emotional State: {emotional_state}")
        } else {
            format!(
                "Speech Style: {} | Emotional State: {emotional_state}",
                npc.speech_style.trim()
            )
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
            ("{{name}}", spoken_npc_name(&npc.name)),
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
            text = text.replace("{{persona_block}}", &persona_block);
            let quest_block =
                crate::npc_quests::format_npc_quest_prompt_block(npc, npc.player_relationship);
            text = text.replace(
                "{{immersion_rules}}",
                &format!(
                    "{}\n\n{}\n\n{}",
                    ANTI_FOURTH_WALL_AND_NATURAL_SPEECH_DIRECTIVE,
                    crate::behavior_protocols::BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE,
                    quest_block
                ),
            );
            let protagonist_display = protagonist_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("this traveler");
            text = text.replace("{{protagonist_name}}", protagonist_display);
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
            mood_score: 50,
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

    #[test]
    fn m18_1_epistemic_provenance_annotations_in_prompt_and_variants() {
        use crate::{AclGrant, AclScope, EpistemicProvenance, GraphNode, NodeKind};

        assert_eq!(
            EpistemicProvenance::SawFirsthand.describe_for_prompt(1.0),
            "saw firsthand"
        );
        assert_eq!(
            EpistemicProvenance::HeardNearby {
                muffled_by_wall: true
            }
            .describe_for_prompt(0.9),
            "heard through wall — culprit unseen"
        );
        assert_eq!(
            EpistemicProvenance::HeardNearby {
                muffled_by_wall: false
            }
            .describe_for_prompt(0.95),
            "heard nearby"
        );
        assert_eq!(
            EpistemicProvenance::RumorViaRoad {
                origin_location: "whiterun".into(),
                hops: 2,
                from_location: None,
            }
            .describe_for_prompt(0.76),
            "rumor from whiterun, 2 hops, 76% certainty"
        );
        assert_eq!(
            EpistemicProvenance::RumorViaFaction {
                faction_id: "stormcloaks".into()
            }
            .describe_for_prompt(0.9),
            "faction channel: stormcloaks, 90% certainty"
        );
        assert_eq!(
            EpistemicProvenance::OverheardBanter {
                speaker_name: "Amren".into(),
                location_id: "whiterun".into()
            }
            .describe_for_prompt(0.85),
            "overheard from Amren in whiterun, 85% certainty"
        );
        assert_eq!(
            EpistemicProvenance::CanonicalKnowledge.describe_for_prompt(1.0),
            "common knowledge"
        );

        let engine = PromptTemplateEngine::default();
        let npc = NpcProfile {
            id: "ralof".into(),
            name: "Ralof".into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "riverwood".into(),
            factions: vec!["stormcloaks".into()],
            traits: vec!["loyal".into()],
            base_lore: "Stormcloak soldier.".into(),
            player_relationship: 10.0,
            capabilities: vec![],
            voice_profile: None,
            backstory: String::new(),
            motivations: vec![],
            values_and_taboos: vec![],
            speech_style: String::new(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
            birthsign: None,
            mood_score: 50,
        };
        let knowledge = SubgraphView {
            commit_id: "c_prov".into(),
            viewed_as_npc: Some("ralof".into()),
            npc_profile: Some(npc.clone()),
            nodes: vec![
                GraphNode {
                    id: "ev_saw".into(),
                    kind: NodeKind::Event,
                    label: "Dragon Slain".into(),
                    summary: "Player slew Mirmulnir.".into(),
                    game_time: 10.0,
                    metadata: Default::default(),
                },
                GraphNode {
                    id: "ev_heard".into(),
                    kind: NodeKind::Event,
                    label: "Blade Drawn".into(),
                    summary: "Steel unsheathed in next room.".into(),
                    game_time: 11.0,
                    metadata: Default::default(),
                },
                GraphNode {
                    id: "ev_rumor".into(),
                    kind: NodeKind::Event,
                    label: "Heist".into(),
                    summary: "Strongbox raided in Whiterun.".into(),
                    game_time: 12.0,
                    metadata: Default::default(),
                },
                GraphNode {
                    id: "lore_skyrim".into(),
                    kind: NodeKind::Lore,
                    label: "Skyrim".into(),
                    summary: "Northern province of Tamriel.".into(),
                    game_time: 0.0,
                    metadata: Default::default(),
                },
            ],
            edges: vec![],
            grants: vec![
                AclGrant {
                    node_id: "ev_saw".into(),
                    scope: AclScope::Npc("ralof".into()),
                    known_since_game_time: 10.0,
                    certainty: 1.0,
                    distortion_note: None,
                    provenance: Some(EpistemicProvenance::SawFirsthand),
                },
                AclGrant {
                    node_id: "ev_heard".into(),
                    scope: AclScope::Npc("ralof".into()),
                    known_since_game_time: 11.0,
                    certainty: 0.9,
                    distortion_note: None,
                    provenance: Some(EpistemicProvenance::HeardNearby {
                        muffled_by_wall: true,
                    }),
                },
                AclGrant {
                    node_id: "ev_rumor".into(),
                    scope: AclScope::Location("riverwood".into()),
                    known_since_game_time: 24.0,
                    certainty: 0.76,
                    distortion_note: None,
                    provenance: Some(EpistemicProvenance::RumorViaRoad {
                        origin_location: "whiterun".into(),
                        hops: 2,
                        from_location: None,
                    }),
                },
                AclGrant {
                    node_id: "lore_skyrim".into(),
                    scope: AclScope::Global,
                    known_since_game_time: 0.0,
                    certainty: 1.0,
                    distortion_note: None,
                    provenance: Some(EpistemicProvenance::CanonicalKnowledge),
                },
            ],
            reputation: None,
        };
        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: None,
            game_time_hours: 25.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        let rendered = engine.compose(&npc, &knowledge, &scene, "Stay in character.", None);
        assert!(rendered.full_text.contains("[saw firsthand]"));
        assert!(
            rendered
                .full_text
                .contains("[heard through wall — culprit unseen]")
        );
        assert!(
            rendered
                .full_text
                .contains("[rumor from whiterun, 2 hops, 76% certainty]")
        );
        assert!(!rendered.full_text.contains("[common knowledge]"));
    }

    #[test]
    fn m27_3_mood_gradations_and_fact_vs_rumor_prompt_tags() {
        use crate::{
            describe_mood_qualitative, AclGrant, AclScope, EpistemicProvenance, GraphNode,
            NodeKind,
        };
        assert!(describe_mood_qualitative(5).contains("despair"));
        assert!(describe_mood_qualitative(25).contains("low spirits"));
        assert!(describe_mood_qualitative(50).contains("neutral"));
        assert!(describe_mood_qualitative(75).contains("content"));
        assert!(describe_mood_qualitative(95).contains("joy"));

        assert_eq!(EpistemicProvenance::SawFirsthand.epistemic_tag(), Some("FACT"));
        assert_eq!(
            EpistemicProvenance::HeardNearby { muffled_by_wall: true }.epistemic_tag(),
            Some("FACT")
        );
        assert_eq!(
            EpistemicProvenance::RumorViaRoad {
                origin_location: "whiterun".into(),
                hops: 1,
                from_location: None,
            }
            .epistemic_tag(),
            Some("RUMOR")
        );
        assert_eq!(EpistemicProvenance::CanonicalKnowledge.epistemic_tag(), None);

        let engine = PromptTemplateEngine::default();
        let npc = NpcProfile {
            id: "faendal".into(),
            name: "Faendal".into(),
            race: "Wood Elf".into(),
            gender: "Male".into(),
            current_location: "riverwood".into(),
            factions: vec![],
            traits: vec!["hunter".into()],
            base_lore: "Wood Elf archer.".into(),
            player_relationship: 25.0,
            capabilities: vec![],
            voice_profile: None,
            backstory: String::new(),
            motivations: vec![],
            values_and_taboos: vec![],
            speech_style: "Reserved".into(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
            birthsign: None,
            mood_score: 78,
        };
        let scene = SceneContext {
            location_id: "riverwood".into(),
            game_time_hours: 12.0,
            weather: None,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };
        let knowledge = SubgraphView {
            commit_id: "c1".into(),
            viewed_as_npc: Some("faendal".into()),
            npc_profile: Some(npc.clone()),
            nodes: vec![
                GraphNode {
                    id: "ev_witnessed".into(),
                    kind: NodeKind::Event,
                    label: "A Lovely Letter".into(),
                    summary: "Player delivered Faendal's letter to Camilla.".into(),
                    game_time: 10.0,
                    metadata: Default::default(),
                },
                GraphNode {
                    id: "ev_rumor".into(),
                    kind: NodeKind::Event,
                    label: "Whiterun Jailbreak".into(),
                    summary: "Someone broke out of Dragonsreach dungeon.".into(),
                    game_time: 11.0,
                    metadata: Default::default(),
                },
            ],
            edges: vec![],
            grants: vec![
                AclGrant {
                    node_id: "ev_witnessed".into(),
                    scope: AclScope::Npc("faendal".into()),
                    known_since_game_time: 10.0,
                    certainty: 1.0,
                    distortion_note: None,
                    provenance: Some(EpistemicProvenance::SawFirsthand),
                },
                AclGrant {
                    node_id: "ev_rumor".into(),
                    scope: AclScope::Location("riverwood".into()),
                    known_since_game_time: 11.0,
                    certainty: 0.7,
                    distortion_note: None,
                    provenance: Some(EpistemicProvenance::RumorViaRoad {
                        origin_location: "whiterun".into(),
                        hops: 1,
                        from_location: None,
                    }),
                },
            ],
            reputation: None,
        };
        let rendered = engine.compose(&npc, &knowledge, &scene, "", None);
        assert!(rendered.full_text.contains("content, satisfied"), "qualitative mood must appear in prompt");
        assert!(!rendered.full_text.contains("78%"), "raw mood percentage must NOT appear");
        assert!(rendered.full_text.contains("- [FACT] [event] A Lovely Letter"));
        assert!(rendered.full_text.contains("- [RUMOR] [event] Whiterun Jailbreak"));
    }

    #[test]
    fn m54_1_zero_player_word_protagonist_name_and_stage_direction_stripper() {
        let engine = PromptTemplateEngine::default();
        let npc = NpcProfile {
            id: "0x000C247E".into(),
            name: "Gerda".into(),
            race: "Nord".into(),
            gender: "Female".into(),
            current_location: "whiterun".into(),
            factions: vec![],
            traits: vec!["hardworking".into()],
            base_lore: "Housekeeper in Dragonsreach.".into(),
            player_relationship: 12.0,
            capabilities: vec![],
            voice_profile: None,
            backstory: String::new(),
            motivations: vec![],
            values_and_taboos: vec![],
            speech_style: "Direct and weary.".into(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
            birthsign: None,
            mood_score: 50,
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
            location_id: "whiterun".into(),
            weather: None,
            game_time_hours: 10.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        let rendered = engine.compose_with_protagonist(
            &npc,
            &knowledge,
            &scene,
            "Stay in character.",
            None,
            Some("James"),
        );
        assert!(
            rendered.full_text.contains("Relationship with James: 12.0/100"),
            "rendered prompt must use protagonist name 'James'"
        );
        assert!(
            !rendered.full_text.contains("Relationship with player"),
            "rendered prompt must NOT leak 'Relationship with player'"
        );
        assert!(
            !rendered.full_text.contains("when the player"),
            "rendered prompt must NOT leak 'when the player'"
        );
        assert!(
            !rendered.full_text.contains("{{protagonist_name}}"),
            "all {{protagonist_name}} placeholders must be resolved"
        );

        // Fallback when protagonist_name is None must still avoid 'player'
        let fallback = engine.compose(&npc, &knowledge, &scene, "Stay in character.", None);
        assert!(fallback.full_text.contains("Relationship with this traveler:"));

        // Stage-direction stripper (journal#928, M54-1)
        assert_eq!(
            strip_stage_directions("*sighs heavily* Вот тебе и новости, *хмурится* Джеймс!"),
            "Вот тебе и новости, Джеймс!"
        );
        assert_eq!(
            strip_stage_directions("Никаких ремарок здесь нет."),
            "Никаких ремарок здесь нет."
        );
        assert_eq!(
            strip_stage_directions("*walks away* *shakes head* Хватит врать."),
            "Хватит врать."
        );
        assert_eq!(spoken_npc_name("Whiterun Guard #707B"), "Whiterun Guard");
        assert_eq!(spoken_npc_name("Солдат #E1"), "Солдат");
        assert_eq!(spoken_npc_name("Jarl Balgruuf the Greater"), "Jarl Balgruuf the Greater");
        assert_eq!(
            strip_stage_directions("Эй, Солдат #E1, проверь ворота 0x0003707B!"),
            "Эй, Солдат, проверь ворота!"
        );
        assert_eq!(
            strip_stage_directions("Солдат #0E1D: \"Эй, я не собираюсь создавать проблемы.\""),
            "Эй, я не собираюсь создавать проблемы."
        );
        assert_eq!(
            strip_stage_directions("Ярл Балгруф: «Что здесь происходит?»"),
            "Что здесь происходит?"
        );
    }
}
