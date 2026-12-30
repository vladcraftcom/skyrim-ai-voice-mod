//! Portable, game-agnostic Global AI Consequence Orchestrator (`WorldConsequenceOrchestrator`).
//!
//! Transforms offline `world-sim` events into cascading RPG consequences (journal#311, M15-2):
//! 1. Local settlement & NPC aftermath facts committed to the Save-Versioned Knowledge Graph.
//! 2. Optional player-targeted delivery contracts (vanilla Skyrim Courier / S.T.A.L.K.E.R. 2 PDA).
//! 3. Optional runtime-instantiated custom legendary items (`CustomItemSpawnSpec`).
//!
//! ZERO game-specific hardcoding lives in `WorldConsequenceOrchestrator`; all game flavor
//! lives in pluggable `WorldConsequenceCatalog` definitions (`skyrim_consequence_catalog()`,
//! `stalker2_consequence_catalog()`).

use crate::WorldSimOutput;
use domain::model::{
    AclGrant, AclScope, EntityId, GraphDelta, GraphNode, NodeKind, NpcProfile,
};
use domain::world_pack::WorldPack;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Player-targeted emergent contract delivered asynchronously (e.g. Skyrim Courier / Stalker PDA).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CourierContractSpec {
    pub quest_id: EntityId,
    pub sender: String,
    pub title: String,
    pub body: String,
    pub target_location_id: EntityId,
    pub reward_gold: i32,
}

/// Runtime-instantiated custom legendary item specification spawned in-world or in an NPC's inventory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomItemSpawnSpec {
    pub item_id: EntityId,
    pub base_form_id: String,
    pub custom_name: String,
    pub lore_description: String,
    pub temper_health_mult: f32,
    pub value_bonus: i32,
    pub target_npc_id: Option<EntityId>,
    pub target_location_id: EntityId,
}

/// Reusable consequence template inside a game's `WorldConsequenceCatalog`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldConsequenceTemplate {
    pub id: String,
    /// Event kinds that trigger this consequence (empty = manual/any).
    #[serde(default)]
    pub trigger_event_kinds: Vec<String>,
    /// Event categories that trigger this consequence.
    #[serde(default)]
    pub trigger_categories: Vec<String>,
    pub aftermath_summary_template: String,
    pub local_memory_template: String,
    pub courier_sender_template: String,
    pub courier_title_template: String,
    pub courier_body_template: String,
    pub reward_gold: i32,
    pub item_base_form_id: String,
    pub item_custom_name_template: String,
    pub item_lore_template: String,
    pub item_temper_health_mult: f32,
    pub item_value_bonus: i32,
}

/// Game-specific catalog of consequence templates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldConsequenceCatalog {
    pub game_id: String,
    pub templates: Vec<WorldConsequenceTemplate>,
}

/// Concrete cascading consequence plan produced by `WorldConsequenceOrchestrator`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldConsequencePlan {
    pub consequence_id: EntityId,
    pub source_event_id: EntityId,
    pub template_id: String,
    pub game_id: String,
    pub location_id: EntityId,
    pub location_name: String,
    pub primary_npc_id: Option<EntityId>,
    pub primary_npc_name: Option<String>,
    pub aftermath_summary: String,
    pub local_npc_memory_facts: Vec<String>,
    pub courier_contract: Option<CourierContractSpec>,
    pub custom_item: Option<CustomItemSpawnSpec>,
    pub game_time_hours: f64,
}

/// Game-agnostic Global Consequence Orchestrator (portable across Skyrim, S.T.A.L.K.E.R. 2, etc.).
#[derive(Debug, Clone)]
pub struct WorldConsequenceOrchestrator {
    catalog: WorldConsequenceCatalog,
}

impl WorldConsequenceOrchestrator {
    pub fn new(catalog: WorldConsequenceCatalog) -> Self {
        Self { catalog }
    }

    pub fn catalog(&self) -> &WorldConsequenceCatalog {
        &self.catalog
    }

    /// Evaluates a `WorldSimOutput` against the catalog and produces a cascading `WorldConsequencePlan`
    /// if a matching template applies (or falls back to the first template when `force_any == true`).
    pub fn evaluate(
        &self,
        sim_output: &WorldSimOutput,
        force_any: bool,
    ) -> Option<WorldConsequencePlan> {
        if self.catalog.templates.is_empty() {
            return None;
        }
        let tmpl = self
            .catalog
            .templates
            .iter()
            .find(|t| {
                t.trigger_event_kinds
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(&sim_output.event.event_kind))
                    || t.trigger_categories
                        .iter()
                        .any(|c| c.eq_ignore_ascii_case(&sim_output.category))
            })
            .or_else(|| if force_any { self.catalog.templates.first() } else { None })?;

        let npc_name = sim_output
            .primary_npc_name
            .clone()
            .unwrap_or_else(|| "a local artisan".to_string());
        let loc_name = sim_output.location_name.clone();
        let loc_id = sim_output.event.location_id.clone();

        Some(self.instantiate_template(
            tmpl,
            &sim_output.event.id,
            &loc_id,
            &loc_name,
            sim_output.primary_npc_id.clone(),
            Some(npc_name),
            sim_output.event.game_time,
        ))
    }

    /// Evaluates a specific template ID (or default first template) directly against `world_pack`,
    /// picking a living named NPC and settlement from the world pack.
    pub fn evaluate_by_template_id(
        &self,
        template_id: Option<&str>,
        world_pack: &WorldPack,
        game_time_hours: f64,
    ) -> Option<WorldConsequencePlan> {
        let tmpl = match template_id {
            Some(id) if !id.trim().is_empty() => self
                .catalog
                .templates
                .iter()
                .find(|t| t.id.eq_ignore_ascii_case(id.trim()))
                .or_else(|| self.catalog.templates.first())?,
            _ => self.catalog.templates.first()?,
        };

        let npc: Option<&NpcProfile> = world_pack.npcs.iter().find(|n| !n.is_dead);
        let loc_id = npc
            .map(|n| n.current_location.clone())
            .or_else(|| world_pack.locations.first().map(|l| l.id.clone()))
            .unwrap_or_else(|| "unknown".into());
        let loc_name = world_pack
            .locations
            .iter()
            .find(|l| l.id == loc_id)
            .map(|l| l.name.clone())
            .unwrap_or_else(|| loc_id.clone());

        let source_event_id = format!("ev_conseq_src_{}", &Uuid::new_v4().simple().to_string()[..8]);
        Some(self.instantiate_template(
            tmpl,
            &source_event_id,
            &loc_id,
            &loc_name,
            npc.map(|n| n.id.clone()),
            npc.map(|n| n.name.clone()),
            game_time_hours,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn instantiate_template(
        &self,
        tmpl: &WorldConsequenceTemplate,
        source_event_id: &str,
        location_id: &str,
        location_name: &str,
        primary_npc_id: Option<EntityId>,
        primary_npc_name: Option<String>,
        game_time_hours: f64,
    ) -> WorldConsequencePlan {
        let uid = &Uuid::new_v4().simple().to_string()[..8];
        let npc_label = primary_npc_name
            .clone()
            .unwrap_or_else(|| "a local figure".to_string());

        let render = |s: &str| {
            s.replace("{npc}", &npc_label)
                .replace("{location}", location_name)
                .replace("{reward}", &tmpl.reward_gold.to_string())
        };

        let item_custom_name = render(&tmpl.item_custom_name_template);
        let render_with_item = |s: &str| render(s).replace("{item}", &item_custom_name);

        let aftermath_summary = render_with_item(&tmpl.aftermath_summary_template);
        let local_memory = render_with_item(&tmpl.local_memory_template);

        let courier_contract = Some(CourierContractSpec {
            quest_id: format!("quest_conseq_{}_{}", tmpl.id, uid),
            sender: render_with_item(&tmpl.courier_sender_template),
            title: render_with_item(&tmpl.courier_title_template),
            body: render_with_item(&tmpl.courier_body_template),
            target_location_id: location_id.to_string(),
            reward_gold: tmpl.reward_gold,
        });

        let custom_item = Some(CustomItemSpawnSpec {
            item_id: format!("item_conseq_{}_{}", tmpl.id, uid),
            base_form_id: tmpl.item_base_form_id.clone(),
            custom_name: item_custom_name.clone(),
            lore_description: render_with_item(&tmpl.item_lore_template),
            temper_health_mult: tmpl.item_temper_health_mult,
            value_bonus: tmpl.item_value_bonus,
            target_npc_id: primary_npc_id.clone(),
            target_location_id: location_id.to_string(),
        });

        WorldConsequencePlan {
            consequence_id: format!("conseq_{}_{}", tmpl.id, uid),
            source_event_id: source_event_id.to_string(),
            template_id: tmpl.id.clone(),
            game_id: self.catalog.game_id.clone(),
            location_id: location_id.to_string(),
            location_name: location_name.to_string(),
            primary_npc_id,
            primary_npc_name,
            aftermath_summary,
            local_npc_memory_facts: vec![local_memory],
            courier_contract,
            custom_item,
            game_time_hours,
        }
    }

    /// Converts a `WorldConsequencePlan` into Save-Versioned Knowledge Graph `GraphDelta`s
    /// scoped to the affected settlement (`AclScope::Location`) so local residents remember
    /// and discuss the aftermath when the player visits.
    pub fn to_kg_deltas(&self, plan: &WorldConsequencePlan) -> Vec<GraphDelta> {
        let mut deltas = Vec::new();
        let mut metadata = HashMap::new();
        metadata.insert("source_event_id".into(), serde_json::json!(plan.source_event_id));
        metadata.insert("template_id".into(), serde_json::json!(plan.template_id));
        metadata.insert("location_id".into(), serde_json::json!(plan.location_id));
        if let Some(ref item) = plan.custom_item {
            metadata.insert("custom_item_name".into(), serde_json::json!(item.custom_name));
            metadata.insert("base_form_id".into(), serde_json::json!(item.base_form_id));
        }

        deltas.push(GraphDelta::UpsertNode(GraphNode {
            id: plan.consequence_id.clone(),
            kind: NodeKind::Event,
            label: format!("consequence_{}", plan.template_id),
            summary: plan.aftermath_summary.clone(),
            game_time: plan.game_time_hours,
            metadata,
        }));
        deltas.push(GraphDelta::GrantAcl(AclGrant {
            node_id: plan.consequence_id.clone(),
            scope: AclScope::Location(plan.location_id.clone()),
            known_since_game_time: plan.game_time_hours,
            certainty: 1.0,
            distortion_note: None,
            provenance: Some(domain::EpistemicProvenance::SawFirsthand),
        }));

        if let Some(ref npc_id) = plan.primary_npc_id {
            for (idx, fact) in plan.local_npc_memory_facts.iter().enumerate() {
                let fact_id = format!("{}_mem_{}", plan.consequence_id, idx);
                let mut fmeta = HashMap::new();
                fmeta.insert("owner_npc_id".into(), serde_json::json!(npc_id));
                fmeta.insert("consequence_id".into(), serde_json::json!(plan.consequence_id));
                deltas.push(GraphDelta::UpsertNode(GraphNode {
                    id: fact_id.clone(),
                    kind: NodeKind::PersonalFact,
                    label: "consequence_memory".into(),
                    summary: fact.clone(),
                    game_time: plan.game_time_hours,
                    metadata: fmeta,
                }));
                deltas.push(GraphDelta::GrantAcl(AclGrant {
                    node_id: fact_id,
                    scope: AclScope::Npc(npc_id.clone()),
                    known_since_game_time: plan.game_time_hours,
                    certainty: 1.0,
                    distortion_note: None,
                    provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                }));
            }
        }

        deltas
    }
}

/// Skyrim Consequence Catalog — pluggable game-specific templates (never hardcoded in engine core).
pub fn skyrim_consequence_catalog() -> WorldConsequenceCatalog {
    WorldConsequenceCatalog {
        game_id: "skyrim".into(),
        templates: vec![
            WorldConsequenceTemplate {
                id: "legendary_blade_forged".into(),
                trigger_event_kinds: vec!["masterwork_forged".into(), "guild_trade".into(), "market_boom".into()],
                trigger_categories: vec!["economy".into(), "craft".into()],
                aftermath_summary_template: "{npc} forged a legendary masterwork blade '{item}' in {location}; word of its razor edge already has collectors bidding in secret.".into(),
                local_memory_template: "{npc} is fiercely proud of forging '{item}' in {location} and guards it closely.".into(),
                courier_sender_template: "Anonymous Collector".into(),
                courier_title_template: "Contract: Acquire {item}".into(),
                courier_body_template: "Word reached me that {npc} in {location} just forged a one-of-a-kind blade called '{item}'. Bring it to me by any means — stealth or coin — and {reward} septims are yours.".into(),
                reward_gold: 650,
                // Verified Skyrim.esm Skyforge Steel Sword base FormID (0x0009F25D)
                item_base_form_id: "0x0009F25D".into(),
                item_custom_name_template: "{npc}'s Frostbite Blade".into(),
                item_lore_template: "A masterwork blade quenched in {location} by {npc}, humming with battle-ready balance.".into(),
                item_temper_health_mult: 1.65,
                item_value_bonus: 450,
            },
            WorldConsequenceTemplate {
                id: "stolen_heirloom_bounty".into(),
                trigger_event_kinds: vec!["theft_scandal".into(), "bandit_skirmish".into(), "tavern_brawl".into()],
                trigger_categories: vec!["crime".into(), "conflict".into()],
                aftermath_summary_template: "Following trouble in {location}, {npc}'s prized '{item}' went missing and a discreet recovery bounty was dispatched by courier.".into(),
                local_memory_template: "{npc} is furious about the trouble in {location} and wants '{item}' recovered.".into(),
                courier_sender_template: "{npc} of {location}".into(),
                courier_title_template: "Urgent: Recover {item}".into(),
                courier_body_template: "I need a capable hand in {location}. My heirloom '{item}' is at risk after recent trouble. Retrieve it and I will pay {reward} septims.".into(),
                reward_gold: 400,
                // Verified Skyrim.esm Steel Dagger base FormID (0x0001397E)
                item_base_form_id: "0x0001397E".into(),
                item_custom_name_template: "{npc}'s Silver-Etched Dirk".into(),
                item_lore_template: "A finely balanced family dirk tied to {npc} of {location}.".into(),
                item_temper_health_mult: 1.45,
                item_value_bonus: 280,
            },
            WorldConsequenceTemplate {
                id: "ancient_relic_unearthed".into(),
                trigger_event_kinds: vec!["ancient_discovery".into(), "dragon_sighting".into(), "monster_raid".into()],
                trigger_categories: vec!["lore".into(), "danger".into()],
                aftermath_summary_template: "An ancient relic '{item}' surfaced near {location}, drawing the attention of {npc} and rival treasure hunters.".into(),
                local_memory_template: "{npc} witnessed the discovery of '{item}' near {location}.".into(),
                courier_sender_template: "Arcane Researcher".into(),
                courier_title_template: "Expedition Notice: {item}".into(),
                courier_body_template: "Reports from {location} say {npc} uncovered '{item}'. Inspect it before rival hunters claim it — {reward} septims await.".into(),
                reward_gold: 800,
                // Verified Skyrim.esm Dwarven Sword base FormID (0x00013991)
                item_base_form_id: "0x00013991".into(),
                item_custom_name_template: "Relic of {location}".into(),
                item_lore_template: "An ancient gilded blade unearthed near {location} during {npc}'s watch.".into(),
                item_temper_health_mult: 1.75,
                item_value_bonus: 600,
            },
        ],
    }
}

/// S.T.A.L.K.E.R. 2 Zone Consequence Catalog — proves 100% cross-game portability (0 Skyrim leaks).
pub fn stalker2_consequence_catalog() -> WorldConsequenceCatalog {
    WorldConsequenceCatalog {
        game_id: "stalker2".into(),
        templates: vec![WorldConsequenceTemplate {
            id: "zone_artifact_surfaced".into(),
            trigger_event_kinds: vec!["anomaly_surge".into(), "emission_aftermath".into()],
            trigger_categories: vec!["anomaly".into(), "zone".into()],
            aftermath_summary_template: "After a fresh emission near {location}, {npc} spotted a rare anomalous artifact '{item}'.".into(),
            local_memory_template: "{npc} tracked the anomalous signature of '{item}' near {location}.".into(),
            courier_sender_template: "Sidorovich (PDA Broadcast)".into(),
            courier_title_template: "PDA Contract: Retrieve {item}".into(),
            courier_body_template: "Stalker, {npc} near {location} picked up readings of '{item}'. Haul it back before Duty or Freedom gets there — {reward} coupons.".into(),
            reward_gold: 12000,
            item_base_form_id: "stalker2_artifact_compass_base".into(),
            item_custom_name_template: "{location} Soul-Shard".into(),
            item_lore_template: "A humming gravitational artifact forged by a Zone emission near {location}.".into(),
            item_temper_health_mult: 1.5,
            item_value_bonus: 8000,
        }],
    }
}
