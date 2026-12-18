//! Game-agnostic `ConsequenceDirector` orchestrator.
//!
//! Coordinates `KnowledgeAdapterPort`, `GameStreamAdapterPort`, `DirectorLlmPort`,
//! and `DirectorTelemetryPort` with cooldown & significance gating.

use crate::catalogs::{ConsequenceCatalog, ConsequenceTemplate};
use crate::model::{
    ActorDecision, ConsequencePlan, ConsequencePolicy, DecisionActionKind, DecisionCandidate,
    DirectorStatus, EngineError, EngineResult, EvaluationOutcome, GameDirective,
    InboundWorldSignal, KnowledgeWriteIntent, MAX_CASCADE_DEPTH, ScenarioDirectiveRequest,
};
use crate::ports::{
    DecisionMakerPort, DirectorLlmPort, DirectorTelemetryPort, GameStreamAdapterPort,
    HeuristicDecisionMaker, KnowledgeAdapterPort,
};
use crate::theme_randomizer::QuestThemeRandomizer;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

struct DirectorState {
    policy: ConsequencePolicy,
    last_triggered_at: Option<Instant>,
    /// M26-3 (journal#528, #503): Per-arc / per-root-chain last trigger timestamp.
    arc_last_triggered: HashMap<String, Instant>,
    /// M26-3 (journal#533): Canonical base title per root arc so all letters in an arc sort together.
    arc_base_titles: HashMap<String, String>,
    recent_plans: Vec<ConsequencePlan>,
    /// M27-2 (journal#523): Ring buffer of committed autonomous blast-radius actor decisions.
    recent_decisions: Vec<ActorDecision>,
    total_generated: usize,
    llm_generated: usize,
    template_generated: usize,
    /// M36-3 (journal#671, #676): Weighted anti-repeat quest & world-event theme randomizer.
    theme_randomizer: QuestThemeRandomizer,
}

/// Standalone, decoupled AI Consequence & Agent Directive Orchestrator.
pub struct ConsequenceDirector {
    catalog: ConsequenceCatalog,
    knowledge: Arc<dyn KnowledgeAdapterPort>,
    game_stream: Arc<dyn GameStreamAdapterPort>,
    llm: Arc<dyn DirectorLlmPort>,
    telemetry: Arc<dyn DirectorTelemetryPort>,
    decision_maker: Arc<dyn DecisionMakerPort>,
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
            decision_maker: Arc::new(HeuristicDecisionMaker),
            state: Mutex::new(DirectorState {
                policy,
                last_triggered_at: None,
                arc_last_triggered: HashMap::new(),
                arc_base_titles: HashMap::new(),
                recent_plans: Vec::new(),
                recent_decisions: Vec::new(),
                total_generated: 0,
                llm_generated: 0,
                template_generated: 0,
                theme_randomizer: QuestThemeRandomizer::default(),
            }),
        }
    }

    /// Overrides the `DecisionMakerPort` used by the M27-2 Agentic `Decisions` layer.
    pub fn with_decision_maker(mut self, decision_maker: Arc<dyn DecisionMakerPort>) -> Self {
        self.decision_maker = decision_maker;
        self
    }

    /// Returns recent autonomous blast-radius `ActorDecision`s (newest first, M27-2 #523).
    pub fn recent_decisions(&self) -> Vec<ActorDecision> {
        self.state
            .lock()
            .map(|st| st.recent_decisions.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    /// M27-2 (journal#523): Evaluates autonomous `Decision` reactions from affected in-Skyrim NPCs
    /// and Tamriel macro rulers inside a committed `ConsequencePlan`'s blast radius.
    /// Each decision is committed to the Knowledge Graph linked to `plan.consequence_id`,
    /// dispatches any non-inaction directives, and emits `director:actor_decision_committed`.
    pub async fn evaluate_blast_radius_decisions(
        &self,
        plan: &ConsequencePlan,
        candidates: &[DecisionCandidate],
    ) -> EngineResult<Vec<ActorDecision>> {
        let mut committed = Vec::new();
        for cand in candidates {
            let Some(mut decision) = self.decision_maker.decide_reaction(plan, cand).await? else {
                continue;
            };

            let mut intents = vec![KnowledgeWriteIntent::SettlementAftermath {
                node_id: decision.decision_id.clone(),
                label: format!("Decision: {} ({:?})", decision.deciding_actor_name, decision.action_kind),
                location_id: cand.location_id.clone(),
                summary: format!(
                    "[Decision by {} on {}] {}",
                    decision.deciding_actor_name,
                    decision.trigger_consequence_id,
                    decision.rationale
                ),
                metadata: HashMap::from([
                    (
                        "trigger_consequence_id".into(),
                        serde_json::json!(decision.trigger_consequence_id),
                    ),
                    (
                        "deciding_actor_id".into(),
                        serde_json::json!(decision.deciding_actor_id),
                    ),
                    ("action_kind".into(), serde_json::json!(decision.action_kind)),
                ]),
            }];
            if decision.actor_scope == crate::model::ActorScope::InSkyrimNpc {
                intents.push(KnowledgeWriteIntent::ActorMemoryFact {
                    node_id: format!("mem_{}", decision.decision_id),
                    actor_id: decision.deciding_actor_id.clone(),
                    summary: decision.rationale.clone(),
                    hud_memory_notice: None,
                });
            }

            let commit_ref = self
                .knowledge
                .commit_intents(
                    &decision.decision_id,
                    &format!(
                        "ActorDecision({:?}): {} -> {:?}",
                        decision.actor_scope, decision.deciding_actor_name, decision.action_kind
                    ),
                    decision.game_time_hours,
                    &intents,
                )
                .await?;
            decision.commit_ref = Some(commit_ref.clone());

            let dispatched_count = if decision.action_kind != DecisionActionKind::Inaction
                && !decision.spawned_directives.is_empty()
            {
                self.game_stream
                    .dispatch_directives(&decision.spawned_directives, decision.game_time_hours)
                    .await?
            } else {
                0
            };

            self.telemetry
                .emit(
                    "director:actor_decision_committed",
                    serde_json::json!({
                        "decision_id": decision.decision_id,
                        "trigger_consequence_id": decision.trigger_consequence_id,
                        "deciding_actor_id": decision.deciding_actor_id,
                        "deciding_actor_name": decision.deciding_actor_name,
                        "actor_scope": decision.actor_scope,
                        "action_kind": decision.action_kind,
                        "mood_delta": decision.mood_delta,
                        "dispatched_directives": dispatched_count,
                        "commit_ref": commit_ref,
                    }),
                )
                .await;

            {
                let mut st = self.state.lock().unwrap();
                st.recent_decisions.push(decision.clone());
                if st.recent_decisions.len() > 50 {
                    let excess = st.recent_decisions.len() - 50;
                    st.recent_decisions.drain(0..excess);
                }
            }
            committed.push(decision);
        }
        Ok(committed)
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

    /// Resolves the canonical arc key, optional root arc ID, optional canonical base title,
    /// and chronological prior-stage history (`Part 1 -> Part 2 -> ...`) for a signal (M26-3, #528, #533, #534).
    fn resolve_arc_lineage(
        st: &DirectorState,
        signal: &InboundWorldSignal,
    ) -> (String, Option<String>, Option<String>, Vec<String>) {
        if let Some(parent_id) = signal.parent_consequence_id() {
            // Walk parent chain in recent_plans to recover root_arc_id and chronological summaries.
            let mut chain: Vec<&ConsequencePlan> = Vec::new();
            let mut cursor = Some(parent_id.clone());
            let mut guard = 0usize;
            while let Some(cid) = cursor {
                if guard >= 8 {
                    break;
                }
                guard += 1;
                if let Some(plan) = st.recent_plans.iter().find(|p| p.consequence_id == cid) {
                    chain.push(plan);
                    cursor = plan.parent_consequence_id.clone();
                } else {
                    break;
                }
            }
            chain.reverse();
            let root_id = chain
                .first()
                .and_then(|p| p.root_arc_id.clone().or_else(|| Some(p.consequence_id.clone())))
                .unwrap_or(parent_id);
            let base_title = st
                .arc_base_titles
                .get(&root_id)
                .cloned()
                .or_else(|| chain.first().and_then(|p| p.arc_base_title.clone()));
            let history: Vec<String> = chain
                .iter()
                .enumerate()
                .map(|(i, p)| format!("Part {}: {}", i + 1, p.aftermath_summary))
                .collect();
            return (root_id.clone(), Some(root_id), base_title, history);
        }
        let arc_key = format!(
            "{}::{}",
            signal.location_id.trim().to_ascii_lowercase(),
            signal.event_kind.trim().to_ascii_lowercase()
        );
        (arc_key, None, None, Vec::new())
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
        let (policy, arc_key, root_arc_override, arc_base_title_override, arc_history, skip_reason, arc_deferred_rem) = {
            let st = self.state.lock().unwrap();
            let (arc_key, root_arc_override, arc_base_title_override, arc_history) =
                Self::resolve_arc_lineage(&st, signal);
            let mut arc_deferred_rem: Option<u64> = None;
            let reason = if signal.cascade_depth() > MAX_CASCADE_DEPTH {
                Some(format!(
                    "cascade_depth_cap_exceeded ({} > {})",
                    signal.cascade_depth(),
                    MAX_CASCADE_DEPTH
                ))
            } else if !force && !st.policy.enabled {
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
                && st.policy.per_arc_cooldown_secs > 0
                && let Some(arc_last) = st.arc_last_triggered.get(&arc_key)
                && arc_last.elapsed() < Duration::from_secs(st.policy.per_arc_cooldown_secs)
            {
                let rem = Duration::from_secs(st.policy.per_arc_cooldown_secs)
                    .saturating_sub(arc_last.elapsed())
                    .as_secs();
                arc_deferred_rem = Some(rem);
                Some(format!("per_arc_cooldown_active ({rem}s remaining for {arc_key})"))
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
            (
                st.policy.clone(),
                arc_key,
                root_arc_override,
                arc_base_title_override,
                arc_history,
                reason,
                arc_deferred_rem,
            )
        };

        if let Some(seconds_remaining) = arc_deferred_rem {
            self.telemetry
                .emit(
                    "pacing:arc_cooldown_deferred",
                    serde_json::json!({
                        "arc_key": arc_key,
                        "signal_id": signal.signal_id,
                        "event_kind": signal.event_kind,
                        "location_id": signal.location_id,
                        "per_arc_cooldown_secs": policy.per_arc_cooldown_secs,
                        "seconds_remaining": seconds_remaining,
                    }),
                )
                .await;
        }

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
        // M26-3 (#534): Attach chronological arc_history so follow-up LLM turns see prior parts in order.
        let mut enriched_signal = signal.clone();
        if !arc_history.is_empty() {
            enriched_signal.metadata.insert(
                "arc_history".into(),
                serde_json::json!(arc_history),
            );
        }
        // M36-3 (#671, #676): Select a weighted, non-repeating creative quest theme so small
        // LLMs do not collapse every quest/letter into political skirmishes.
        let chosen_theme = {
            let mut st = self.state.lock().unwrap();
            st.theme_randomizer.select_next()
        };
        enriched_signal.metadata.insert(
            "quest_theme_category".into(),
            serde_json::json!(chosen_theme.id()),
        );
        enriched_signal.metadata.insert(
            "quest_theme_lens".into(),
            serde_json::json!(chosen_theme.prompt_lens()),
        );
        self.telemetry
            .emit(
                "director:theme_selected",
                serde_json::json!({
                    "signal_id": signal.signal_id,
                    "location_id": signal.location_id,
                    "theme_id": chosen_theme.id(),
                    "theme_name": chosen_theme.display_name(),
                }),
            )
            .await;
        let llm_draft = if policy.use_llm {
            self.llm
                .synthesize_consequence(&enriched_signal, &snapshot, &tmpl.item_base_archetype_id)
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
            root_arc_override,
            arc_base_title_override,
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
                    "parent_consequence_id": plan.parent_consequence_id,
                    "cascade_depth": plan.cascade_depth,
                    "resolution_status": plan.resolution_status,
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

        let part_num = plan.cascade_depth.saturating_add(1);
        let arc_resolved = plan
            .game_directives
            .iter()
            .any(|d| matches!(d, GameDirective::CompleteQuest { .. }));
        let item_name_for_cb = plan
            .knowledge_writes
            .iter()
            .find_map(|w| match w {
                KnowledgeWriteIntent::SettlementAftermath { metadata, .. } => metadata
                    .get("custom_item_name")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                _ => None,
            })
            .unwrap_or_default();
        self.telemetry
            .emit(
                "director:arc_stage_evolved",
                serde_json::json!({
                    "arc_id": plan.parent_consequence_id.as_deref().unwrap_or(&plan.consequence_id),
                    "part_number": part_num,
                    "item_name": item_name_for_cb,
                    "resolved": arc_resolved,
                }),
            )
            .await;

        if plan.cascade_depth > 0 {
            self.telemetry
                .emit(
                    "director:cascade_triggered",
                    serde_json::json!({
                        "consequence_id": plan.consequence_id,
                        "parent_consequence_id": plan.parent_consequence_id,
                        "cascade_depth": plan.cascade_depth,
                        "location_id": plan.location_id,
                        "event_kind": signal.event_kind,
                    }),
                )
                .await;
        }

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
            let now = Instant::now();
            st.last_triggered_at = Some(now);
            st.arc_last_triggered.insert(arc_key.clone(), now);
            if let Some(ref root_id) = plan.root_arc_id {
                st.arc_last_triggered.insert(root_id.clone(), now);
                if let Some(ref base_title) = plan.arc_base_title {
                    st.arc_base_titles
                        .entry(root_id.clone())
                        .or_insert_with(|| base_title.clone());
                }
            }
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
            parent_consequence_id: None,
            cascade_depth: 0,
            resolution_status: "active".into(),
            deadline_game_time: Some(game_time_hours + 24.0),
            root_arc_id: Some(scenario_id.clone()),
            arc_base_title: None,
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
        root_arc_override: Option<String>,
        arc_base_title_override: Option<String>,
        llm_draft: Option<crate::model::LlmConsequenceDraft>,
    ) -> ConsequencePlan {
        let uid = &Uuid::new_v4().simple().to_string()[..8];
        let is_ru = std::env::var("SKYRIM_AI_LANGUAGE")
            .ok()
            .map(|v| v.trim().to_ascii_lowercase().starts_with("ru"))
            .unwrap_or(false);
        let actor_label = primary_actor_name
            .clone()
            .unwrap_or_else(|| if is_ru { "местный житель".to_string() } else { "a local figure".to_string() });
        // M35-2 (journal#650): Courier letters are purely informational public notices/broadsheets
        // distributed to all travelers and mercenaries — NEVER personalized with the player's name.
        let _ = player_name;
        let player_label = if self.catalog.game_id == "stalker2" {
            if is_ru { "Всем сталкерам" } else { "All Stalkers" }
        } else if is_ru {
            "Всем путникам и наёмникам"
        } else {
            "All Travelers and Mercenaries"
        };

        let render = |s: &str| {
            s.replace("{actor}", &actor_label)
                .replace("{npc}", &actor_label)
                .replace("{player}", player_label)
                .replace("{location}", location_name)
                .replace("{reward}", &tmpl.reward_currency.to_string())
        };

        let generated_by_llm = llm_draft.is_some();
        let part_number = signal.cascade_depth().saturating_add(1);
        let item_seed = root_arc_override
            .as_deref()
            .unwrap_or(signal.signal_id.as_str());
        let (diverse_item_tmpl, diverse_form_id, diverse_lore_tmpl) =
            if self.catalog.game_id.eq_ignore_ascii_case("skyrim") {
                crate::catalogs::pick_diverse_item_spec(
                    &tmpl.id,
                    &format!("{location_name}|{item_seed}"),
                    is_ru,
                )
            } else {
                (
                    tmpl.item_custom_name_template.as_str(),
                    tmpl.item_base_archetype_id.as_str(),
                    tmpl.item_lore_template.as_str(),
                )
            };
        let default_item_name = render(diverse_item_tmpl);
        let item_name = llm_draft
            .as_ref()
            .and_then(|d| d.custom_item_name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_item_name);

        let render_with_item = |s: &str| render(s).replace("{item}", &item_name);

        let fallback_aftermath = if is_ru {
            match part_number {
                1 => render_with_item(&tmpl.aftermath_summary_template),
                2 => format!(
                    "Ситуация в {location_name} обострилась: «{item_name}» всё ещё не забрали, и соперники уже на подходе."
                ),
                _ => format!(
                    "Дело вокруг «{item_name}» в {location_name} завершилось без участия наёмников — сторонние охотники опередили всех."
                ),
            }
        } else {
            match part_number {
                1 => render_with_item(&tmpl.aftermath_summary_template),
                2 => format!(
                    "Tensions rise in {location_name}: '{item_name}' remains unclaimed and rival hunters are closing in."
                ),
                _ => format!(
                    "The affair around '{item_name}' in {location_name} concluded autonomously — rival claimants beat all mercenaries to it."
                ),
            }
        };
        let aftermath_summary = llm_draft
            .as_ref()
            .map(|d| d.aftermath_summary.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_aftermath);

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
        let raw_contract_title = llm_draft
            .as_ref()
            .and_then(|d| d.contract_title.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| render_with_item(&tmpl.contract_title_template));
        let escalated_reward = tmpl.reward_currency + (tmpl.reward_currency / 4);
        let fallback_contract_body = if is_ru {
            match part_number {
                1 => render_with_item(&tmpl.contract_body_template),
                2 => format!(
                    "{player_label}! Прошло время, но в {location_name} никто так и не взялся за «{item_name}». \
                     Слухи разошлись по всему владению, и к {actor_label} уже стягиваются соперники и наёмники. \
                     Награда повышена до {escalated_reward} септимов — действуйте, пока не поздно."
                ),
                _ => format!(
                    "{player_label}! Контракт по «{item_name}» в {location_name} официально ЗАКРЫТ. \
                     Поскольку никто не явился вовремя, сторонняя группа наёмников уже перехватила добычу и закрыла вопрос с {actor_label}. \
                     Награда снята, объявление более не действительно."
                ),
            }
        } else {
            match part_number {
                1 => render_with_item(&tmpl.contract_body_template),
                2 => format!(
                    "{player_label}! Days have passed and '{item_name}' in {location_name} is still unclaimed. \
                     Rival collectors are closing in on {actor_label}. The bounty has been raised to {escalated_reward} septims — act soon."
                ),
                _ => format!(
                    "{player_label}! The contract for '{item_name}' in {location_name} is now CLOSED. \
                     A rival party intervened while the notice went unanswered and settled matters with {actor_label}. No further bounty will be paid."
                ),
            }
        };
        let raw_contract_body = llm_draft
            .as_ref()
            .and_then(|d| d.contract_body.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_contract_body);
        // M35-2 (journal#650): Strip player_name if an LLM accidentally echoes it.
        let strip_player_name = |text: String| -> String {
            if let Some(pn) = player_name.map(str::trim).filter(|s| s.len() >= 2) {
                text.replace(&format!("Dear {pn},"), "Public Notice:")
                    .replace(&format!("Уважаемый {pn},"), "Всем путникам и наёмникам:")
                    .replace(&format!("Уважаемая {pn},"), "Всем путникам и наёмникам:")
                    .replace(pn, player_label)
            } else {
                text
            }
        };
        let contract_title = strip_player_name(raw_contract_title);
        let contract_body = strip_player_name(raw_contract_body);
        let reward_currency = llm_draft
            .as_ref()
            .and_then(|d| d.reward_currency)
            .map(|r| r.clamp(50, 25_000))
            .unwrap_or(tmpl.reward_currency);

        let base_archetype_id = llm_draft
            .as_ref()
            .and_then(|d| d.base_archetype_id.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| diverse_form_id.to_string());
        let item_lore = llm_draft
            .as_ref()
            .and_then(|d| d.custom_item_lore.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| render_with_item(diverse_lore_tmpl));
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

        let root_arc_id = root_arc_override.unwrap_or_else(|| consequence_id.clone());
        let arc_base_title = arc_base_title_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| contract_title.clone());
        let canonical_quest_id = format!("quest_{root_arc_id}");

        let mut game_directives = Vec::new();
        if !authored_quest_has_contract {
            game_directives.push(GameDirective::DeliverContract {
                quest_id: canonical_quest_id.clone(),
                sender: contract_sender,
                title: arc_base_title.clone(),
                body: contract_body,
                target_location_id: signal.location_id.clone(),
                reward_currency,
                arc_id: Some(root_arc_id.clone()),
                part_number,
            });
        }
        // M26-3 / M40-3 (journal#528, #519, #735): Automatically advance or autonomously resolve
        // the native Skyrim quest as an existing world arc progresses (`part_number >= 3` closes!).
        if signal.cascade_depth() > 0 {
            if signal.event_kind == "ignored_contract_fallout" || part_number >= 3 {
                game_directives.push(GameDirective::CompleteQuest {
                    quest_id: canonical_quest_id.clone(),
                    outcome: "resolved_autonomously".into(),
                    summary: aftermath_summary.clone(),
                });
            } else {
                game_directives.push(GameDirective::AdvanceQuest {
                    quest_id: canonical_quest_id.clone(),
                    stage_index: (signal.cascade_depth() as u32 + 1) * 10,
                    objective_summary: aftermath_summary.clone(),
                });
            }
        }
        // M24-1 (#448): Never unconditionally inject custom weapons into the player's inventory
        // on world-event generation. Only emit SpawnCustomArtifact when an explicit non-auto target
        // override was requested (e.g. quest reward / explicit test trigger).
        if target_actor_override.is_some() {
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
        }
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
            parent_consequence_id: signal.parent_consequence_id(),
            cascade_depth: signal.cascade_depth(),
            resolution_status: "active".into(),
            deadline_game_time: Some(signal.game_time_hours + 24.0),
            root_arc_id: Some(root_arc_id),
            arc_base_title: Some(arc_base_title),
        }
    }

    /// Marks an open consequence as resolved by the player so it will not time out autonomously.
    pub fn mark_resolved_by_player(&self, consequence_id: &str) -> bool {
        let mut st = self.state.lock().unwrap();
        if let Some(plan) = st
            .recent_plans
            .iter_mut()
            .find(|p| p.consequence_id == consequence_id)
        {
            plan.resolution_status = "resolved_by_player".into();
            return true;
        }
        false
    }

    /// M24-3 (journal#457): Iterative Cascading Consequence Loop & Autonomous Timeout Resolution.
    ///
    /// 1. Checks for any `"active"` consequence whose `deadline_game_time <= current_game_time`
    ///    (ignored by player): marks it `"resolved_autonomously"`, synthesizes a child consequence
    ///    (`cascade_depth = parent.cascade_depth + 1 <= MAX_CASCADE_DEPTH`), and emits
    ///    `director:ignored_resolved`.
    /// 2. If `force` is true (e.g. mobile "Run Orchestrator Cycle") and no timeout fired, cascades
    ///    the newest `"active"` consequence with `cascade_depth < MAX_CASCADE_DEPTH` into a child
    ///    consequence (emitting `director:cascade_triggered`) and marks the parent `"cascaded"`.
    pub async fn run_cascade_cycle(
        &self,
        current_game_time: f64,
        force: bool,
    ) -> EngineResult<Option<ConsequencePlan>> {
        // 1. Look for an expired/ignored active consequence first.
        let expired_parent = {
            let st = self.state.lock().unwrap();
            st.recent_plans
                .iter()
                .rev()
                .find(|p| {
                    p.resolution_status == "active"
                        && p.cascade_depth < MAX_CASCADE_DEPTH
                        && p.deadline_game_time
                            .map(|dl| current_game_time >= dl)
                            .unwrap_or(false)
                })
                .cloned()
        };

        if let Some(parent) = expired_parent {
            {
                let mut st = self.state.lock().unwrap();
                if let Some(p) = st
                    .recent_plans
                    .iter_mut()
                    .find(|x| x.consequence_id == parent.consequence_id)
                {
                    p.resolution_status = "resolved_autonomously".into();
                }
            }
            let next_depth = parent.cascade_depth.saturating_add(1);
            let child_signal = InboundWorldSignal {
                signal_id: format!(
                    "timeout_{}_{}",
                    parent.consequence_id,
                    &Uuid::new_v4().simple().to_string()[..6]
                ),
                game_id: parent.game_id.clone(),
                event_kind: "ignored_contract_fallout".into(),
                category: "unrest".into(),
                location_id: parent.location_id.clone(),
                location_name: parent.location_name.clone(),
                summary: format!(
                    "The situation in {} ('{}') continued developing on its own — local factions and opportunists moved in, shifting the balance of power.",
                    parent.location_name, parent.aftermath_summary
                ),
                primary_actor_id: parent.primary_actor_id.clone(),
                primary_actor_name: parent.primary_actor_name.clone(),
                secondary_actor_id: None,
                secondary_actor_name: None,
                significance: 0.85,
                game_time_hours: current_game_time,
                metadata: HashMap::new(),
            }
            .with_cascade(parent.consequence_id.clone(), next_depth);

            if let EvaluationOutcome::Triggered { plan, .. } =
                self.evaluate_signal(&child_signal, None, None, true).await?
            {
                self.telemetry
                    .emit(
                        "director:ignored_resolved",
                        serde_json::json!({
                            "parent_consequence_id": parent.consequence_id,
                            "child_consequence_id": plan.consequence_id,
                            "location_id": plan.location_id,
                            "cascade_depth": plan.cascade_depth,
                            "reason": "deadline_expired_without_player_intervention",
                        }),
                    )
                    .await;
                return Ok(Some(*plan));
            }
            return Ok(None);
        }

        // 2. If forced (e.g. mobile "Run Orchestrator Cycle"), cascade the newest active consequence.
        if !force {
            return Ok(None);
        }

        let active_parent = {
            let st = self.state.lock().unwrap();
            st.recent_plans
                .iter()
                .rev()
                .find(|p| p.resolution_status == "active" && p.cascade_depth < MAX_CASCADE_DEPTH)
                .cloned()
        };

        let Some(parent) = active_parent else {
            return Ok(None);
        };

        {
            let mut st = self.state.lock().unwrap();
            if let Some(p) = st
                .recent_plans
                .iter_mut()
                .find(|x| x.consequence_id == parent.consequence_id)
            {
                p.resolution_status = "cascaded".into();
            }
        }

        let next_depth = parent.cascade_depth.saturating_add(1);
        let child_signal = InboundWorldSignal {
            signal_id: format!(
                "cascade_{}_{}",
                parent.consequence_id,
                &Uuid::new_v4().simple().to_string()[..6]
            ),
            game_id: parent.game_id.clone(),
            event_kind: "cascading_aftermath".into(),
            category: "politics".into(),
            location_id: parent.location_id.clone(),
            location_name: parent.location_name.clone(),
            summary: format!(
                "Ripples from '{}' spread across {}, drawing rival factions and concerned locals into a new development.",
                parent.aftermath_summary, parent.location_name
            ),
            primary_actor_id: parent.primary_actor_id.clone(),
            primary_actor_name: parent.primary_actor_name.clone(),
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 0.85,
            game_time_hours: current_game_time,
            metadata: HashMap::new(),
        }
        .with_cascade(parent.consequence_id.clone(), next_depth);

        if let EvaluationOutcome::Triggered { plan, .. } =
            self.evaluate_signal(&child_signal, None, None, true).await?
        {
            return Ok(Some(*plan));
        }
        Ok(None)
    }
}
