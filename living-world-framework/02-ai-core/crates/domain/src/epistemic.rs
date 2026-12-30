//! Game-agnostic multi-tag epistemic perception of player speech (Milestone 56 / journal#996).
//!
//! Instead of treating player speech as a flat string or presuming hostility by default,
//! every hearing NPC evaluates what the player said into multiple overlapping epistemic tags
//! (`news`, `rumor`, `eyewitness_report`, `warning`, `unverified_claim`, `corroborated`,
//! `contradicted`, `gossip`, `request`, `greeting`, `threat`, `truth`, `falsehood`) grounded
//! in the NPC's own ACL-filtered Knowledge Graph (`INV-1`), social role, and relationship trust.
//!
//! Zero extra LLM latency on the hot path: deterministic, bilingual (EN + RU), and portable
//! across any game world (`P-1`).

use crate::model::{NodeKind, NpcProfile, SubgraphView};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Multi-label epistemic & social classification tags attached to an incoming player utterance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicTag {
    News,
    Rumor,
    EyewitnessReport,
    UnverifiedClaim,
    Corroborated,
    Contradicted,
    Warning,
    Gossip,
    Request,
    Greeting,
    Threat,
    Truth,
    Falsehood,
}

impl EpistemicTag {
    pub fn as_str(self) -> &'static str {
        match self {
            EpistemicTag::News => "news",
            EpistemicTag::Rumor => "rumor",
            EpistemicTag::EyewitnessReport => "eyewitness_report",
            EpistemicTag::UnverifiedClaim => "unverified_claim",
            EpistemicTag::Corroborated => "corroborated",
            EpistemicTag::Contradicted => "contradicted",
            EpistemicTag::Warning => "warning",
            EpistemicTag::Gossip => "gossip",
            EpistemicTag::Request => "request",
            EpistemicTag::Greeting => "greeting",
            EpistemicTag::Threat => "threat",
            EpistemicTag::Truth => "truth",
            EpistemicTag::Falsehood => "falsehood",
        }
    }
}

/// Result of an NPC's per-turn epistemic evaluation of player speech.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpistemicAssessment {
    pub tags: Vec<EpistemicTag>,
    /// Subjective certainty in `[0.0, 1.0]` from this NPC's point of view.
    pub certainty: f32,
    /// Node IDs in the NPC's own ACL-filtered KG that corroborate the player's testimony.
    pub corroborating_node_ids: Vec<String>,
    /// Node IDs in the NPC's own ACL-filtered KG that appear to contradict the claim.
    pub contradicting_node_ids: Vec<String>,
    /// Short human-readable explanation for audit logs and prompt grounding.
    pub rationale: String,
}

impl EpistemicAssessment {
    pub fn has_tag(&self, tag: EpistemicTag) -> bool {
        self.tags.contains(&tag)
    }

    pub fn tag_strings(&self) -> Vec<String> {
        self.tags.iter().map(|t| t.as_str().to_string()).collect()
    }

    /// True when the utterance carries informational/social testimony worth persisting as a
    /// tagged epistemic node in the NPC's Knowledge Graph (never persists bare greetings).
    pub fn is_testimony_worthy(&self) -> bool {
        self.has_tag(EpistemicTag::News)
            || self.has_tag(EpistemicTag::Warning)
            || self.has_tag(EpistemicTag::EyewitnessReport)
            || self.has_tag(EpistemicTag::Rumor)
            || self.has_tag(EpistemicTag::Gossip)
    }

    /// Concise structured directive injected into `state_augmentation` so the NPC reacts
    /// naturally according to their multi-tag epistemic stance (neutral default, never hostile
    /// unless `threat` is present).
    pub fn to_prompt_block(&self) -> String {
        let tag_list = self.tag_strings().join(", ");
        let pct = (self.certainty.clamp(0.0, 1.0) * 100.0).round() as u32;
        let stance_hint = if self.has_tag(EpistemicTag::Threat) {
            "Explicit hostile threat detected — react defensively in-character."
        } else if self.has_tag(EpistemicTag::Corroborated) {
            "Matches knowledge already in your memory — acknowledge or corroborate naturally in-character."
        } else if self.has_tag(EpistemicTag::News) || self.has_tag(EpistemicTag::Warning) {
            "Informational news/warning from a speaker (NOT a crime or hostility) — react naturally with concern, curiosity, or pragmatic follow-up."
        } else if self.has_tag(EpistemicTag::Rumor) || self.has_tag(EpistemicTag::Gossip) {
            "Social rumor/gossip — weigh it by your trust and personality without robotic fact-checking."
        } else {
            "Ordinary social conversation — respond naturally in-character."
        };
        format!(
            "[PLAYER SPEECH EPISTEMIC TAGS: {tag_list} | certainty={pct}% | corroborated_nodes={}] {stance_hint} ({})",
            self.corroborating_node_ids.len(),
            self.rationale
        )
    }
}

fn push_unique(tags: &mut Vec<EpistemicTag>, tag: EpistemicTag) {
    if !tags.contains(&tag) {
        tags.push(tag);
    }
}

/// Extracts significant lowercase content tokens (>= 4 chars, stripping punctuation) for
/// deterministic cross-checking against the NPC's own ACL-filtered KG (`INV-1`).
fn extract_significant_tokens(text: &str) -> HashSet<String> {
    const STOP_WORDS: &[&str] = &[
        "this", "that", "with", "from", "have", "were", "they", "them", "just", "here", "there",
        "about", "would", "could", "should", "what", "when", "where", "which", "your", "into",
        "меня", "тебя", "тебе", "себя", "него", "было", "были", "быть", "есть", "этот", "этого",
        "этой", "этом", "очень", "просто", "только", "сейчас", "прямо", "если", "чтобы", "когда",
        "потом", "здесь", "рядом", "вообще", "знаю", "сказал", "говорил", "пришел", "пришёл",
        "nearby", "speech", "public", "crowd", "shout",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .map(|w| w.to_lowercase())
        .filter(|w| w.chars().count() >= 4 && !STOP_WORDS.contains(&w.as_str()))
        .collect()
}

/// Strips internal framing prefixes like `[Nearby speech]: ` before classifying.
fn strip_framing_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("[Nearby speech]:") {
        return rest.trim();
    }
    if let Some(rest) = trimmed.strip_prefix("[Public crowd shout nearby]:") {
        return rest.trim();
    }
    trimmed
}

/// Classifies an incoming player utterance into multiple overlapping `EpistemicTag`s grounded in
/// the hearing NPC's own ACL-filtered Knowledge Graph (`INV-1`), social role, and trust score.
pub fn classify_player_utterance(
    raw_text: &str,
    npc: &NpcProfile,
    kg_view: &SubgraphView,
    is_authority: bool,
) -> EpistemicAssessment {
    let text = strip_framing_prefix(raw_text);
    let lower = text.to_lowercase();
    let mut tags: Vec<EpistemicTag> = Vec::new();
    let mut rationale_parts: Vec<&str> = Vec::new();

    let is_eyewitness = [
        "своими глазами",
        "я видел",
        "я видела",
        "на нас напал",
        "мы сбежали",
        "удалось сбежать",
        "спаслись",
        "i saw",
        "with my own eyes",
        "attacked us",
        "we escaped",
        "i witnessed",
    ]
    .iter()
    .any(|p| lower.contains(p));

    let is_warning_or_event = [
        "дракон",
        "dragon",
        "напал",
        "нападение",
        "attack",
        "испепел",
        "сжёг",
        "сожгли",
        "burned",
        "разбойник",
        "бандит",
        "bandit",
        "опасн",
        "danger",
        "тревог",
        "warning",
        "убили",
        "murder",
        "война",
        "war",
        "хелген",
        "helgen",
        "хелкин",
        "вампир",
        "vampire",
        "некромант",
        "necromancer",
        "аномал",
        "anomaly",
        "мутант",
        "mutant",
    ]
    .iter()
    .any(|p| lower.contains(p));

    let is_gossip_cue = [
        "говорят",
        "ходят слухи",
        "слышал",
        "слышала",
        "поговаривают",
        "болтают",
        "they say",
        "rumor",
        "i heard",
        "word is",
        "gossip",
    ]
    .iter()
    .any(|p| lower.contains(p));

    let is_explicit_threat = [
        "я тебя убью",
        "убью тебя",
        "прирежу",
        "перережу",
        "смерть ярлу",
        "убью ярла",
        "сожгу город",
        "i will kill you",
        "i'll kill you",
        "cut your throat",
        "kill the jarl",
        "burn this town",
    ]
    .iter()
    .any(|p| lower.contains(p));

    let is_request = [
        "помоги",
        "нужна работа",
        "готов браться",
        "дай ",
        "дайте ",
        "прошу",
        "можно ",
        "help me",
        "need work",
        "give me",
        "please",
        "could you",
    ]
    .iter()
    .any(|p| lower.contains(p));

    let is_greeting = text.chars().count() <= 80
        && [
            "привет",
            "здравствуй",
            "добрый день",
            "доброе утро",
            "моё почтение",
            "мое почтение",
            "hello",
            "greetings",
            "good day",
        ]
        .iter()
        .any(|p| lower.contains(p));

    // 1. Explicit threat (strict — never triggered by warnings/news)
    if is_explicit_threat {
        push_unique(&mut tags, EpistemicTag::Threat);
        rationale_parts.push("explicit violent threat");
    }

    // 2. Informational / news / eyewitness / warning / rumor / gossip (neutral default)
    let is_jarl_or_leader = is_authority
        || npc.name.to_lowercase().contains("jarl")
        || npc.name.to_lowercase().contains("ярл")
        || npc.name.to_lowercase().contains("guard")
        || npc.name.to_lowercase().contains("страж")
        || npc.name.to_lowercase().contains("steward")
        || npc.name.to_lowercase().contains("commander");

    if is_eyewitness {
        push_unique(&mut tags, EpistemicTag::News);
        push_unique(&mut tags, EpistemicTag::EyewitnessReport);
        rationale_parts.push("firsthand eyewitness testimony");
    }
    if is_warning_or_event {
        push_unique(&mut tags, EpistemicTag::News);
        push_unique(&mut tags, EpistemicTag::Warning);
        rationale_parts.push("world-event/threat warning");
    }
    if is_gossip_cue {
        push_unique(&mut tags, EpistemicTag::Rumor);
        push_unique(&mut tags, EpistemicTag::Gossip);
        rationale_parts.push("hearsay/gossip framing");
    }
    if is_request {
        push_unique(&mut tags, EpistemicTag::Request);
    }
    if is_greeting && !is_warning_or_event && !is_eyewitness && !is_gossip_cue {
        push_unique(&mut tags, EpistemicTag::Greeting);
    }

    // Casual townsfolk receiving unprompted news also treat it as shareable rumor/gossip
    if !is_jarl_or_leader
        && (is_warning_or_event || is_eyewitness)
        && !tags.contains(&EpistemicTag::Rumor)
    {
        push_unique(&mut tags, EpistemicTag::Rumor);
    }

    // 3. Cross-check against THIS NPC's own ACL-filtered KG (`INV-1`)
    let utterance_tokens = extract_significant_tokens(text);
    let mut corroborating_node_ids: Vec<String> = Vec::new();
    let contradicting_node_ids: Vec<String> = Vec::new();

    if !utterance_tokens.is_empty() {
        for node in &kg_view.nodes {
            if !matches!(
                node.kind,
                NodeKind::Event | NodeKind::Gossip | NodeKind::PersonalFact | NodeKind::Lore
            ) {
                continue;
            }
            let node_tokens = extract_significant_tokens(&format!("{} {}", node.label, node.summary));
            let overlap = utterance_tokens.intersection(&node_tokens).count();
            // Require >= 2 overlapping content tokens (or >= 1 if utterance is very short)
            let min_overlap = if utterance_tokens.len() <= 2 { 1 } else { 2 };
            if overlap >= min_overlap {
                corroborating_node_ids.push(node.id.clone());
            }
        }
    }

    // 4. Subjective certainty & epistemic verification tags (KG + Trust + Role)
    let mut certainty: f32 = if !corroborating_node_ids.is_empty() {
        0.78
    } else if is_eyewitness {
        0.55
    } else if is_warning_or_event {
        0.50
    } else if is_gossip_cue {
        0.38
    } else {
        0.50
    };

    // Modulate by player relationship (-100..+100)
    if npc.player_relationship >= 25.0 {
        certainty += 0.15;
    } else if npc.player_relationship <= -15.0 {
        certainty -= 0.18;
    }
    if is_jarl_or_leader && is_warning_or_event {
        certainty += 0.05;
    }
    certainty = certainty.clamp(0.10, 0.98);

    let has_informational = tags.iter().any(|t| {
        matches!(
            t,
            EpistemicTag::News
                | EpistemicTag::Rumor
                | EpistemicTag::EyewitnessReport
                | EpistemicTag::Warning
                | EpistemicTag::Gossip
        )
    });

    if has_informational {
        if !corroborating_node_ids.is_empty() {
            push_unique(&mut tags, EpistemicTag::Corroborated);
            if certainty >= 0.75 {
                push_unique(&mut tags, EpistemicTag::Truth);
            }
            rationale_parts.push("corroborated by NPC's own KG");
        } else {
            push_unique(&mut tags, EpistemicTag::UnverifiedClaim);
            if npc.player_relationship <= -15.0 {
                push_unique(&mut tags, EpistemicTag::Rumor);
                rationale_parts.push("low trust -> treated as unverified rumor");
            } else {
                rationale_parts.push("new testimony not yet in NPC KG");
            }
        }
    }

    // Neutral fallback for ordinary non-empty speech
    if tags.is_empty() {
        push_unique(&mut tags, EpistemicTag::News);
        push_unique(&mut tags, EpistemicTag::UnverifiedClaim);
        rationale_parts.push("general informational statement");
    }

    let rationale = if rationale_parts.is_empty() {
        "neutral social speech".to_string()
    } else {
        rationale_parts.join("; ")
    };

    EpistemicAssessment {
        tags,
        certainty,
        corroborating_node_ids,
        contradicting_node_ids,
        rationale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EpistemicProvenance, GraphNode, NodeKind};

    fn sample_npc(name: &str, rel: f32) -> NpcProfile {
        NpcProfile {
            id: "0x0001A677".into(),
            name: name.into(),
            race: "Nord".into(),
            gender: "Male".into(),
            factions: vec![],
            traits: vec![],
            current_location: "whiterun".into(),
            base_lore: String::new(),
            player_relationship: rel,
            capabilities: vec![],
            voice_profile: None,
            backstory: String::new(),
            motivations: vec![],
            knowledge_boundaries: vec![],
            birthsign: None,
            mood_score: 50,
            is_dead: false,
            values_and_taboos: vec![],
            speech_style: String::new(),
            social_links: vec![],
            quest_archetypes: vec![],
        }
    }

    fn empty_view(npc_id: &str) -> SubgraphView {
        SubgraphView {
            commit_id: "c0".into(),
            viewed_as_npc: Some(npc_id.into()),
            npc_profile: None,
            nodes: vec![],
            edges: vec![],
            grants: vec![],
            reputation: None,
        }
    }

    #[test]
    fn m56_1_helgen_dragon_report_to_authority_is_news_eyewitness_warning_not_threat() {
        let jarl = sample_npc("Jarl Balgruuf the Greater", 0.0);
        let view = empty_view(&jarl.id);
        let text = "[Nearby speech]: Я видел своими глазами, как дракон испепелил Хелген, и мы с Ралофом спаслись!";
        let res = classify_player_utterance(text, &jarl, &view, true);

        assert!(res.has_tag(EpistemicTag::News));
        assert!(res.has_tag(EpistemicTag::EyewitnessReport));
        assert!(res.has_tag(EpistemicTag::Warning));
        assert!(res.has_tag(EpistemicTag::UnverifiedClaim));
        assert!(!res.has_tag(EpistemicTag::Threat));
        assert!(!res.has_tag(EpistemicTag::Corroborated));
        assert!(res.to_prompt_block().contains("[PLAYER SPEECH EPISTEMIC TAGS:"));
        assert!(res.to_prompt_block().contains("eyewitness_report"));
    }

    #[test]
    fn m56_1_corroborated_when_npc_kg_already_has_matching_event() {
        let guard = sample_npc("Whiterun Guard", 0.0);
        let mut view = empty_view(&guard.id);
        view.nodes.push(GraphNode {
            id: "ev_helgen_dragon".into(),
            kind: NodeKind::Event,
            label: "Helgen dragon attack".into(),
            summary: "Дракон испепелил Хелген на юге, выжившие бежали в Ривервуд.".into(),
            metadata: std::collections::HashMap::new(),
            game_time: 10.0,
        });
        let text = "Я видел своими глазами, как дракон испепелил Хелген!";
        let res = classify_player_utterance(text, &guard, &view, true);

        assert!(res.has_tag(EpistemicTag::News));
        assert!(res.has_tag(EpistemicTag::Corroborated));
        assert!(res.has_tag(EpistemicTag::Truth));
        assert!(!res.has_tag(EpistemicTag::UnverifiedClaim));
        assert_eq!(res.corroborating_node_ids, vec!["ev_helgen_dragon"]);
        assert!(res.certainty >= 0.78);
    }

    #[test]
    fn m56_1_casual_gossip_to_low_trust_citizen_tagged_rumor_and_gossip() {
        let citizen = sample_npc("Belethor", -25.0);
        let view = empty_view(&citizen.id);
        let res = classify_player_utterance(
            "Говорят, ходят слухи, что торговец обманывает покупателей.",
            &citizen,
            &view,
            false,
        );

        assert!(res.has_tag(EpistemicTag::Rumor));
        assert!(res.has_tag(EpistemicTag::Gossip));
        assert!(res.has_tag(EpistemicTag::UnverifiedClaim));
        assert!(!res.has_tag(EpistemicTag::Threat));
        assert!(res.certainty < 0.35);
    }

    #[test]
    fn m56_1_explicit_violent_threat_tagged_threat() {
        let guard = sample_npc("Whiterun Guard", 0.0);
        let view = empty_view(&guard.id);
        let res = classify_player_utterance("Я тебя убью и сожгу город!", &guard, &view, true);

        assert!(res.has_tag(EpistemicTag::Threat));
    }

    #[test]
    fn m56_1_player_testimony_provenance_roundtrip_and_prompt_description() {
        let prov = EpistemicProvenance::PlayerTestimony {
            tags: vec!["news".into(), "eyewitness_report".into(), "corroborated".into()],
            corroborated: true,
        };
        let json = serde_json::to_string(&prov).unwrap();
        let back: EpistemicProvenance = serde_json::from_str(&json).unwrap();
        assert_eq!(prov, back);
        let desc = prov.describe_for_prompt(0.85);
        assert!(desc.contains("player testimony"));
        assert!(desc.contains("corroborated"));
    }
}
