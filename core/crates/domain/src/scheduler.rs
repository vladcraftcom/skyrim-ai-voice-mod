use crate::error::{DomainError, DomainResult};
use crate::model::{CommitId, EntityId};
use crate::perception::LivePerceptionStore;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Maximum number of active scheduled callbacks per NPC (protects LLM budget & prevents spam).
pub const DEFAULT_MAX_CALLBACKS_PER_NPC: usize = 3;

/// Clock domain for a scheduled NPC callback (journal#158).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallbackClockMode {
    /// Real-world wall-clock seconds (e.g., companion 5-minute idle check-in).
    #[default]
    RealTimeSecs,
    /// In-game hours (e.g., lore-consistent meeting at dusk or quest follow-up tomorrow).
    GameTimeHours,
}

fn default_true() -> bool {
    true
}

/// Zero-LLM Layer-1 guards evaluated deterministically BEFORE waking the LLM (journal#158).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallbackGuards {
    /// Only fire if the NPC has not interacted with the player for at least this many real seconds.
    #[serde(default)]
    pub only_if_idle_secs: Option<u64>,
    /// Only fire if the player is within this distance (meters) in `LivePerceptionStore`.
    #[serde(default)]
    pub only_if_player_near_meters: Option<f32>,
    /// Skip firing if the NPC or player is currently in combat (default: true).
    #[serde(default = "default_true")]
    pub only_if_not_in_combat: bool,
}

impl Default for CallbackGuards {
    fn default() -> Self {
        Self {
            only_if_idle_secs: None,
            only_if_player_near_meters: None,
            only_if_not_in_combat: true,
        }
    }
}

/// A self-scheduled deferred or recurring callback owned by an AI NPC agent (journal#158).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduledCallback {
    pub id: String,
    pub npc_id: EntityId,
    pub label: String,
    pub clock_mode: CallbackClockMode,
    pub delay_or_interval: f64,
    pub recurring: bool,
    pub reason: String,
    pub guards: CallbackGuards,
    pub max_triggers: u32,
    pub triggers_fired: u32,
    pub next_due_wall_ms: Option<u64>,
    pub next_due_game_time: Option<f64>,
    pub created_commit_id: CommitId,
}

/// Input parameters for scheduling a new NPC callback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleCallbackRequest {
    pub npc_id: EntityId,
    pub label: String,
    #[serde(default)]
    pub clock_mode: CallbackClockMode,
    pub delay_or_interval: f64,
    #[serde(default)]
    pub recurring: bool,
    pub reason: String,
    #[serde(default)]
    pub guards: CallbackGuards,
    #[serde(default = "default_max_triggers")]
    pub max_triggers: u32,
}

fn default_max_triggers() -> u32 {
    1
}

/// Outcome of a single Zero-LLM Layer-1 scheduler evaluation tick.
#[derive(Debug, Clone, Default)]
pub struct SchedulerTickOutcome {
    /// Callbacks that are due AND passed all Layer-1 guards (ready to wake the NPC LLM).
    pub fired: Vec<ScheduledCallback>,
    /// Callbacks that were due but skipped at 0 LLM cost due to a Layer-1 guard `(cb, guard_reason)`.
    pub skipped_guards: Vec<(ScheduledCallback, String)>,
    /// Callbacks cancelled automatically because the NPC or player is dead (`INV-4`).
    pub cancelled_dead: Vec<ScheduledCallback>,
}

/// Returns the current UNIX timestamp in milliseconds.
pub fn current_wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// In-Game Agent Harness Scheduler managing per-NPC deferred & recurring callbacks (journal#158).
///
/// Enforces:
/// - Per-NPC active callback quota (default 3)
/// - Zero-LLM Layer-1 guards (`only_if_idle_secs`, `only_if_player_near_meters`, `only_if_not_in_combat`)
/// - `INV-4` death gating (dead NPC or dead player immediately cancels callbacks)
/// - Save-DAG rollback (`reset_on_save_load`)
#[derive(Debug)]
pub struct NpcCallbackScheduler {
    max_per_npc: usize,
    callbacks: RwLock<Vec<ScheduledCallback>>,
    last_interaction_wall_ms: RwLock<HashMap<EntityId, u64>>,
}

impl Default for NpcCallbackScheduler {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CALLBACKS_PER_NPC)
    }
}

impl NpcCallbackScheduler {
    pub fn new(max_per_npc: usize) -> Self {
        Self {
            max_per_npc: max_per_npc.max(1),
            callbacks: RwLock::new(Vec::new()),
            last_interaction_wall_ms: RwLock::new(HashMap::new()),
        }
    }

    /// Records the latest player interaction timestamp for `npc_id` (used by `only_if_idle_secs`).
    pub fn record_interaction(&self, npc_id: &str, now_wall_ms: u64) {
        if let Ok(mut map) = self.last_interaction_wall_ms.write() {
            map.insert(npc_id.to_string(), now_wall_ms);
        }
    }

    /// Schedules a new callback for `req.npc_id` (replacing an existing callback with the same label
    /// if present, or enforcing `max_per_npc` quota).
    pub fn schedule(
        &self,
        req: ScheduleCallbackRequest,
        now_wall_ms: u64,
        current_game_time: f64,
        commit_id: &CommitId,
    ) -> DomainResult<ScheduledCallback> {
        if !req.delay_or_interval.is_finite() || req.delay_or_interval <= 0.0 {
            return Err(DomainError::ActionRejected(
                "delay_or_interval must be a positive finite number".into(),
            ));
        }
        let label = req.label.trim().to_string();
        if label.is_empty() {
            return Err(DomainError::ActionRejected(
                "callback label must not be empty".into(),
            ));
        }
        let reason = req.reason.trim().to_string();
        if reason.is_empty() {
            return Err(DomainError::ActionRejected(
                "callback reason must not be empty".into(),
            ));
        }

        let mut list = self.callbacks.write().unwrap();

        // Replace existing callback with same (npc_id, label) so re-scheduling is idempotent.
        list.retain(|c| !(c.npc_id == req.npc_id && c.label.eq_ignore_ascii_case(&label)));

        let active_for_npc = list.iter().filter(|c| c.npc_id == req.npc_id).count();
        if active_for_npc >= self.max_per_npc {
            return Err(DomainError::ActionRejected(format!(
                "NPC '{}' reached max active callbacks quota ({})",
                req.npc_id, self.max_per_npc
            )));
        }

        let max_triggers = if req.recurring {
            req.max_triggers.clamp(1, 20)
        } else {
            1
        };

        let (next_due_wall_ms, next_due_game_time) = match req.clock_mode {
            CallbackClockMode::RealTimeSecs => (
                Some(now_wall_ms.saturating_add((req.delay_or_interval * 1000.0) as u64)),
                None,
            ),
            CallbackClockMode::GameTimeHours => (None, Some(current_game_time + req.delay_or_interval)),
        };

        let cb = ScheduledCallback {
            id: format!("cb_{}", Uuid::new_v4().simple()),
            npc_id: req.npc_id,
            label,
            clock_mode: req.clock_mode,
            delay_or_interval: req.delay_or_interval,
            recurring: req.recurring,
            reason,
            guards: req.guards,
            max_triggers,
            triggers_fired: 0,
            next_due_wall_ms,
            next_due_game_time,
            created_commit_id: commit_id.clone(),
        };

        list.push(cb.clone());
        Ok(cb)
    }

    /// Cancels a callback belonging to `npc_id` by exact `id` or case-insensitive `label`.
    pub fn cancel(&self, npc_id: &str, id_or_label: &str) -> Option<ScheduledCallback> {
        let needle = id_or_label.trim();
        let mut list = self.callbacks.write().unwrap();
        let idx = list.iter().position(|c| {
            c.npc_id == npc_id && (c.id == needle || c.label.eq_ignore_ascii_case(needle))
        })?;
        Some(list.remove(idx))
    }

    /// Lists all active callbacks for a specific NPC.
    pub fn list_for_npc(&self, npc_id: &str) -> Vec<ScheduledCallback> {
        self.callbacks
            .read()
            .unwrap()
            .iter()
            .filter(|c| c.npc_id == npc_id)
            .cloned()
            .collect()
    }

    /// Lists all active callbacks across all NPCs (for debug/dashboard inspection).
    pub fn list_all(&self) -> Vec<ScheduledCallback> {
        self.callbacks.read().unwrap().clone()
    }

    /// Clears all active schedules and interaction timestamps on `SessionLoad` / `SessionNewGame`
    /// so Save-DAG rollbacks never fire stale callbacks from discarded timelines.
    pub fn reset_on_save_load(&self) {
        self.callbacks.write().unwrap().clear();
        self.last_interaction_wall_ms.write().unwrap().clear();
    }

    /// Evaluates all scheduled callbacks at `(now_wall_ms, current_game_time)` using Zero-LLM
    /// Layer-1 guards, `INV-4` death gating, and `LivePerceptionStore`.
    pub fn evaluate_due(
        &self,
        now_wall_ms: u64,
        current_game_time: f64,
        perception: &LivePerceptionStore,
        is_player_dead: bool,
        dead_npcs: &HashSet<EntityId>,
    ) -> SchedulerTickOutcome {
        let mut outcome = SchedulerTickOutcome::default();
        let last_interactions = self.last_interaction_wall_ms.read().unwrap().clone();
        let mut list = self.callbacks.write().unwrap();

        let mut retained = Vec::with_capacity(list.len());

        for mut cb in list.drain(..) {
            // INV-4: dead player or dead NPC immediately cancels callback.
            if is_player_dead || dead_npcs.contains(&cb.npc_id) {
                outcome.cancelled_dead.push(cb);
                continue;
            }

            let is_due = match cb.clock_mode {
                CallbackClockMode::RealTimeSecs => cb
                    .next_due_wall_ms
                    .is_some_and(|due| now_wall_ms >= due),
                CallbackClockMode::GameTimeHours => cb
                    .next_due_game_time
                    .is_some_and(|due| current_game_time >= due),
            };

            if !is_due {
                retained.push(cb);
                continue;
            }

            // Evaluate Zero-LLM Layer-1 guards.
            let mut failed_guard: Option<String> = None;

            if let Some(min_idle_secs) = cb.guards.only_if_idle_secs {
                let last_ms = last_interactions.get(&cb.npc_id).copied().unwrap_or(0);
                let elapsed_ms = now_wall_ms.saturating_sub(last_ms);
                if last_ms > 0 && elapsed_ms < min_idle_secs.saturating_mul(1000) {
                    failed_guard = Some(format!(
                        "not_idle (elapsed={}s < {}s)",
                        elapsed_ms / 1000,
                        min_idle_secs
                    ));
                }
            }

            if failed_guard.is_none() {
                if let Some(obs) = perception.get_fresh(&cb.npc_id) {
                    if cb.guards.only_if_not_in_combat && (obs.npc_in_combat || obs.player_in_combat)
                    {
                        failed_guard = Some("in_combat".to_string());
                    } else if let Some(max_dist) = cb.guards.only_if_player_near_meters
                        && obs.distance_to_player_meters > max_dist
                    {
                        failed_guard = Some(format!(
                            "player_too_far ({:.1}m > {:.1}m)",
                            obs.distance_to_player_meters, max_dist
                        ));
                    }
                }
            }

            if let Some(reason) = failed_guard {
                outcome.skipped_guards.push((cb.clone(), reason));
                // Defer recurring or guarded callback by its interval so it doesn't spin-fire.
                match cb.clock_mode {
                    CallbackClockMode::RealTimeSecs => {
                        cb.next_due_wall_ms = Some(
                            now_wall_ms.saturating_add((cb.delay_or_interval * 1000.0) as u64),
                        );
                    }
                    CallbackClockMode::GameTimeHours => {
                        cb.next_due_game_time = Some(current_game_time + cb.delay_or_interval);
                    }
                }
                retained.push(cb);
                continue;
            }

            // All guards passed! Fire callback.
            cb.triggers_fired = cb.triggers_fired.saturating_add(1);
            outcome.fired.push(cb.clone());

            if cb.recurring && cb.triggers_fired < cb.max_triggers {
                match cb.clock_mode {
                    CallbackClockMode::RealTimeSecs => {
                        cb.next_due_wall_ms = Some(
                            now_wall_ms.saturating_add((cb.delay_or_interval * 1000.0) as u64),
                        );
                    }
                    CallbackClockMode::GameTimeHours => {
                        cb.next_due_game_time = Some(current_game_time + cb.delay_or_interval);
                    }
                }
                retained.push(cb);
            }
        }

        *list = retained;
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perception::NpcLiveAwareness;

    #[test]
    fn scheduler_enforces_quota_guards_clocks_death_and_save_rollback() {
        let sched = NpcCallbackScheduler::new(3);
        let perception = LivePerceptionStore::new(60_000);
        let commit: CommitId = "c_root".into();
        let npc: EntityId = "ralof".into();

        // 1. Schedule 3 callbacks (hitting quota = 3)
        let cb1 = sched
            .schedule(
                ScheduleCallbackRequest {
                    npc_id: npc.clone(),
                    label: "idle_checkin".into(),
                    clock_mode: CallbackClockMode::RealTimeSecs,
                    delay_or_interval: 300.0,
                    recurring: true,
                    reason: "Check if player is still awake".into(),
                    guards: CallbackGuards {
                        only_if_idle_secs: Some(300),
                        only_if_player_near_meters: Some(10.0),
                        only_if_not_in_combat: true,
                    },
                    max_triggers: 2,
                },
                1000,
                10.0,
                &commit,
            )
            .unwrap();
        assert_eq!(cb1.next_due_wall_ms, Some(301_000));

        sched
            .schedule(
                ScheduleCallbackRequest {
                    npc_id: npc.clone(),
                    label: "dusk_meeting".into(),
                    clock_mode: CallbackClockMode::GameTimeHours,
                    delay_or_interval: 4.0,
                    recurring: false,
                    reason: "Meet at Sleeping Giant Inn".into(),
                    guards: CallbackGuards::default(),
                    max_triggers: 1,
                },
                1000,
                10.0,
                &commit,
            )
            .unwrap();

        sched
            .schedule(
                ScheduleCallbackRequest {
                    npc_id: npc.clone(),
                    label: "extra_timer".into(),
                    clock_mode: CallbackClockMode::RealTimeSecs,
                    delay_or_interval: 60.0,
                    recurring: false,
                    reason: "Third timer".into(),
                    guards: CallbackGuards::default(),
                    max_triggers: 1,
                },
                1000,
                10.0,
                &commit,
            )
            .unwrap();

        // 4th distinct label exceeds quota
        let err = sched
            .schedule(
                ScheduleCallbackRequest {
                    npc_id: npc.clone(),
                    label: "fourth_overflow".into(),
                    clock_mode: CallbackClockMode::RealTimeSecs,
                    delay_or_interval: 60.0,
                    recurring: false,
                    reason: "Overflow".into(),
                    guards: CallbackGuards::default(),
                    max_triggers: 1,
                },
                1000,
                10.0,
                &commit,
            )
            .unwrap_err();
        assert!(err.to_string().contains("quota"));

        // Cancel third timer
        assert!(sched.cancel(&npc, "extra_timer").is_some());
        assert_eq!(sched.list_for_npc(&npc).len(), 2);

        // 2. Guard skip: player is in combat -> idle_checkin skipped at 0 LLM cost!
        perception.upsert_snapshot(vec![NpcLiveAwareness {
            npc_id: npc.clone(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "whiterun".into(),
            is_interior: false,
            distance_to_player_meters: 5.0,
                world_pos_meters: None,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 80,
            player_is_sneaking: false,
            player_weapon_drawn: true,
            player_in_combat: true,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 10.5,
            updated_wall_ms: 0,
        }]);
        let tick_combat = sched.evaluate_due(301_000, 10.5, &perception, false, &HashSet::new());
        assert!(tick_combat.fired.is_empty());
        assert_eq!(tick_combat.skipped_guards.len(), 1);
        assert_eq!(tick_combat.skipped_guards[0].1, "in_combat");

        // 3. Calm & near & idle -> both idle_checkin (recurring) and dusk_meeting (game-time 14.0h) fire!
        perception.upsert_snapshot(vec![NpcLiveAwareness {
            npc_id: npc.clone(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "whiterun".into(),
            is_interior: false,
            distance_to_player_meters: 4.0,
                world_pos_meters: None,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 80,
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
            updated_game_time: 14.5,
            updated_wall_ms: 0,
        }]);
        let tick_ok = sched.evaluate_due(601_000, 14.5, &perception, false, &HashSet::new());
        assert_eq!(tick_ok.fired.len(), 2);
        // dusk_meeting (one-shot) removed, idle_checkin (recurring max_triggers=2) stays for 1 more
        assert_eq!(sched.list_for_npc(&npc).len(), 1);

        // 4. INV-4 death cancellation
        let mut dead = HashSet::new();
        dead.insert(npc.clone());
        let tick_dead = sched.evaluate_due(901_000, 15.0, &perception, false, &dead);
        assert!(tick_dead.fired.is_empty());
        assert_eq!(tick_dead.cancelled_dead.len(), 1);
        assert!(sched.list_for_npc(&npc).is_empty());

        // 5. Save-DAG rollback clears all schedules
        sched
            .schedule(
                ScheduleCallbackRequest {
                    npc_id: npc.clone(),
                    label: "before_load".into(),
                    clock_mode: CallbackClockMode::RealTimeSecs,
                    delay_or_interval: 30.0,
                    recurring: false,
                    reason: "Check back".into(),
                    guards: CallbackGuards::default(),
                    max_triggers: 1,
                },
                1000,
                10.0,
                &commit,
            )
            .unwrap();
        assert_eq!(sched.list_all().len(), 1);
        sched.reset_on_save_load();
        assert!(sched.list_all().is_empty());
    }
}
