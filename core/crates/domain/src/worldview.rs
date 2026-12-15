use crate::contract::ContractSpec;
use crate::model::{AclGrant, AclScope, EntityId, GraphDelta, GraphNode, NodeKind, NpcProfile, SubgraphView};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Canonical `GraphNode::label` for synthesized subjective NPC worldview stances (journal#104, journal#187).
pub const WORLDVIEW_NODE_LABEL: &str = "worldview_opinion";

/// Configuration for lazy/prioritized asynchronous worldview synthesis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldviewSynthesisConfig {
    /// Minimum event significance (0.0..=1.0) required to trigger background synthesis.
    pub min_significance: f32,
    /// Maximum undigested events synthesized per NPC per tick (bounds token cost).
    pub max_events_per_tick: usize,
    /// Maximum player distance (meters) in `LivePerceptionStore` for emitting ambient self-talk.
    pub ambient_proximity_meters: f32,
}

impl Default for WorldviewSynthesisConfig {
    fn default() -> Self {
        Self {
            min_significance: 0.5,
            max_events_per_tick: 2,
            ambient_proximity_meters: 25.0,
        }
    }
}

/// An NPC's synthesized subjective opinion about a witnessed or rumored `WorldEvent`,
/// plus an optional unaddressed ambient monologue line ("thoughts spoken aloud into the world", journal#187).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldviewOpinion {
    pub event_id: EntityId,
    pub npc_id: EntityId,
    pub stance_summary: String,
    pub sentiment: String,
    #[serde(default)]
    pub spoken_thought: Option<String>,
    /// Optional LLM-generated Telltale-style HUD notice if this event shaped the NPC's memory
    /// of the player or world (journal#319).
    #[serde(default)]
    pub hud_memory_notice: Option<String>,
    pub game_time: f64,
}

/// Returns all `worldview_opinion` nodes already stored in `knowledge`.
pub fn extract_worldview_opinions(knowledge: &SubgraphView) -> Vec<GraphNode> {
    knowledge
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::PersonalFact && n.label == WORLDVIEW_NODE_LABEL)
        .cloned()
        .collect()
}

/// Finds `NodeKind::Event` nodes visible in `knowledge` (strictly respecting per-NPC ACL)
/// that have NOT yet been synthesized into a `worldview_opinion` on the current DAG branch.
/// Returns `(undigested_to_process, already_digested_event_ids)`.
pub fn find_undigested_events(
    knowledge: &SubgraphView,
    max_count: usize,
) -> (Vec<GraphNode>, Vec<EntityId>) {
    let digested: HashSet<String> = knowledge
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::PersonalFact && n.label == WORLDVIEW_NODE_LABEL)
        .filter_map(|n| n.metadata.get("source_event_id").and_then(|v| v.as_str()).map(|s| s.to_string()))
        .collect();

    let mut undigested = Vec::new();
    let mut skipped_digested = Vec::new();

    for node in &knowledge.nodes {
        if node.kind != NodeKind::Event {
            continue;
        }
        // Skip internal dialogue transcript nodes; synthesize world events & rumors only.
        if matches!(
            node.label.as_str(),
            "dialogue_turn" | "proactive_callback_turn" | "radiant_banter"
        ) {
            continue;
        }
        if digested.contains(&node.id) {
            skipped_digested.push(node.id.clone());
        } else {
            undigested.push(node.clone());
        }
    }

    // Prioritize newest events first
    undigested.sort_by(|a, b| b.game_time.total_cmp(&a.game_time));
    undigested.truncate(max_count.max(1));
    (undigested, skipped_digested)
}

/// Builds the focused background prompt `(system_directives, user_message)` for synthesizing
/// an NPC's subjective opinion + optional unaddressed spoken thought about `event`.
pub fn build_worldview_synthesis_prompt(npc: &NpcProfile, event: &GraphNode) -> (String, String) {
    let system_directives = concat!(
        "You are forming an internal, subjective personal impression of a world event strictly from this character's perspective (lore, factions, motivations, values). ",
        "Respond ONLY with compact JSON: ",
        "{\"stance\":\"<1-2 sentence private opinion naming the concrete event, settlement, or person>\",",
        "\"sentiment\":\"positive|negative|mixed|uneasy\",",
        "\"spoken_thought\":\"<null in ~75% of cases (silent reflection); ONLY if truly moved to mutter aloud, 1 concrete remark that names the specific place/person/event>\",",
        "\"hud_memory_notice\":\"<optional short 1-sentence Telltale-style HUD notice if this changes how you view the player, or null>\"}. ",
        "STRICT RULES: ",
        "1. ALWAYS name the concrete event, hold/settlement, or person from the Event summary (e.g. 'Слухи из Морфала...', 'В Вайтране опять...'). ",
        "2. NEVER write vague generic doom filler like 'опасность нарастает', 'надеюсь, это не приведёт к хаосу/беде/войне', 'надо быть готовым к худшему', 'hope everything turns out fine', or 'danger is growing'. ",
        "3. Internal thoughts are SILENT by default — prefer \"spoken_thought\":null unless the character has a vivid, grounded, everyday/in-character remark (dry humor, work, gossip, curiosity). ",
        "4. No markdown fences, no asterisks, no stage directions. If spoken_thought is provided, it must NOT address the player."
    )
    .to_string();

    let factions = if npc.factions.is_empty() {
        "none".to_string()
    } else {
        npc.factions.join(", ")
    };
    let motivations = if npc.motivations.is_empty() {
        "survive and protect home".to_string()
    } else {
        npc.motivations.join("; ")
    };
    let user_message = format!(
        "Character: {} ({} {}, factions: [{}], motivations: [{}]).\nEvent [{}]: {}\nForm your concrete, event-grounded personal impression. Keep spoken_thought null unless you have a specific, non-generic remark naming what actually happened.",
        npc.name, npc.race, npc.gender, factions, motivations, event.label, event.summary
    );
    (system_directives, user_message)
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawWorldviewJson {
    pub stance: Option<String>,
    pub sentiment: Option<String>,
    pub spoken_thought: Option<String>,
    pub hud_memory_notice: Option<String>,
}

impl ContractSpec for RawWorldviewJson {
    fn contract_name() -> &'static str {
        "worldview_opinion"
    }

    fn schema_description() -> &'static str {
        r#"{"stance":"<1-2 sentence concrete private opinion naming the event/hold/person>","sentiment":"positive|negative|mixed|uneasy","spoken_thought":"<null by default; or 1 concrete grounded remark naming the event/place>","hud_memory_notice":"<optional short Telltale HUD notice, or null>"}"#
    }

    fn json_example() -> &'static str {
        r#"{"stance":"The silver caravan delay near Markarth means smiths in Whiterun will pay double for ingots this week.","sentiment":"mixed","spoken_thought":null,"hud_memory_notice":null}"#
    }

    fn validate(&self) -> Result<(), String> {
        let stance = self.stance.as_deref().map(str::trim).unwrap_or("");
        if stance.is_empty() {
            return Err("stance must be a non-empty string".into());
        }
        if let Some(ref sent) = self.sentiment {
            let norm = sent.trim().to_ascii_lowercase();
            if !matches!(norm.as_str(), "positive" | "negative" | "mixed" | "uneasy") {
                return Err(format!(
                    "sentiment '{}' must be one of: positive, negative, mixed, uneasy",
                    sent
                ));
            }
        }
        Ok(())
    }
}

/// Returns `true` if `text` is vague generic doom-filler (M36-1, journal#661, journal#664)
/// or contains no alphanumeric speech, so small local models cannot spam repetitive
/// ungrounded alarmist mutters aloud.
pub fn is_generic_doom_filler(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_alphanumeric()) {
        return true;
    }
    let norm = trimmed.to_lowercase().replace('ё', "е");
    const BANNED_PATTERNS: &[&str] = &[
        "надеюсь, это не приведет",
        "надеюсь это не приведет",
        "надеюсь, это сообщение не приведет",
        "надеюсь, эта кризисная ситуация не приведет",
        "не приведет к хаосу",
        "не приведет к войне",
        "не приведет к беде",
        "не приведет к концу",
        "не конец всего",
        "опасность нарастает",
        "надо быть готовым",
        "нужно быть готовым",
        "быть готовым к худшему",
        "пока хаос не поглотил",
        "надеюсь, все будет хорошо",
        "надеюсь, все закончится хорошо",
        "надеюсь все будет хорошо",
        "hope this doesn't lead to chaos",
        "hope this does not lead to chaos",
        "hope this isn't the end",
        "hope everything turns out",
        "danger is growing",
        "prepare for the worst",
        "ready for the worst",
    ];
    BANNED_PATTERNS.iter().any(|pat| norm.contains(pat))
}

/// Converts a contract-validated `RawWorldviewJson` into a `WorldviewOpinion`.
pub fn raw_worldview_to_opinion(
    npc: &NpcProfile,
    event: &GraphNode,
    parsed: RawWorldviewJson,
    game_time: f64,
) -> WorldviewOpinion {
    let stance = parsed
        .stance
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{} reflects on '{}'.", npc.name, event.summary));
    let sentiment = parsed
        .sentiment
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "mixed".to_string());
    let spoken_thought = parsed
        .spoken_thought
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null") && !is_generic_doom_filler(s));
    let hud_memory_notice = parsed
        .hud_memory_notice
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null"));
    WorldviewOpinion {
        event_id: event.id.clone(),
        npc_id: npc.id.clone(),
        stance_summary: stance,
        sentiment,
        spoken_thought,
        hud_memory_notice,
        game_time,
    }
}

/// Parses an LLM reply into a `WorldviewOpinion`, falling back to `RuleBasedWorldviewSynthesizer`
/// when running with deterministic mocks or non-JSON replies.
pub fn parse_worldview_llm_output(
    npc: &NpcProfile,
    event: &GraphNode,
    raw_reply: &str,
    game_time: f64,
) -> WorldviewOpinion {
    let trimmed = raw_reply
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    if let Ok(parsed) = serde_json::from_str::<RawWorldviewJson>(trimmed)
        && let Some(stance) = parsed.stance.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    {
        let sentiment = parsed
            .sentiment
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "mixed".to_string());
        let spoken_thought = parsed
            .spoken_thought
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null") && !is_generic_doom_filler(s));
        let hud_memory_notice = parsed
            .hud_memory_notice
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null"));
        return WorldviewOpinion {
            event_id: event.id.clone(),
            npc_id: npc.id.clone(),
            stance_summary: stance,
            sentiment,
            spoken_thought,
            hud_memory_notice,
            game_time,
        };
    }

    RuleBasedWorldviewSynthesizer::synthesize(npc, event, game_time)
}

/// Deterministic zero-key fallback synthesizer that produces faction-divergent stances and
/// natural ambient self-talk lines for tests and offline runs.
pub struct RuleBasedWorldviewSynthesizer;

impl RuleBasedWorldviewSynthesizer {
    pub fn synthesize(npc: &NpcProfile, event: &GraphNode, game_time: f64) -> WorldviewOpinion {
        let lower_sum = event.summary.to_ascii_lowercase();
        let lower_label = event.label.to_ascii_lowercase();
        let is_stormcloak = npc.factions.iter().any(|f| f == "stormcloaks");
        let is_imperial = npc.factions.iter().any(|f| f == "imperial_legion");

        let (stance_summary, sentiment, spoken_thought) = if lower_label.contains("civil_war")
            || lower_sum.contains("stormcloak")
            || lower_sum.contains("ulfric")
        {
            if is_stormcloak {
                (
                    format!(
                        "{} sees '{}' as a rallying sign that Skyrim will soon throw off Imperial chains.",
                        npc.name, event.summary
                    ),
                    "positive".to_string(),
                    Some("By Talos, the tide is finally turning for Skyrim...".to_string()),
                )
            } else if is_imperial {
                (
                    format!(
                        "{} views '{}' with grave alarm — rebellion only weakens the Empire against the Thalmor.",
                        npc.name, event.summary
                    ),
                    "negative".to_string(),
                    Some("Damn it... more bloodshed tearing this province apart.".to_string()),
                )
            } else {
                (
                    format!(
                        "{} worries that '{}' will bring soldiers and trouble to ordinary folk.",
                        npc.name, event.summary
                    ),
                    "uneasy".to_string(),
                    Some("Wish the jarls would settle their war before it reaches our doorstep...".to_string()),
                )
            }
        } else if lower_label.contains("dragon") || lower_sum.contains("dragon") {
            if is_stormcloak {
                (
                    format!(
                        "{} takes '{}' as proof that the old Nord legends are awakening in Skyrim.",
                        npc.name, event.summary
                    ),
                    "mixed".to_string(),
                    Some("Dragons returning, and someone actually brought one down... strange times.".to_string()),
                )
            } else if is_imperial {
                (
                    format!(
                        "{} considers '{}' an urgent strategic crisis that demands Imperial discipline.",
                        npc.name, event.summary
                    ),
                    "uneasy".to_string(),
                    Some("If dragons are truly back, the Legion is going to need every blade we have.".to_string()),
                )
            } else {
                (
                    format!(
                        "{} is shaken yet relieved to hear '{}'.",
                        npc.name, event.summary
                    ),
                    "mixed".to_string(),
                    Some("A dragon slain... never thought I'd live to see the songs come true.".to_string()),
                )
            }
        } else {
            (
                format!(
                    "{} reflects quietly on '{}' in {}.",
                    npc.name, event.summary, npc.current_location
                ),
                "mixed".to_string(),
                None,
            )
        };

        WorldviewOpinion {
            event_id: event.id.clone(),
            npc_id: npc.id.clone(),
            stance_summary,
            sentiment,
            spoken_thought,
            hud_memory_notice: None,
            game_time,
        }
    }
}

/// Converts a `WorldviewOpinion` into Save-DAG `GraphDelta`s scoped strictly to `AclScope::Npc(npc_id)`
/// (respecting `P-4` Gatekeeper ACL ceiling — never leaks to other NPCs or locations).
pub fn worldview_opinion_to_deltas(opinion: &WorldviewOpinion) -> Vec<GraphDelta> {
    let node_id = format!("wv_{}", Uuid::new_v4().simple());
    let mut metadata = HashMap::new();
    metadata.insert(
        "source_event_id".into(),
        serde_json::Value::String(opinion.event_id.clone()),
    );
    metadata.insert(
        "sentiment".into(),
        serde_json::Value::String(opinion.sentiment.clone()),
    );
    if let Some(ref thought) = opinion.spoken_thought {
        metadata.insert(
            "spoken_thought".into(),
            serde_json::Value::String(thought.clone()),
        );
    }
    if let Some(ref notice) = opinion.hud_memory_notice {
        metadata.insert(
            "hud_memory_notice".into(),
            serde_json::Value::String(notice.clone()),
        );
    }

    vec![
        GraphDelta::UpsertNode(GraphNode {
            id: node_id.clone(),
            kind: NodeKind::PersonalFact,
            label: WORLDVIEW_NODE_LABEL.into(),
            summary: format!("[{}] {}", opinion.sentiment, opinion.stance_summary),
            game_time: opinion.game_time,
            metadata,
        }),
        GraphDelta::GrantAcl(AclGrant {
            node_id,
            scope: AclScope::Npc(opinion.npc_id.clone()),
            known_since_game_time: opinion.game_time,
            certainty: 1.0,
            distortion_note: None,
            provenance: Some(crate::EpistemicProvenance::SawFirsthand),
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_npc(id: &str, name: &str, faction: &str) -> NpcProfile {
        NpcProfile {
            id: id.into(),
            name: name.into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "riverwood".into(),
            factions: vec![faction.into()],
            traits: vec!["loyal".into()],
            base_lore: format!("{name} of Riverwood"),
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
        }
    }

    #[test]
    fn worldview_synthesizer_produces_divergent_faction_stances_and_deduplicates() {
        let ralof = make_npc("ralof", "Ralof", "stormcloaks");
        let hadvar = make_npc("hadvar", "Hadvar", "imperial_legion");
        let ev = GraphNode {
            id: "ev_cw_1".into(),
            kind: NodeKind::Event,
            label: "civil_war_rebellion".into(),
            summary: "The player swore the Stormcloak oath to Ulfric Stormcloak!".into(),
            game_time: 12.0,
            metadata: HashMap::new(),
        };

        let op_ralof = RuleBasedWorldviewSynthesizer::synthesize(&ralof, &ev, 12.5);
        let op_hadvar = RuleBasedWorldviewSynthesizer::synthesize(&hadvar, &ev, 12.5);
        assert_eq!(op_ralof.sentiment, "positive");
        assert_eq!(op_hadvar.sentiment, "negative");
        assert!(op_ralof.spoken_thought.is_some());
        assert!(op_hadvar.spoken_thought.is_some());
        assert_ne!(op_ralof.stance_summary, op_hadvar.stance_summary);

        // Parse structured JSON LLM output
        let parsed = parse_worldview_llm_output(
            &ralof,
            &ev,
            r#"{"stance":"A bold blow for free Skyrim.","sentiment":"positive","spoken_thought":"Talos guide us."}"#,
            12.5,
        );
        assert_eq!(parsed.stance_summary, "A bold blow for free Skyrim.");
        assert_eq!(parsed.spoken_thought.as_deref(), Some("Talos guide us."));

        // Deduplication check
        let deltas = worldview_opinion_to_deltas(&op_ralof);
        let wv_node = match &deltas[0] {
            GraphDelta::UpsertNode(n) => n.clone(),
            _ => panic!("expected UpsertNode"),
        };
        let view = SubgraphView {
            commit_id: "c1".into(),
            viewed_as_npc: Some("ralof".into()),
            npc_profile: Some(ralof),
            nodes: vec![ev, wv_node],
            edges: vec![],
            grants: vec![],
            reputation: None,
        };
        let (undigested, skipped) = find_undigested_events(&view, 4);
        assert!(undigested.is_empty());
        assert_eq!(skipped, vec!["ev_cw_1".to_string()]);
    }

    #[test]
    fn m36_1_worldview_prompt_mandates_concrete_grounding_and_suppresses_generic_doom_filler() {
        let belethor = make_npc("belethor", "Belethor", "whiterun_merchants");
        let ev = GraphNode {
            id: "ev_morthal_1".into(),
            kind: NodeKind::Event,
            label: "world_rumor".into(),
            summary: "Strange fires were spotted in the Morthal marshes last night.".into(),
            game_time: 24.0,
            metadata: HashMap::new(),
        };

        // 1. Prompt mandates concrete event grounding and silent-by-default spoken_thought.
        let (sys, usr) = build_worldview_synthesis_prompt(&belethor, &ev);
        assert!(sys.contains("spoken_thought\":null"), "prompt should prefer null spoken_thought");
        assert!(sys.contains("опасность нарастает"), "prompt should explicitly ban vague doom filler");
        assert!(usr.contains("Morthal marshes"), "user prompt should include concrete event summary");
        assert!(RawWorldviewJson::json_example().contains("\"spoken_thought\":null"));

        // 2. Generic Russian/English doom filler is suppressed to None.
        for filler in [
            "Надеюсь, это не приведет к хаосу.",
            "Опасность нарастает.",
            "Надо быть готовым к худшему.",
            "Надеюсь, это не конец всего.",
            "Danger is growing every day.",
            "...",
        ] {
            assert!(is_generic_doom_filler(filler), "expected filler to be suppressed: {filler}");
            let op = raw_worldview_to_opinion(
                &belethor,
                &ev,
                RawWorldviewJson {
                    stance: Some("Fires in the Morthal marshes could slow alchemy shipments.".into()),
                    sentiment: Some("mixed".into()),
                    spoken_thought: Some(filler.into()),
                    hud_memory_notice: None,
                },
                24.5,
            );
            assert!(
                op.spoken_thought.is_none(),
                "generic doom filler '{filler}' must be suppressed to None"
            );
        }

        // 3. Concrete, event-grounded remark passes through cleanly.
        let grounded = raw_worldview_to_opinion(
            &belethor,
            &ev,
            RawWorldviewJson {
                stance: Some("Fires in the Morthal marshes could raise deathbell prices.".into()),
                sentiment: Some("mixed".into()),
                spoken_thought: Some("Слышал про пожары на болотах Морфала — цены на алхимию точно подскочат.".into()),
                hud_memory_notice: None,
            },
            24.5,
        );
        assert!(grounded.spoken_thought.is_some());

        // 4. Routine rule-based fallback stays silent by default.
        let routine = RuleBasedWorldviewSynthesizer::synthesize(&belethor, &ev, 24.5);
        assert!(routine.spoken_thought.is_none());
    }
}
