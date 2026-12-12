use crate::error::DomainResult;
use crate::model::{
    AclGrant, CommitId, CommitRecord, EntityId, GraphDelta, NpcProfile, SceneContext,
    SubgraphView, VoiceProfile, WorldEvent,
};
use crate::protocol::{GameCommand, GameEvent};
use crate::world_pack::WorldPack;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters_schema: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmRequest {
    pub npc: NpcProfile,
    pub knowledge: SubgraphView,
    pub scene: SceneContext,
    pub user_message: String,
    pub system_directives: String,
    pub available_tools: Vec<ToolDefinition>,
    pub vision_context: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmResponse {
    pub reply_text: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    pub relationship_delta: Option<f32>,
    pub new_trait: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AsrResult {
    pub text: String,
    pub language: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtsResult {
    pub audio_path: Option<String>,
    pub duration_ms: u64,
    pub voice_profile: VoiceProfile,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LipSyncData {
    pub duration_ms: u64,
    pub jaw_keyframes: Vec<(u64, f32)>,
}

/// Outbound Port: Save-versioned DAG + per-NPC ACL Knowledge Graph.
#[async_trait]
pub trait KnowledgeGraphPort: Send + Sync {
    async fn init_from_world_pack(
        &self,
        world_pack: &WorldPack,
        game_time: f64,
    ) -> DomainResult<CommitId>;

    async fn append_commit(
        &self,
        parent: &CommitId,
        game_time: f64,
        summary: String,
        save_label: Option<String>,
        deltas: Vec<GraphDelta>,
    ) -> DomainResult<CommitId>;

    async fn head(&self) -> DomainResult<Option<CommitId>>;

    async fn checkout(&self, commit_id: &CommitId) -> DomainResult<CommitRecord>;

    async fn list_commits(&self) -> DomainResult<Vec<CommitRecord>>;

    async fn query_full(&self, commit_id: &CommitId) -> DomainResult<SubgraphView>;

    /// Returns ONLY nodes visible to `npc_id` (Npc + Location + Faction + Global ACL scopes).
    async fn query_for_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
    ) -> DomainResult<SubgraphView>;

    async fn list_world_events(&self, commit_id: &CommitId) -> DomainResult<Vec<WorldEvent>>;

    async fn get_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
    ) -> DomainResult<Option<NpcProfile>>;
}

/// Domain Policy Port: Calculates rumor propagation waves across world topology.
pub trait PropagationPolicyPort: Send + Sync {
    fn compute_new_grants(
        &self,
        world_pack: &WorldPack,
        events: &[WorldEvent],
        existing_grants: &[AclGrant],
        current_game_time: f64,
    ) -> Vec<AclGrant>;
}

/// Outbound Port: Speech-to-text (stubbed in M1 text-first, Whisper in M2).
#[async_trait]
pub trait ASRPort: Send + Sync {
    async fn transcribe(&self, audio_pcm: &[u8], sample_rate: u32) -> DomainResult<AsrResult>;
}

/// Outbound Port: LLM provider (OpenAI-compatible / llama.cpp / Ollama / Mock).
#[async_trait]
pub trait LLMPort: Send + Sync {
    async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse>;
}

/// Outbound Port: Text-to-speech + NPC voice-profile resolution.
#[async_trait]
pub trait TTSPort: Send + Sync {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile;
    async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult>;
}

/// Outbound Port: Lip-sync / jaw animation data generator.
pub trait LipSyncPort: Send + Sync {
    fn generate_lipsync(&self, text: &str, duration_ms: u64) -> LipSyncData;
}

/// Outbound Port (Optional): Scene screenshot / visual context provider.
#[async_trait]
pub trait VisionPort: Send + Sync {
    async fn capture_scene_description(&self, scene: &SceneContext) -> DomainResult<Option<String>>;
}

/// Outbound Port: Portable semantic MCP world actions validated against NPC capabilities.
#[async_trait]
pub trait WorldActionMCPPort: Send + Sync {
    fn eligible_tools(&self, npc: &NpcProfile, scene: &SceneContext) -> Vec<ToolDefinition>;
    async fn validate_and_translate(
        &self,
        npc: &NpcProfile,
        scene: &SceneContext,
        call: &ToolCall,
    ) -> DomainResult<GameCommand>;
}

/// Infra Port: Bidirectional transport between Domain Core and a Game Adapter.
#[async_trait]
pub trait TransportPort: Send + Sync {
    async fn send_command(&self, command: GameCommand) -> DomainResult<()>;
}

/// Inbound/Outbound Port: Game-specific adapter contract (Skyrim SKSE, S.T.A.L.K.E.R., GTA, Headless Sim).
#[async_trait]
pub trait GameAdapterPort: Send + Sync {
    fn game_id(&self) -> &str;
    fn world_pack(&self) -> &WorldPack;
    async fn dispatch_command(&self, command: GameCommand) -> DomainResult<()>;
    async fn next_event(&self) -> Option<GameEvent>;
}

/// Debug-only callback port (Noop in production; emits to MULTITOOL_CALLBACK_URL when MULTITOOL_DEBUG_MODE=1).
#[async_trait]
pub trait DebugCallbackPort: Send + Sync {
    async fn emit(&self, label: &str, payload: serde_json::Value);
}

pub struct NoopDebugCallback;

#[async_trait]
impl DebugCallbackPort for NoopDebugCallback {
    async fn emit(&self, _label: &str, _payload: serde_json::Value) {}
}
