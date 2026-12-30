use crate::error::DomainResult;
use crate::model::{
    AclGrant, CommitId, CommitRecord, DynamicQuest, EntityId, EscalationKey, GraphDelta, GraphEdge,
    NpcProfile, PendingWorldAftermath, RelationshipEdge, ReputationSnapshot, SceneContext,
    SubgraphView, VoiceProfile, WorldEvent,
};
use crate::protocol::{GameCommand, GameEvent};
use crate::telemetry::LlmUsage;
use crate::world_pack::WorldPack;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Classifies whether an MCP tool is a read-only pre-speech query or a side-effecting world action
/// (journal#160: Generalized Multi-Step PASM Contract).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// Read-only query tool (e.g. `perceive_surroundings`, `get_relationship`, `list_callbacks`).
    /// Callable BEFORE the NPC speaks; returns a `role: "tool"` observation and loops back to speech.
    Query,
    /// Side-effecting world/harness action (e.g. `give_currency`, `adjust_relationship`, `schedule_callback`).
    /// Callable in `ActionDecision` (or fast-path) without text/regex parsing (INV-3).
    #[default]
    Action,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters_schema: serde_json::Value,
    #[serde(default)]
    pub kind: ToolKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Multi-turn message unit within a single PASM Communication Iteration
/// (journal#146, journal#147, journal#150).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum LlmMessage {
    System {
        content: String,
    },
    User {
        content: String,
    },
    Assistant {
        #[serde(default)]
        content: Option<String>,
        #[serde(default)]
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        tool_call_id: String,
        name: String,
        content: String,
    },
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
    /// Prior durable conversation turns (compacted summary + past turns) for this NPC's
    /// persistent thread (`npc_id -> conversation_id`, M24-2 / journal#466), placed before `user_message`.
    #[serde(default)]
    pub history_messages: Vec<LlmMessage>,
    /// Multi-step turn transcript (assistant speech/tool_calls + `role: "tool"` observations)
    /// carried across steps of a single PASM Communication Iteration. Empty on Step 1.
    #[serde(default)]
    pub turn_messages: Vec<LlmMessage>,
    /// Fresh PASM State-Based Prompt Augmentation injected on EVERY LLM call.
    #[serde(default)]
    pub state_augmentation: String,
    /// Optional pre-composed modular system prompt from `PromptTemplateEngine` (journal#166).
    #[serde(default)]
    pub rendered_system_prompt: Option<String>,
    /// Durable per-NPC agent conversation ID (`npc_id -> conversation_id`, M24-2 / journal#466).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmResponse {
    pub reply_text: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    pub relationship_delta: Option<f32>,
    pub new_trait: Option<String>,
    /// Optional provider-reported token usage (OpenAI `usage.prompt_tokens` / `completion_tokens`, journal#153).
    #[serde(default)]
    pub usage: Option<LlmUsage>,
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

    /// Returns ONLY nodes visible to `npc_id` at `current_game_time` (P-3 read-time blast-radius
    /// evaluation + INV-1 zero-witness silence + INV-2 4-layer `ReputationSnapshot`).
    async fn query_for_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        current_game_time: f64,
    ) -> DomainResult<SubgraphView>;

    async fn list_world_events(&self, commit_id: &CommitId) -> DomainResult<Vec<WorldEvent>>;

    async fn list_pending_aftermath(
        &self,
        commit_id: &CommitId,
    ) -> DomainResult<Vec<PendingWorldAftermath>>;

    async fn list_quests(&self, commit_id: &CommitId) -> DomainResult<Vec<DynamicQuest>>;

    async fn list_triggered_escalations(
        &self,
        commit_id: &CommitId,
    ) -> DomainResult<HashSet<EscalationKey>>;

    async fn get_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
    ) -> DomainResult<Option<NpcProfile>>;

    /// INV-4 (journal#91): Returns true if the player died on this DAG branch (until an earlier save is loaded).
    async fn is_player_dead(&self, commit_id: &CommitId) -> DomainResult<bool>;

    /// Resolves the directed relationship edge `(source_npc_id -> target_id_or_name)` on `commit_id`
    /// (supports `"player"`, exact NPC ID, or case-insensitive NPC name; journal#159).
    async fn get_relationship(
        &self,
        commit_id: &CommitId,
        source_npc_id: &EntityId,
        target_id_or_name: &str,
    ) -> DomainResult<RelationshipEdge>;

    /// Lists all directed relationship edges originating from `source_npc_id` on `commit_id` (journal#159).
    async fn list_relationships_for_npc(
        &self,
        commit_id: &CommitId,
        source_npc_id: &EntityId,
    ) -> DomainResult<Vec<RelationshipEdge>>;
}

/// Domain Policy Port: Calculates rumor propagation waves and read-time NPC visibility/reputation.
pub trait PropagationPolicyPort: Send + Sync {
    /// Returns the propagation strategy implemented by this policy (M32-2, journal#625).
    fn propagation_mode(&self) -> crate::RumorPropagationMode {
        crate::RumorPropagationMode::RoadHours
    }

    fn compute_new_grants(
        &self,
        world_pack: &WorldPack,
        events: &[WorldEvent],
        existing_grants: &[AclGrant],
        current_game_time: f64,
    ) -> Vec<AclGrant>;

    /// P-3 + INV-1 + INV-2: Evaluates which `WorldEvent`s have reached `npc` by `current_game_time`
    /// and derives the 4-layer `ReputationSnapshot`.
    fn evaluate_for_npc(
        &self,
        world_pack: &WorldPack,
        npc: &NpcProfile,
        events: &[WorldEvent],
        current_game_time: f64,
    ) -> (Vec<AclGrant>, ReputationSnapshot);

    /// City-Centric KG (journal#51): Computes explicit `blast_radius` edges (`Event -> City hub`)
    /// and `witnessed_by` edges (`Event -> Witness NPC`) active at `current_game_time`.
    /// Unwitnessed events (INV-1) produce zero edges.
    fn compute_blast_radius_edges(
        &self,
        world_pack: &WorldPack,
        events: &[WorldEvent],
        current_game_time: f64,
    ) -> Vec<GraphEdge>;
}

/// Output of a single offline world simulation tick (journal#42, journal#43).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimulatedOutcome {
    pub event: WorldEvent,
    pub aftermath: PendingWorldAftermath,
    pub quest: Option<DynamicQuest>,
}

/// Domain Policy Port: Offline World Simulation ("Offline Life Simulation" / "A-Life 3.0").
pub trait SimulationPolicyPort: Send + Sync {
    fn simulate_tick(
        &self,
        world_pack: &WorldPack,
        player_location: &str,
        current_game_time: f64,
        seed: u64,
    ) -> Option<SimulatedOutcome>;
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

    /// Returns the currently active model identifier (e.g. `"gpt-4o-mini"`, journal#153).
    fn active_model(&self) -> String {
        "mock-llm".to_string()
    }

    /// Switches the active model at runtime without restarting the sidecar (journal#153).
    fn set_model(&self, model: String) -> DomainResult<String> {
        Ok(model)
    }

    /// Returns and consumes the native WAV audio file `(path, duration_ms)` streamed directly
    /// from a live speech-to-speech model (e.g. OpenAI Realtime `response.output_audio.delta`),
    /// allowing `AgentOrchestrator` to route it straight to 3D spatial playback with zero extra TTS call.
    fn take_last_native_audio(&self, _npc_id: &str) -> Option<(String, u64)> {
        None
    }
}

/// Result metadata returned when a live streaming speech-to-speech turn completes (`M39-2`, journal#723).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamingVoiceTurnOutcome {
    pub user_transcript: String,
    pub reply_text: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub usage: Option<LlmUsage>,
    pub chunks_sent: usize,
    pub total_pcm_bytes: usize,
    pub ttfa_ms: Option<u64>,
    pub total_ms: u64,
}

/// Outbound Hexagonal Port for ultra-low-latency streaming voice-to-voice adapters
/// (`LIVE_LLM_PROVIDER=openai-realtime-stream`, M39-2 / journal#723).
/// Accepts raw player audio (WAV or PCM16) and invokes `on_chunk(base64_24khz_pcm)` immediately
/// as each audio delta arrives from the model.
#[async_trait]
pub trait StreamingVoicePort: Send + Sync {
    async fn stream_audio_turn(
        &self,
        request: LlmRequest,
        wav_or_pcm: &[u8],
        on_chunk: std::sync::Arc<dyn Fn(String) + Send + Sync>,
    ) -> DomainResult<StreamingVoiceTurnOutcome>;

    fn active_model(&self) -> String;
}

/// Outbound Port: Text-to-speech + NPC voice-profile resolution.
#[async_trait]
pub trait TTSPort: Send + Sync {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile;
    async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult>;
}

/// Outbound Hexagonal Port (Optional): Real-time Voice-to-Voice conversion (e.g. Streaming RVC
/// using pre-trained Skyrim EN/RU `.pth`/`.index` models, M42-1 / journal#771).
/// Sits cleanly between any audio source (`OpenAI Realtime` 24kHz PCM stream or `TTSPort` WAV)
/// and SKSE 3D audio playback. Defaults to [`NoopVoiceConverter`] for zero overhead when disabled.
#[async_trait]
pub trait VoiceConverterPort: Send + Sync {
    fn is_enabled(&self) -> bool {
        true
    }

    fn endpoint_url(&self) -> Option<&str> {
        None
    }

    async fn convert_pcm_chunk(
        &self,
        npc_id: &str,
        voice_type: &str,
        lang: &str,
        sample_rate: u32,
        pcm16_le: &[u8],
    ) -> DomainResult<Vec<u8>>;

    async fn convert_wav(
        &self,
        npc_id: &str,
        voice_type: &str,
        lang: &str,
        wav_bytes: &[u8],
    ) -> DomainResult<Vec<u8>>;
}

/// Default zero-overhead passthrough implementation of [`VoiceConverterPort`].
pub struct NoopVoiceConverter;

#[async_trait]
impl VoiceConverterPort for NoopVoiceConverter {
    fn is_enabled(&self) -> bool {
        false
    }

    async fn convert_pcm_chunk(
        &self,
        _npc_id: &str,
        _voice_type: &str,
        _lang: &str,
        _sample_rate: u32,
        pcm16_le: &[u8],
    ) -> DomainResult<Vec<u8>> {
        Ok(pcm16_le.to_vec())
    }

    async fn convert_wav(
        &self,
        _npc_id: &str,
        _voice_type: &str,
        _lang: &str,
        wav_bytes: &[u8],
    ) -> DomainResult<Vec<u8>> {
        Ok(wav_bytes.to_vec())
    }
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
