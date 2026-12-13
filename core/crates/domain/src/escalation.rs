use crate::model::{
    EntityId, EscalationKey, PerceptionChannel, PropagationRadius, WorldEvent,
};
use crate::ports::DebugCallbackPort;
use crate::world_pack::WorldPack;
use std::collections::{HashMap, HashSet};

/// Configurable thresholds for cumulative local reputation overflow (journal#65).
#[derive(Debug, Clone, Copy)]
pub struct ReputationEscalationConfig {
    /// Crossing `|local_rep| >= tier1_threshold` emits a synthetic regional (`MaxHops(2)`) event.
    pub tier1_threshold: f32,
    /// Crossing `|local_rep| >= tier2_threshold` emits a synthetic province-wide (`Unbounded`) event.
    pub tier2_threshold: f32,
}

impl Default for ReputationEscalationConfig {
    fn default() -> Self {
        Self {
            tier1_threshold: 60.0,
            tier2_threshold: 120.0,
        }
    }
}

/// Deterministic Domain Core engine that escalates cumulative single-settlement reputation/infamy
/// (`MaxHops(0)` local deeds) into regional (`MaxHops(2)`) or province-wide (`Unbounded`) synthetic
/// `WorldEvent`s, idempotently per `(location_id, tier, sign)` (journal#65).
pub struct ReputationEscalationEngine {
    pub config: ReputationEscalationConfig,
}

impl Default for ReputationEscalationEngine {
    fn default() -> Self {
        Self {
            config: ReputationEscalationConfig::default(),
        }
    }
}

impl ReputationEscalationEngine {
    pub fn new(config: ReputationEscalationConfig) -> Self {
        Self { config }
    }

    pub fn evaluate(
        &self,
        world_pack: &WorldPack,
        events: &[WorldEvent],
        already_triggered: &HashSet<EscalationKey>,
        current_game_time: f64,
    ) -> Vec<(EscalationKey, WorldEvent)> {
        // Aggregate cumulative witnessed non-synthetic reputation per settlement.
        let mut local_sums: HashMap<EntityId, f32> = HashMap::new();
        let mut last_witness: HashMap<EntityId, EntityId> = HashMap::new();

        for ev in events {
            if ev.witnesses.is_empty() {
                continue;
            }
            if ev.propagation_radius == PropagationRadius::WitnessesOnly {
                continue;
            }
            if ev.event_kind.starts_with("reputation_escalation_") {
                continue;
            }
            if ev.reputation_delta.abs() <= f32::EPSILON {
                continue;
            }
            *local_sums.entry(ev.location_id.clone()).or_insert(0.0) += ev.reputation_delta;
            last_witness.insert(ev.location_id.clone(), ev.witnesses[0].clone());
        }

        let mut loc_keys: Vec<EntityId> = local_sums.keys().cloned().collect();
        loc_keys.sort();

        let mut triggered = Vec::new();
        for loc_id in loc_keys {
            let sum = local_sums[&loc_id];
            let positive = sum > 0.0;
            let abs_sum = sum.abs();
            let loc_name = world_pack
                .locations
                .iter()
                .find(|l| l.id == loc_id)
                .map(|l| l.name.as_str())
                .unwrap_or(loc_id.as_str());

            let witness = last_witness
                .get(&loc_id)
                .cloned()
                .unwrap_or_else(|| format!("witness_{loc_id}"));

            let tiers = [
                (
                    1u8,
                    self.config.tier1_threshold,
                    PropagationRadius::MaxHops(2),
                    0.85f32,
                    20.0f32,
                ),
                (
                    2u8,
                    self.config.tier2_threshold,
                    PropagationRadius::Unbounded,
                    1.0f32,
                    35.0f32,
                ),
            ];

            for (tier, threshold, radius, significance, rep_mag) in tiers {
                if abs_sum < threshold {
                    continue;
                }
                let key = EscalationKey {
                    location_id: loc_id.clone(),
                    tier,
                    positive,
                };
                if already_triggered.contains(&key) {
                    continue;
                }

                let sign_tag = if positive { "hero" } else { "outlaw" };
                let scope_desc = if tier == 1 {
                    "neighboring regions".to_string()
                } else if !world_pack.name.trim().is_empty() {
                    format!("all of {}", world_pack.name.trim())
                } else {
                    "the entire world".to_string()
                };
                let summary = if positive {
                    format!(
                        "Word spreads to {scope_desc}: the player is hailed as a renowned champion of {loc_name} (cumulative local rep {sum:+.0})."
                    )
                } else {
                    format!(
                        "Word spreads to {scope_desc}: a notorious outlaw is terrorizing {loc_name} (cumulative local rep {sum:+.0})."
                    )
                };

                let ev = WorldEvent {
                    id: format!("ev_escalation_{loc_id}_t{tier}_{sign_tag}"),
                    event_kind: format!("reputation_escalation_t{tier}"),
                    actor_id: "player".into(),
                    location_id: loc_id.clone(),
                    game_time: current_game_time,
                    summary,
                    significance,
                    perception_radius_meters: 50.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: radius,
                    reputation_delta: if positive { rep_mag } else { -rep_mag },
                    witnesses: vec![witness.clone()],
                    involved_factions: vec![],
                };
                triggered.push((key, ev));
            }
        }

        triggered
    }

    /// Evaluates escalations and emits the planned `reputation:escalated` callback for each trigger.
    pub async fn evaluate_and_emit(
        &self,
        world_pack: &WorldPack,
        events: &[WorldEvent],
        already_triggered: &HashSet<EscalationKey>,
        current_game_time: f64,
        debug_cb: &dyn DebugCallbackPort,
    ) -> Vec<(EscalationKey, WorldEvent)> {
        let triggered = self.evaluate(world_pack, events, already_triggered, current_game_time);
        for (key, ev) in &triggered {
            debug_cb
                .emit(
                    "reputation:escalated",
                    serde_json::json!({
                        "location_id": key.location_id,
                        "tier": key.tier,
                        "positive": key.positive,
                        "event_id": ev.id,
                        "propagation_radius": ev.propagation_radius,
                        "summary": ev.summary,
                    }),
                )
                .await;
        }
        triggered
    }
}
