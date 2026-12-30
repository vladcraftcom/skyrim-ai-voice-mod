use crate::model::EntityId;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Default TTL (60 seconds) before an unrefreshed live perception snapshot expires.
pub const DEFAULT_PERCEPTION_TTL_MS: u64 = 60_000;

/// A loose physical item lying on the ground/surface within an NPC's immediate perception
/// radius (M54-2, journal#934). Game-agnostic: carries runtime reference ID, display name,
/// item kind, and distance in meters so an agent can inspect items first (`scan_nearby_items`)
/// and then compose `approach_object -> pickup_item`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NearbyGroundItem {
    pub ref_id: EntityId,
    pub name: String,
    #[serde(default = "default_item_kind")]
    pub item_kind: String,
    pub distance_meters: f32,
}

fn default_item_kind() -> String {
    "misc".to_string()
}

/// Something an NPC currently sees in its physical line of sight (P-5, journal#98).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeenEntity {
    pub entity_id: EntityId,
    pub label: String,
    /// e.g. `"player"`, `"npc"`, `"corpse"`, `"hostile"`, `"item"`.
    pub kind: String,
    pub distance_meters: f32,
    #[serde(default)]
    pub state_tags: Vec<String>,
}

/// Something an NPC currently hears within wall-attenuated hearing range (P-5, journal#98).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeardSignal {
    pub source_id: Option<EntityId>,
    /// e.g. `"footsteps"`, `"speech"`, `"combat"`, `"shout"`, `"door"`.
    pub signal_kind: String,
    pub summary: String,
    pub distance_meters: f32,
    #[serde(default)]
    pub muffled_by_wall: bool,
}

/// Volatile, per-NPC real-time sensory awareness (P-5, journal#98).
///
/// Held strictly in RAM (`LivePerceptionStore`) with a fast ~60s TTL — NEVER persisted as
/// Knowledge Graph DAG commits. Every field represents what **this specific NPC** currently
/// sees and hears through its own eyes/ears (zero hivemind).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpcLiveAwareness {
    pub npc_id: EntityId,
    /// Optional canonical ActorBase (`TESNPC`) FormID (e.g. `"0x0001347C"` for Gerdur),
    /// sent alongside the runtime Actor RefID (`npc_id`, e.g. `"0x00013489"`).
    /// Enables exact canonical lore lookup against `world_pack.json` (M26-1, journal#526).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_form_id: Option<EntityId>,
    /// M41-2 (journal#570, #758): Authentic Skyrim `BGSVoiceType` EditorID (e.g. `"MaleNord"`,
    /// `"MaleGuard"`, `"FemaleCommander"`, `"MaleUniqueBalgruuf"`) for 1-to-1 voice cloning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_type: Option<String>,
    pub npc_name: String,
    pub location_id: EntityId,
    #[serde(default)]
    pub is_interior: bool,
    pub can_see_player: bool,
    pub can_hear_player: bool,
    #[serde(default)]
    pub detection_level: i32,
    pub distance_to_player_meters: f32,
    /// Optional 3D world coordinates of this NPC in meters (`[x, y, z]`, Skyrim units / 70.0),
    /// enabling exact O(1) caller-relative NPC-to-NPC distances without pairwise matrices (M63-1, journal#1122).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_pos_meters: Option<[f32; 3]>,
    #[serde(default)]
    pub player_is_sneaking: bool,
    #[serde(default)]
    pub player_weapon_drawn: bool,
    #[serde(default)]
    pub player_in_combat: bool,
    #[serde(default)]
    pub npc_in_combat: bool,
    #[serde(default)]
    pub npc_weapon_drawn: bool,
    #[serde(default = "default_health_pct")]
    pub npc_health_pct: f32,
    #[serde(default)]
    pub npc_activity: Option<String>,
    /// Entities currently visible in this NPC's physical line of sight.
    #[serde(default)]
    pub seen_entities: Vec<SeenEntity>,
    /// Sounds/signals currently audible to this NPC (including wall-attenuated sounds).
    #[serde(default)]
    pub heard_signals: Vec<HeardSignal>,
    #[serde(default)]
    pub nearby_living_npcs: Vec<EntityId>,
    #[serde(default)]
    pub nearby_dead_npcs: Vec<EntityId>,
    /// Loose ground/surface items currently within ~10m of this NPC (M54-2, journal#934).
    #[serde(default)]
    pub nearby_items: Vec<NearbyGroundItem>,
    #[serde(default)]
    pub updated_game_time: f64,
    #[serde(default)]
    pub updated_wall_ms: u64,
}

fn default_health_pct() -> f32 {
    1.0
}

impl NpcLiveAwareness {
    /// Returns true if a meaningful sensory transition occurred compared to `prev`
    /// (used to suppress redundant `perception:updated` callbacks on idle polling ticks).
    pub fn meaningful_diff(&self, prev: &Self) -> bool {
        self.can_see_player != prev.can_see_player
            || self.can_hear_player != prev.can_hear_player
            || (self.detection_level > 0) != (prev.detection_level > 0)
            || self.player_is_sneaking != prev.player_is_sneaking
            || self.player_weapon_drawn != prev.player_weapon_drawn
            || self.player_in_combat != prev.player_in_combat
            || self.npc_in_combat != prev.npc_in_combat
            || self.npc_weapon_drawn != prev.npc_weapon_drawn
            || self.location_id != prev.location_id
            || self.is_interior != prev.is_interior
            || self.npc_activity != prev.npc_activity
            || self.nearby_dead_npcs != prev.nearby_dead_npcs
            || self.seen_entities.len() != prev.seen_entities.len()
            || self.heard_signals.len() != prev.heard_signals.len()
            || self.nearby_items.len() != prev.nearby_items.len()
            || (self.distance_to_player_meters - prev.distance_to_player_meters).abs() >= 5.0
            || match (self.world_pos_meters, prev.world_pos_meters) {
                (Some(a), Some(b)) => {
                    let dx = a[0] - b[0];
                    let dy = a[1] - b[1];
                    let dz = a[2] - b[2];
                    (dx * dx + dy * dy + dz * dz).sqrt() >= 3.0
                }
                (Some(_), None) | (None, Some(_)) => true,
                (None, None) => false,
            }
    }

    /// Computes exact 3D Euclidean distance in meters from `self` (the calling NPC) to `other`.
    /// Falls back to `other.distance_to_player_meters` when either observation lacks `world_pos_meters`.
    pub fn distance_to_actor_meters(&self, other: &Self) -> f32 {
        match (self.world_pos_meters, other.world_pos_meters) {
            (Some(a), Some(b)) => {
                let dx = a[0] - b[0];
                let dy = a[1] - b[1];
                let dz = a[2] - b[2];
                (dx * dx + dy * dy + dz * dz).sqrt()
            }
            _ => other.distance_to_player_meters,
        }
    }
}

/// Thread-safe, in-memory, TTL-expiring store for ephemeral per-NPC live awareness (P-5)
/// plus live NPC inventory snapshots (`INV-3`, M67-1, journal#1169).
pub struct LivePerceptionStore {
    ttl_ms: u64,
    entries: RwLock<HashMap<EntityId, NpcLiveAwareness>>,
    inventories: RwLock<HashMap<EntityId, Vec<crate::protocol::NpcInventoryItem>>>,
    authorities: RwLock<HashMap<EntityId, crate::authority::NpcAuthoritySnapshot>>,
}

impl Default for LivePerceptionStore {
    fn default() -> Self {
        Self::new(DEFAULT_PERCEPTION_TTL_MS)
    }
}

impl LivePerceptionStore {
    pub fn new(ttl_ms: u64) -> Self {
        Self {
            ttl_ms,
            entries: RwLock::new(HashMap::new()),
            inventories: RwLock::new(HashMap::new()),
            authorities: RwLock::new(HashMap::new()),
        }
    }

    /// Upserts live social-authority snapshots (factions + directed authority links) for NPCs
    /// (`M68-1`, `journal#1179`). Automatically reflects runtime faction mutations.
    pub fn upsert_authority_snapshots(
        &self,
        snapshots: Vec<crate::authority::NpcAuthoritySnapshot>,
    ) {
        let Ok(mut map) = self.authorities.write() else {
            return;
        };
        for snap in snapshots {
            let key = snap.npc_id.trim().to_ascii_lowercase();
            if let Some(ref base) = snap.base_form_id {
                let bkey = base.trim().to_ascii_lowercase();
                if !bkey.is_empty() && bkey != key {
                    map.insert(bkey, snap.clone());
                }
            }
            map.insert(key, snap);
        }
    }

    /// Returns the last observed live social-authority snapshot for `npc_id` (`M68-1`).
    pub fn get_authority_snapshot(
        &self,
        npc_id: &str,
    ) -> Option<crate::authority::NpcAuthoritySnapshot> {
        self.authorities
            .read()
            .ok()
            .and_then(|map| map.get(&npc_id.trim().to_ascii_lowercase()).cloned())
    }

    /// Updates the live observed inventory items for `npc_id` (M67-1, INV-3).
    pub fn update_npc_inventory(
        &self,
        npc_id: &str,
        items: Vec<crate::protocol::NpcInventoryItem>,
    ) {
        if let Ok(mut map) = self.inventories.write() {
            map.insert(npc_id.trim().to_ascii_lowercase(), items);
        }
    }

    /// Returns the last observed live inventory items for `npc_id` (M67-1, INV-3).
    pub fn get_npc_inventory(&self, npc_id: &str) -> Vec<crate::protocol::NpcInventoryItem> {
        self.inventories
            .read()
            .ok()
            .and_then(|map| map.get(&npc_id.trim().to_ascii_lowercase()).cloned())
            .unwrap_or_default()
    }

    /// M70-1 (journal#1199): Ensures a newly crafted or received custom artifact is immediately
    /// visible in the NPC's verified inventory cache for late-pickup / `inspect_my_inventory`.
    pub fn upsert_owned_artifact_item(
        &self,
        npc_id: &str,
        artifact_id: &str,
        display_name: &str,
    ) {
        let key = npc_id.trim().to_ascii_lowercase();
        if key.is_empty() || key == "player" {
            return;
        }
        if let Ok(mut map) = self.inventories.write() {
            let entry = map.entry(key).or_default();
            if let Some(existing) = entry.iter_mut().find(|it| {
                it.form_id.eq_ignore_ascii_case(artifact_id)
                    || it.name.eq_ignore_ascii_case(display_name)
            }) {
                existing.count = existing.count.max(1);
                existing.name = display_name.to_string();
            } else {
                entry.push(crate::protocol::NpcInventoryItem {
                    form_id: artifact_id.to_string(),
                    name: display_name.to_string(),
                    count: 1,
                });
            }
        }
    }

    /// M70-1 (journal#1199): Removes a transferred custom artifact from `npc_id`'s cached inventory.
    pub fn remove_owned_artifact_item(
        &self,
        npc_id: &str,
        artifact_id: Option<&str>,
        display_name: &str,
    ) {
        let key = npc_id.trim().to_ascii_lowercase();
        if key.is_empty() || key == "player" {
            return;
        }
        if let Ok(mut map) = self.inventories.write() {
            if let Some(items) = map.get_mut(&key) {
                items.retain(|it| {
                    let match_id = artifact_id
                        .map(|aid| it.form_id.eq_ignore_ascii_case(aid))
                        .unwrap_or(false);
                    let match_name = it.name.eq_ignore_ascii_case(display_name.trim());
                    !(match_id || match_name)
                });
            }
        }
    }

    /// M70-1 (journal#1199): Evaluates whether the player is physically reachable on foot by
    /// `npc_id` (same interior cell for interiors, or <= 30.0m in exteriors).
    pub fn is_player_physically_reachable(
        &self,
        npc_id: &str,
    ) -> (bool, Option<f32>, &'static str) {
        let now = Self::now_wall_ms();
        let Ok(map) = self.entries.read() else {
            return (false, None, "perception_unavailable");
        };
        let obs = map.values().find(|o| {
            o.npc_id.eq_ignore_ascii_case(npc_id)
                || o.base_form_id
                    .as_deref()
                    .map(|b| b.eq_ignore_ascii_case(npc_id))
                    .unwrap_or(false)
        });
        let Some(obs) = obs else {
            return (false, None, "different_cell_or_unloaded");
        };
        if now.saturating_sub(obs.updated_wall_ms) > self.ttl_ms {
            return (false, Some(obs.distance_to_player_meters), "stale_perception");
        }
        if obs.is_interior {
            return (true, Some(obs.distance_to_player_meters), "same_interior_cell");
        }
        if obs.distance_to_player_meters <= 30.0 {
            (true, Some(obs.distance_to_player_meters), "exterior_within_30m")
        } else {
            (false, Some(obs.distance_to_player_meters), "exterior_out_of_range_30m")
        }
    }

    /// Formats a compact, game-agnostic summary of the NPC's live inventory for prompt injection.
    pub fn format_npc_inventory_summary(&self, npc_id: &str) -> Option<String> {
        let items = self.get_npc_inventory(npc_id);
        if items.is_empty() {
            return None;
        }
        let summary: Vec<String> = items
            .iter()
            .take(24)
            .map(|it| format!("{}x {}", it.count, it.name))
            .collect();
        Some(summary.join(", "))
    }

    pub fn ttl_ms(&self) -> u64 {
        self.ttl_ms
    }

    pub fn now_wall_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    /// Inserts or updates a single NPC's live awareness.
    /// Returns `true` if this is a new entry or has a meaningful sensory change.
    pub fn upsert_observation(&self, mut obs: NpcLiveAwareness) -> bool {
        if obs.updated_wall_ms == 0 {
            obs.updated_wall_ms = Self::now_wall_ms();
        }
        let Ok(mut map) = self.entries.write() else {
            return false;
        };
        let changed = match map.get(&obs.npc_id) {
            Some(prev) => obs.meaningful_diff(prev),
            None => true,
        };
        map.insert(obs.npc_id.clone(), obs);
        changed
    }

    /// Applies a batch of observations and returns only those that meaningfully changed.
    pub fn upsert_snapshot(&self, observations: Vec<NpcLiveAwareness>) -> Vec<NpcLiveAwareness> {
        let now = Self::now_wall_ms();
        let mut changed = Vec::new();
        let Ok(mut map) = self.entries.write() else {
            return changed;
        };
        for mut obs in observations {
            if obs.updated_wall_ms == 0 {
                obs.updated_wall_ms = now;
            }
            let is_changed = match map.get(&obs.npc_id) {
                Some(prev) => obs.meaningful_diff(prev),
                None => true,
            };
            if is_changed {
                changed.push(obs.clone());
            }
            map.insert(obs.npc_id.clone(), obs);
        }
        changed
    }

    /// Returns the NPC's live awareness if present and within TTL.
    pub fn get_fresh(&self, npc_id: &EntityId) -> Option<NpcLiveAwareness> {
        self.get_fresh_at(npc_id, Self::now_wall_ms())
    }

    /// Deterministic TTL check for unit tests.
    pub fn get_fresh_at(&self, npc_id: &EntityId, now_wall_ms: u64) -> Option<NpcLiveAwareness> {
        let map = self.entries.read().ok()?;
        let obs = map.get(npc_id)?;
        if now_wall_ms.saturating_sub(obs.updated_wall_ms) <= self.ttl_ms {
            Some(obs.clone())
        } else {
            None
        }
    }

    /// Lists all non-expired NPC awareness records (sorted by distance to player).
    pub fn list_fresh(&self) -> Vec<NpcLiveAwareness> {
        let now = Self::now_wall_ms();
        let Ok(map) = self.entries.read() else {
            return Vec::new();
        };
        let mut out: Vec<NpcLiveAwareness> = map
            .values()
            .filter(|obs| now.saturating_sub(obs.updated_wall_ms) <= self.ttl_ms)
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            a.distance_to_player_meters
                .partial_cmp(&b.distance_to_player_meters)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        out
    }

    /// Lists all fresh NPC awareness records excluding `caller_npc_id`, paired with the exact
    /// 3D Euclidean distance in meters from `caller_npc_id` (falling back to
    /// `other.distance_to_player_meters` if either observation lacks `world_pos_meters`),
    /// sorted nearest-first (M63-1, journal#1122).
    pub fn list_fresh_relative_to(&self, caller_npc_id: &str) -> Vec<(NpcLiveAwareness, f32)> {
        let now = Self::now_wall_ms();
        let Ok(map) = self.entries.read() else {
            return Vec::new();
        };
        let fresh: Vec<&NpcLiveAwareness> = map
            .values()
            .filter(|obs| now.saturating_sub(obs.updated_wall_ms) <= self.ttl_ms)
            .collect();
        let caller = fresh
            .iter()
            .copied()
            .find(|obs| obs.npc_id.eq_ignore_ascii_case(caller_npc_id));
        let mut out: Vec<(NpcLiveAwareness, f32)> = fresh
            .into_iter()
            .filter(|obs| !obs.npc_id.eq_ignore_ascii_case(caller_npc_id))
            .map(|obs| {
                let dist = caller
                    .map(|c| c.distance_to_actor_meters(obs))
                    .unwrap_or(obs.distance_to_player_meters);
                (obs.clone(), dist)
            })
            .collect();
        out.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        out
    }

    /// Removes a specific NPC (e.g., on `ActorDeath`).
    pub fn remove_npc(&self, npc_id: &EntityId) {
        if let Ok(mut map) = self.entries.write() {
            map.remove(npc_id);
        }
    }

    /// Immediately evicts a picked-up or removed ground item RefID from all cached NPC observations
    /// so back-to-back `pickup_item -> scan_nearby_items` steps never see stale pre-pickup items
    /// before the next 1500ms SKSE PerceptionPoller refresh.
    pub fn remove_ground_item(&self, item_ref_id: &str) -> usize {
        let trimmed = item_ref_id.trim();
        if trimmed.is_empty() {
            return 0;
        }
        let Ok(mut map) = self.entries.write() else {
            return 0;
        };
        let mut removed = 0usize;
        for obs in map.values_mut() {
            let before = obs.nearby_items.len();
            obs.nearby_items
                .retain(|item| !item.ref_id.eq_ignore_ascii_case(trimmed));
            removed += before.saturating_sub(obs.nearby_items.len());
        }
        removed
    }

    /// Evicts all live observations whose `location_id` does not match `active_location_id` (M14-1).
    /// Ensures teleporting from Whiterun to Riften immediately releases all Whiterun agent pool slots.
    pub fn evict_outside_location(&self, active_location_id: &str) -> usize {
        if active_location_id.trim().is_empty() {
            return 0;
        }
        let Ok(mut map) = self.entries.write() else {
            return 0;
        };
        let before = map.len();
        map.retain(|_, obs| obs.location_id.eq_ignore_ascii_case(active_location_id));
        before.saturating_sub(map.len())
    }

    /// Clears all volatile awareness (e.g., on `SessionLoad` or `SessionNewGame`).
    pub fn clear(&self) {
        if let Ok(mut map) = self.entries.write() {
            map.clear();
        }
    }
}
