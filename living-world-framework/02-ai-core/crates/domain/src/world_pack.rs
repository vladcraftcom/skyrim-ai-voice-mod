use crate::error::{DomainError, DomainResult};
use crate::model::{
    EntityId, Faction, GraphNode, Location, NpcProfile, PerceptionChannel, PropagationRadius,
    RoadEdge, WorldEvent,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

fn default_quest_significance() -> f32 {
    0.9
}

/// Portable mapping from `(quest_id, stage)` to a scoped `WorldEvent` (journal#65).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestBlastRadiusMapping {
    pub quest_id: String,
    pub stage: u32,
    pub event_kind: String,
    pub summary_template: String,
    #[serde(default)]
    pub origin_location_id: Option<EntityId>,
    #[serde(default)]
    pub propagation_radius: PropagationRadius,
    #[serde(default)]
    pub involved_factions: Vec<EntityId>,
    #[serde(default)]
    pub reputation_delta: f32,
    #[serde(default = "default_quest_significance")]
    pub significance: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldPack {
    pub game_id: String,
    pub name: String,
    pub version: String,
    pub locations: Vec<Location>,
    pub roads: Vec<RoadEdge>,
    pub factions: Vec<Faction>,
    pub npcs: Vec<NpcProfile>,
    #[serde(default)]
    pub global_lore: Vec<GraphNode>,
    #[serde(default)]
    pub supported_tools: Vec<String>,
    #[serde(default)]
    pub quest_mappings: Vec<QuestBlastRadiusMapping>,
}

impl WorldPack {
    pub fn validate(&self) -> DomainResult<()> {
        if self.game_id.trim().is_empty() {
            return Err(DomainError::InvalidWorldPack("game_id is empty".into()));
        }
        let loc_ids: HashSet<&str> = self.locations.iter().map(|l| l.id.as_str()).collect();
        for road in &self.roads {
            if !loc_ids.contains(road.from.as_str()) || !loc_ids.contains(road.to.as_str()) {
                return Err(DomainError::InvalidWorldPack(format!(
                    "road references unknown location: {} -> {}",
                    road.from, road.to
                )));
            }
            if road.travel_hours < 0.0 {
                return Err(DomainError::InvalidWorldPack(format!(
                    "negative travel_hours on road {} -> {}",
                    road.from, road.to
                )));
            }
        }
        for npc in &self.npcs {
            if !loc_ids.contains(npc.current_location.as_str()) {
                return Err(DomainError::InvalidWorldPack(format!(
                    "npc '{}' references unknown location '{}'",
                    npc.id, npc.current_location
                )));
            }
        }
        for qm in &self.quest_mappings {
            if let Some(loc) = &qm.origin_location_id
                && !loc_ids.contains(loc.as_str())
            {
                return Err(DomainError::InvalidWorldPack(format!(
                    "quest_mapping '{}:{}' references unknown location '{}'",
                    qm.quest_id, qm.stage, loc
                )));
            }
        }
        Ok(())
    }

    /// Resolves `(quest_id, stage)` via `quest_mappings` into a properly scoped `WorldEvent` (journal#65).
    /// Macro-world quest milestones carry at least one witness (either provided or a settlement witness)
    /// so they propagate according to their configured `propagation_radius`.
    pub fn resolve_quest_event(
        &self,
        quest_id: &str,
        stage: u32,
        fallback_location_id: &str,
        game_time: f64,
        mut witnesses: Vec<EntityId>,
    ) -> Option<WorldEvent> {
        let mapping = self
            .quest_mappings
            .iter()
            .find(|m| m.quest_id.eq_ignore_ascii_case(quest_id) && m.stage == stage)?;

        let origin_loc = mapping
            .origin_location_id
            .clone()
            .unwrap_or_else(|| fallback_location_id.to_string());

        if witnesses.is_empty() {
            if let Some(npc) = self
                .npcs
                .iter()
                .find(|n| n.current_location == origin_loc)
                .or_else(|| self.npcs.first())
            {
                witnesses.push(npc.id.clone());
            } else {
                witnesses.push(format!("witness_{origin_loc}"));
            }
        }

        let summary = mapping
            .summary_template
            .replace("{location}", &origin_loc)
            .replace("{quest_id}", quest_id)
            .replace("{stage}", &stage.to_string());

        Some(WorldEvent {
            id: format!("ev_quest_{}_{}", mapping.quest_id.to_lowercase(), mapping.stage),
            event_kind: mapping.event_kind.clone(),
            actor_id: "player".into(),
            location_id: origin_loc,
            game_time,
            summary,
            significance: mapping.significance,
            perception_radius_meters: 100.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: mapping.propagation_radius,
            reputation_delta: mapping.reputation_delta,
            witnesses,
            involved_factions: mapping.involved_factions.clone(),
        })
    }
}
