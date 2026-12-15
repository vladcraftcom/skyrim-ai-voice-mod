use crate::contract::{ContractSpec, execute_with_contract};
use crate::error::DomainResult;
use crate::model::{
    AclGrant, AclScope, EntityId, GraphDelta, GraphNode, NodeKind, NpcProfile, RelationshipDelta,
    SceneContext, SubgraphView,
};
use crate::ports::{DebugCallbackPort, LLMPort, LlmRequest, NoopDebugCallback};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Hard per-turn relationship delta clamp enforced by `MemoryGatekeeper` (P-4 / journal#64).
pub const MAX_TURN_RELATIONSHIP_DELTA: f32 = 10.0;

/// Strictly typed proposals emitted asynchronously by `MemoryExtractorPort` (Scribe).
/// LLMs NEVER commit directly to `KnowledgeGraphPort`; every proposal passes through `MemoryGatekeeper`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MemoryProposal {
    /// A subjective/personal fact remembered by the NPC (promises, secrets, impressions).
    PersonalFact {
        summary: String,
        #[serde(default)]
        subject_id: Option<EntityId>,
        /// 0.0 .. 1.0
        #[serde(default = "default_importance")]
        importance: f32,
        /// Optional scopes requested by an untrusted extractor; Gatekeeper strips anything
        /// outside `Npc(speaker_id)` and `Npc(physical_witness)`.
        #[serde(default)]
        requested_scopes: Vec<AclScope>,
        /// Optional concise Telltale-style HUD notice generated on the fly by AI
        /// (e.g. `"Ralof will remember that you insulted his honor."`, journal#319).
        #[serde(default)]
        hud_memory_notice: Option<String>,
    },
    /// Personal relationship drift toward the player, clamped to `[-10.0, +10.0]` by Gatekeeper.
    RelationshipShift {
        delta: f32,
        reason: String,
        #[serde(default)]
        add_trait: Option<String>,
    },
    /// A piece of personal/social news the NPC may share with trusted peers via gossip or radiant banter.
    GossipCandidate {
        summary: String,
        #[serde(default)]
        subject_id: Option<EntityId>,
        #[serde(default = "default_importance")]
        importance: f32,
        #[serde(default = "default_true")]
        willing_to_share: bool,
        #[serde(default)]
        requested_scopes: Vec<AclScope>,
    },
}

fn default_importance() -> f32 {
    0.5
}

fn default_true() -> bool {
    true
}

/// Input handed to `MemoryExtractorPort` asynchronously after a dialogue turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryExtractionInput {
    pub npc_id: EntityId,
    pub npc_name: String,
    pub speaker_text: String,
    pub npc_reply: String,
    pub scene: SceneContext,
    pub game_time: f64,
}

/// Outbound Port (P-4): Asynchronous Scribe that proposes personal facts, relationship shifts,
/// and gossip candidates from a completed dialogue turn.
#[async_trait]
pub trait MemoryExtractorPort: Send + Sync {
    async fn extract(&self, input: &MemoryExtractionInput) -> DomainResult<Vec<MemoryProposal>>;
}

/// Deterministic zero-LLM default `MemoryExtractorPort` for offline/test/fallback operation.
pub struct RuleBasedMemoryExtractor;

#[async_trait]
impl MemoryExtractorPort for RuleBasedMemoryExtractor {
    async fn extract(&self, input: &MemoryExtractionInput) -> DomainResult<Vec<MemoryProposal>> {
        let lower = input.speaker_text.to_lowercase();
        let mut proposals = Vec::new();

        if lower.contains("promise") || lower.contains("swear") || lower.contains("vow") {
            proposals.push(MemoryProposal::PersonalFact {
                summary: format!(
                    "Player made a promise to {}: \"{}\"",
                    input.npc_name,
                    input.speaker_text.trim()
                ),
                subject_id: Some("player".into()),
                importance: 0.85,
                requested_scopes: vec![],
                hud_memory_notice: Some(format!("{} will remember your promise.", input.npc_name)),
            });
            proposals.push(MemoryProposal::RelationshipShift {
                delta: 4.0,
                reason: "Player made a personal promise".into(),
                add_trait: None,
            });
            proposals.push(MemoryProposal::GossipCandidate {
                summary: format!(
                    "{} heard the player promise: \"{}\"",
                    input.npc_name,
                    input.speaker_text.trim()
                ),
                subject_id: Some("player".into()),
                importance: 0.7,
                willing_to_share: true,
                requested_scopes: vec![],
            });
        } else if lower.contains("secret") || lower.contains("quietly") || lower.contains("whisper")
        {
            proposals.push(MemoryProposal::PersonalFact {
                summary: format!(
                    "Player shared a private secret with {}: \"{}\"",
                    input.npc_name,
                    input.speaker_text.trim()
                ),
                subject_id: Some("player".into()),
                importance: 0.8,
                requested_scopes: vec![],
                hud_memory_notice: Some(format!("{} will keep your secret in mind.", input.npc_name)),
            });
            proposals.push(MemoryProposal::GossipCandidate {
                summary: format!(
                    "Secret confided to {}: \"{}\"",
                    input.npc_name,
                    input.speaker_text.trim()
                ),
                subject_id: Some("player".into()),
                importance: 0.75,
                willing_to_share: false,
                requested_scopes: vec![],
            });
        } else if lower.contains("thank") || lower.contains("help") || lower.contains("friend") {
            proposals.push(MemoryProposal::RelationshipShift {
                delta: 3.0,
                reason: "Warm and helpful conversation".into(),
                add_trait: None,
            });
            proposals.push(MemoryProposal::GossipCandidate {
                summary: format!(
                    "{} spoke warmly about the player in {}",
                    input.npc_name, input.scene.location_id
                ),
                subject_id: Some("player".into()),
                importance: 0.5,
                willing_to_share: true,
                requested_scopes: vec![],
            });
        } else if lower.contains("insult")
            || lower.contains("threat")
            || lower.contains("fool")
            || lower.contains("idiot")
        {
            proposals.push(MemoryProposal::PersonalFact {
                summary: format!(
                    "Player was hostile to {}: \"{}\"",
                    input.npc_name,
                    input.speaker_text.trim()
                ),
                subject_id: Some("player".into()),
                importance: 0.75,
                requested_scopes: vec![],
                hud_memory_notice: Some(format!(
                    "{} will remember that you threatened or insulted them.",
                    input.npc_name
                )),
            });
            proposals.push(MemoryProposal::RelationshipShift {
                delta: -6.0,
                reason: "Player insulted or threatened the NPC".into(),
                add_trait: None,
            });
            proposals.push(MemoryProposal::GossipCandidate {
                summary: format!(
                    "{} complained that the player was rude in {}",
                    input.npc_name, input.scene.location_id
                ),
                subject_id: Some("player".into()),
                importance: 0.65,
                willing_to_share: true,
                requested_scopes: vec![],
            });
        } else if !input.speaker_text.trim().is_empty() {
            proposals.push(MemoryProposal::PersonalFact {
                summary: format!(
                    "Spoke with player in {}: \"{}\"",
                    input.scene.location_id,
                    input.speaker_text.trim()
                ),
                subject_id: Some("player".into()),
                importance: 0.4,
                requested_scopes: vec![],
                hud_memory_notice: None,
            });
        }

        Ok(proposals)
    }
}

/// LLM-powered P-4 Scribe (`MemoryExtractorPort`) that generates on-the-fly custom memories,
/// relationship shifts, and vivid Telltale-style `hud_memory_notice` lines (journal#319).
/// Falls back seamlessly to `RuleBasedMemoryExtractor` when running against mock/non-JSON LLMs.
pub struct LlmMemoryExtractor {
    llm: Arc<dyn LLMPort>,
    language_tracker: Arc<crate::language::LanguageTracker>,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl LlmMemoryExtractor {
    pub fn new(llm: Arc<dyn LLMPort>) -> Self {
        Self {
            llm,
            language_tracker: Arc::new(crate::language::LanguageTracker::default()),
            debug_cb: Arc::new(NoopDebugCallback),
        }
    }

    pub fn with_language_tracker(
        mut self,
        language_tracker: Arc<crate::language::LanguageTracker>,
    ) -> Self {
        self.language_tracker = language_tracker;
        self
    }

    pub fn with_debug_cb(mut self, debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = debug_cb;
        self
    }
}

#[derive(Deserialize)]
struct RawScribeJson {
    #[serde(default)]
    personal_facts: Vec<RawPersonalFact>,
    #[serde(default)]
    relationship_shifts: Vec<RawRelationshipShift>,
    #[serde(default)]
    gossip_candidates: Vec<RawGossipCandidate>,
}

impl ContractSpec for RawScribeJson {
    fn contract_name() -> &'static str {
        "memory_scribe"
    }

    fn schema_description() -> &'static str {
        r#"{"personal_facts":[{"summary":"<1-sentence memory>","subject_id":"player","importance":0.8,"hud_memory_notice":"<optional vivid Telltale notice or null>"}],"relationship_shifts":[{"delta":-6.0,"reason":"<short reason>","add_trait":null}],"gossip_candidates":[{"summary":"<short rumor>","subject_id":"player","importance":0.6,"willing_to_share":true}]}"#
    }

    fn json_example() -> &'static str {
        r#"{"personal_facts":[{"summary":"The player promised to help retrieve Amren's family sword.","subject_id":"player","importance":0.8,"hud_memory_notice":"Amren will remember your promise."}],"relationship_shifts":[{"delta":4.0,"reason":"Offered to help recover family heirloom","add_trait":null}],"gossip_candidates":[]}"#
    }

    fn validate(&self) -> Result<(), String> {
        for rs in &self.relationship_shifts {
            if !rs.delta.is_finite() || rs.delta.abs() > 25.0 {
                return Err(format!("relationship_shifts.delta {} must be finite and within [-25, 25]", rs.delta));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct RawPersonalFact {
    summary: String,
    #[serde(default)]
    subject_id: Option<String>,
    #[serde(default = "default_importance")]
    importance: f32,
    #[serde(default)]
    hud_memory_notice: Option<String>,
}

#[derive(Deserialize)]
struct RawRelationshipShift {
    delta: f32,
    reason: String,
    #[serde(default)]
    add_trait: Option<String>,
}

#[derive(Deserialize)]
struct RawGossipCandidate {
    summary: String,
    #[serde(default)]
    subject_id: Option<String>,
    #[serde(default = "default_importance")]
    importance: f32,
    #[serde(default = "default_true")]
    willing_to_share: bool,
}

#[async_trait]
impl MemoryExtractorPort for LlmMemoryExtractor {
    async fn extract(&self, input: &MemoryExtractionInput) -> DomainResult<Vec<MemoryProposal>> {
        if input.speaker_text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let lean_system_prompt = format!(
            "You are the RPG Memory Scribe system agent. Extract what the NPC remembers from the dialogue exchange. \
             Set hud_memory_notice ONLY for meaningful choices, threats, insults, promises, kindness, crimes, or revelations — never for mundane greetings. \
             Keep relationship delta within [-10, +10] and omit relationship_shifts if attitude did not change. {}",
            self.language_tracker.prompt_directive()
        );

        let npc_stub = NpcProfile {
            id: input.npc_id.clone(),
            name: input.npc_name.clone(),
            race: "System".into(),
            gender: "Unknown".into(),
            current_location: input.scene.location_id.clone(),
            factions: vec![],
            traits: vec![],
            base_lore: String::new(),
            player_relationship: 0.0,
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
        let req = LlmRequest {
            npc: npc_stub,
            knowledge: SubgraphView {
                commit_id: String::new(),
                viewed_as_npc: Some(input.npc_id.clone()),
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: input.scene.clone(),
            user_message: format!(
                "NPC: {} @ {}\nPlayer said: \"{}\"\n{} replied: \"{}\"\nExtract memories, relationship shift, and optional custom hud_memory_notice.",
                input.npc_name,
                input.scene.location_id,
                input.speaker_text.trim(),
                input.npc_name,
                input.npc_reply.trim(),
            ),
            system_directives: lean_system_prompt.clone(),
            available_tools: vec![],
            vision_context: None,
            history_messages: vec![],
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: Some(lean_system_prompt),
            conversation_id: None,
        };

        if let Ok(exec) = execute_with_contract::<RawScribeJson>(
            self.llm.as_ref(),
            req,
            2,
            Some(self.debug_cb.as_ref()),
        )
        .await
        {
            let parsed = exec.value;
            if true {
                let mut proposals = Vec::new();
                for pf in parsed.personal_facts {
                    if pf.summary.trim().is_empty() {
                        continue;
                    }
                    let notice = pf
                        .hud_memory_notice
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null"));
                    proposals.push(MemoryProposal::PersonalFact {
                        summary: pf.summary.trim().to_string(),
                        subject_id: pf.subject_id.or_else(|| Some("player".into())),
                        importance: pf.importance.clamp(0.0, 1.0),
                        requested_scopes: vec![],
                        hud_memory_notice: notice,
                    });
                }
                for rs in parsed.relationship_shifts {
                    if rs.delta.abs() >= 0.5 && !rs.reason.trim().is_empty() {
                        proposals.push(MemoryProposal::RelationshipShift {
                            delta: rs.delta,
                            reason: rs.reason.trim().to_string(),
                            add_trait: rs.add_trait.filter(|s| !s.trim().is_empty()),
                        });
                    }
                }
                for gc in parsed.gossip_candidates {
                    if gc.summary.trim().is_empty() {
                        continue;
                    }
                    proposals.push(MemoryProposal::GossipCandidate {
                        summary: gc.summary.trim().to_string(),
                        subject_id: gc.subject_id.or_else(|| Some("player".into())),
                        importance: gc.importance.clamp(0.0, 1.0),
                        willing_to_share: gc.willing_to_share,
                        requested_scopes: vec![],
                    });
                }
                if !proposals.is_empty() {
                    return Ok(proposals);
                }
            }
        }

        RuleBasedMemoryExtractor.extract(input).await
    }
}

/// Output of `MemoryGatekeeper::validate` after enforcing P-4 invariants.
#[derive(Debug, Clone, Default)]
pub struct GatekeeperOutcome {
    pub deltas: Vec<GraphDelta>,
    pub accepted_proposals: usize,
    pub rejected_scopes: usize,
    pub deduplicated_count: usize,
    pub clamped_shifts: usize,
    /// Accepted Telltale-style HUD memory notices (`"<NPC> will remember that..."`, journal#319).
    pub hud_notices: Vec<String>,
    /// Accepted clamped relationship shifts `(clamped_delta, reason)` for HUD notification (journal#318).
    pub relationship_shifts: Vec<(f32, String)>,
}

/// Domain Core Gatekeeper (P-4 / INV-1 / INV-3):
/// Validates every `MemoryProposal` before it can become a `GraphDelta`:
/// 1. Hard ACL ceiling: ONLY `AclScope::Npc(speaker_id)` and `AclScope::Npc(w)` for physical `witnesses`.
///    Any `Global`, `Location`, `Faction`, or non-witness `Npc` scope is stripped/rejected.
/// 2. Hard relationship clamp: `RelationshipShift.delta` clamped to `[-10.0, +10.0]` per turn.
/// 3. Deduplication: drops facts/gossip whose normalized summary already exists in `existing_summaries`.
pub struct MemoryGatekeeper;

impl MemoryGatekeeper {
    pub fn validate(
        speaker_npc_id: &EntityId,
        physical_witnesses: &[EntityId],
        game_time: f64,
        proposals: &[MemoryProposal],
        existing_summaries: &HashSet<String>,
    ) -> GatekeeperOutcome {
        let mut allowed_npcs: HashSet<&str> = HashSet::new();
        allowed_npcs.insert(speaker_npc_id.as_str());
        for w in physical_witnesses {
            allowed_npcs.insert(w.as_str());
        }

        let mut seen_normalized: HashSet<String> = existing_summaries
            .iter()
            .map(|s| normalize_summary(s))
            .collect();

        let mut out = GatekeeperOutcome::default();

        for prop in proposals {
            match prop {
                MemoryProposal::PersonalFact {
                    summary,
                    subject_id,
                    importance,
                    requested_scopes,
                    hud_memory_notice,
                } => {
                    let norm = normalize_summary(summary);
                    if norm.is_empty() || seen_normalized.contains(&norm) {
                        out.deduplicated_count += 1;
                        continue;
                    }
                    seen_normalized.insert(norm);

                    let scopes = filter_allowed_scopes(
                        speaker_npc_id,
                        physical_witnesses,
                        &allowed_npcs,
                        requested_scopes,
                        &mut out.rejected_scopes,
                    );

                    let node_id = format!("pf_{}", Uuid::new_v4().simple());
                    let mut metadata = HashMap::new();
                    metadata.insert("owner_npc_id".into(), serde_json::json!(speaker_npc_id));
                    metadata.insert(
                        "importance".into(),
                        serde_json::json!(importance.clamp(0.0, 1.0)),
                    );
                    if let Some(subj) = subject_id {
                        metadata.insert("subject_id".into(), serde_json::json!(subj));
                    }
                    if let Some(notice) = hud_memory_notice
                        .as_ref()
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                    {
                        metadata.insert("hud_memory_notice".into(), serde_json::json!(notice));
                        out.hud_notices.push(notice.to_string());
                    }

                    out.deltas.push(GraphDelta::UpsertNode(GraphNode {
                        id: node_id.clone(),
                        kind: NodeKind::PersonalFact,
                        label: "personal_fact".into(),
                        summary: summary.trim().to_string(),
                        game_time,
                        metadata,
                    }));
                    for scope in scopes {
                        out.deltas.push(GraphDelta::GrantAcl(AclGrant {
                            node_id: node_id.clone(),
                            scope,
                            known_since_game_time: game_time,
                            certainty: 1.0,
                            distortion_note: None,
                            provenance: Some(crate::EpistemicProvenance::SawFirsthand),
                        }));
                    }
                    out.accepted_proposals += 1;
                }
                MemoryProposal::RelationshipShift {
                    delta,
                    reason,
                    add_trait,
                } => {
                    let clamped =
                        delta.clamp(-MAX_TURN_RELATIONSHIP_DELTA, MAX_TURN_RELATIONSHIP_DELTA);
                    if (clamped - delta).abs() > f32::EPSILON {
                        out.clamped_shifts += 1;
                    }
                    out.deltas
                        .push(GraphDelta::UpdateRelationship(RelationshipDelta {
                            npc_id: speaker_npc_id.clone(),
                            delta: clamped,
                            add_trait: add_trait.clone(),
                            reason: reason.clone(),
                        }));
                    if clamped.abs() >= 0.5 {
                        out.relationship_shifts.push((clamped, reason.clone()));
                    }
                    out.accepted_proposals += 1;
                }
                MemoryProposal::GossipCandidate {
                    summary,
                    subject_id,
                    importance,
                    willing_to_share,
                    requested_scopes,
                } => {
                    let norm = normalize_summary(summary);
                    if norm.is_empty() || seen_normalized.contains(&norm) {
                        out.deduplicated_count += 1;
                        continue;
                    }
                    seen_normalized.insert(norm);

                    let scopes = filter_allowed_scopes(
                        speaker_npc_id,
                        physical_witnesses,
                        &allowed_npcs,
                        requested_scopes,
                        &mut out.rejected_scopes,
                    );

                    let node_id = format!("gossip_{}", Uuid::new_v4().simple());
                    let mut metadata = HashMap::new();
                    metadata.insert("owner_npc_id".into(), serde_json::json!(speaker_npc_id));
                    metadata.insert(
                        "importance".into(),
                        serde_json::json!(importance.clamp(0.0, 1.0)),
                    );
                    metadata.insert(
                        "willing_to_share".into(),
                        serde_json::json!(willing_to_share),
                    );
                    if let Some(subj) = subject_id {
                        metadata.insert("subject_id".into(), serde_json::json!(subj));
                    }

                    out.deltas.push(GraphDelta::UpsertNode(GraphNode {
                        id: node_id.clone(),
                        kind: NodeKind::Gossip,
                        label: "gossip".into(),
                        summary: summary.trim().to_string(),
                        game_time,
                        metadata,
                    }));
                    for scope in scopes {
                        out.deltas.push(GraphDelta::GrantAcl(AclGrant {
                            node_id: node_id.clone(),
                            scope,
                            known_since_game_time: game_time,
                            certainty: 1.0,
                            distortion_note: None,
                            provenance: Some(crate::EpistemicProvenance::SawFirsthand),
                        }));
                    }
                    out.accepted_proposals += 1;
                }
            }
        }

        out
    }

    /// Runs `validate` and emits planned debug callbacks (`memory:proposed`, `memory:committed`).
    pub async fn validate_and_emit(
        speaker_npc_id: &EntityId,
        physical_witnesses: &[EntityId],
        game_time: f64,
        proposals: &[MemoryProposal],
        existing_summaries: &HashSet<String>,
        debug_cb: &dyn DebugCallbackPort,
    ) -> GatekeeperOutcome {
        debug_cb
            .emit(
                "memory:proposed",
                serde_json::json!({
                    "npc_id": speaker_npc_id,
                    "proposal_count": proposals.len(),
                    "game_time": game_time,
                }),
            )
            .await;

        let outcome = Self::validate(
            speaker_npc_id,
            physical_witnesses,
            game_time,
            proposals,
            existing_summaries,
        );

        debug_cb
            .emit(
                "memory:committed",
                serde_json::json!({
                    "npc_id": speaker_npc_id,
                    "accepted": outcome.accepted_proposals,
                    "deltas": outcome.deltas.len(),
                    "rejected_scopes": outcome.rejected_scopes,
                    "deduplicated": outcome.deduplicated_count,
                    "clamped_shifts": outcome.clamped_shifts,
                }),
            )
            .await;

        outcome
    }
}

fn normalize_summary(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn filter_allowed_scopes(
    speaker_npc_id: &EntityId,
    physical_witnesses: &[EntityId],
    allowed_npcs: &HashSet<&str>,
    requested_scopes: &[AclScope],
    rejected_counter: &mut usize,
) -> Vec<AclScope> {
    let mut granted: HashSet<EntityId> = HashSet::new();
    granted.insert(speaker_npc_id.clone());
    for w in physical_witnesses {
        granted.insert(w.clone());
    }

    for scope in requested_scopes {
        match scope {
            AclScope::Npc(id) if allowed_npcs.contains(id.as_str()) => {
                granted.insert(id.clone());
            }
            _ => {
                *rejected_counter += 1;
            }
        }
    }

    let mut out: Vec<AclScope> = granted.into_iter().map(AclScope::Npc).collect();
    out.sort_by(|a, b| match (a, b) {
        (AclScope::Npc(x), AclScope::Npc(y)) => x.cmp(y),
        _ => std::cmp::Ordering::Equal,
    });
    out
}
