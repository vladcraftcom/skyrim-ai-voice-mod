use crate::error::{DomainError, DomainResult};
use crate::model::{Faction, GraphNode, Location, NpcProfile, RoadEdge};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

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
        Ok(())
    }
}
