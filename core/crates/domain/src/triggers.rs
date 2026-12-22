use crate::model::EntityId;
use crate::perception::NpcLiveAwareness;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Default per-(NPC, trigger_kind) cooldown in in-game hours (~10 in-game minutes).
pub const DEFAULT_TRIGGER_COOLDOWN_GAME_HOURS: f64 = 0.15;

/// Layer 1 Zero-LLM deterministic sensory trigger kinds (Option B: journal#109, journal#110).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensoryTriggerKind {
    WeaponDrawnInSafeZone,
    PlayerSneakingSpotted,
    FreshCorpseSpotted,
    ThreatSpotted,
    TheftObserved,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensoryTriggerEvent {
    pub npc_id: EntityId,
    pub npc_name: String,
    pub kind: SensoryTriggerKind,
    pub location_id: EntityId,
    pub summary: String,
    pub game_time_hours: f64,
}

#[derive(Debug, Default, Clone)]
struct PriorNpcSensoryState {
    saw_weapon_drawn: bool,
    saw_player_sneaking: bool,
    known_corpses: HashSet<EntityId>,
    known_threats: HashSet<EntityId>,
}

/// Layer 1 Zero-LLM Sensory Trigger Engine (journal#109, journal#110).
///
/// Tracks per-NPC sensory transitions and per-(npc_id, kind) cooldowns so calm/normal
/// conditions spend strictly 0 LLM tokens, while anomalous transitions fire immediate
/// deterministic reactions without hivemind.
#[derive(Debug)]
pub struct SensoryTriggerEngine {
    prior: HashMap<EntityId, PriorNpcSensoryState>,
    last_fired: HashMap<(EntityId, SensoryTriggerKind), f64>,
    cooldown_game_hours: f64,
}

impl Default for SensoryTriggerEngine {
    fn default() -> Self {
        Self::new(DEFAULT_TRIGGER_COOLDOWN_GAME_HOURS)
    }
}

impl SensoryTriggerEngine {
    pub fn new(cooldown_game_hours: f64) -> Self {
        Self {
            prior: HashMap::new(),
            last_fired: HashMap::new(),
            cooldown_game_hours: cooldown_game_hours.max(0.0),
        }
    }

    pub fn clear(&mut self) {
        self.prior.clear();
        self.last_fired.clear();
    }

    fn can_fire(&self, npc_id: &str, kind: SensoryTriggerKind, game_time: f64) -> bool {
        match self.last_fired.get(&(npc_id.to_string(), kind)) {
            Some(&last) => (game_time - last).abs() >= self.cooldown_game_hours,
            None => true,
        }
    }

    fn mark_fired(&mut self, npc_id: &str, kind: SensoryTriggerKind, game_time: f64) {
        self.last_fired.insert((npc_id.to_string(), kind), game_time);
    }

    /// Evaluates a batch of per-NPC `NpcLiveAwareness` observations and emits debounced
    /// sensory triggers ONLY on meaningful anomalous transitions (0 triggers in calm state).
    pub fn evaluate_snapshot(
        &mut self,
        observations: &[NpcLiveAwareness],
        game_time_hours: f64,
    ) -> Vec<SensoryTriggerEvent> {
        let mut fired = Vec::new();

        for obs in observations {
            let prev = self.prior.entry(obs.npc_id.clone()).or_default().clone();
            let mut next = prev.clone();

            // 1. Saw weapon drawn (false -> true while NPC physically sees the player and isn't in combat)
            let sees_weapon_now = obs.can_see_player && obs.player_weapon_drawn && !obs.npc_in_combat;
            if sees_weapon_now
                && !prev.saw_weapon_drawn
                && self.can_fire(&obs.npc_id, SensoryTriggerKind::WeaponDrawnInSafeZone, game_time_hours)
            {
                self.mark_fired(&obs.npc_id, SensoryTriggerKind::WeaponDrawnInSafeZone, game_time_hours);
                fired.push(SensoryTriggerEvent {
                    npc_id: obs.npc_id.clone(),
                    npc_name: obs.npc_name.clone(),
                    kind: SensoryTriggerKind::WeaponDrawnInSafeZone,
                    location_id: obs.location_id.clone(),
                    summary: format!(
                        "{} saw the player draw a weapon in {} ({:.1}m)",
                        obs.npc_name, obs.location_id, obs.distance_to_player_meters
                    ),
                    game_time_hours,
                });
            }
            next.saw_weapon_drawn = sees_weapon_now;

            // 1b. Caught player sneaking (false -> true while NPC sees & detects player and isn't in combat)
            let sees_sneaking_now = obs.can_see_player
                && obs.player_is_sneaking
                && obs.detection_level > 0
                && !obs.npc_in_combat;
            if sees_sneaking_now
                && !prev.saw_player_sneaking
                && self.can_fire(
                    &obs.npc_id,
                    SensoryTriggerKind::PlayerSneakingSpotted,
                    game_time_hours,
                )
            {
                self.mark_fired(
                    &obs.npc_id,
                    SensoryTriggerKind::PlayerSneakingSpotted,
                    game_time_hours,
                );
                fired.push(SensoryTriggerEvent {
                    npc_id: obs.npc_id.clone(),
                    npc_name: obs.npc_name.clone(),
                    kind: SensoryTriggerKind::PlayerSneakingSpotted,
                    location_id: obs.location_id.clone(),
                    summary: format!(
                        "{} caught the player sneaking in {} ({:.1}m)",
                        obs.npc_name, obs.location_id, obs.distance_to_player_meters
                    ),
                    game_time_hours,
                });
            }
            next.saw_player_sneaking = sees_sneaking_now;

            // 2. Saw new corpse in LOS / nearby_dead_npcs
            let mut new_corpses: Vec<EntityId> = Vec::new();
            for dead_id in &obs.nearby_dead_npcs {
                if !prev.known_corpses.contains(dead_id) {
                    new_corpses.push(dead_id.clone());
                }
                next.known_corpses.insert(dead_id.clone());
            }
            for seen in &obs.seen_entities {
                if seen.kind.eq_ignore_ascii_case("corpse") && !prev.known_corpses.contains(&seen.entity_id) {
                    new_corpses.push(seen.entity_id.clone());
                    next.known_corpses.insert(seen.entity_id.clone());
                }
            }
            if !new_corpses.is_empty()
                && self.can_fire(&obs.npc_id, SensoryTriggerKind::FreshCorpseSpotted, game_time_hours)
            {
                self.mark_fired(&obs.npc_id, SensoryTriggerKind::FreshCorpseSpotted, game_time_hours);
                fired.push(SensoryTriggerEvent {
                    npc_id: obs.npc_id.clone(),
                    npc_name: obs.npc_name.clone(),
                    kind: SensoryTriggerKind::FreshCorpseSpotted,
                    location_id: obs.location_id.clone(),
                    summary: format!(
                        "{} spotted a fresh corpse ({}) in {}",
                        obs.npc_name, new_corpses[0], obs.location_id
                    ),
                    game_time_hours,
                });
            }

            // 3. Saw dragon / boss / hostile threat in seen_entities
            let mut new_threats: Vec<String> = Vec::new();
            for seen in &obs.seen_entities {
                let label_lower = seen.label.to_lowercase();
                let kind_lower = seen.kind.to_lowercase();
                let is_threat = kind_lower == "dragon"
                    || kind_lower == "boss"
                    || kind_lower == "hostile"
                    || label_lower.contains("dragon");
                if is_threat && !prev.known_threats.contains(&seen.entity_id) {
                    new_threats.push(seen.label.clone());
                    next.known_threats.insert(seen.entity_id.clone());
                }
            }
            if !new_threats.is_empty()
                && self.can_fire(&obs.npc_id, SensoryTriggerKind::ThreatSpotted, game_time_hours)
            {
                self.mark_fired(&obs.npc_id, SensoryTriggerKind::ThreatSpotted, game_time_hours);
                fired.push(SensoryTriggerEvent {
                    npc_id: obs.npc_id.clone(),
                    npc_name: obs.npc_name.clone(),
                    kind: SensoryTriggerKind::ThreatSpotted,
                    location_id: obs.location_id.clone(),
                    summary: format!(
                        "{} spotted threat '{}' in {}",
                        obs.npc_name, new_threats[0], obs.location_id
                    ),
                    game_time_hours,
                });
            }

            self.prior.insert(obs.npc_id.clone(), next);
        }

        fired
    }

    /// Evaluates a witnessed crime event (e.g. theft/pickpocket) for living witnesses in LOS.
    pub fn evaluate_crime(
        &mut self,
        witnesses: &[EntityId],
        crime_kind: &str,
        location_id: &str,
        game_time_hours: f64,
    ) -> Vec<SensoryTriggerEvent> {
        let lower = crime_kind.to_lowercase();
        if !(lower.contains("theft") || lower.contains("steal") || lower.contains("pickpocket")) {
            return Vec::new();
        }
        let mut fired = Vec::new();
        for w in witnesses {
            if self.can_fire(w, SensoryTriggerKind::TheftObserved, game_time_hours) {
                self.mark_fired(w, SensoryTriggerKind::TheftObserved, game_time_hours);
                fired.push(SensoryTriggerEvent {
                    npc_id: w.clone(),
                    npc_name: w.clone(),
                    kind: SensoryTriggerKind::TheftObserved,
                    location_id: location_id.to_string(),
                    summary: format!("Witness {} observed {} in {}", w, crime_kind, location_id),
                    game_time_hours,
                });
            }
        }
        fired
    }
}

/// Layer 2 (Option B / journal#109): Returns `None` in calm/normal conditions (strictly 0 LLM tokens),
/// or a compact ~15-token `[LIVE: ...]` micro-tag ONLY during anomalous sensory states.
pub fn format_anomaly_tag(awareness: &NpcLiveAwareness) -> Option<String> {
    let mut flags: Vec<String> = Vec::new();

    if awareness.can_see_player && awareness.player_is_sneaking {
        flags.push("player_sneaking".to_string());
    }
    if awareness.can_see_player && awareness.player_weapon_drawn {
        flags.push("player_weapon_drawn".to_string());
    }
    if awareness.player_in_combat || awareness.npc_in_combat {
        flags.push("combat_active".to_string());
    }
    if !awareness.nearby_dead_npcs.is_empty()
        || awareness
            .seen_entities
            .iter()
            .any(|e| e.kind.eq_ignore_ascii_case("corpse"))
    {
        flags.push(format!(
            "corpses_nearby={}",
            awareness.nearby_dead_npcs.len().max(1)
        ));
    }
    if awareness.heard_signals.iter().any(|s| s.muffled_by_wall) {
        flags.push("muffled_sound_behind_wall".to_string());
    }

    if flags.is_empty() {
        None
    } else {
        Some(format!(
            "[LIVE: {}; dist={:.1}m]",
            flags.join(", "),
            awareness.distance_to_player_meters
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perception::{HeardSignal, SeenEntity};

    fn calm_obs(npc_id: &str, name: &str) -> NpcLiveAwareness {
        NpcLiveAwareness {
            npc_id: npc_id.into(),
            base_form_id: None,
            voice_type: None,
            npc_name: name.into(),
            location_id: "whiterun".into(),
            is_interior: false,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 50,
            distance_to_player_meters: 5.0,
                world_pos_meters: None,
            player_is_sneaking: false,
            player_weapon_drawn: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 10.0,
            updated_wall_ms: 0,
        }
    }

    #[test]
    fn calm_state_emits_zero_triggers_and_zero_llm_tokens() {
        let mut engine = SensoryTriggerEngine::default();
        let obs = calm_obs("0x0001A66A", "Amren");
        assert!(format_anomaly_tag(&obs).is_none());
        let fired = engine.evaluate_snapshot(&[obs], 10.0);
        assert!(fired.is_empty());
    }

    #[test]
    fn weapon_drawn_corpse_dragon_and_theft_triggers_fire_and_debounce() {
        let mut engine = SensoryTriggerEngine::new(0.2);

        // Baseline calm
        let mut obs = calm_obs("0x0001A66A", "Amren");
        assert!(engine.evaluate_snapshot(&[obs.clone()], 10.0).is_empty());

        // 1. Player draws weapon -> fires WeaponDrawnInSafeZone + produces compact Layer 2 tag
        obs.player_weapon_drawn = true;
        let tag = format_anomaly_tag(&obs).unwrap();
        assert!(tag.contains("player_weapon_drawn"));
        let fired1 = engine.evaluate_snapshot(&[obs.clone()], 10.05);
        assert_eq!(fired1.len(), 1);
        assert_eq!(fired1[0].kind, SensoryTriggerKind::WeaponDrawnInSafeZone);

        // Staying drawn does not re-fire; even sheathing & re-drawing within cooldown is debounced
        assert!(engine.evaluate_snapshot(&[obs.clone()], 10.06).is_empty());
        obs.player_weapon_drawn = false;
        assert!(engine.evaluate_snapshot(&[obs.clone()], 10.07).is_empty());
        obs.player_weapon_drawn = true;
        assert!(engine.evaluate_snapshot(&[obs.clone()], 10.10).is_empty());

        // After cooldown expires -> fires again
        obs.player_weapon_drawn = false;
        let _ = engine.evaluate_snapshot(&[obs.clone()], 10.29);
        obs.player_weapon_drawn = true;
        let fired_after_cd = engine.evaluate_snapshot(&[obs.clone()], 10.30);
        assert_eq!(fired_after_cd.len(), 1);

        // 2. Fresh corpse + Dragon threat + muffled sound
        obs.nearby_dead_npcs.push("0xFF001122".into());
        obs.seen_entities.push(SeenEntity {
            entity_id: "0xFF009999".into(),
            label: "Blood Dragon".into(),
            kind: "dragon".into(),
            distance_meters: 25.0,
            state_tags: vec![],
        });
        obs.heard_signals.push(HeardSignal {
            source_id: Some("player".into()),
            signal_kind: "footsteps".into(),
            summary: "Muffled footsteps".into(),
            distance_meters: 4.0,
            muffled_by_wall: true,
        });
        let tag2 = format_anomaly_tag(&obs).unwrap();
        assert!(tag2.contains("corpses_nearby=1"));
        assert!(tag2.contains("muffled_sound_behind_wall"));
        let fired2 = engine.evaluate_snapshot(&[obs], 10.35);
        assert_eq!(fired2.len(), 2);
        assert!(fired2.iter().any(|e| e.kind == SensoryTriggerKind::FreshCorpseSpotted));
        assert!(fired2.iter().any(|e| e.kind == SensoryTriggerKind::ThreatSpotted));

        // 3. Witnessed theft -> fires TheftObserved only for actual witnesses
        let theft = engine.evaluate_crime(&["0x0001A66A".into()], "theft", "whiterun", 10.40);
        assert_eq!(theft.len(), 1);
        assert_eq!(theft[0].kind, SensoryTriggerKind::TheftObserved);
        assert!(engine.evaluate_crime(&[], "theft", "whiterun", 10.45).is_empty());
    }

    #[test]
    fn player_sneaking_spotted_requires_detection_and_debounces() {
        let mut engine = SensoryTriggerEngine::new(0.2);

        // 1. Player sneaks while hidden (detection_level <= 0, can_see_player = false) -> 0 triggers
        let mut obs = calm_obs("0x0001A66A", "Amren");
        obs.player_is_sneaking = true;
        obs.can_see_player = false;
        obs.detection_level = -10;
        assert!(engine.evaluate_snapshot(&[obs.clone()], 10.0).is_empty());

        // 2. Even if can_see_player is true, detection_level <= 0 must NOT fire
        obs.can_see_player = true;
        obs.detection_level = 0;
        assert!(engine.evaluate_snapshot(&[obs.clone()], 10.02).is_empty());

        // 3. NPC detects sneaking player (detection_level > 0) -> fires PlayerSneakingSpotted
        obs.detection_level = 55;
        let fired = engine.evaluate_snapshot(&[obs.clone()], 10.05);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].kind, SensoryTriggerKind::PlayerSneakingSpotted);
        assert!(fired[0].summary.contains("Amren caught the player sneaking"));

        // 4. Staying crouched or re-crouching within cooldown -> debounced
        assert!(engine.evaluate_snapshot(&[obs.clone()], 10.06).is_empty());
        obs.player_is_sneaking = false;
        assert!(engine.evaluate_snapshot(&[obs.clone()], 10.08).is_empty());
        obs.player_is_sneaking = true;
        assert!(engine.evaluate_snapshot(&[obs.clone()], 10.10).is_empty());

        // 5. After cooldown expires -> fires again
        obs.player_is_sneaking = false;
        let _ = engine.evaluate_snapshot(&[obs.clone()], 10.29);
        obs.player_is_sneaking = true;
        let fired_again = engine.evaluate_snapshot(&[obs], 10.30);
        assert_eq!(fired_again.len(), 1);
        assert_eq!(fired_again[0].kind, SensoryTriggerKind::PlayerSneakingSpotted);
    }
}
