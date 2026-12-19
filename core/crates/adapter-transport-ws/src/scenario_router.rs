//! Skyrim Scenario Execution Router: Verified Archetype Registry & Location-Aware Deferred Materialization (M17-2).
//!
//! Keeps all Skyrim FormIDs strictly inside the Skyrim host adapter — zero Skyrim knowledge leaks
//! into the standalone `consequence-engine` crate.

use consequence_engine::GameDirective;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

/// Metadata for a single semantic archetype exposed to the LLM Director, Dashboard & MCP tools.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchetypeEntry {
    pub key: String,
    pub kind: String, // "actor" | "item"
    pub form_id: String,
    pub display_name: String,
    pub faction_hint: Option<String>,
}

/// Maps game-agnostic semantic archetype keys (e.g. `"orc_warrior"`, `"frost_troll"`, `"skyforge_sword"`)
/// or raw hex FormIDs (`"0x0009F25D"`) to verified `Skyrim.esm` base FormIDs.
#[derive(Debug, Clone)]
pub struct SkyrimArchetypeRegistry {
    entries: Vec<ArchetypeEntry>,
}

impl Default for SkyrimArchetypeRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SkyrimArchetypeRegistry {
    pub fn new() -> Self {
        let entries = vec![
            // --- Actors & Monsters (Skyrim.esm base TESNPC FormIDs) ---
            ArchetypeEntry {
                key: "bandit".into(),
                kind: "actor".into(),
                form_id: "0x00037C2B".into(), // EncBandit01Melee1HNordM
                display_name: "Bandit".into(),
                faction_hint: Some("bandits".into()),
            },
            ArchetypeEntry {
                key: "orc_warrior".into(),
                kind: "actor".into(),
                form_id: "0x00039D2E".into(), // EncBandit02Melee2HOrcM / Orc Warrior
                display_name: "Orc Warrior".into(),
                faction_hint: Some("orcs".into()),
            },
            ArchetypeEntry {
                key: "frost_troll".into(),
                kind: "actor".into(),
                form_id: "0x00023ABB".into(), // EncTrollFrost
                display_name: "Frost Troll".into(),
                faction_hint: Some("monsters".into()),
            },
            ArchetypeEntry {
                key: "wolf".into(),
                kind: "actor".into(),
                form_id: "0x00023ABE".into(), // EncWolf
                display_name: "Timber Wolf".into(),
                faction_hint: Some("monsters".into()),
            },
            ArchetypeEntry {
                key: "sabre_cat".into(),
                kind: "actor".into(),
                form_id: "0x00023AB5".into(), // EncSabreCat
                display_name: "Sabre Cat".into(),
                faction_hint: Some("monsters".into()),
            },
            ArchetypeEntry {
                key: "draugr".into(),
                kind: "actor".into(),
                form_id: "0x00023BC0".into(), // EncDraugr01Melee1H
                display_name: "Draugr".into(),
                faction_hint: Some("undead".into()),
            },
            ArchetypeEntry {
                key: "skeleton".into(),
                kind: "actor".into(),
                form_id: "0x00023BBD".into(), // EncSkeleton01Melee1H
                display_name: "Skeleton".into(),
                faction_hint: Some("undead".into()),
            },
            ArchetypeEntry {
                key: "whiterun_guard".into(),
                kind: "actor".into(),
                form_id: "0x0002BF9F".into(), // Concrete clothed Imperial/Hold Guard TESNPC (journal#980)
                display_name: "Whiterun Guard".into(),
                faction_hint: Some("whiterun".into()),
            },
            ArchetypeEntry {
                key: "stormcloak_soldier".into(),
                kind: "actor".into(),
                form_id: "0x000205C8".into(), // CWSoldierSons
                display_name: "Stormcloak Soldier".into(),
                faction_hint: Some("stormcloaks".into()),
            },
            ArchetypeEntry {
                key: "imperial_soldier".into(),
                kind: "actor".into(),
                form_id: "0x000205C7".into(), // CWSoldierImperial
                display_name: "Imperial Soldier".into(),
                faction_hint: Some("imperial_legion".into()),
            },
            ArchetypeEntry {
                key: "thalmor_agent".into(),
                kind: "actor".into(),
                form_id: "0x00042246".into(), // EncThalmor01Melee
                display_name: "Thalmor Justiciar".into(),
                faction_hint: Some("thalmor".into()),
            },
            ArchetypeEntry {
                key: "necromancer".into(),
                kind: "actor".into(),
                form_id: "0x0002B100".into(), // EncNecromancer01
                display_name: "Necromancer".into(),
                faction_hint: Some("necromancers".into()),
            },
            // M24-4 (#463): Rural livestock & escort archetypes for lost_livestock_herding
            ArchetypeEntry {
                key: "livestock_goat".into(),
                kind: "actor".into(),
                form_id: "0x00023AB7".into(), // EncGoatDomestic
                display_name: "Domestic Goat".into(),
                faction_hint: Some("livestock".into()),
            },
            ArchetypeEntry {
                key: "livestock_cow".into(),
                kind: "actor".into(),
                form_id: "0x00023A8C".into(), // EncCowDomestic
                display_name: "Farm Cow".into(),
                faction_hint: Some("livestock".into()),
            },
            ArchetypeEntry {
                key: "stray_dog".into(),
                kind: "actor".into(),
                form_id: "0x00023A92".into(), // EncDog
                display_name: "Stray Dog".into(),
                faction_hint: Some("livestock".into()),
            },
            // --- Items & Weapons (Skyrim.esm base TESBoundObject FormIDs) ---
            ArchetypeEntry {
                key: "skyforge_sword".into(),
                kind: "item".into(),
                form_id: "0x0009F25D".into(), // Skyforge Steel Sword
                display_name: "Skyforge Steel Sword".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "steel_sword".into(),
                kind: "item".into(),
                form_id: "0x00013989".into(), // Steel Sword
                display_name: "Steel Sword".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "steel_dagger".into(),
                kind: "item".into(),
                form_id: "0x0001397E".into(), // Steel Dagger
                display_name: "Steel Dagger".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "dwarven_sword".into(),
                kind: "item".into(),
                form_id: "0x00013991".into(), // Dwarven Sword
                display_name: "Dwarven Sword".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "elven_bow".into(),
                kind: "item".into(),
                form_id: "0x0001399D".into(), // Elven Bow
                display_name: "Elven Bow".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "orcish_battleaxe".into(),
                kind: "item".into(),
                form_id: "0x0001398C".into(), // Orcish Battleaxe
                display_name: "Orcish Battleaxe".into(),
                faction_hint: None,
            },
            // M24-1 (#450): Diverse vanilla Skyrim.esm weapon pool so consequences & rewards
            // never all share the same weapon 3D model.
            ArchetypeEntry {
                key: "silver_sword".into(),
                kind: "item".into(),
                form_id: "0x0010AA19".into(), // Silver Sword
                display_name: "Silver Sword".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "dwarven_war_axe".into(),
                kind: "item".into(),
                form_id: "0x00013993".into(), // Dwarven War Axe
                display_name: "Dwarven War Axe".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "elven_sword".into(),
                kind: "item".into(),
                form_id: "0x00013999".into(), // Elven Sword
                display_name: "Elven Sword".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "glass_sword".into(),
                kind: "item".into(),
                form_id: "0x000139A9".into(), // Glass Sword
                display_name: "Glass Sword".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "ebony_sword".into(),
                kind: "item".into(),
                form_id: "0x000139B1".into(), // Ebony Sword
                display_name: "Ebony Sword".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "ebony_mace".into(),
                kind: "item".into(),
                form_id: "0x000139B0".into(), // Ebony Mace
                display_name: "Ebony Mace".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "daedric_dagger".into(),
                kind: "item".into(),
                form_id: "0x000139B6".into(), // Daedric Dagger
                display_name: "Daedric Dagger".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "healing_potion".into(),
                kind: "item".into(),
                form_id: "0x0003EADE".into(), // RestoreHealth02
                display_name: "Potion of Healing".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "gold_coin".into(),
                kind: "item".into(),
                form_id: "0x0000000F".into(), // Gold001
                display_name: "Septims".into(),
                faction_hint: None,
            },
            ArchetypeEntry {
                key: "soul_gem".into(),
                kind: "item".into(),
                form_id: "0x0002E4F4".into(), // SoulGemGrand
                display_name: "Grand Soul Gem".into(),
                faction_hint: None,
            },
        ];
        Self { entries }
    }

    pub fn list(&self) -> &[ArchetypeEntry] {
        &self.entries
    }

    /// Resolves either a semantic key (`"orc_warrior"`, `"frost_troll"`, `"skyforge_sword"`) or
    /// an explicit hex FormID (`"0x0009F25D"`) into a Skyrim FormID hex string.
    pub fn resolve_actor(&self, archetype_or_hex: &str) -> String {
        let trimmed = archetype_or_hex.trim();
        if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
            return trimmed.to_string();
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(found) = self
            .entries
            .iter()
            .find(|e| e.kind == "actor" && e.key == lower)
        {
            return found.form_id.clone();
        }
        // Fallback to Bandit if unknown semantic key
        "0x00037C2B".to_string()
    }

    pub fn resolve_item(&self, archetype_or_hex: &str) -> String {
        let trimmed = archetype_or_hex.trim();
        if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
            return trimmed.to_string();
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(found) = self
            .entries
            .iter()
            .find(|e| e.kind == "item" && e.key == lower)
        {
            return found.form_id.clone();
        }
        // Fallback to Skyforge Steel Sword
        "0x0009F25D".to_string()
    }

    /// M24-4 (#462, #463): Resolves a semantic spell key to a verified vanilla `Skyrim.esm`
    /// `SPELL` FormID and display name (NO procedural custom spells).
    pub fn resolve_spell(&self, key_or_hex: &str) -> (String, String) {
        let trimmed = key_or_hex.trim();
        if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
            return (trimmed.to_string(), trimmed.to_string());
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "flames" => ("0x00012FCD".into(), "Flames".into()),
            "healing" => ("0x00012FCC".into(), "Healing".into()),
            "conjure_familiar" => ("0x000640B6".into(), "Conjure Familiar".into()),
            "raise_zombie" => ("0x00065BD7".into(), "Raise Zombie".into()),
            "candlelight" => ("0x00043324".into(), "Candlelight".into()),
            "oakflesh" => ("0x0005AD5C".into(), "Oakflesh".into()),
            "muffle" => ("0x0008F3EB".into(), "Muffle".into()),
            "clairvoyance" => ("0x00021143".into(), "Clairvoyance".into()),
            "calm" => ("0x0004DEE9".into(), "Calm".into()),
            "courage" => ("0x0004DEE8".into(), "Courage".into()),
            "firebolt" => ("0x00012FD0".into(), "Firebolt".into()),
            "ice_spike" => ("0x0002B96C".into(), "Ice Spike".into()),
            "lightning_bolt" => ("0x0002DD2A".into(), "Lightning Bolt".into()),
            "fast_healing" => ("0x0002F3B8".into(), "Fast Healing".into()),
            "detect_life" => ("0x000211EE".into(), "Detect Life".into()),
            "transmute" => ("0x00109111".into(), "Transmute Mineral Ore".into()),
            _ => ("0x00043324".into(), "Candlelight".into()),
        }
    }

    /// M24-4 (#462, #463): Resolves a semantic shout key to a verified vanilla `Skyrim.esm`
    /// `SHOUT` FormID and display name.
    pub fn resolve_shout(&self, key_or_hex: &str) -> (String, String) {
        let trimmed = key_or_hex.trim();
        if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
            return (trimmed.to_string(), trimmed.to_string());
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "unrelenting_force" => ("0x00013E07".into(), "Unrelenting Force".into()),
            "whirlwind_sprint" => ("0x0002F7BA".into(), "Whirlwind Sprint".into()),
            "fire_breath" => ("0x0003F9EA".into(), "Fire Breath".into()),
            "aura_whisper" => ("0x00060294".into(), "Aura Whisper".into()),
            "kyne_peace" | "kynes_peace" => ("0x0006029A".into(), "Kyne's Peace".into()),
            "animal_allegiance" => ("0x00060292".into(), "Animal Allegiance".into()),
            "clear_skies" => ("0x0003CD34".into(), "Clear Skies".into()),
            _ => ("0x0006029A".into(), "Kyne's Peace".into()),
        }
    }

    /// M24-4 (#462): Normalizes a skill name to one of Skyrim's 18 vanilla ActorValue skills.
    pub fn normalize_skill(skill: &str) -> &'static str {
        match skill.trim().to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
            "onehanded" => "OneHanded",
            "twohanded" => "TwoHanded",
            "archery" | "marksman" => "Archery",
            "block" => "Block",
            "smithing" => "Smithing",
            "heavyarmor" => "HeavyArmor",
            "lightarmor" => "LightArmor",
            "pickpocket" => "Pickpocket",
            "lockpicking" => "Lockpicking",
            "sneak" | "stealth" => "Sneak",
            "alchemy" => "Alchemy",
            "speech" | "speechcraft" => "Speech",
            "alteration" => "Alteration",
            "conjuration" => "Conjuration",
            "destruction" => "Destruction",
            "illusion" => "Illusion",
            "restoration" => "Restoration",
            "enchanting" => "Enchanting",
            _ => "Speech",
        }
    }

    /// Compact menu string injected into `SkyrimLlmDirectorAdapter` prompt so LLM only picks valid keys.
    pub fn prompt_menu(&self) -> String {
        let actors: Vec<&str> = self
            .entries
            .iter()
            .filter(|e| e.kind == "actor")
            .map(|e| e.key.as_str())
            .collect();
        let items: Vec<&str> = self
            .entries
            .iter()
            .filter(|e| e.kind == "item")
            .map(|e| e.key.as_str())
            .collect();
        format!(
            "Actor archetypes: [{}]. Item archetypes: [{}].",
            actors.join(", "),
            items.join(", ")
        )
    }
}

/// A queued location-scoped directive waiting for the player to enter `location_id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingDirectiveEntry {
    pub location_id: String,
    pub queued_game_time: f64,
    pub directive: GameDirective,
}

/// Tracks the player's current settlement and queues directives targeting unloaded locations
/// until `GameEvent::LocationEntered { location_id }` fires (deferred materialization).
#[derive(Debug, Default)]
pub struct PendingScenarioQueue {
    current_player_location: Mutex<Option<String>>,
    queues: Mutex<HashMap<String, Vec<PendingDirectiveEntry>>>,
}

impl PendingScenarioQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_player_location(&self, location_id: &str) {
        if let Ok(mut loc) = self.current_player_location.lock() {
            *loc = Some(location_id.to_ascii_lowercase());
        }
    }

    pub fn player_location(&self) -> Option<String> {
        self.current_player_location
            .lock()
            .ok()
            .and_then(|l| l.clone())
    }

    /// Returns `true` if a directive targeting `target_location_id` should materialize immediately
    /// (because it targets `"near_player"`, player's current location, or no player location is tracked yet).
    pub fn should_materialize_now(&self, target_location_id: &str) -> bool {
        let norm = target_location_id.trim().to_ascii_lowercase();
        if norm.is_empty() || norm == "near_player" || norm == "player" {
            return true;
        }
        match self.player_location() {
            Some(cur) => cur == norm,
            None => true,
        }
    }

    pub fn enqueue(&self, location_id: &str, game_time_hours: f64, directive: GameDirective) {
        let key = location_id.trim().to_ascii_lowercase();
        if let Ok(mut map) = self.queues.lock() {
            map.entry(key.clone())
                .or_default()
                .push(PendingDirectiveEntry {
                    location_id: key,
                    queued_game_time: game_time_hours,
                    directive,
                });
        }
    }

    /// Drains all queued directives for `location_id` when the player arrives there.
    pub fn drain_for_location(&self, location_id: &str) -> Vec<PendingDirectiveEntry> {
        let key = location_id.trim().to_ascii_lowercase();
        self.queues
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&key))
            .unwrap_or_default()
    }

    /// Snapshot of all currently pending scenarios across all settlements (for Dashboard / MCP).
    pub fn snapshot(&self) -> HashMap<String, Vec<PendingDirectiveEntry>> {
        self.queues
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default()
    }
}
