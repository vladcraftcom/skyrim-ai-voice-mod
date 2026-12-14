//! Game-agnostic `ConsequenceDirector` orchestrator.
//!
//! Coordinates `KnowledgeAdapterPort`, `GameStreamAdapterPort`, `DirectorLlmPort`,
//! and `DirectorTelemetryPort` with cooldown & significance gating.

use crate::catalogs::{ConsequenceCatalog, ConsequenceTemplate};
use crate::model::{
    ConsequencePlan, ConsequencePolicy, DirectorStatus, EngineError, EngineResult,
    EvaluationOutcome, GameDirective, InboundWorldSignal, KnowledgeWriteIntent,
    ScenarioDirectiveRequest,
};
use crate::ports::{
    DirectorLlmPort, DirectorTelemetryPort, GameStreamAdapterPort, KnowledgeAdapterPort,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

struct DirectorState {
    policy: ConsequencePolicy,
    last_triggered_at: Option<Instant>,
    recent_plans: Vec<ConsequencePlan>,
    total_generated: usize,
    llm_generated: usize,
    template_generated: usize,
}

/// Standalone, decoupled AI Consequence & Agent Directive Orchestrator.
pub struct ConsequenceDirector {
    catalog: ConsequenceCatalog,
    knowledge: Arc<dyn KnowledgeAdapterPort>,
    game_stream: Arc<dyn GameStreamAdapterPort>,
    llm: Arc<dyn DirectorLlmPort>,
    telemetry: Arc<dyn DirectorTelemetryPort>,
    state: Mutex<DirectorState>,
}

impl ConsequenceDirector {
    pub fn new(
        catalog: ConsequenceCatalog,
        knowledge: Arc<dyn KnowledgeAdapterPort>,
        game_stream: Arc<dyn GameStreamAdapterPort>,
        llm: Arc<dyn DirectorLlmPort>,
        telemetry: Arc<dyn DirectorTelemetryPort>,
        policy: ConsequencePolicy,
    ) -> Self {
        Self {
            catalog,
            knowledge,
            game_stream,
            llm,
            telemetry,
            state: Mutex::new(DirectorState {
                policy,
                last_triggered_at: None,
                recent_plans: Vec::new(),
                total_generated: 0,
                llm_generated: 0,
                template_generated: 0,
            }),
        }
    }

    pub fn policy(&self) -> ConsequencePolicy {
        self.state.lock().unwrap().policy.clone()
    }

    pub fn update_policy(&self, policy: ConsequencePolicy) {
        let mut st = self.state.lock().unwrap();
        st.policy = policy;
    }

    pub fn status(&self) -> DirectorStatus {
        let st = self.state.lock().unwrap();
        let remaining = match st.last_triggered_at {
            Some(last) => {
                let cd = Duration::from_secs(st.policy.cooldown_secs);
                cd.saturating_sub(last.elapsed()).as_secs()
            }
            None => 0,
        };
        DirectorStatus {
            game_id: self.catalog.game_id.clone(),
            policy: st.policy.clone(),
            total_generated: st.total_generated,
            llm_generated: st.llm_generated,
            template_generated: st.template_generated,
            seconds_until_next_eligible: remaining,
        }
    }

    /// Returns recent generated `ConsequencePlan`s (newest first).
    pub fn recent_plans(&self) -> Vec<ConsequencePlan> {
        self.state
            .lock()
            .map(|st| st.recent_plans.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    /// Evaluates an `InboundWorldSignal` against policy/cooldown, queries `KnowledgeAdapterPort`,
    /// synthesizes a consequence (via `DirectorLlmPort` or `ConsequenceCatalog` fallback),
    /// commits `KnowledgeWriteIntent`s, and dispatches `GameDirective`s via `GameStreamAdapterPort`.
    pub async fn evaluate_signal(
        &self,
        signal: &InboundWorldSignal,
        template_override: Option<&str>,
        target_actor_override: Option<&str>,
        force: bool,
    ) -> EngineResult<EvaluationOutcome> {
        let (policy, skip_reason) = {
            let st = self.state.lock().unwrap();
            let reason = if !force && !st.policy.enabled {
                Some("director_disabled".to_string())
            } else if !force
                && signal.event_kind == "player_quest_completed"
                && !st.policy.experimental_quest_sequels
            {
                Some("experimental_quest_sequels_disabled".to_string())
            } else if !force && signal.significance < st.policy.min_significance {
                Some(format!(
                    "below_min_significance ({:.2} < {:.2})",
                    signal.significance, st.policy.min_significance
                ))
            } else if !force && st.total_generated >= st.policy.max_per_session {
                Some(format!(
                    "session_cap_reached ({}/{})",
                    st.total_generated, st.policy.max_per_session
                ))
            } else if !force
                && let Some(last) = st.last_triggered_at
                && last.elapsed() < Duration::from_secs(st.policy.cooldown_secs)
            {
                let rem = Duration::from_secs(st.policy.cooldown_secs)
                    .saturating_sub(last.elapsed())
                    .as_secs();
                Some(format!("cooldown_active ({rem}s remaining)"))
            } else {
                None
            };
            (st.policy.clone(), reason)
        };

        self.telemetry
            .emit(
                "director:signal_evaluated",
                serde_json::json!({
                    "signal_id": signal.signal_id,
                    "game_id": signal.game_id,
                    "event_kind": signal.event_kind,
                    "location_id": signal.location_id,
                    "significance": signal.significance,
                    "force": force,
                    "accepted": skip_reason.is_none(),
                    "skip_reason": skip_reason,
                }),
            )
            .await;

        if let Some(reason) = skip_reason {
            return Ok(EvaluationOutcome::Skipped { reason });
        }

        let tmpl = self
            .pick_template(signal, template_override)
            .ok_or_else(|| EngineError::InvalidConfig("consequence catalog has no templates".into()))?;

        // 1. Fetch minimal context from KnowledgeAdapterPort.
        let snapshot = self
            .knowledge
            .fetch_context(&signal.location_id, signal.primary_actor_id.as_deref())
            .await?;

        // Resolve primary actor & location name cleanly from signal or snapshot.
        let location_name = if !signal.location_name.trim().is_empty() {
            signal.location_name.clone()
        } else if !snapshot.location_name.trim().is_empty() {
            snapshot.location_name.clone()
        } else {
            signal.location_id.clone()
        };
        let fallback_actor = snapshot.local_actors.iter().find(|a| !a.is_dead);
        let primary_actor_id = signal
            .primary_actor_id
            .clone()
            .or_else(|| fallback_actor.map(|a| a.actor_id.clone()));
        let primary_actor_name = signal
            .primary_actor_name
            .clone()
            .or_else(|| fallback_actor.map(|a| a.name.clone()));

        // 2. Try optional LLM synthesis if policy.use_llm is true; gracefully fall back to template.
        let llm_draft = if policy.use_llm {
            self.llm
                .synthesize_consequence(signal, &snapshot, &tmpl.item_base_archetype_id)
                .await
                .ok()
                .flatten()
        } else {
            None
        };

        // [EXPERIMENTAL] Quest Follow-Up / Sequel mode: allow the LLM Orchestrator to
        // intentionally decide that a completed quest does NOT warrant a narrative sequel.
        if signal.event_kind == "player_quest_completed"
            && let Some(ref draft) = llm_draft
            && draft.authored_quest.is_none()
            && let Some(ref reason) = draft.skip_sequel_reason
            && !reason.trim().is_empty()
        {
            let skip = format!("experimental_sequel_skipped: {}", reason.trim());
            self.telemetry
                .emit(
                    "director:signal_evaluated",
                    serde_json::json!({
                        "signal_id": signal.signal_id,
                        "game_id": signal.game_id,
                        "event_kind": signal.event_kind,
                        "location_id": signal.location_id,
                        "significance": signal.significance,
                        "force": force,
                        "accepted": false,
                        "skip_reason": skip,
                    }),
                )
                .await;
            return Ok(EvaluationOutcome::Skipped { reason: skip });
        }

        let mut plan = self.build_plan(
            tmpl,
            signal,
            &location_name,
            primary_actor_id,
            primary_actor_name,
            snapshot.player_name.as_deref(),
            target_actor_override,
            llm_draft,
        );

        // 3. Commit knowledge write intents via KnowledgeAdapterPort.
        let commit_ref = self
            .knowledge
            .commit_intents(
                &plan.consequence_id,
                &format!(
                    "ConsequenceDirector({}): {} @ {}",
                    if plan.generated_by_llm { "llm" } else { "template" },
                    plan.template_id,
                    plan.location_name
                ),
                plan.game_time_hours,
                &plan.knowledge_writes,
            )
            .await?;
        plan.commit_ref = Some(commit_ref.clone());

        self.telemetry
            .emit(
                "director:consequence_committed",
                serde_json::json!({
                    "consequence_id": plan.consequence_id,
                    "source_signal_id": plan.source_signal_id,
                    "template_id": plan.template_id,
                    "game_id": plan.game_id,
                    "generated_by_llm": plan.generated_by_llm,
                    "location_id": plan.location_id,
                    "location_name": plan.location_name,
                    "aftermath_summary": plan.aftermath_summary,
                    "commit_ref": commit_ref,
                    "write_intents_count": plan.knowledge_writes.len(),
                }),
            )
            .await;

        // 4. Dispatch abstract directives via GameStreamAdapterPort.
        let dispatched_count = self
            .game_stream
            .dispatch_directives(&plan.game_directives, plan.game_time_hours)
            .await?;

        self.telemetry
            .emit(
                "director:directives_dispatched",
                serde_json::json!({
                    "consequence_id": plan.consequence_id,
                    "game_id": plan.game_id,
                    "directives_count": plan.game_directives.len(),
                    "dispatched_count": dispatched_count,
                    "generated_by_llm": plan.generated_by_llm,
                }),
            )
            .await;

        // 5. Update rate-limit state & ring buffer.
        {
            let mut st = self.state.lock().unwrap();
            st.last_triggered_at = Some(Instant::now());
            st.total_generated += 1;
            if plan.generated_by_llm {
                st.llm_generated += 1;
            } else {
                st.template_generated += 1;
            }
            st.recent_plans.push(plan.clone());
            if st.recent_plans.len() > 50 {
                let excess = st.recent_plans.len() - 50;
                st.recent_plans.drain(0..excess);
            }
        }

        Ok(EvaluationOutcome::Triggered {
            plan: Box::new(plan),
            dispatched_count,
        })
    }

    /// M17-1: Executes an arbitrary composite scenario (courier letters, custom items, NPC spawns,
    /// multi-sided skirmishes, KG aftermath) through the decoupled `KnowledgeAdapterPort` and
    /// `GameStreamAdapterPort`. 100% game-agnostic.
    pub async fn execute_scenario(
        &self,
        req: &ScenarioDirectiveRequest,
        game_time_hours: f64,
    ) -> EngineResult<(ConsequencePlan, usize)> {
        let uid = &Uuid::new_v4().simple().to_string()[..8];
        let scenario_id = req
            .scenario_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("scen_{uid}"));
        let location_name = req
            .location_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| req.location_id.clone());

        let mut writes = req.knowledge_writes.clone();
        if writes.is_empty() && !req.summary.trim().is_empty() {
            let mut meta = HashMap::new();
            meta.insert("scenario_id".into(), serde_json::json!(scenario_id));
            writes.push(KnowledgeWriteIntent::SettlementAftermath {
                node_id: scenario_id.clone(),
                label: "director_scenario".into(),
                location_id: req.location_id.clone(),
                summary: req.summary.clone(),
                metadata: meta,
            });
        }

        let commit_ref = self
            .knowledge
            .commit_intents(
                &scenario_id,
                &format!("DirectorScenario: {} @ {}", scenario_id, location_name),
                game_time_hours,
                &writes,
            )
            .await?;

        let plan = ConsequencePlan {
            consequence_id: scenario_id.clone(),
            source_signal_id: scenario_id.clone(),
            template_id: "director_scenario".into(),
            game_id: self.catalog.game_id.clone(),
            generated_by_llm: false,
            location_id: req.location_id.clone(),
            location_name: location_name.clone(),
            primary_actor_id: None,
            primary_actor_name: None,
            aftermath_summary: req.summary.clone(),
            knowledge_writes: writes,
            game_directives: req.directives.clone(),
            commit_ref: Some(commit_ref.clone()),
            game_time_hours,
        };

        self.telemetry
            .emit(
                "director:consequence_committed",
                serde_json::json!({
                    "consequence_id": plan.consequence_id,
                    "source_signal_id": plan.source_signal_id,
                    "template_id": plan.template_id,
                    "game_id": plan.game_id,
                    "generated_by_llm": false,
                    "location_id": plan.location_id,
                    "location_name": plan.location_name,
                    "aftermath_summary": plan.aftermath_summary,
                    "commit_ref": commit_ref,
                    "write_intents_count": plan.knowledge_writes.len(),
                }),
            )
            .await;

        let dispatched_count = self
            .game_stream
            .dispatch_directives(&plan.game_directives, game_time_hours)
            .await?;

        self.telemetry
            .emit(
                "director:directives_dispatched",
                serde_json::json!({
                    "consequence_id": plan.consequence_id,
                    "game_id": plan.game_id,
                    "directives_count": plan.game_directives.len(),
                    "dispatched_count": dispatched_count,
                    "generated_by_llm": false,
                }),
            )
            .await;

        {
            let mut st = self.state.lock().unwrap();
            st.total_generated += 1;
            st.template_generated += 1;
            st.recent_plans.push(plan.clone());
            if st.recent_plans.len() > 50 {
                let excess = st.recent_plans.len() - 50;
                st.recent_plans.drain(0..excess);
            }
        }

        Ok((plan, dispatched_count))
    }

    fn pick_template<'a>(
        &'a self,
        signal: &InboundWorldSignal,
        template_override: Option<&str>,
    ) -> Option<&'a ConsequenceTemplate> {
        if let Some(id) = template_override.map(str::trim).filter(|s| !s.is_empty())
            && let Some(found) = self
                .catalog
                .templates
                .iter()
                .find(|t| t.id.eq_ignore_ascii_case(id))
        {
            return Some(found);
        }
        self.catalog
            .templates
            .iter()
            .find(|t| {
                t.trigger_event_kinds
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(&signal.event_kind))
                    || t.trigger_categories
                        .iter()
                        .any(|c| c.eq_ignore_ascii_case(&signal.category))
            })
            .or_else(|| self.catalog.templates.first())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_plan(
        &self,
        tmpl: &ConsequenceTemplate,
        signal: &InboundWorldSignal,
        location_name: &str,
        primary_actor_id: Option<String>,
        primary_actor_name: Option<String>,
        player_name: Option<&str>,
        target_actor_override: Option<&str>,
        llm_draft: Option<crate::model::LlmConsequenceDraft>,
    ) -> ConsequencePlan {
        let uid = &Uuid::new_v4().simple().to_string()[..8];
        let actor_label = primary_actor_name
            .clone()
            .unwrap_or_else(|| "a local figure".to_string());
        let default_player = if self.catalog.game_id == "stalker2" {
            "Stalker"
        } else {
            "Traveler"
        };
        let player_label = player_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_player);

        let render = |s: &str| {
            s.replace("{actor}", &actor_label)
                .replace("{npc}", &actor_label)
                .replace("{player}", player_label)
                .replace("{location}", location_name)
                .replace("{reward}", &tmpl.reward_currency.to_string())
        };

        let generated_by_llm = llm_draft.is_some();
        let default_item_name = render(&tmpl.item_custom_name_template);
        let item_name = llm_draft
            .as_ref()
            .and_then(|d| d.custom_item_name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_item_name);

        let render_with_item = |s: &str| render(s).replace("{item}", &item_name);

        let aftermath_summary = llm_draft
            .as_ref()
            .map(|d| d.aftermath_summary.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| render_with_item(&tmpl.aftermath_summary_template));

        let local_memory = llm_draft
            .as_ref()
            .and_then(|d| d.local_actor_memory.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| render_with_item(&tmpl.local_memory_template));

        let contract_sender = llm_draft
            .as_ref()
            .and_then(|d| d.contract_sender.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| render_with_item(&tmpl.contract_sender_template));
        let contract_title = llm_draft
            .as_ref()
            .and_then(|d| d.contract_title.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| render_with_item(&tmpl.contract_title_template));
        let contract_body = llm_draft
            .as_ref()
            .and_then(|d| d.contract_body.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| render_with_item(&tmpl.contract_body_template));
        let reward_currency = llm_draft
            .as_ref()
            .and_then(|d| d.reward_currency)
            .map(|r| r.clamp(50, 25_000))
            .unwrap_or(tmpl.reward_currency);

        let base_archetype_id = llm_draft
            .as_ref()
            .and_then(|d| d.base_archetype_id.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| tmpl.item_base_archetype_id.clone());
        let item_lore = llm_draft
            .as_ref()
            .and_then(|d| d.custom_item_lore.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| render_with_item(&tmpl.item_lore_template));
        let power_multiplier = llm_draft
            .as_ref()
            .and_then(|d| d.power_multiplier)
            .map(|m| m.clamp(1.1, 3.0))
            .unwrap_or(tmpl.item_power_multiplier);
        let agent_reaction_prompt = llm_draft
            .as_ref()
            .and_then(|d| d.agent_reaction_prompt.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| render_with_item(&tmpl.agent_reaction_template));

        let consequence_id = format!("conseq_{}_{}", tmpl.id, uid);
        let mut meta = HashMap::new();
        meta.insert("source_signal_id".into(), serde_json::json!(signal.signal_id));
        meta.insert("template_id".into(), serde_json::json!(tmpl.id));
        meta.insert("generated_by_llm".into(), serde_json::json!(generated_by_llm));
        meta.insert("custom_item_name".into(), serde_json::json!(item_name));
        meta.insert("base_archetype_id".into(), serde_json::json!(base_archetype_id));

        let mut knowledge_writes = vec![KnowledgeWriteIntent::SettlementAftermath {
            node_id: consequence_id.clone(),
            label: format!("consequence_{}", tmpl.id),
            location_id: signal.location_id.clone(),
            summary: aftermath_summary.clone(),
            metadata: meta,
        }];
        if let Some(ref actor_id) = primary_actor_id {
            knowledge_writes.push(KnowledgeWriteIntent::ActorMemoryFact {
                node_id: format!("{consequence_id}_mem_0"),
                actor_id: actor_id.clone(),
                summary: local_memory,
                hud_memory_notice: None,
            });
        }

        let target_actor_id = target_actor_override
            .map(|s| s.to_string())
            .or_else(|| primary_actor_id.clone());

        let authored_quest_has_contract = llm_draft
            .as_ref()
            .and_then(|d| d.authored_quest.as_ref())
            .map(|q| {
                q.opening_directives
                    .iter()
                    .any(|dir| matches!(dir, GameDirective::DeliverContract { .. }))
            })
            .unwrap_or(false);

        let mut game_directives = Vec::new();
        if !authored_quest_has_contract {
            game_directives.push(GameDirective::DeliverContract {
                quest_id: format!("quest_{consequence_id}"),
                sender: contract_sender,
                title: contract_title,
                body: contract_body,
                target_location_id: signal.location_id.clone(),
                reward_currency,
            });
        }
        game_directives.push(GameDirective::SpawnCustomArtifact {
            item_id: format!("item_{consequence_id}"),
            base_archetype_id: base_archetype_id.clone(),
            custom_name: item_name.clone(),
            lore_description: item_lore,
            power_multiplier,
            value_bonus: tmpl.item_value_bonus,
            target_actor_id,
            target_location_id: signal.location_id.clone(),
        });
        game_directives.push(GameDirective::NotifyPlayer {
            category: "consequence".into(),
            title: location_name.to_string(),
            summary: aftermath_summary.clone(),
            detail: format!(
                "{} Item: {} ({})",
                if generated_by_llm { "AI" } else { "Template" },
                item_name,
                base_archetype_id
            ),
            game_time_hours: signal.game_time_hours,
        });

        if let Some(ref actor_id) = primary_actor_id {
            game_directives.push(GameDirective::AgentReactionDirective {
                actor_id: actor_id.clone(),
                location_id: signal.location_id.clone(),
                reaction_prompt: agent_reaction_prompt,
                urgency: signal.significance.clamp(0.0, 1.0),
            });
        }

        if let Some(draft) = llm_draft {
            if let Some(bp) = draft.authored_quest {
                game_directives.push(GameDirective::AuthorQuest(Box::new(bp)));
            }
            for extra in draft.extra_directives {
                game_directives.push(extra);
            }
        }

        ConsequencePlan {
            consequence_id,
            source_signal_id: signal.signal_id.clone(),
            template_id: tmpl.id.clone(),
            game_id: self.catalog.game_id.clone(),
            generated_by_llm,
            location_id: signal.location_id.clone(),
            location_name: location_name.to_string(),
            primary_actor_id,
            primary_actor_name,
            aftermath_summary,
            knowledge_writes,
            game_directives,
            commit_ref: None,
            game_time_hours: signal.game_time_hours,
        }
    }
}
