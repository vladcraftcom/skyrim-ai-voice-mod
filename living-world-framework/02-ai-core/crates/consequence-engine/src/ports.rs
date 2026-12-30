//! Clean Hexagonal Ports for `consequence-engine`.
//!
//! Host applications (Skyrim Sidecar, S.T.A.L.K.E.R. 2 UE5 Bridge, headless tests) implement
//! these traits to plug in any Knowledge Graph, any Game Event Stream, and any LLM provider.

use crate::model::{
    ActorDecision, ActorScope, ConsequencePlan, DecisionActionKind, DecisionCandidate,
    EngineResult, GameDirective, InboundWorldSignal, KnowledgeSnapshot, KnowledgeWriteIntent,
    LlmConsequenceDraft,
};
use async_trait::async_trait;
use uuid::Uuid;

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

/// Port 5: Agentic `Decisions` Layer — evaluates autonomous reactions from affected in-Skyrim NPCs
/// and off-stage macro rulers inside a committed consequence's blast radius (M27-2, journal#523).
#[async_trait]
pub trait DecisionMakerPort: Send + Sync {
    async fn decide_reaction(
        &self,
        plan: &ConsequencePlan,
        candidate: &DecisionCandidate,
    ) -> EngineResult<Option<ActorDecision>>;
}

/// Deterministic zero-LLM fallback `DecisionMakerPort` driven by actor scope, role, mood, and motives.
#[derive(Debug, Default, Clone, Copy)]
pub struct HeuristicDecisionMaker;

#[async_trait]
impl DecisionMakerPort for HeuristicDecisionMaker {
    async fn decide_reaction(
        &self,
        plan: &ConsequencePlan,
        candidate: &DecisionCandidate,
    ) -> EngineResult<Option<ActorDecision>> {
        let uid = &Uuid::new_v4().simple().to_string()[..8];
        let decision_id = format!("dec_{}_{}", plan.consequence_id, uid);
        let role_lower = candidate
            .role
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        let motives_joined = candidate.motivations.join(" ").to_ascii_lowercase();

        let (action_kind, rationale, mood_delta, spawned_directives) =
            if motives_joined.contains("avoid conflict") || role_lower.contains("cautious") {
                (
                    DecisionActionKind::Inaction,
                    format!(
                        "{} weighed the fallout from '{}' in {} and deliberately chose inaction to avoid escalation.",
                        candidate.actor_name, plan.template_id, plan.location_name
                    ),
                    -2,
                    Vec::new(),
                )
            } else if candidate.actor_scope == ActorScope::MacroRuler {
                let kind = if role_lower.contains("trade") || role_lower.contains("merchant") {
                    DecisionActionKind::ShiftTariffs
                } else {
                    DecisionActionKind::IssueDecree
                };
                let summary = format!(
                    "{} responded to '{}' with a cross-border decree affecting {}.",
                    candidate.actor_name, plan.aftermath_summary, plan.location_name
                );
                let dir = GameDirective::NotifyPlayer {
                    category: "decision".into(),
                    title: candidate.actor_name.clone(),
                    summary: summary.clone(),
                    detail: format!("Macro decision linked to {}", plan.consequence_id),
                    game_time_hours: plan.game_time_hours,
                };
                (kind, summary, -5, vec![dir])
            } else if role_lower.contains("jarl") || role_lower.contains("guard") || role_lower.contains("captain") {
                let summary = format!(
                    "{} dispatched a hold patrol in {} in response to '{}'.",
                    candidate.actor_name, plan.location_name, plan.aftermath_summary
                );
                let dir = GameDirective::SpawnActors {
                    encounter_id: format!("patrol_{uid}"),
                    archetype_id: "whiterun_guard".into(),
                    count: 2,
                    custom_name: Some(format!("{}'s Patrol", candidate.actor_name)),
                    location_id: candidate.location_id.clone(),
                    hostile_to_player: false,
                    faction_tag: Some(candidate.location_id.clone()),
                };
                (DecisionActionKind::DispatchPatrol, summary, -4, vec![dir])
            } else {
                let summary = format!(
                    "{} spread urgent word across {} after '{}'.",
                    candidate.actor_name, plan.location_name, plan.aftermath_summary
                );
                let dir = GameDirective::AgentReactionDirective {
                    actor_id: candidate.actor_id.clone(),
                    location_id: candidate.location_id.clone(),
                    reaction_prompt: summary.clone(),
                    urgency: 0.7,
                };
                (DecisionActionKind::SpreadRumor, summary, -3, vec![dir])
            };

        Ok(Some(ActorDecision {
            decision_id,
            trigger_consequence_id: plan.consequence_id.clone(),
            deciding_actor_id: candidate.actor_id.clone(),
            deciding_actor_name: candidate.actor_name.clone(),
            actor_scope: candidate.actor_scope,
            action_kind,
            rationale,
            mood_delta,
            spawned_directives,
            commit_ref: None,
            game_time_hours: plan.game_time_hours,
        }))
    }
}
