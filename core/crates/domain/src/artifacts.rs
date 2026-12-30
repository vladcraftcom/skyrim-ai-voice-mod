use serde::{Deserialize, Serialize};

use crate::error::DomainResult;

/// Game-agnostic visual category for dynamically crafted AI artifacts (M65, journal#1146).
/// Game adapters (e.g., `SkyrimArtifactVisualMapper`) map `template_id` to native game assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemTemplateCategory {
    Staff,
    SoulGem,
    Gem,
    Ring,
    Amulet,
    Sword,
    Axe,
    Dagger,
    Scroll,
    Book,
    Potion,
}

/// Quality / price tier of an artifact template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemQualityTier {
    Cheap,
    Standard,
    Fine,
    Noble,
    Arcane,
    Legendary,
}

/// Pre-registered game-engine + AI-pipeline trigger kinds supported by artifacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactTriggerKind {
    /// Short tap / cast on a target actor under crosshair marks/binds that actor (zero damage/aggro).
    OnCastMarkTarget,
    /// Holding the staff/cast button activates PTT voice recording routed to the artifact's linked actor.
    OnHoldCastMic,
    /// Triggered when the player equips the item in inventory.
    OnEquip,
    /// Triggered when the player opens/reads a scroll or book.
    OnRead,
    /// Triggered when the item is handed over to an NPC.
    OnTransferToNpc,
    /// Triggered when the holder approaches a linked actor or target.
    OnProximityToActor,
    /// Triggered when the holder speaks a wake phrase via PTT while carrying the artifact.
    OnVoiceInvoke,
}

/// Pre-registered AI/gameplay effects that an artifact can execute when triggered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArtifactEffectKind {
    /// Opens a remote voice/dialogue link to `target_actor_id` (or the actor marked via `on_cast_mark_target`).
    RemoteNpcLink {
        #[serde(default)]
        target_actor_id: Option<String>,
        #[serde(default = "default_audio_style")]
        audio_style: String,
        #[serde(default)]
        charges: Option<u32>,
    },
    /// Grants a numeric stat modifier (e.g. luck, speech, magicka) tracked by the game adapter.
    StatBuff {
        stat: String,
        delta: i32,
    },
    /// Modifies weapon/combat damage percentage.
    DamageModifier {
        delta_pct: i32,
    },
    /// Triggers an Action Graph intent on a linked NPC (e.g. summon guard/companion).
    TriggerActionGraph {
        target_actor_id: String,
        intent: String,
    },
    /// Emits an epistemic world signal into the Knowledge Graph / WorldSim.
    EmitWorldSignal {
        event_type: String,
        #[serde(default = "default_signal_radius")]
        radius_m: f32,
        description: String,
    },
    /// Gives the artifact its own mini-agent voice/persona.
    LivingArtifactVoice {
        persona_hint: String,
    },
}

fn default_audio_style() -> String {
    "ethereal".to_string()
}

fn default_signal_radius() -> f32 {
    25.0
}

impl ArtifactEffectKind {
    pub fn effect_id(&self) -> &'static str {
        match self {
            ArtifactEffectKind::RemoteNpcLink { .. } => "remote_npc_link",
            ArtifactEffectKind::StatBuff { .. } => "stat_buff",
            ArtifactEffectKind::DamageModifier { .. } => "damage_modifier",
            ArtifactEffectKind::TriggerActionGraph { .. } => "trigger_action_graph",
            ArtifactEffectKind::EmitWorldSignal { .. } => "emit_world_signal",
            ArtifactEffectKind::LivingArtifactVoice { .. } => "living_artifact_voice",
        }
    }
}

/// Crafting profession/authority role that gates which templates and behaviors an NPC may craft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CraftingRole {
    CourtWizard,
    Blacksmith,
    Alchemist,
    RulerSteward,
}

impl CraftingRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            CraftingRole::CourtWizard => "court_wizard",
            CraftingRole::Blacksmith => "blacksmith",
            CraftingRole::Alchemist => "alchemist",
            CraftingRole::RulerSteward => "ruler_steward",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "court_wizard" | "wizard" | "mage" | "enchanter" => Some(Self::CourtWizard),
            "blacksmith" | "smith" | "weaponsmith" | "armorer" => Some(Self::Blacksmith),
            "alchemist" | "apothecary" | "healer" => Some(Self::Alchemist),
            "ruler_steward" | "jarl" | "steward" | "ruler" | "commander" => {
                Some(Self::RulerSteward)
            }
            _ => None,
        }
    }
}

/// A single pre-registered visual item template in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemVisualTemplate {
    pub template_id: String,
    pub category: ItemTemplateCategory,
    pub tier: ItemQualityTier,
    pub supported_triggers: Vec<ArtifactTriggerKind>,
    pub allowed_roles: Vec<CraftingRole>,
    /// True when the item must never deal combat damage or trigger guard aggro (e.g. communication staff).
    pub non_hostile: bool,
    pub description: String,
}

/// A pre-registered behavior/effect descriptor exposed to agents via `inspect_item_catalog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactBehaviorDescriptor {
    #[serde(rename = "kind")]
    pub effect_id: String,
    pub allowed_roles: Vec<CraftingRole>,
    pub recommended_triggers: Vec<ArtifactTriggerKind>,
    pub description: String,
}

/// Compact role-filtered catalog view returned to an LLM agent on demand.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleCatalogView {
    pub role: CraftingRole,
    pub templates: Vec<ItemVisualTemplate>,
    pub behaviors: Vec<ArtifactBehaviorDescriptor>,
}

/// Spec submitted by an agent in `ActionKind::CraftCustomItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftCustomItemSpec {
    pub template_id: String,
    pub display_name: String,
    #[serde(default)]
    pub lore_description: String,
    #[serde(default)]
    pub triggers: Vec<ArtifactTriggerKind>,
    #[serde(default)]
    pub effects: Vec<ArtifactEffectKind>,
    #[serde(default)]
    pub target_actor_id: Option<String>,
}

/// Persisted runtime instance of a crafted AI artifact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtifactInstance {
    pub artifact_id: String,
    pub template_id: String,
    pub display_name: String,
    pub lore_description: String,
    pub creator_actor_id: String,
    pub owner_actor_id: String,
    pub linked_actor_id: Option<String>,
    pub triggers: Vec<ArtifactTriggerKind>,
    pub effects: Vec<ArtifactEffectKind>,
    pub non_hostile: bool,
    pub charges_remaining: Option<u32>,
    pub created_at_ms: i64,
}

impl ArtifactInstance {
    pub fn supports_mark_target(&self) -> bool {
        self.triggers.contains(&ArtifactTriggerKind::OnCastMarkTarget)
    }

    pub fn supports_hold_mic(&self) -> bool {
        self.triggers.contains(&ArtifactTriggerKind::OnHoldCastMic)
    }

    pub fn has_remote_npc_link(&self) -> bool {
        self.effects
            .iter()
            .any(|e| matches!(e, ArtifactEffectKind::RemoteNpcLink { .. }))
    }
}

/// Central catalog of pre-registered visual templates and behaviors.
#[derive(Debug, Clone)]
pub struct ArtifactCatalog {
    pub templates: Vec<ItemVisualTemplate>,
    pub behaviors: Vec<ArtifactBehaviorDescriptor>,
}

impl ArtifactCatalog {
    pub fn default_catalog() -> Self {
        use ArtifactTriggerKind::*;
        use CraftingRole::*;
        use ItemQualityTier::*;
        use ItemTemplateCategory::*;

        let templates = vec![
            ItemVisualTemplate {
                template_id: "staff_arcane_link".into(),
                category: Staff,
                tier: Arcane,
                supported_triggers: vec![OnCastMarkTarget, OnHoldCastMic, OnEquip, OnTransferToNpc],
                allowed_roles: vec![CourtWizard],
                non_hostile: true,
                description: "Non-hostile enchanted communication staff. Tap cast while aiming at an NPC to attune/mark them (0 damage/aggro); hold cast button to speak remotely to the linked NPC.".into(),
            },
            ItemVisualTemplate {
                template_id: "staff_wooden_simple".into(),
                category: Staff,
                tier: Cheap,
                supported_triggers: vec![OnCastMarkTarget, OnHoldCastMic, OnEquip],
                allowed_roles: vec![CourtWizard],
                non_hostile: true,
                description: "Simple wooden apprentice staff suitable for basic non-hostile arcane channeling or remote speech links.".into(),
            },
            ItemVisualTemplate {
                template_id: "staff_noble_runic".into(),
                category: Staff,
                tier: Noble,
                supported_triggers: vec![OnCastMarkTarget, OnHoldCastMic, OnEquip, OnProximityToActor],
                allowed_roles: vec![CourtWizard, RulerSteward],
                non_hostile: true,
                description: "Ornate noble runic staff crafted for high-ranking envoys; supports target marking and hold-to-talk remote communication.".into(),
            },
            ItemVisualTemplate {
                template_id: "soul_gem_greater".into(),
                category: SoulGem,
                tier: Arcane,
                supported_triggers: vec![OnVoiceInvoke, OnTransferToNpc, OnProximityToActor],
                allowed_roles: vec![CourtWizard],
                non_hostile: true,
                description: "Glowing greater soul gem vessel capable of storing an arcane resonance or voice link.".into(),
            },
            ItemVisualTemplate {
                template_id: "soul_gem_petty".into(),
                category: SoulGem,
                tier: Cheap,
                supported_triggers: vec![OnVoiceInvoke, OnTransferToNpc],
                allowed_roles: vec![CourtWizard],
                non_hostile: true,
                description: "Small inexpensive soul gem shard for minor charms or short-lived tokens.".into(),
            },
            ItemVisualTemplate {
                template_id: "gem_sapphire_fine".into(),
                category: Gem,
                tier: Fine,
                supported_triggers: vec![OnTransferToNpc, OnProximityToActor, OnVoiceInvoke],
                allowed_roles: vec![CourtWizard, RulerSteward],
                non_hostile: true,
                description: "Cut blue sapphire used as a noble signet token or enchanted focus.".into(),
            },
            ItemVisualTemplate {
                template_id: "ring_gold_enchanted".into(),
                category: Ring,
                tier: Fine,
                supported_triggers: vec![OnEquip, OnVoiceInvoke, OnTransferToNpc],
                allowed_roles: vec![CourtWizard, Blacksmith, RulerSteward],
                non_hostile: true,
                description: "Gold ring that can hold protective buffs, faction seals, or voice charms.".into(),
            },
            ItemVisualTemplate {
                template_id: "amulet_arcane".into(),
                category: Amulet,
                tier: Arcane,
                supported_triggers: vec![OnEquip, OnVoiceInvoke, OnProximityToActor, OnTransferToNpc],
                allowed_roles: vec![CourtWizard, Alchemist],
                non_hostile: true,
                description: "Enchanted amulet worn around the neck; reacts to equip, proximity, or spoken invocation.".into(),
            },
            ItemVisualTemplate {
                template_id: "sword_iron_cheap".into(),
                category: Sword,
                tier: Cheap,
                supported_triggers: vec![OnEquip, OnTransferToNpc],
                allowed_roles: vec![Blacksmith],
                non_hostile: false,
                description: "Basic iron blade forged for everyday militia use.".into(),
            },
            ItemVisualTemplate {
                template_id: "sword_steel_fine".into(),
                category: Sword,
                tier: Fine,
                supported_triggers: vec![OnEquip, OnTransferToNpc],
                allowed_roles: vec![Blacksmith, RulerSteward],
                non_hostile: false,
                description: "Well-balanced fine steel sword suitable for officers and thanes.".into(),
            },
            ItemVisualTemplate {
                template_id: "sword_ebony_legendary".into(),
                category: Sword,
                tier: Legendary,
                supported_triggers: vec![OnEquip, OnTransferToNpc, OnProximityToActor],
                allowed_roles: vec![Blacksmith],
                non_hostile: false,
                description: "Masterwork ebony blade of legendary craftsmanship.".into(),
            },
            ItemVisualTemplate {
                template_id: "axe_steel_standard".into(),
                category: Axe,
                tier: Standard,
                supported_triggers: vec![OnEquip, OnTransferToNpc],
                allowed_roles: vec![Blacksmith],
                non_hostile: false,
                description: "Sturdy Nord steel war axe.".into(),
            },
            ItemVisualTemplate {
                template_id: "dagger_silver_fine".into(),
                category: Dagger,
                tier: Fine,
                supported_triggers: vec![OnEquip, OnTransferToNpc],
                allowed_roles: vec![Blacksmith, CourtWizard],
                non_hostile: false,
                description: "Silvered ceremonial or hunter's dagger.".into(),
            },
            ItemVisualTemplate {
                template_id: "scroll_arcane_seal".into(),
                category: Scroll,
                tier: Noble,
                supported_triggers: vec![OnRead, OnTransferToNpc],
                allowed_roles: vec![CourtWizard, RulerSteward],
                non_hostile: true,
                description: "Sealed parchment scroll or official decree triggered when opened/read or delivered.".into(),
            },
            ItemVisualTemplate {
                template_id: "book_bound_tome".into(),
                category: Book,
                tier: Standard,
                supported_triggers: vec![OnRead, OnTransferToNpc],
                allowed_roles: vec![CourtWizard, RulerSteward, Alchemist],
                non_hostile: true,
                description: "Leather-bound ledger, grimoire, or chronicle.".into(),
            },
            ItemVisualTemplate {
                template_id: "potion_elixir_fine".into(),
                category: Potion,
                tier: Fine,
                supported_triggers: vec![OnEquip, OnTransferToNpc],
                allowed_roles: vec![Alchemist, CourtWizard],
                non_hostile: true,
                description: "Alchemical flask or enchanted tonic.".into(),
            },
        ];

        let behaviors = vec![
            ArtifactBehaviorDescriptor {
                effect_id: "remote_npc_link".into(),
                allowed_roles: vec![CourtWizard],
                recommended_triggers: vec![OnCastMarkTarget, OnHoldCastMic],
                description: "Remote voice link to an NPC. Exact JSON: {\"kind\":\"remote_npc_link\",\"target_actor_id\":\"0x0001A677\"}.".into(),
            },
            ArtifactBehaviorDescriptor {
                effect_id: "stat_buff".into(),
                allowed_roles: vec![CourtWizard, Blacksmith, Alchemist],
                recommended_triggers: vec![OnEquip],
                description: "Numeric stat bonus while equipped. Exact JSON: {\"kind\":\"stat_buff\",\"stat\":\"magic_resist\",\"delta\":25}.".into(),
            },
            ArtifactBehaviorDescriptor {
                effect_id: "damage_modifier".into(),
                allowed_roles: vec![Blacksmith, CourtWizard],
                recommended_triggers: vec![OnEquip],
                description: "Combat damage percentage modifier. Exact JSON: {\"kind\":\"damage_modifier\",\"delta_pct\":20}.".into(),
            },
            ArtifactBehaviorDescriptor {
                effect_id: "trigger_action_graph".into(),
                allowed_roles: vec![CourtWizard, RulerSteward],
                recommended_triggers: vec![OnHoldCastMic, OnRead, OnVoiceInvoke],
                description: "Signals a bound NPC to execute an Action Graph intent. Exact JSON: {\"kind\":\"trigger_action_graph\",\"target_actor_id\":\"0x0001A677\",\"intent\":\"summon_help\"}.".into(),
            },
            ArtifactBehaviorDescriptor {
                effect_id: "emit_world_signal".into(),
                allowed_roles: vec![RulerSteward, CourtWizard],
                recommended_triggers: vec![OnRead, OnTransferToNpc],
                description: "Broadcasts an epistemic world signal. Exact JSON: {\"kind\":\"emit_world_signal\",\"event_type\":\"official_seal\",\"radius_m\":15,\"description\":\"Jarl decree\"}.".into(),
            },
            ArtifactBehaviorDescriptor {
                effect_id: "living_artifact_voice".into(),
                allowed_roles: vec![CourtWizard],
                recommended_triggers: vec![OnHoldCastMic, OnVoiceInvoke, OnEquip],
                description: "Imbues the artifact with an AI spirit/persona. Exact JSON: {\"kind\":\"living_artifact_voice\",\"persona_hint\":\"ancient scholar\"}.".into(),
            },
        ];

        Self {
            templates,
            behaviors,
        }
    }

    pub fn template(&self, template_id: &str) -> Option<&ItemVisualTemplate> {
        self.templates
            .iter()
            .find(|t| t.template_id.eq_ignore_ascii_case(template_id.trim()))
    }

    pub fn behavior(&self, effect_id: &str) -> Option<&ArtifactBehaviorDescriptor> {
        self.behaviors
            .iter()
            .find(|b| b.effect_id.eq_ignore_ascii_case(effect_id.trim()))
    }

    pub fn for_role(&self, role: CraftingRole) -> RoleCatalogView {
        RoleCatalogView {
            role,
            templates: self
                .templates
                .iter()
                .filter(|t| t.allowed_roles.contains(&role))
                .cloned()
                .collect(),
            behaviors: self
                .behaviors
                .iter()
                .filter(|b| b.allowed_roles.contains(&role))
                .cloned()
                .collect(),
        }
    }
}

/// Strict PASM validator for `ActionKind::CraftCustomItem` against the pre-registered
/// `ArtifactCatalog` and the executing NPC's `CraftingRole` (M65-1, journal#1146).
pub fn validate_craft_custom_item_against_catalog<'a>(
    catalog: &'a ArtifactCatalog,
    role: Option<CraftingRole>,
    spec: &CraftCustomItemSpec,
) -> Result<&'a ItemVisualTemplate, String> {
    let Some(role) = role else {
        return Err(
            "CONTRACT VIOLATION [PASM]: This NPC does not have a crafting role and cannot use `craft_custom_item`."
                .to_string(),
        );
    };

    if spec.display_name.trim().is_empty() {
        return Err(
            "CONTRACT VIOLATION [PASM]: `craft_custom_item.display_name` must be a non-empty in-world item name."
                .to_string(),
        );
    }

    let Some(tpl) = catalog.template(&spec.template_id) else {
        let allowed_ids: Vec<&str> = catalog
            .templates
            .iter()
            .filter(|t| t.allowed_roles.contains(&role))
            .map(|t| t.template_id.as_str())
            .collect();
        return Err(format!(
            "CONTRACT VIOLATION [PASM]: Unknown `template_id` '{}'. Call `inspect_item_catalog` and pick one of: [{}].",
            spec.template_id,
            allowed_ids.join(", ")
        ));
    };

    if !tpl.allowed_roles.contains(&role) {
        return Err(format!(
            "CONTRACT VIOLATION [PASM]: Role '{}' is not authorized to craft template '{}'.",
            role.as_str(),
            tpl.template_id
        ));
    }

    for trigger in &spec.triggers {
        if !tpl.supported_triggers.contains(trigger) {
            return Err(format!(
                "CONTRACT VIOLATION [PASM]: Trigger '{:?}' is not supported by template '{}' (supported: {:?}).",
                trigger, tpl.template_id, tpl.supported_triggers
            ));
        }
    }

    for effect in &spec.effects {
        let eid = effect.effect_id();
        let Some(desc) = catalog.behavior(eid) else {
            return Err(format!(
                "CONTRACT VIOLATION [PASM]: Unknown artifact effect '{}'.",
                eid
            ));
        };
        if !desc.allowed_roles.contains(&role) {
            return Err(format!(
                "CONTRACT VIOLATION [PASM]: Role '{}' is not authorized to imbue effect '{}'.",
                role.as_str(),
                eid
            ));
        }
    }

    Ok(tpl)
}

/// Validates every `craft_custom_item` step in raw `execute_action_pipeline` JSON arguments
/// against `ArtifactCatalog` and the executing NPC's `CraftingRole` (M65-2).
pub fn validate_action_pipeline_craft_steps(
    args: &serde_json::Value,
    npc_id: &str,
    npc_name: &str,
) -> Result<(), String> {
    let Some(steps) = args.get("steps").and_then(|v| v.as_array()) else {
        return Ok(());
    };
    let catalog = ArtifactCatalog::default_catalog();
    let role = crate::personas::npc_crafting_role(npc_id, npc_name);
    for step in steps {
        let kind = step
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if !kind.eq_ignore_ascii_case("craft_custom_item") {
            continue;
        }
        let spec: CraftCustomItemSpec = serde_json::from_value(step.clone()).map_err(|e| {
            format!(
                "CONTRACT VIOLATION [PASM]: Invalid `craft_custom_item` step schema ({e}). Call `inspect_item_catalog` first and provide valid `template_id`, `display_name`, `triggers`, and `effects`."
            )
        })?;
        validate_craft_custom_item_against_catalog(&catalog, role, &spec)?;
    }
    Ok(())
}

/// Persistence port for crafted AI artifacts (implemented by `adapter-kg-sqlite`).
pub trait ArtifactStorePort: Send + Sync {
    fn save_artifact(&self, artifact: &ArtifactInstance) -> DomainResult<()>;
    fn get_artifact(&self, artifact_id: &str) -> DomainResult<Option<ArtifactInstance>>;
    fn list_artifacts(&self, limit: usize) -> DomainResult<Vec<ArtifactInstance>>;
    fn list_artifacts_by_owner(&self, owner_actor_id: &str) -> DomainResult<Vec<ArtifactInstance>>;
    fn update_artifact_owner(&self, artifact_id: &str, new_owner_actor_id: &str)
        -> DomainResult<bool>;
    fn bind_artifact_target(&self, artifact_id: &str, target_actor_id: &str) -> DomainResult<bool>;
    fn decrement_artifact_charges(&self, artifact_id: &str) -> DomainResult<Option<u32>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m65_1_catalog_role_gating_and_pasm_validation() {
        let catalog = ArtifactCatalog::default_catalog();

        // 1. CourtWizard sees staff_arcane_link & remote_npc_link, NOT ebony sword
        let wizard_view = catalog.for_role(CraftingRole::CourtWizard);
        assert!(wizard_view
            .templates
            .iter()
            .any(|t| t.template_id == "staff_arcane_link" && t.non_hostile));
        assert!(wizard_view
            .behaviors
            .iter()
            .any(|b| b.effect_id == "remote_npc_link"));
        assert!(!wizard_view
            .templates
            .iter()
            .any(|t| t.template_id == "sword_ebony_legendary"));

        // 2. Blacksmith sees weapons & damage_modifier, NOT remote_npc_link
        let smith_view = catalog.for_role(CraftingRole::Blacksmith);
        assert!(smith_view
            .templates
            .iter()
            .any(|t| t.template_id == "sword_steel_fine"));
        assert!(!smith_view
            .behaviors
            .iter()
            .any(|b| b.effect_id == "remote_npc_link"));

        // 3. Valid Farengar Communication Staff passes PASM validation
        let valid_staff = CraftCustomItemSpec {
            template_id: "staff_arcane_link".into(),
            display_name: "Посох Зова Балгруфа".into(),
            lore_description: "Зачарованный Фаренгаром посох для удалённой связи с Ярлом.".into(),
            triggers: vec![
                ArtifactTriggerKind::OnCastMarkTarget,
                ArtifactTriggerKind::OnHoldCastMic,
            ],
            effects: vec![ArtifactEffectKind::RemoteNpcLink {
                target_actor_id: Some("0x0001A677".into()),
                audio_style: "ethereal".into(),
                charges: None,
            }],
            target_actor_id: Some("0x0001A677".into()),
        };
        let tpl = validate_craft_custom_item_against_catalog(
            &catalog,
            Some(CraftingRole::CourtWizard),
            &valid_staff,
        )
        .expect("Farengar communication staff must validate");
        assert!(tpl.non_hostile);

        // 4. Unknown template_id is rejected
        let mut bad_tpl = valid_staff.clone();
        bad_tpl.template_id = "magic_walkie_talkie_9000".into();
        let err = validate_craft_custom_item_against_catalog(
            &catalog,
            Some(CraftingRole::CourtWizard),
            &bad_tpl,
        )
        .unwrap_err();
        assert!(err.contains("Unknown `template_id`"));

        // 5. Unsupported trigger for template is rejected (soul_gem does not support OnHoldCastMic)
        let bad_trigger = CraftCustomItemSpec {
            template_id: "soul_gem_greater".into(),
            display_name: "Камень Зова".into(),
            lore_description: String::new(),
            triggers: vec![ArtifactTriggerKind::OnHoldCastMic],
            effects: vec![ArtifactEffectKind::RemoteNpcLink {
                target_actor_id: None,
                audio_style: "ethereal".into(),
                charges: None,
            }],
            target_actor_id: None,
        };
        let err = validate_craft_custom_item_against_catalog(
            &catalog,
            Some(CraftingRole::CourtWizard),
            &bad_trigger,
        )
        .unwrap_err();
        assert!(err.contains("not supported by template"));

        // 6. Unauthorized role is rejected (Blacksmith cannot craft remote_npc_link staff)
        let err = validate_craft_custom_item_against_catalog(
            &catalog,
            Some(CraftingRole::Blacksmith),
            &valid_staff,
        )
        .unwrap_err();
        assert!(err.contains("not authorized"));

        // 7. NPC with no crafting role is rejected
        let err = validate_craft_custom_item_against_catalog(&catalog, None, &valid_staff)
            .unwrap_err();
        assert!(err.contains("does not have a crafting role"));
    }
}
