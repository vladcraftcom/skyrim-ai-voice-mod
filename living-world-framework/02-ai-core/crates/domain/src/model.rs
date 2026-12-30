use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

pub type EntityId = String;
pub type CommitId = String;

pub fn new_commit_id() -> CommitId {
    Uuid::new_v4().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Npc,
    Player,
    Location,
    Faction,
    Event,
    Quest,
    Item,
    Lore,
    MemorySummary,
    PersonalFact,
    Gossip,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "scope", content = "target_id", rename_all = "snake_case")]
pub enum AclScope {
    Npc(EntityId),
    Location(EntityId),
    Faction(EntityId),
    Global,
}

/// Epistemic provenance describing *how* an NPC acquired a knowledge node (journal#217).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "channel", rename_all = "snake_case")]
pub enum EpistemicProvenance {
    /// Direct visual witness with own eyes.
    SawFirsthand,
    /// Direct auditory perception (optionally muffled by a wall -> culprit unseen).
    HeardNearby { muffled_by_wall: bool },
    /// Rumor carried along settlement roads from `origin_location` across `hops`.
    RumorViaRoad {
        origin_location: String,
        hops: u32,
        /// Immediate previous-hop settlement along the road edge (M32-1, journal#625).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_location: Option<EntityId>,
    },
    /// Word spread through a shared faction network.
    RumorViaFaction { faction_id: String },
    /// Overheard or told during NPC-to-NPC radiant banter.
    OverheardBanter {
        speaker_name: String,
        location_id: String,
    },
    /// Multi-tagged testimony shared directly by the protagonist (Milestone 56 / journal#996).
    PlayerTestimony {
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default)]
        corroborated: bool,
    },
    /// Word-of-mouth rumor, local news, or deliberate bait shared via `spread_word` (Milestone 58 / journal#1013, #1018).
    SeededRumor {
        #[serde(default)]
        seeder_name: String,
        #[serde(default)]
        rumor_kind: String,
        #[serde(default)]
        is_bait: bool,
    },
    /// Canonical world lore / baseline settlement knowledge.
    CanonicalKnowledge,
}

impl EpistemicProvenance {
    /// Human-readable provenance annotation injected into LLM prompt blocks (`{{known_facts}}`).
    pub fn describe_for_prompt(&self, certainty: f32) -> String {
        let pct = (certainty.clamp(0.0, 1.0) * 100.0).round() as u32;
        match self {
            EpistemicProvenance::SawFirsthand => "saw firsthand".to_string(),
            EpistemicProvenance::HeardNearby {
                muffled_by_wall: true,
            } => "heard through wall — culprit unseen".to_string(),
            EpistemicProvenance::HeardNearby {
                muffled_by_wall: false,
            } => "heard nearby".to_string(),
            EpistemicProvenance::RumorViaRoad {
                origin_location,
                hops,
                ..
            } => {
                let hop_word = if *hops == 1 { "hop" } else { "hops" };
                format!(
                    "rumor from {origin_location}, {hops} {hop_word}, {pct}% certainty"
                )
            }
            EpistemicProvenance::RumorViaFaction { faction_id } => {
                format!("faction channel: {faction_id}, {pct}% certainty")
            }
            EpistemicProvenance::OverheardBanter {
                speaker_name,
                location_id,
            } => format!("overheard from {speaker_name} in {location_id}, {pct}% certainty"),
            EpistemicProvenance::PlayerTestimony { tags, corroborated } => {
                let tag_str = if tags.is_empty() {
                    "news".to_string()
                } else {
                    tags.join(", ")
                };
                if *corroborated {
                    format!("player testimony [{tag_str}] (corroborated), {pct}% certainty")
                } else {
                    format!("player testimony [{tag_str}], {pct}% certainty")
                }
            }
            EpistemicProvenance::SeededRumor {
                seeder_name,
                rumor_kind,
                is_bait,
            } => {
                let kind_lbl = if rumor_kind.trim().is_empty() {
                    if *is_bait { "bait" } else { "gossip" }
                } else {
                    rumor_kind.as_str()
                };
                if seeder_name.trim().is_empty() {
                    format!("word of mouth [{kind_lbl}], {pct}% certainty")
                } else {
                    format!("word of mouth from {seeder_name} [{kind_lbl}], {pct}% certainty")
                }
            }
            EpistemicProvenance::CanonicalKnowledge => "common knowledge".to_string(),
        }
    }

    /// M27-3 (journal#522): Explicit epistemic tag (`FACT` for direct witnesses vs `RUMOR` for
    /// propagated hearsay across crimes, jail, quest choices, and world events).
    pub fn epistemic_tag(&self) -> Option<&'static str> {
        match self {
            EpistemicProvenance::SawFirsthand | EpistemicProvenance::HeardNearby { .. } => {
                Some("FACT")
            }
            EpistemicProvenance::RumorViaRoad { .. }
            | EpistemicProvenance::RumorViaFaction { .. }
            | EpistemicProvenance::OverheardBanter { .. } => Some("RUMOR"),
            EpistemicProvenance::PlayerTestimony { corroborated, .. } => {
                if *corroborated {
                    Some("NEWS/CORROBORATED")
                } else {
                    Some("NEWS/TESTIMONY")
                }
            }
            EpistemicProvenance::SeededRumor { is_bait, .. } => {
                if *is_bait {
                    Some("RUMOR/BAIT")
                } else {
                    Some("RUMOR/WORD_OF_MOUTH")
                }
            }
            EpistemicProvenance::CanonicalKnowledge => None,
        }
    }
}

/// Default baseline emotional well-being score (`0..=100`, M27-3 journal#502).
pub fn default_npc_mood() -> u8 {
    50
}

/// Maps a continuous `0..=100` NPC emotional well-being score to a qualitative gradation
/// (never raw percentages) for MCP `get_emotional_state` and prompt self-awareness (M27-3, #502).
pub fn describe_mood_qualitative(score: u8) -> &'static str {
    match score {
        0..=15 => "deep despair, apathy, and hopelessness",
        16..=35 => "low spirits, gloom, and heavy-heartedness",
        36..=65 => "neutral, steady everyday composure",
        66..=85 => "content, satisfied, and in good spirits",
        _ => "unrestrained joy and radiant happiness",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AclGrant {
    pub node_id: EntityId,
    pub scope: AclScope,
    pub known_since_game_time: f64,
    /// 1.0 = direct witness / canonical fact; < 1.0 = rumor with attenuation.
    pub certainty: f32,
    pub distortion_note: Option<String>,
    /// Epistemic provenance describing how the recipient learned this fact (journal#217).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<EpistemicProvenance>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: EntityId,
    pub kind: NodeKind,
    pub label: String,
    pub summary: String,
    pub game_time: f64,
    #[serde(default)]
    pub metadata: HashMap<String, serde_json::Value>,
}

pub const EDGE_BLAST_RADIUS: &str = "blast_radius";
pub const EDGE_WITNESSED_BY: &str = "witnessed_by";
pub const EDGE_LOCATED_IN: &str = "located_in";
pub const EDGE_ROAD: &str = "road";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub from: EntityId,
    pub to: EntityId,
    pub relation: String,
    pub weight: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceProfile {
    pub voice_id: String,
    pub race: String,
    pub gender: String,
    pub pitch: f32,
    pub clone_reference_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpcProfile {
    pub id: EntityId,
    pub name: String,
    pub race: String,
    pub gender: String,
    pub current_location: EntityId,
    #[serde(default)]
    pub factions: Vec<EntityId>,
    #[serde(default)]
    pub traits: Vec<String>,
    pub base_lore: String,
    /// -100.0 (hostile) .. +100.0 (devoted)
    pub player_relationship: f32,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub voice_profile: Option<VoiceProfile>,
    // --- Deep NPC Lore & Identity (journal#44) ---
    #[serde(default)]
    pub backstory: String,
    #[serde(default)]
    pub motivations: Vec<String>,
    #[serde(default)]
    pub values_and_taboos: Vec<String>,
    #[serde(default)]
    pub speech_style: String,
    #[serde(default)]
    pub social_links: Vec<(EntityId, String)>,
    #[serde(default)]
    pub knowledge_boundaries: Vec<String>,
    #[serde(default)]
    pub quest_archetypes: Vec<String>,
    /// INV-4 (journal#91): DAG-versioned life state; dead NPCs are hard-blocked from AI/LLM calls.
    #[serde(default)]
    pub is_dead: bool,
    /// Elder Scrolls Birthsign / Standing Stone under which this NPC was born (M10-1, journal#226).
    #[serde(default)]
    pub birthsign: Option<String>,
    /// Continuous emotional well-being / mood score (`0..=100`, default `50`, M27-3 journal#502).
    #[serde(default = "default_npc_mood")]
    pub mood_score: u8,
}

/// The 13 Elder Scrolls Birthsigns / Standing Stones (M10-1, journal#226).
pub const SKYRIM_BIRTHSIGNS: &[(&str, &str)] = &[
    ("The Warrior", "Guardian constellation of strength, arms, and steadfast courage."),
    ("The Mage", "Guardian constellation of arcane aptitude, scholarship, and magicka."),
    ("The Thief", "Guardian constellation of agility, fortune, and quick wits."),
    ("The Lover", "Graceful sign of passion, charm, and rapid mastery of all arts."),
    ("The Lord", "Resolute sign of endurance, shield-bearing, and resistance to harm."),
    ("The Lady", "Gentle sign of vitality, composure, and rapid recovery."),
    ("The Steed", "Restless sign of speed, travel, and tireless stride."),
    ("The Apprentice", "Volatile sign of potent magicka tempered by vulnerability to spells."),
    ("The Atronach", "Rare sign of spell absorption and deep arcane reserves."),
    ("The Ritual", "Solemn sign of communion with spirits and the turning of the undead."),
    ("The Shadow", "Secretive sign of stealth, concealment, and unseen movement."),
    ("The Tower", "Methodical sign of craft, locks, and unveiling hidden paths."),
    ("The Serpent", "Wandering, unpredictable sign of venom, fate, and defiance."),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettlementTier {
    MajorCity,
    Town,
    RemoteVillage,
    Wilderness,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Location {
    pub id: EntityId,
    pub name: String,
    pub tier: SettlementTier,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoadEdge {
    pub from: EntityId,
    pub to: EntityId,
    /// In-game hours required for news/rumors to travel along this road.
    pub travel_hours: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Faction {
    pub id: EntityId,
    pub name: String,
    /// Hours for news to spread internally across faction members.
    pub internal_spread_hours: f64,
}

fn default_perception_radius() -> f32 {
    25.0
}

/// Sensory channel through which witnesses perceive an event at t=0 (P-2, INV-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerceptionChannel {
    Hearing,
    #[default]
    Sight,
    DetectionOnly,
    FactionChannel,
}

/// Unified blast-radius scope controlling how far a witnessed WorldEvent can spread (P-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "kind", content = "hops", rename_all = "snake_case")]
pub enum PropagationRadius {
    /// Only direct witnesses at t=0 ever know (e.g. private dialogue within 10m).
    WitnessesOnly,
    /// Spreads at most `hops` road hops from `location_id` (`0` = origin settlement only).
    MaxHops(u32),
    /// Spreads across the entire world graph over time (e.g. dragon attack, Empire invasion).
    #[default]
    Unbounded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldEvent {
    pub id: EntityId,
    pub event_kind: String,
    pub actor_id: EntityId,
    pub location_id: EntityId,
    pub game_time: f64,
    pub summary: String,
    /// 0.0 (trivial) .. 1.0 (world-shaking, e.g. dragon slain)
    pub significance: f32,
    /// Perception radius in meters at t=0 (1m ≈ 70 Skyrim units).
    #[serde(default = "default_perception_radius")]
    pub perception_radius_meters: f32,
    #[serde(default)]
    pub perception_channel: PerceptionChannel,
    #[serde(default)]
    pub propagation_radius: PropagationRadius,
    /// Reputation impact (-100.0 .. +100.0), attenuated by hop count as rumors spread (INV-2).
    #[serde(default)]
    pub reputation_delta: f32,
    /// INV-1: if empty, NO NPC learns of this event and it NEVER propagates or shifts reputation.
    #[serde(default)]
    pub witnesses: Vec<EntityId>,
    #[serde(default)]
    pub involved_factions: Vec<EntityId>,
}

/// 4-layer delayed reputation evaluated at read time for a specific NPC (INV-2, P-3).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ReputationSnapshot {
    /// Direct personal relationship of this NPC toward the player (-100..+100).
    pub personal: f32,
    /// Local reputation in `npc.current_location`, derived only from events that reached it.
    pub local: f32,
    /// Per-faction reputation for each faction this NPC belongs to.
    #[serde(default)]
    pub factions: HashMap<EntityId, f32>,
    /// World-scale reputation derived only from `PropagationRadius::Unbounded` events that reached this NPC.
    pub global: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AftermathSpawnSpec {
    pub archetype: String,
    pub count: u32,
    pub state: String,
}

/// Deferred physical aftermath produced by offline WorldSimulationEngine (journal#42).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingWorldAftermath {
    pub id: EntityId,
    pub origin_event_id: EntityId,
    pub location_id: EntityId,
    pub template: String,
    pub description: String,
    #[serde(default)]
    pub spawn_specs: Vec<AftermathSpawnSpec>,
    pub created_at_game_time: f64,
    pub expires_at_game_time: f64,
    #[serde(default)]
    pub materialized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestDelivery {
    AnyNpc,
    CourierNote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestStatus {
    Offered,
    Active,
    Completed,
    Expired,
}

/// Procedural dynamic quest synthesized from an offline simulated event (journal#43).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DynamicQuest {
    pub id: EntityId,
    pub title: String,
    pub micro_story: String,
    pub lore_hook: String,
    pub origin_event_id: EntityId,
    pub target_location_id: EntityId,
    pub objective: String,
    pub reward_gold: u32,
    pub giver_npc_id: Option<EntityId>,
    pub delivery: QuestDelivery,
    pub status: QuestStatus,
    pub created_at_game_time: f64,
}

/// Idempotency key for settlement reputation threshold escalations (journal#65).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EscalationKey {
    pub location_id: EntityId,
    /// 1 = Regional (`MaxHops(2)`), 2 = Province-wide (`Unbounded`)
    pub tier: u8,
    /// `true` = heroic fame, `false` = criminal infamy
    pub positive: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemorySummary {
    pub id: EntityId,
    pub npc_id: EntityId,
    pub summary: String,
    pub game_time: f64,
    pub turn_count: u32,
}

/// Discrete relationship tier derived from a directed relationship score (`-100..=+100`)
/// (journal#159: Dynamic Directed Relationship Graph).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipTier {
    Hostile,
    Distrustful,
    Neutral,
    Friendly,
    Trusted,
    Allied,
}

impl RelationshipTier {
    pub fn from_score(score: f32) -> Self {
        if score < -50.0 {
            RelationshipTier::Hostile
        } else if score < -15.0 {
            RelationshipTier::Distrustful
        } else if score <= 15.0 {
            RelationshipTier::Neutral
        } else if score <= 45.0 {
            RelationshipTier::Friendly
        } else if score <= 75.0 {
            RelationshipTier::Trusted
        } else {
            RelationshipTier::Allied
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            RelationshipTier::Hostile => "hostile",
            RelationshipTier::Distrustful => "distrustful",
            RelationshipTier::Neutral => "neutral",
            RelationshipTier::Friendly => "friendly",
            RelationshipTier::Trusted => "trusted",
            RelationshipTier::Allied => "allied",
        }
    }
}

/// Directed relationship edge `(source_npc_id -> target_id)` in the Save-DAG Knowledge Graph
/// (journal#159). `target_id` may be `"player"` or another NPC's `EntityId`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelationshipEdge {
    pub source_npc_id: EntityId,
    pub target_id: EntityId,
    pub target_name: String,
    pub score: f32,
    pub tier: RelationshipTier,
    #[serde(default)]
    pub reasons: Vec<String>,
    pub updated_game_time: f64,
}

/// Derives a deterministic initial relationship score from a `WorldPack::social_links` label.
pub fn initial_score_from_social_relation(relation: &str) -> f32 {
    let lower = relation.to_lowercase();
    if lower.contains("enemy") || lower.contains("nemesis") || lower.contains("hated") {
        -60.0
    } else if lower.contains("rival") || lower.contains("distrust") || lower.contains("suspicious") {
        -20.0
    } else if lower.contains("spouse") || lower.contains("family") || lower.contains("sister")
        || lower.contains("brother") || lower.contains("nephew") || lower.contains("kin")
    {
        55.0
    } else if lower.contains("comrade") || lower.contains("friend") || lower.contains("ally") {
        35.0
    } else if lower.contains("neighbor") || lower.contains("subject") || lower.contains("thane") {
        15.0
    } else {
        10.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelationshipDelta {
    pub npc_id: EntityId,
    pub delta: f32,
    pub add_trait: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneContext {
    pub location_id: EntityId,
    pub weather: Option<String>,
    pub game_time_hours: f64,
    pub player_activity: Option<String>,
    pub npc_activity: Option<String>,
    #[serde(default)]
    pub nearby_npcs: Vec<EntityId>,
    #[serde(default)]
    pub nearby_items: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GraphDelta {
    UpsertNode(GraphNode),
    UpsertEdge(GraphEdge),
    UpsertNpc(NpcProfile),
    GrantAcl(AclGrant),
    RecordWorldEvent(WorldEvent),
    AddMemorySummary(MemorySummary),
    UpdateRelationship(RelationshipDelta),
    AddPendingAftermath(PendingWorldAftermath),
    MarkAftermathMaterialized {
        aftermath_id: EntityId,
        game_time: f64,
    },
    UpsertQuest(DynamicQuest),
    RecordEscalation(EscalationKey),
    MarkActorDead {
        actor_id: EntityId,
        game_time: f64,
    },
    MarkPlayerDead {
        game_time: f64,
    },
    /// Directed relationship adjustment (`source_npc_id -> target_id`) persisted in Save-DAG (journal#159).
    AdjustDirectedRelationship {
        source_npc_id: EntityId,
        target_id: EntityId,
        delta: f32,
        reason: String,
        game_time: f64,
    },
    /// Per-NPC emotional well-being / mood adjustment (`0..=100` clamped, M27-3 journal#502).
    AdjustNpcMood {
        npc_id: EntityId,
        delta: i16,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitRecord {
    pub commit_id: CommitId,
    pub parent_id: Option<CommitId>,
    pub save_label: Option<String>,
    pub game_time: f64,
    pub created_at: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubgraphView {
    pub commit_id: CommitId,
    pub viewed_as_npc: Option<EntityId>,
    pub npc_profile: Option<NpcProfile>,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub grants: Vec<AclGrant>,
    #[serde(default)]
    pub reputation: Option<ReputationSnapshot>,
}
