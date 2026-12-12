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
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "scope", content = "target_id", rename_all = "snake_case")]
pub enum AclScope {
    Npc(EntityId),
    Location(EntityId),
    Faction(EntityId),
    Global,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AclGrant {
    pub node_id: EntityId,
    pub scope: AclScope,
    pub known_since_game_time: f64,
    /// 1.0 = direct witness / canonical fact; < 1.0 = rumor with attenuation.
    pub certainty: f32,
    pub distortion_note: Option<String>,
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
}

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
    #[serde(default)]
    pub witnesses: Vec<EntityId>,
    #[serde(default)]
    pub involved_factions: Vec<EntityId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemorySummary {
    pub id: EntityId,
    pub npc_id: EntityId,
    pub summary: String,
    pub game_time: f64,
    pub turn_count: u32,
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
}
