use crate::error::DomainResult;
use crate::model::{
    CommitId, CommitRecord, DynamicQuest, EntityId, EscalationKey, GraphDelta, NpcProfile,
    PendingWorldAftermath, RelationshipEdge, SubgraphView, WorldEvent,
};
use crate::ports::{KnowledgeGraphPort, LLMPort, LlmRequest, LlmResponse};
use crate::world_pack::WorldPack;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

/// Classifies the raw telemetry stream kind recorded in a per-session immutable SQLite audit log
/// (Milestone 20, journal#394, journal#397).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditStreamKind {
    GameEvent,
    GameCommand,
    CommandAck,
    LlmRequest,
    LlmResponse,
    KgCommit,
    DirectorDecision,
    QuestLifecycle,
    SystemNotice,
}

impl AuditStreamKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GameEvent => "game_event",
            Self::GameCommand => "game_command",
            Self::CommandAck => "command_ack",
            Self::LlmRequest => "llm_request",
            Self::LlmResponse => "llm_response",
            Self::KgCommit => "kg_commit",
            Self::DirectorDecision => "director_decision",
            Self::QuestLifecycle => "quest_lifecycle",
            Self::SystemNotice => "system_notice",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "game_event" => Some(Self::GameEvent),
            "game_command" => Some(Self::GameCommand),
            "command_ack" => Some(Self::CommandAck),
            "llm_request" => Some(Self::LlmRequest),
            "llm_response" => Some(Self::LlmResponse),
            "kg_commit" => Some(Self::KgCommit),
            "director_decision" => Some(Self::DirectorDecision),
            "quest_lifecycle" => Some(Self::QuestLifecycle),
            "system_notice" => Some(Self::SystemNotice),
            _ => None,
        }
    }
}

/// Input payload for appending a raw record to the active session's append-only SQLite audit log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewAuditRecord {
    pub game_time_hours: f64,
    pub commit_id: Option<String>,
    pub correlation_id: Option<String>,
    pub stream_kind: AuditStreamKind,
    pub source: String,
    pub summary: String,
    pub raw_json: String,
}

/// A persisted row in a per-session immutable SQLite audit log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionAuditRecord {
    pub seq: u64,
    pub session_id: String,
    pub wall_ts_ms: i64,
    pub game_time_hours: f64,
    pub commit_id: Option<String>,
    pub correlation_id: Option<String>,
    pub stream_kind: AuditStreamKind,
    pub source: String,
    pub summary: String,
    pub raw_json: String,
}

/// Metadata describing one per-session SQLite audit database file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionAuditInfo {
    pub session_id: String,
    pub file_name: String,
    pub file_path: String,
    pub save_name: String,
    pub player_name: Option<String>,
    pub initial_commit_id: Option<String>,
    pub started_at_ms: i64,
    pub closed_at_ms: Option<i64>,
    pub sealed: bool,
    pub is_active: bool,
    pub record_count: u64,
    pub file_size_bytes: u64,
}

/// Filter & pagination parameters for reading records from a session SQLite file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionAuditQuery {
    pub offset: u64,
    pub limit: u64,
    pub stream_kind: Option<AuditStreamKind>,
    pub commit_id: Option<String>,
    pub search: Option<String>,
}

/// Paginated response for `read_session_records`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionAuditPage {
    pub session: SessionAuditInfo,
    pub total: u64,
    pub offset: u64,
    pub limit: u64,
    pub records: Vec<SessionAuditRecord>,
}

/// Step-by-step retrospective snapshot for `read_session_step`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionAuditStep {
    pub session: SessionAuditInfo,
    pub record: SessionAuditRecord,
    pub correlated: Vec<SessionAuditRecord>,
    pub total_records: u64,
}

/// Hexagonal port for the per-session immutable append-only SQLite raw audit log (P-1, M20).
#[async_trait]
pub trait SessionAuditPort: Send + Sync {
    /// Seals any currently active session permanently and opens a brand-new SQLite file.
    async fn open_new_session(
        &self,
        save_name: &str,
        player_name: Option<&str>,
        initial_commit_id: Option<&str>,
    ) -> DomainResult<SessionAuditInfo>;

    /// Appends a raw record to the active session, returning its monotonic sequence number (`seq`).
    async fn append(&self, record: NewAuditRecord) -> DomainResult<u64>;

    /// Synchronous append helper for non-async call sites.
    fn append_sync(&self, record: NewAuditRecord) -> DomainResult<u64>;

    /// Permanently flushes and seals the currently active session SQLite file.
    async fn seal_active_session(&self) -> DomainResult<Option<SessionAuditInfo>>;

    /// Returns metadata for the currently active session, if any.
    async fn active_session(&self) -> DomainResult<Option<SessionAuditInfo>>;

    /// Lists all session SQLite files (newest first), opening closed files strictly read-only.
    async fn list_sessions(&self) -> DomainResult<Vec<SessionAuditInfo>>;

    /// Reads paginated raw records from a session SQLite file (strictly read-only for closed files).
    async fn read_session_records(
        &self,
        session_id: &str,
        query: SessionAuditQuery,
    ) -> DomainResult<SessionAuditPage>;

    /// Reads a single step `seq` plus any records sharing its `correlation_id`.
    async fn read_session_step(
        &self,
        session_id: &str,
        seq: u64,
    ) -> DomainResult<Option<SessionAuditStep>>;
}

/// No-op implementation used in tests or headless runs where disk audit logging is not enabled.
#[derive(Debug, Default)]
pub struct NoopSessionAuditPort;

#[async_trait]
impl SessionAuditPort for NoopSessionAuditPort {
    async fn open_new_session(
        &self,
        save_name: &str,
        player_name: Option<&str>,
        initial_commit_id: Option<&str>,
    ) -> DomainResult<SessionAuditInfo> {
        Ok(SessionAuditInfo {
            session_id: "noop".into(),
            file_name: "noop.sqlite".into(),
            file_path: String::new(),
            save_name: save_name.to_string(),
            player_name: player_name.map(str::to_string),
            initial_commit_id: initial_commit_id.map(str::to_string),
            started_at_ms: 0,
            closed_at_ms: None,
            sealed: false,
            is_active: false,
            record_count: 0,
            file_size_bytes: 0,
        })
    }

    async fn append(&self, _record: NewAuditRecord) -> DomainResult<u64> {
        Ok(0)
    }

    fn append_sync(&self, _record: NewAuditRecord) -> DomainResult<u64> {
        Ok(0)
    }

    async fn seal_active_session(&self) -> DomainResult<Option<SessionAuditInfo>> {
        Ok(None)
    }

    async fn active_session(&self) -> DomainResult<Option<SessionAuditInfo>> {
        Ok(None)
    }

    async fn list_sessions(&self) -> DomainResult<Vec<SessionAuditInfo>> {
        Ok(Vec::new())
    }

    async fn read_session_records(
        &self,
        session_id: &str,
        query: SessionAuditQuery,
    ) -> DomainResult<SessionAuditPage> {
        Ok(SessionAuditPage {
            session: SessionAuditInfo {
                session_id: session_id.to_string(),
                file_name: String::new(),
                file_path: String::new(),
                save_name: String::new(),
                player_name: None,
                initial_commit_id: None,
                started_at_ms: 0,
                closed_at_ms: None,
                sealed: true,
                is_active: false,
                record_count: 0,
                file_size_bytes: 0,
            },
            total: 0,
            offset: query.offset,
            limit: query.limit,
            records: Vec::new(),
        })
    }

    async fn read_session_step(
        &self,
        _session_id: &str,
        _seq: u64,
    ) -> DomainResult<Option<SessionAuditStep>> {
        Ok(None)
    }
}

/// Decorator over any `LLMPort` that appends every raw `LlmRequest` and `LlmResponse`
/// (with latency/error and shared `correlation_id`) into the active `SessionAuditPort`
/// (Milestone 20, journal#394, journal#408).
pub struct AuditingLlmWrapper {
    inner: Arc<dyn LLMPort>,
    audit: Arc<dyn SessionAuditPort>,
}

impl AuditingLlmWrapper {
    pub fn new(inner: Arc<dyn LLMPort>, audit: Arc<dyn SessionAuditPort>) -> Self {
        Self { inner, audit }
    }
}

#[async_trait]
impl LLMPort for AuditingLlmWrapper {
    async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
        let corr_id = format!("llm_{}", Uuid::new_v4().simple());
        let model = self.inner.active_model();
        let source = if request.npc.id == "global_director" {
            "consequence_director".to_string()
        } else {
            format!("llm:{}", request.npc.id)
        };
        let commit_id = if request.knowledge.commit_id.trim().is_empty() {
            None
        } else {
            Some(request.knowledge.commit_id.clone())
        };
        let game_time = request.scene.game_time_hours;
        let npc_name = request.npc.name.clone();
        let conversation_id = request.conversation_id.clone();
        let user_preview: String = request.user_message.chars().take(120).collect();

        let req_raw = serde_json::json!({
            "model": model,
            "npc_id": request.npc.id,
            "npc_name": request.npc.name,
            "conversation_id": conversation_id,
            "request": &request,
        })
        .to_string();

        let _ = self
            .audit
            .append(NewAuditRecord {
                game_time_hours: game_time,
                commit_id: commit_id.clone(),
                correlation_id: Some(corr_id.clone()),
                stream_kind: AuditStreamKind::LlmRequest,
                source: source.clone(),
                summary: format!("[{model}] {npc_name} <- {user_preview}"),
                raw_json: req_raw,
            })
            .await;

        let started = Instant::now();
        let result = self.inner.generate(request).await;
        let latency_ms = started.elapsed().as_millis() as u64;

        match &result {
            Ok(resp) => {
                let reply_preview: String = resp.reply_text.chars().take(120).collect();
                let resp_raw = serde_json::json!({
                    "model": model,
                    "conversation_id": conversation_id,
                    "latency_ms": latency_ms,
                    "response": resp,
                })
                .to_string();
                let _ = self
                    .audit
                    .append(NewAuditRecord {
                        game_time_hours: game_time,
                        commit_id,
                        correlation_id: Some(corr_id),
                        stream_kind: AuditStreamKind::LlmResponse,
                        source,
                        summary: format!("[{model} {latency_ms}ms] {npc_name} -> {reply_preview}"),
                        raw_json: resp_raw,
                    })
                    .await;
            }
            Err(err) => {
                let resp_raw = serde_json::json!({
                    "model": model,
                    "latency_ms": latency_ms,
                    "error": err.to_string(),
                })
                .to_string();
                let _ = self
                    .audit
                    .append(NewAuditRecord {
                        game_time_hours: game_time,
                        commit_id,
                        correlation_id: Some(corr_id),
                        stream_kind: AuditStreamKind::LlmResponse,
                        source,
                        summary: format!("[{model} {latency_ms}ms ERROR] {npc_name}: {err}"),
                        raw_json: resp_raw,
                    })
                    .await;
            }
        }

        result
    }

    fn active_model(&self) -> String {
        self.inner.active_model()
    }

    fn set_model(&self, model: String) -> DomainResult<String> {
        self.inner.set_model(model)
    }

    fn take_last_native_audio(&self, npc_id: &str) -> Option<(String, u64)> {
        self.inner.take_last_native_audio(npc_id)
    }
}

/// Decorator over any `KnowledgeGraphPort` that records every `init_from_world_pack` and
/// `append_commit` (with full raw deltas JSON) into the active `SessionAuditPort`
/// (Milestone 20, journal#394, journal#408).
pub struct AuditingKgWrapper {
    inner: Arc<dyn KnowledgeGraphPort>,
    audit: Arc<dyn SessionAuditPort>,
}

impl AuditingKgWrapper {
    pub fn new(inner: Arc<dyn KnowledgeGraphPort>, audit: Arc<dyn SessionAuditPort>) -> Self {
        Self { inner, audit }
    }
}

#[async_trait]
impl KnowledgeGraphPort for AuditingKgWrapper {
    async fn init_from_world_pack(
        &self,
        world_pack: &WorldPack,
        game_time: f64,
    ) -> DomainResult<CommitId> {
        let cid = self.inner.init_from_world_pack(world_pack, game_time).await?;
        let raw_json = serde_json::json!({
            "commit_id": cid,
            "parent_id": serde_json::Value::Null,
            "game_id": world_pack.game_id,
            "world_name": world_pack.name,
            "game_time": game_time,
            "summary": "init_from_world_pack",
        })
        .to_string();
        let _ = self
            .audit
            .append(NewAuditRecord {
                game_time_hours: game_time,
                commit_id: Some(cid.clone()),
                correlation_id: None,
                stream_kind: AuditStreamKind::KgCommit,
                source: "kg".into(),
                summary: format!("KG init_from_world_pack ({}) -> {cid}", world_pack.name),
                raw_json,
            })
            .await;
        Ok(cid)
    }

    async fn append_commit(
        &self,
        parent: &CommitId,
        game_time: f64,
        summary: String,
        save_label: Option<String>,
        deltas: Vec<GraphDelta>,
    ) -> DomainResult<CommitId> {
        let deltas_snapshot = deltas.clone();
        let summary_snapshot = summary.clone();
        let save_label_snapshot = save_label.clone();
        let cid = self
            .inner
            .append_commit(parent, game_time, summary, save_label, deltas)
            .await?;
        let raw_json = serde_json::json!({
            "commit_id": cid,
            "parent_id": parent,
            "save_label": save_label_snapshot,
            "game_time": game_time,
            "summary": summary_snapshot,
            "deltas_count": deltas_snapshot.len(),
            "deltas": deltas_snapshot,
        })
        .to_string();
        let _ = self
            .audit
            .append(NewAuditRecord {
                game_time_hours: game_time,
                commit_id: Some(cid.clone()),
                correlation_id: None,
                stream_kind: AuditStreamKind::KgCommit,
                source: "kg".into(),
                summary: format!("KG commit ({} deltas): {summary_snapshot}", deltas_snapshot.len()),
                raw_json,
            })
            .await;
        Ok(cid)
    }

    async fn head(&self) -> DomainResult<Option<CommitId>> {
        self.inner.head().await
    }

    async fn checkout(&self, commit_id: &CommitId) -> DomainResult<CommitRecord> {
        self.inner.checkout(commit_id).await
    }

    async fn list_commits(&self) -> DomainResult<Vec<CommitRecord>> {
        self.inner.list_commits().await
    }

    async fn query_full(&self, commit_id: &CommitId) -> DomainResult<SubgraphView> {
        self.inner.query_full(commit_id).await
    }

    async fn query_for_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        current_game_time: f64,
    ) -> DomainResult<SubgraphView> {
        self.inner
            .query_for_npc(commit_id, npc_id, current_game_time)
            .await
    }

    async fn list_world_events(&self, commit_id: &CommitId) -> DomainResult<Vec<WorldEvent>> {
        self.inner.list_world_events(commit_id).await
    }

    async fn list_pending_aftermath(
        &self,
        commit_id: &CommitId,
    ) -> DomainResult<Vec<PendingWorldAftermath>> {
        self.inner.list_pending_aftermath(commit_id).await
    }

    async fn list_quests(&self, commit_id: &CommitId) -> DomainResult<Vec<DynamicQuest>> {
        self.inner.list_quests(commit_id).await
    }

    async fn list_triggered_escalations(
        &self,
        commit_id: &CommitId,
    ) -> DomainResult<HashSet<EscalationKey>> {
        self.inner.list_triggered_escalations(commit_id).await
    }

    async fn get_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
    ) -> DomainResult<Option<NpcProfile>> {
        self.inner.get_npc(commit_id, npc_id).await
    }

    async fn is_player_dead(&self, commit_id: &CommitId) -> DomainResult<bool> {
        self.inner.is_player_dead(commit_id).await
    }

    async fn get_relationship(
        &self,
        commit_id: &CommitId,
        source_npc_id: &EntityId,
        target_id_or_name: &str,
    ) -> DomainResult<RelationshipEdge> {
        self.inner
            .get_relationship(commit_id, source_npc_id, target_id_or_name)
            .await
    }

    async fn list_relationships_for_npc(
        &self,
        commit_id: &CommitId,
        source_npc_id: &EntityId,
    ) -> DomainResult<Vec<RelationshipEdge>> {
        self.inner
            .list_relationships_for_npc(commit_id, source_npc_id)
            .await
    }
}
