//! Clean Hexagonal Ports for `consequence-engine`.
//!
//! Host applications (Skyrim Sidecar, S.T.A.L.K.E.R. 2 UE5 Bridge, headless tests) implement
//! these traits to plug in any Knowledge Graph, any Game Event Stream, and any LLM provider.

use crate::model::{
    EngineResult, GameDirective, InboundWorldSignal, KnowledgeSnapshot, KnowledgeWriteIntent,
    LlmConsequenceDraft,
};
use async_trait::async_trait;

/// Port 1: Read minimal world/actor context & commit abstract knowledge write intents.
#[async_trait]
pub trait KnowledgeAdapterPort: Send + Sync {
    async fn fetch_context(
        &self,
        location_id: &str,
        primary_actor_id: Option<&str>,
    ) -> EngineResult<KnowledgeSnapshot>;

    async fn commit_intents(
        &self,
        consequence_id: &str,
        summary: &str,
        game_time_hours: f64,
        intents: &[KnowledgeWriteIntent],
    ) -> EngineResult<String>;
}

/// Port 2: Dispatch abstract consequence directives to the host game engine / stream.
#[async_trait]
pub trait GameStreamAdapterPort: Send + Sync {
    async fn dispatch_directives(
        &self,
        directives: &[GameDirective],
        game_time_hours: f64,
    ) -> EngineResult<usize>;
}

/// Port 3: Optional LLM synthesis for bespoke, on-the-fly consequences, contracts & custom items.
#[async_trait]
pub trait DirectorLlmPort: Send + Sync {
    async fn synthesize_consequence(
        &self,
        signal: &InboundWorldSignal,
        snapshot: &KnowledgeSnapshot,
        fallback_archetype_id: &str,
    ) -> EngineResult<Option<LlmConsequenceDraft>>;
}

/// Zero-LLM default implementation of `DirectorLlmPort` (always falls back to catalog templates).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopDirectorLlm;

#[async_trait]
impl DirectorLlmPort for NoopDirectorLlm {
    async fn synthesize_consequence(
        &self,
        _signal: &InboundWorldSignal,
        _snapshot: &KnowledgeSnapshot,
        _fallback_archetype_id: &str,
    ) -> EngineResult<Option<LlmConsequenceDraft>> {
        Ok(None)
    }
}

/// Port 4: Structured observability / callback telemetry port.
#[async_trait]
pub trait DirectorTelemetryPort: Send + Sync {
    async fn emit(&self, event_name: &str, payload: serde_json::Value);
}

/// No-op telemetry implementation for benchmarks or minimal embeds.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopDirectorTelemetry;

#[async_trait]
impl DirectorTelemetryPort for NoopDirectorTelemetry {
    async fn emit(&self, _event_name: &str, _payload: serde_json::Value) {}
}
