//! Ephemeral-to-Long-Term Memory Consolidation Engine (journal#271, M18-2).
//!
//! Low-severity operational perceptions (e.g., drawing a weapon once in a safe zone,
//! brief sneaking) stay strictly ephemeral in `LivePerceptionStore` (P-5, zero KG bloat).
//! When repeated occurrences of the same behavioral pattern cross a threshold within a
//! sliding game-time window in a settlement, `MemoryConsolidationEngine` promotes the
//! pattern into a persistent Save-DAG `WorldEvent` + settlement reputation shift +
//! Telltale-style `[MEMORY]` notice.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{
    EntityId, PerceptionChannel, PropagationRadius, SensoryTriggerEvent, SensoryTriggerKind,
    WorldEvent,
};

pub const DEFAULT_CONSOLIDATION_THRESHOLD: usize = 3;
pub const DEFAULT_CONSOLIDATION_WINDOW_HOURS: f64 = 12.0;
pub const DEFAULT_CONSOLIDATION_COOLDOWN_HOURS: f64 = 24.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsolidationConfig {
    /// Number of distinct incidents within `window_game_hours` required to consolidate.
    pub threshold_count: usize,
    /// Sliding game-hour window in which repeated incidents accumulate.
    pub window_game_hours: f64,
    /// Minimum game-hours before the same `(location_id, kind)` can promote again.
    pub cooldown_game_hours: f64,
    /// Minimum game-hour gap to treat a new trigger burst as a separate incident
    /// (prevents 3 witnesses seeing a single weapon draw from counting as 3 incidents).
    pub incident_merge_window_hours: f64,
}

impl Default for ConsolidationConfig {
    fn default() -> Self {
        Self {
            threshold_count: DEFAULT_CONSOLIDATION_THRESHOLD,
            window_game_hours: DEFAULT_CONSOLIDATION_WINDOW_HOURS,
            cooldown_game_hours: DEFAULT_CONSOLIDATION_COOLDOWN_HOURS,
            incident_merge_window_hours: 0.02,
        }
    }
}

#[derive(Debug, Clone)]
struct RecordedIncident {
    game_time: f64,
    witnesses: Vec<(EntityId, String)>,
}

/// Output emitted when repeated ephemeral triggers promote to persistent KG memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsolidationPromotion {
    pub event: WorldEvent,
    pub pattern_kind: SensoryTriggerKind,
    pub occurrence_count: usize,
    pub settlement_reputation_delta: f32,
    pub hud_notice: String,
    pub witness_names: Vec<String>,
}

/// Game-agnostic engine that consolidates repeated low-severity sensory triggers
/// into long-term settlement memory & reputation shifts (journal#271).
#[derive(Debug, Default, Clone)]
pub struct MemoryConsolidationEngine {
    config: ConsolidationConfig,
    incidents: HashMap<(EntityId, SensoryTriggerKind), Vec<RecordedIncident>>,
    last_promoted: HashMap<(EntityId, SensoryTriggerKind), f64>,
    promotion_seq: u64,
}

impl MemoryConsolidationEngine {
    pub fn new(config: ConsolidationConfig) -> Self {
        Self {
            config,
            incidents: HashMap::new(),
            last_promoted: HashMap::new(),
            promotion_seq: 0,
        }
    }

    /// Returns whether this trigger kind is a low-severity operational pattern eligible
    /// for threshold consolidation (high-severity crimes/assaults persist immediately).
    pub fn is_consolidatable(kind: SensoryTriggerKind) -> bool {
        matches!(
            kind,
            SensoryTriggerKind::WeaponDrawnInSafeZone
                | SensoryTriggerKind::PlayerSneakingSpotted
                | SensoryTriggerKind::ThreatSpotted
        )
    }

    /// Records a batch of newly fired sensory triggers and returns any promotions
    /// that crossed the consolidation threshold.
    pub fn record_triggers(
        &mut self,
        triggers: &[SensoryTriggerEvent],
        current_game_time: f64,
    ) -> Vec<ConsolidationPromotion> {
        let mut touched_keys: Vec<(EntityId, SensoryTriggerKind)> = Vec::new();

        for trig in triggers {
            if !Self::is_consolidatable(trig.kind) {
                continue;
            }
            let key = (trig.location_id.clone(), trig.kind);
            let list = self.incidents.entry(key.clone()).or_default();

            // Prune expired incidents outside the sliding window.
            let min_time = current_game_time - self.config.window_game_hours;
            list.retain(|inc| inc.game_time >= min_time);

            // Merge witnesses who saw the same incident at essentially the same game_time.
            let merged = if let Some(last) = list.last_mut()
                && (current_game_time - last.game_time).abs()
                    <= self.config.incident_merge_window_hours
            {
                if !last.witnesses.iter().any(|(id, _)| id == &trig.npc_id) {
                    last.witnesses
                        .push((trig.npc_id.clone(), trig.npc_name.clone()));
                }
                true
            } else {
                false
            };

            if !merged {
                list.push(RecordedIncident {
                    game_time: current_game_time,
                    witnesses: vec![(trig.npc_id.clone(), trig.npc_name.clone())],
                });
            }

            if !touched_keys.contains(&key) {
                touched_keys.push(key);
            }
        }

        let mut promotions = Vec::new();
        for key in touched_keys {
            if let Some(&last_t) = self.last_promoted.get(&key)
                && current_game_time - last_t < self.config.cooldown_game_hours
            {
                continue;
            }
            let count = self.incidents.get(&key).map(|v| v.len()).unwrap_or(0);
            if count < self.config.threshold_count {
                continue;
            }

            let incidents = self.incidents.remove(&key).unwrap_or_default();
            let mut seen_ids: HashSet<EntityId> = HashSet::new();
            let mut witness_ids: Vec<EntityId> = Vec::new();
            let mut witness_names: Vec<String> = Vec::new();
            for inc in &incidents {
                for (id, name) in &inc.witnesses {
                    if seen_ids.insert(id.clone()) {
                        witness_ids.push(id.clone());
                        witness_names.push(name.clone());
                    }
                }
            }
            if witness_ids.is_empty() {
                continue;
            }

            self.promotion_seq += 1;
            self.last_promoted.insert(key.clone(), current_game_time);
            let (location_id, kind) = key;
            let loc_display = humanize_location_id(&location_id);

            let (pattern_slug, behavior_phrase, rep_delta) = match kind {
                SensoryTriggerKind::WeaponDrawnInSafeZone => (
                    "weapon_brandishing",
                    "repeatedly brandishing weapons in the streets",
                    -12.0f32,
                ),
                SensoryTriggerKind::PlayerSneakingSpotted => (
                    "suspicious_sneaking",
                    "repeatedly skulking and sneaking around locals",
                    -8.0f32,
                ),
                SensoryTriggerKind::ThreatSpotted => (
                    "menacing_presence",
                    "repeatedly causing public alarm",
                    -10.0f32,
                ),
                _ => ("behavioral_pattern", "repeated troubling behavior", -6.0f32),
            };

            let summary = format!(
                "Known in {loc_display} as a troublemaker for {behavior_phrase} ({count} witnessed incidents)."
            );
            let hud_notice = format!(
                "[MEMORY] {loc_display} will remember your {behavior_phrase}"
            );
            let event_id = format!(
                "ev_consol_{}_{}_{}",
                pattern_slug, location_id, self.promotion_seq
            );

            let event = WorldEvent {
                id: event_id,
                event_kind: "behavioral_pattern".into(),
                actor_id: "player".into(),
                location_id,
                game_time: current_game_time,
                summary,
                significance: 0.6,
                perception_radius_meters: 25.0,
                perception_channel: PerceptionChannel::Sight,
                propagation_radius: PropagationRadius::MaxHops(1),
                reputation_delta: rep_delta,
                witnesses: witness_ids,
                involved_factions: vec![],
            };

            promotions.push(ConsolidationPromotion {
                event,
                pattern_kind: kind,
                occurrence_count: count,
                settlement_reputation_delta: rep_delta,
                hud_notice,
                witness_names,
            });
        }

        promotions
    }
}

fn humanize_location_id(loc: &str) -> String {
    loc.split(['_', '-'])
        .filter(|s| !s.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_trigger(
        npc_id: &str,
        npc_name: &str,
        location_id: &str,
        kind: SensoryTriggerKind,
        game_time: f64,
    ) -> SensoryTriggerEvent {
        SensoryTriggerEvent {
            npc_id: npc_id.into(),
            npc_name: npc_name.into(),
            kind,
            location_id: location_id.into(),
            summary: format!("{npc_name} noticed {kind:?}"),
            game_time_hours: game_time,
        }
    }

    #[test]
    fn m18_2_below_threshold_and_simultaneous_witnesses_stay_ephemeral() {
        let mut engine = MemoryConsolidationEngine::default();
        // 3 witnesses seeing ONE weapon draw at the same timestamp = 1 incident, NOT 3.
        let burst = vec![
            mk_trigger("npc_1", "Amren", "whiterun", SensoryTriggerKind::WeaponDrawnInSafeZone, 10.0),
            mk_trigger("npc_2", "Guard A", "whiterun", SensoryTriggerKind::WeaponDrawnInSafeZone, 10.0),
            mk_trigger("npc_3", "Guard B", "whiterun", SensoryTriggerKind::WeaponDrawnInSafeZone, 10.0),
        ];
        assert!(engine.record_triggers(&burst, 10.0).is_empty());

        // Second distinct incident -> still below threshold (2 < 3).
        let second = vec![mk_trigger(
            "npc_1",
            "Amren",
            "whiterun",
            SensoryTriggerKind::WeaponDrawnInSafeZone,
            11.0,
        )];
        assert!(engine.record_triggers(&second, 11.0).is_empty());
    }

    #[test]
    fn m18_2_crossing_threshold_promotes_once_and_enforces_cooldown_and_window() {
        let mut engine = MemoryConsolidationEngine::default();
        let t1 = vec![mk_trigger("npc_1", "Amren", "whiterun", SensoryTriggerKind::WeaponDrawnInSafeZone, 10.0)];
        let t2 = vec![mk_trigger("npc_2", "Guard A", "whiterun", SensoryTriggerKind::WeaponDrawnInSafeZone, 11.0)];
        let t3 = vec![mk_trigger("npc_1", "Amren", "whiterun", SensoryTriggerKind::WeaponDrawnInSafeZone, 12.0)];

        assert!(engine.record_triggers(&t1, 10.0).is_empty());
        assert!(engine.record_triggers(&t2, 11.0).is_empty());
        let promos = engine.record_triggers(&t3, 12.0);
        assert_eq!(promos.len(), 1);
        let p = &promos[0];
        assert_eq!(p.event.event_kind, "behavioral_pattern");
        assert_eq!(p.event.location_id, "whiterun");
        assert_eq!(p.occurrence_count, 3);
        assert_eq!(p.settlement_reputation_delta, -12.0);
        assert_eq!(p.event.witnesses.len(), 2);
        assert!(p.hud_notice.contains("Whiterun"));

        // Immediate repeat during 24h cooldown does NOT re-promote.
        for h in [13.0, 14.0, 15.0] {
            let t = vec![mk_trigger("npc_1", "Amren", "whiterun", SensoryTriggerKind::WeaponDrawnInSafeZone, h)];
            assert!(engine.record_triggers(&t, h).is_empty());
        }

        // Expired sliding window: 2 incidents at t=50..51, then 3rd at t=70 (>12h later) -> window pruned to 1.
        let late1 = vec![mk_trigger("npc_1", "Amren", "riften", SensoryTriggerKind::PlayerSneakingSpotted, 50.0)];
        let late2 = vec![mk_trigger("npc_1", "Amren", "riften", SensoryTriggerKind::PlayerSneakingSpotted, 51.0)];
        let late3 = vec![mk_trigger("npc_1", "Amren", "riften", SensoryTriggerKind::PlayerSneakingSpotted, 70.0)];
        assert!(engine.record_triggers(&late1, 50.0).is_empty());
        assert!(engine.record_triggers(&late2, 51.0).is_empty());
        assert!(engine.record_triggers(&late3, 70.0).is_empty());
    }
}
