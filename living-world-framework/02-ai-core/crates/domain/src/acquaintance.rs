//! Game-agnostic epistemic per-NPC acquaintance, local alias isolation, and relationship-tiered
//! social stance (`Milestone 71`, `journal#1132`, `#1133`, `#1134`, `#1208`, `INV-1`, `P-1`).
//!
//! Zero game-specific IDs or lore strings belong here — reusable directly in Skyrim SE,
//! S.T.A.L.K.E.R. 2 (UE5), and any RPG world adapter.

use crate::model::{PropagationRadius, SettlementTier};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::RwLock;

/// Default physical acoustic hearing radius (meters) within which nearby bystander NPCs
/// overhear a protagonist's self-introduction (`Milestone 73`, `journal#1222`, `INV-1`).
pub const HEARING_RADIUS_METERS: f32 = 10.0;

/// How an NPC learned the protagonist's local name/alias (`INV-1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AliasSource {
    /// Protagonist directly introduced themselves to this NPC.
    DirectIntroduction,
    /// Nearby bystander physically overheard the protagonist introduce themselves (`M73`).
    /// Note: `acquainted` remains `false` (`SocialStanceTier::Stranger`) until direct interaction.
    Overheard,
    /// Learned via local rumor/gossip inside the same city/hold.
    LocalRumor,
    /// Learned secondhand via a deed-driven BlastRadius rumor (`M73`).
    DeedRumor,
    /// Introduced by another NPC.
    NpcIntroduction,
}

/// One secondhand rumored alias heard by an NPC via BlastRadius (`M73`, `journal#1133`, `INV-1`).
///
/// Separate aliases from different localities (e.g. `"Эрик"` from Whiterun and `"Ворон"` from
/// Riften) are NEVER collapsed into one identity unless the NPC personally witnesses/deduces it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RumoredAlias {
    pub alias: String,
    pub origin_location: String,
    pub event_id: String,
    pub hops: u32,
    pub certainty: f32,
    pub heard_at_game_time: f64,
}

/// Per-NPC epistemic acquaintance record (`journal#1132`, `#1134`, `#1223`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpcAcquaintanceRecord {
    pub npc_id: String,
    pub known_alias: Option<String>,
    pub acquainted: bool,
    pub location_id: String,
    pub source: AliasSource,
    pub updated_game_time: f64,
    /// Earlier aliases the protagonist personally gave to THIS SAME NPC before contradicting
    /// themselves with a different name (`M73`).
    #[serde(default)]
    pub conflicting_aliases: Vec<String>,
    /// Secondhand rumored aliases heard via BlastRadius (`M73`). Kept strictly separate per
    /// `(alias, origin_location)` so distinct rumored identities are never collapsed (`INV-1`).
    #[serde(default)]
    pub heard_rumor_aliases: Vec<RumoredAlias>,
    /// Name of the NPC the protagonist was speaking to when this bystander accidentally
    /// overheard the protagonist's name (`M73` overheard-context patch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overheard_from_npc: Option<String>,
}

/// Serializable snapshot of `AcquaintanceStore` for SQLite persistence / hydration (`M73`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AcquaintanceSnapshot {
    pub by_npc: Vec<NpcAcquaintanceRecord>,
    pub by_location: HashMap<String, String>,
}

/// Hexagonal persistence port for durable per-NPC epistemic acquaintance records (`M73`, `P-1`).
pub trait AcquaintanceStorePort: Send + Sync {
    fn upsert_npc_acquaintance(
        &self,
        record: &NpcAcquaintanceRecord,
    ) -> crate::error::DomainResult<()>;
    fn load_all_npc_acquaintances(
        &self,
    ) -> crate::error::DomainResult<Vec<NpcAcquaintanceRecord>>;
    fn clear_npc_acquaintances(&self) -> crate::error::DomainResult<()>;
}

/// Determines whether a bare protagonist self-introduction generates a local `MaxHops(0)` rumor
/// or remains strictly `WitnessesOnly` (`Milestone 73`, `journal#1222`, `journal#1223`).
///
/// - A bare introduction NEVER propagates beyond `MaxHops(0)` (inter-city spread requires a real
///   deed `WorldEvent` or deliberate `spread_word`).
/// - `RemoteVillage`: a new face is local village talk (`MaxHops(0)`).
/// - `Town`: local talk (`MaxHops(0)`) only if `protagonist_notoriety >= 0.35`, else `WitnessesOnly`.
/// - `MajorCity`: a nobody generates ZERO city-wide rumors (`WitnessesOnly`); only famous/notorious
///   figures (`protagonist_notoriety >= 0.70`) spark `MaxHops(0)` local chatter.
/// - `Wilderness`: always `WitnessesOnly`.
pub fn introduction_propagation_policy(
    tier: SettlementTier,
    protagonist_notoriety: f32,
) -> PropagationRadius {
    let notoriety = protagonist_notoriety.clamp(0.0, 1.0);
    match tier {
        SettlementTier::RemoteVillage => PropagationRadius::MaxHops(0),
        SettlementTier::Town => {
            if notoriety >= 0.35 {
                PropagationRadius::MaxHops(0)
            } else {
                PropagationRadius::WitnessesOnly
            }
        }
        SettlementTier::MajorCity => {
            if notoriety >= 0.70 {
                PropagationRadius::MaxHops(0)
            } else {
                PropagationRadius::WitnessesOnly
            }
        }
        SettlementTier::Wilderness => PropagationRadius::WitnessesOnly,
    }
}

/// Stamps a deed `WorldEvent` summary with the protagonist's local alias for `origin_location`
/// (replacing raw `"player"` / `"The player"` references and appending a lightweight parseable
/// provenance marker `[alias:<name>]` when a known alias is present, `M73`, `journal#1133`).
pub fn stamp_local_alias_in_summary(
    summary: &str,
    local_alias: Option<&str>,
    is_ru: bool,
) -> String {
    let fallback = if is_ru { "незнакомец" } else { "a stranger" };
    let label = local_alias
        .and_then(sanitize_alias)
        .unwrap_or_else(|| fallback.to_string());
    let replaced = summary
        .replace("The player", &label)
        .replace("the player", &label)
        .replace("Player", &label)
        .replace("Игрок", &label)
        .replace("игрок", &label);
    if let Some(clean_alias) = local_alias.and_then(sanitize_alias) {
        if replaced.contains(&format!("[alias:{clean_alias}]")) {
            replaced
        } else {
            format!("{replaced} [alias:{clean_alias}]")
        }
    } else {
        replaced
    }
}

/// Extracts a stamped `[alias:<name>]` marker from a deed `WorldEvent` summary (`M73`).
pub fn extract_stamped_alias_from_summary(summary: &str) -> Option<String> {
    let marker = "[alias:";
    let start = summary.rfind(marker)? + marker.len();
    let rest = &summary[start..];
    let end = rest.find(']')?;
    sanitize_alias(&rest[..end])
}

/// Deterministic social stance tier combining acquaintance state and personal relationship score.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocialStanceTier {
    Hostile,
    Distrustful,
    Stranger,
    Acquaintance,
    Friendly,
    TrustedAlly,
}

impl SocialStanceTier {
    pub fn from_state(acquainted: bool, relationship: f32) -> Self {
        if relationship <= -0.50 {
            Self::Hostile
        } else if relationship <= -0.15 {
            Self::Distrustful
        } else if relationship >= 0.65 {
            Self::TrustedAlly
        } else if relationship >= 0.25 {
            Self::Friendly
        } else if acquainted {
            Self::Acquaintance
        } else {
            Self::Stranger
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Hostile => "hostile",
            Self::Distrustful => "distrustful",
            Self::Stranger => "stranger",
            Self::Acquaintance => "acquaintance",
            Self::Friendly => "friendly",
            Self::TrustedAlly => "trusted_ally",
        }
    }

    pub fn tone_guidance(&self, is_ru: bool) -> &'static str {
        match (self, is_ru) {
            (Self::Hostile, true) => "Враждебный тон: резкость, открытая неприязнь, отказ в услугах.",
            (Self::Hostile, false) => "Hostile tone: sharp, openly resentful, refuse favors.",
            (Self::Distrustful, true) => "Настороженный тон: недоверие, холодность, проверка мотивов.",
            (Self::Distrustful, false) => "Distrustful tone: guarded, cold, skeptical of motives.",
            (Self::Stranger, true) => "Незнакомец: вежливо-сдержанный или формальный тон по характеру; ты НЕ знаешь имени собеседника.",
            (Self::Stranger, false) => "Stranger: guarded/formal tone fitting your persona; you do NOT know this traveler's name.",
            (Self::Acquaintance, true) => "Знакомый: сдержанно-деловой тон, обращайся по известному тебе имени/псевдониму.",
            (Self::Acquaintance, false) => "Acquaintance: matter-of-fact tone; address them by the name/alias they gave you.",
            (Self::Friendly, true) => "Дружелюбный тон: теплота, готовность помочь, обращайся по известному тебе имени.",
            (Self::Friendly, false) => "Friendly tone: warm, helpful; address them by the name/alias you know.",
            (Self::TrustedAlly, true) => "Доверенный союзник: глубокое доверие и открытость, обращайся по известному тебе имени.",
            (Self::TrustedAlly, false) => "Trusted ally: deep loyalty and openness; address them by the name/alias you know.",
        }
    }
}

/// Thread-safe epistemic store isolating what name/alias each NPC and each city/hold knows
/// for the protagonist (`INV-1`, `journal#1132`, `#1133`, `#1134`).
#[derive(Default)]
pub struct AcquaintanceStore {
    by_npc: RwLock<HashMap<String, NpcAcquaintanceRecord>>,
    by_location: RwLock<HashMap<String, String>>,
}

impl AcquaintanceStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that `npc_id` learned `alias` for the protagonist in `location_id`.
    /// Also records `alias` as the local alias for `location_id` (strictly scoped to that
    /// locality — never leaks to other cities/holds).
    ///
    /// If the protagonist was already directly acquainted with THIS SAME `npc_id` under a
    /// different alias, the earlier alias is preserved in `conflicting_aliases` so the NPC
    /// can notice the personal contradiction in-character (`M73`).
    pub fn record_introduction(
        &self,
        npc_id: &str,
        alias: &str,
        location_id: &str,
        source: AliasSource,
        game_time: f64,
    ) -> Option<NpcAcquaintanceRecord> {
        let clean_alias = sanitize_alias(alias)?;
        let npc_key = npc_id.trim().to_ascii_lowercase();
        let loc_key = location_id.trim().to_ascii_lowercase();
        if npc_key.is_empty() {
            return None;
        }
        let rec = {
            let mut map = self.by_npc.write().ok()?;
            let existing = map.get(&npc_key).cloned();
            let mut conflicting_aliases = existing
                .as_ref()
                .map(|e| e.conflicting_aliases.clone())
                .unwrap_or_default();
            let heard_rumor_aliases = existing
                .as_ref()
                .map(|e| e.heard_rumor_aliases.clone())
                .unwrap_or_default();

            if let Some(prev) = existing.as_ref()
                && prev.acquainted
                && let Some(prev_alias) = prev.known_alias.as_deref()
                && !prev_alias.eq_ignore_ascii_case(&clean_alias)
                && !conflicting_aliases
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(prev_alias))
            {
                conflicting_aliases.push(prev_alias.to_string());
            }

            let rec = NpcAcquaintanceRecord {
                npc_id: npc_id.trim().to_string(),
                known_alias: Some(clean_alias.clone()),
                acquainted: true,
                location_id: location_id.trim().to_string(),
                source,
                updated_game_time: game_time,
                conflicting_aliases,
                heard_rumor_aliases,
                overheard_from_npc: None,
            };
            map.insert(npc_key, rec.clone());
            rec
        };
        if !loc_key.is_empty()
            && let Ok(mut loc_map) = self.by_location.write()
        {
            loc_map.insert(loc_key, clean_alias);
        }
        Some(rec)
    }

    /// Records that a nearby bystander NPC physically overheard the protagonist introduce
    /// themselves within `HEARING_RADIUS_METERS` (`M73`, `journal#1222`, `INV-1`).
    ///
    /// - Keeps `acquainted = false` (so `SocialStanceTier` stays `Stranger`).
    /// - Records optional `overheard_from_npc` (who the protagonist was actually talking to).
    /// - Never overwrites an existing direct acquaintance (`existing.acquainted == true`).
    pub fn record_overheard_alias(
        &self,
        npc_id: &str,
        alias: &str,
        location_id: &str,
        game_time: f64,
        overheard_from_npc: Option<&str>,
    ) -> Option<NpcAcquaintanceRecord> {
        let clean_alias = sanitize_alias(alias)?;
        let npc_key = npc_id.trim().to_ascii_lowercase();
        if npc_key.is_empty() {
            return None;
        }
        let mut map = self.by_npc.write().ok()?;
        if let Some(existing) = map.get(&npc_key)
            && existing.acquainted
        {
            return Some(existing.clone());
        }
        let existing = map.get(&npc_key).cloned();
        let rec = NpcAcquaintanceRecord {
            npc_id: npc_id.trim().to_string(),
            known_alias: Some(clean_alias),
            acquainted: false,
            location_id: location_id.trim().to_string(),
            source: AliasSource::Overheard,
            updated_game_time: game_time,
            conflicting_aliases: existing
                .as_ref()
                .map(|e| e.conflicting_aliases.clone())
                .unwrap_or_default(),
            heard_rumor_aliases: existing
                .as_ref()
                .map(|e| e.heard_rumor_aliases.clone())
                .unwrap_or_default(),
            overheard_from_npc: overheard_from_npc
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        };
        map.insert(npc_key, rec.clone());
        Some(rec)
    }

    /// Records a secondhand rumored alias heard by `npc_id` via a BlastRadius `WorldEvent`
    /// (`M73`, `journal#1133`, `INV-1`).
    ///
    /// Strictly preserves epistemic isolation: distinct aliases from different origins (e.g.
    /// `"Эрик"` from Whiterun and `"Ворон"` from Riften) are stored as separate rumored
    /// individuals and NEVER collapsed into `known_alias` or into each other.
    pub fn record_rumor_alias(
        &self,
        npc_id: &str,
        mut rumor: RumoredAlias,
    ) -> Option<NpcAcquaintanceRecord> {
        rumor.alias = sanitize_alias(&rumor.alias)?;
        let npc_key = npc_id.trim().to_ascii_lowercase();
        if npc_key.is_empty() {
            return None;
        }
        let mut map = self.by_npc.write().ok()?;
        let entry = map
            .entry(npc_key)
            .or_insert_with(|| NpcAcquaintanceRecord {
                npc_id: npc_id.trim().to_string(),
                known_alias: None,
                acquainted: false,
                location_id: rumor.origin_location.clone(),
                source: AliasSource::DeedRumor,
                updated_game_time: rumor.heard_at_game_time,
                conflicting_aliases: Vec::new(),
                heard_rumor_aliases: Vec::new(),
                overheard_from_npc: None,
            });

        if let Some(existing) = entry.heard_rumor_aliases.iter_mut().find(|r| {
            r.alias.eq_ignore_ascii_case(&rumor.alias)
                && r.origin_location.eq_ignore_ascii_case(&rumor.origin_location)
        }) {
            if rumor.certainty >= existing.certainty {
                existing.certainty = rumor.certainty;
                existing.hops = rumor.hops;
                existing.event_id = rumor.event_id;
                existing.heard_at_game_time = rumor.heard_at_game_time;
            }
        } else {
            entry.heard_rumor_aliases.push(rumor);
        }
        Some(entry.clone())
    }

    /// Exports all current records for persistence/diagnostics (`M73`).
    pub fn snapshot(&self) -> AcquaintanceSnapshot {
        let by_npc = self
            .by_npc
            .read()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        let by_location = self
            .by_location
            .read()
            .map(|m| m.clone())
            .unwrap_or_default();
        AcquaintanceSnapshot {
            by_npc,
            by_location,
        }
    }

    /// Hydrates persisted records (e.g. from SQLite `npc_acquaintances` on startup, `M73`).
    pub fn hydrate_records(&self, records: Vec<NpcAcquaintanceRecord>) {
        if let (Ok(mut npc_map), Ok(mut loc_map)) =
            (self.by_npc.write(), self.by_location.write())
        {
            for rec in records {
                let npc_key = rec.npc_id.trim().to_ascii_lowercase();
                if npc_key.is_empty() {
                    continue;
                }
                if rec.acquainted
                    && let Some(alias) = rec.known_alias.as_ref()
                {
                    let loc_key = rec.location_id.trim().to_ascii_lowercase();
                    if !loc_key.is_empty() {
                        loc_map.insert(loc_key, alias.clone());
                    }
                }
                npc_map.insert(npc_key, rec);
            }
        }
    }

    /// Returns the epistemic acquaintance record for `npc_id`, if any.
    pub fn get_for_npc(&self, npc_id: &str) -> Option<NpcAcquaintanceRecord> {
        self.by_npc
            .read()
            .ok()
            .and_then(|m| m.get(&npc_id.trim().to_ascii_lowercase()).cloned())
    }

    /// Returns the alias known by this specific NPC, or `None` if unintroduced (`INV-1`).
    pub fn known_alias_for_npc(&self, npc_id: &str) -> Option<String> {
        self.get_for_npc(npc_id).and_then(|r| r.known_alias)
    }

    /// Returns the alias known in `location_id` for local rumor propagation (`journal#1133`),
    /// or `None` if the protagonist has never introduced themselves in that locality.
    pub fn known_alias_for_location(&self, location_id: &str) -> Option<String> {
        let key = location_id.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        self.by_location
            .read()
            .ok()
            .and_then(|m| m.get(&key).cloned())
    }

    /// Returns the safe in-world display label for the protagonist as known by `npc_id`.
    /// NEVER falls back to the save file's character name!
    pub fn protagonist_label_for_npc(&self, npc_id: &str, is_ru: bool) -> String {
        if let Some(alias) = self.known_alias_for_npc(npc_id) {
            return alias;
        }
        if is_ru {
            "незнакомый путник".to_string()
        } else {
            "unknown traveler".to_string()
        }
    }

    /// Returns the safe in-world label for the protagonist in local rumors for `location_id`.
    pub fn protagonist_label_for_location(&self, location_id: &str, is_ru: bool) -> String {
        if let Some(alias) = self.known_alias_for_location(location_id) {
            return alias;
        }
        if is_ru {
            "незнакомец".to_string()
        } else {
            "a stranger".to_string()
        }
    }

    /// Formats the `[ACQUAINTANCE & SOCIAL STANCE (INV-1)]` prompt block for `npc_id`.
    pub fn format_stance_prompt_block(
        &self,
        npc_id: &str,
        relationship: f32,
        is_ru: bool,
    ) -> String {
        let rec = self.get_for_npc(npc_id);
        let acquainted = rec.as_ref().map(|r| r.acquainted).unwrap_or(false);
        let known_alias = rec.as_ref().and_then(|r| r.known_alias.clone());
        let source = rec.as_ref().map(|r| r.source);
        let conflicting = rec
            .as_ref()
            .map(|r| r.conflicting_aliases.clone())
            .unwrap_or_default();
        let rumored = rec
            .as_ref()
            .map(|r| r.heard_rumor_aliases.clone())
            .unwrap_or_default();
        let overheard_from = rec
            .as_ref()
            .and_then(|r| r.overheard_from_npc.as_deref());
        let tier = SocialStanceTier::from_state(acquainted, relationship);

        let mut block = if is_ru {
            match (known_alias.as_deref(), source, acquainted) {
                (Some(alias), Some(AliasSource::Overheard), false) => {
                    let ctx_phrase = match overheard_from {
                        Some(speaker) => format!(
                            "ты случайно услышал(а) в чужом разговоре с «{speaker}», что этого путника зовут «{alias}»"
                        ),
                        None => format!(
                            "ты случайно услышал(а) в чужом разговоре рядом, что этого путника зовут «{alias}»"
                        ),
                    };
                    format!(
                        "[ЗНАКОМСТВО И СОЦИАЛЬНАЯ ДИСТАНЦИЯ (INV-1)]:\n\
                         - Статус: {} (знакомы лично: НЕТ; {}).\n\
                         - Манера общения: {}\n\
                         - ВАЖНО: фактически вы НЕ знакомы — ты лишь случайно услышал(а) имя «{}» со стороны. Не веди себя так, будто вы уже знакомы; можешь лишь оговориться, что краем уха слышал(а) его имя.",
                        tier.as_str(),
                        ctx_phrase,
                        tier.tone_guidance(true),
                        alias
                    )
                }
                (Some(alias), _, _) => format!(
                    "[ЗНАКОМСТВО И СОЦИАЛЬНАЯ ДИСТАНЦИЯ (INV-1)]:\n\
                     - Статус: {} (знакомы: да; известное тебе имя/псевдоним собеседника: «{}»).\n\
                     - Манера общения: {}\n\
                     - Обращайся к собеседнику как «{}» (не выдумывай других имён).",
                    tier.as_str(),
                    alias,
                    tier.tone_guidance(true),
                    alias
                ),
                (None, _, _) => format!(
                    "[ЗНАКОМСТВО И СОЦИАЛЬНАЯ ДИСТАНЦИЯ (INV-1)]:\n\
                     - Статус: {} (знакомы: НЕТ; имя собеседника тебе НЕИЗВЕСТНО).\n\
                     - Манера общения: {}\n\
                     - СТРОГОЕ ПРАВИЛО: ты НЕ знаешь, как зовут этого путника. Обращайся естественно («путник», «гость», «чужеземец», «незнакомец») и НИКОГДА не называй его по имени, пока он сам не представится.",
                    tier.as_str(),
                    tier.tone_guidance(true)
                ),
            }
        } else {
            match (known_alias.as_deref(), source, acquainted) {
                (Some(alias), Some(AliasSource::Overheard), false) => {
                    let ctx_phrase = match overheard_from {
                        Some(speaker) => format!(
                            "you accidentally overheard in someone else's conversation with \"{speaker}\" that this traveler goes by \"{alias}\""
                        ),
                        None => format!(
                            "you accidentally overheard in a nearby conversation that this traveler goes by \"{alias}\""
                        ),
                    };
                    format!(
                        "[ACQUAINTANCE & SOCIAL STANCE (INV-1)]:\n\
                         - Status: {} (personally acquainted: NO; {}).\n\
                         - Tone: {}\n\
                         - IMPORTANT: You are NOT actually acquainted — you only happened to overhear the name \"{}\" from the side. Do not act as if you have met; at most acknowledge you overheard their name.",
                        tier.as_str(),
                        ctx_phrase,
                        tier.tone_guidance(false),
                        alias
                    )
                }
                (Some(alias), _, _) => format!(
                    "[ACQUAINTANCE & SOCIAL STANCE (INV-1)]:\n\
                     - Status: {} (acquainted: yes; name/alias known to you: \"{}\").\n\
                     - Tone: {}\n\
                     - Address them as \"{}\" (do not invent other names).",
                    tier.as_str(),
                    alias,
                    tier.tone_guidance(false),
                    alias
                ),
                (None, _, _) => format!(
                    "[ACQUAINTANCE & SOCIAL STANCE (INV-1)]:\n\
                     - Status: {} (acquainted: NO; you do NOT know this traveler's name).\n\
                     - Tone: {}\n\
                     - STRICT RULE: You do NOT know this person's name yet. Address them naturally (\"traveler\", \"stranger\", \"outsider\") and NEVER call them by any name until they introduce themselves.",
                    tier.as_str(),
                    tier.tone_guidance(false)
                ),
            }
        };

        if !conflicting.is_empty()
            && let Some(curr) = known_alias.as_deref()
        {
            let prev_list = conflicting.join(", ");
            if is_ru {
                block.push_str(&format!(
                    "\n- ПРОТИВОРЕЧИЕ В ИМЕНИ: ранее этот человек лично представлялся тебе как «{prev_list}», а теперь назвался «{curr}». Можешь насторожиться или прямо спросить о смене имени."
                ));
            } else {
                block.push_str(&format!(
                    "\n- ALIAS CONTRADICTION: this person previously introduced themselves to you as \"{prev_list}\", and now gave the name \"{curr}\". You may be suspicious or question why their name changed."
                ));
            }
        }

        if !rumored.is_empty() {
            let items: Vec<String> = rumored
                .iter()
                .map(|r| format!("«{}» (из {}, {} хоп.)", r.alias, r.origin_location, r.hops))
                .collect();
            let items_en: Vec<String> = rumored
                .iter()
                .map(|r| format!("\"{}\" (from {}, {} hops)", r.alias, r.origin_location, r.hops))
                .collect();
            if is_ru {
                block.push_str(&format!(
                    "\n- СЛУХИ О РАЗНЫХ ЛЮДЯХ (BlastRadius, INV-1): ты слышал(а) слухи о следующих людях: {}. НЕ считай разные имена одним и тем же человеком и НЕ связывай их с собеседником без прямых доказательств.",
                    items.join(", ")
                ));
            } else {
                block.push_str(&format!(
                    "\n- HEARD RUMORED INDIVIDUALS (BlastRadius, INV-1): you have heard rumors about: {}. Treat each distinct name as a SEPARATE person and NEVER assume they are the same individual or the traveler in front of you without direct proof.",
                    items_en.join(", ")
                ));
            }
        }

        block
    }

    /// Clears all volatile acquaintance state (e.g. on New Game).
    pub fn clear(&self) {
        if let Ok(mut m) = self.by_npc.write() {
            m.clear();
        }
        if let Ok(mut lm) = self.by_location.write() {
            lm.clear();
        }
    }
}

fn sanitize_alias(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '«' | '»' | '.' | ',' | '!' | '?' | ':' | ';' | '-' | '—' | '–'
            )
        })
        .trim();
    if trimmed.is_empty() || trimmed.chars().count() < 2 || trimmed.chars().count() > 40 {
        return None;
    }
    let lower = trimmed.to_lowercase();
    const STOP_WORDS: &[&str] = &[
        "здесь", "тут", "там", "не", "просто", "уже", "еще", "ещё", "готов", "готова", "вернулся",
        "вернулась", "пришел", "пришёл", "пришла", "хочу", "нужен", "нужна", "игрок", "путник",
        "странник", "незнакомец", "here", "there", "not", "just", "sorry", "ready", "back",
        "looking", "asking", "here to", "a", "an", "the", "player", "traveler", "stranger",
    ];
    if STOP_WORDS.contains(&lower.as_str()) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Deterministic, zero-latency RU/EN extractor for explicit self-introductions in player speech
/// (e.g. `"Меня зовут Эрик"`, `"Зови меня Ворон"`, `"My name is Erik"`, `"Call me Raven"`).
pub fn extract_self_introduction_alias(utterance: &str) -> Option<String> {
    let lower = utterance.to_lowercase();
    let patterns = [
        "меня зовут ",
        "зови меня ",
        "зовите меня ",
        "называй меня ",
        "называйте меня ",
        "моё имя ",
        "мое имя ",
        "представлюсь — ",
        "представлюсь - ",
        "my name is ",
        "call me ",
        "you can call me ",
        "they call me ",
        "i go by ",
    ];
    for pat in patterns {
        if let Some(byte_idx) = lower.find(pat) {
            let after_byte = byte_idx + pat.len();
            // Slice on original utterance at the matching char offset so capitalization is preserved!
            let char_offset = lower[..after_byte].chars().count();
            let rest: String = utterance.chars().skip(char_offset).collect();
            let candidate_segment = rest
                .split(['.', ',', '!', '?', ';', '\n', '(', ')'])
                .next()
                .unwrap_or("")
                .trim();
            // Take up to 2 capitalized/name tokens (e.g. "Эрик" or "Эрик Седой")
            let mut tokens = Vec::new();
            for tok in candidate_segment.split_whitespace().take(2) {
                let clean_tok = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'');
                if clean_tok.is_empty() {
                    break;
                }
                let tl = clean_tok.to_lowercase();
                if matches!(
                    tl.as_str(),
                    "и" | "а" | "но" | "из" | "я" | "мы" | "пришёл" | "пришел" | "пришла" | "and"
                        | "from" | "but" | "who" | "i"
                ) {
                    break;
                }
                tokens.push(clean_tok);
            }
            if !tokens.is_empty() {
                let joined = tokens.join(" ");
                if let Some(valid) = sanitize_alias(&joined) {
                    return Some(valid);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m71_1_zero_default_name_leak_and_per_city_aliases() {
        let store = AcquaintanceStore::new();
        // Before introduction: neither Balgruuf nor Farengar knows any name
        assert_eq!(store.known_alias_for_npc("0x0001A677"), None);
        assert_eq!(store.protagonist_label_for_npc("0x0001A677", true), "незнакомый путник");
        let block = store.format_stance_prompt_block("0x0001A677", 0.0, true);
        assert!(block.contains("незнакомец") || block.contains("НЕИЗВЕСТНО"));
        assert!(!block.contains("James"));

        // Introduce as "Эрик" to Balgruuf in Whiterun
        let alias = extract_self_introduction_alias("Приветствую, ярл. Меня зовут Эрик, я пришёл с новостями.")
            .expect("must extract Эрик");
        assert_eq!(alias, "Эрик");
        store.record_introduction(
            "0x0001A677",
            &alias,
            "whiterun",
            AliasSource::DirectIntroduction,
            15.0,
        );

        // Balgruuf knows "Эрик", Farengar STILL does not!
        assert_eq!(store.known_alias_for_npc("0x0001A677").as_deref(), Some("Эрик"));
        assert_eq!(store.known_alias_for_npc("0x00013BBB"), None);
        assert_eq!(store.known_alias_for_location("whiterun").as_deref(), Some("Эрик"));

        // Introduce as "Ворон" in Riften -> isolated per city!
        let alias2 = extract_self_introduction_alias("Call me Raven, and keep it quiet.")
            .expect("must extract Raven");
        assert_eq!(alias2, "Raven");
        store.record_introduction(
            "0x00019DF7",
            &alias2,
            "riften",
            AliasSource::DirectIntroduction,
            20.0,
        );
        assert_eq!(store.known_alias_for_location("whiterun").as_deref(), Some("Эрик"));
        assert_eq!(store.known_alias_for_location("riften").as_deref(), Some("Raven"));
        assert_eq!(store.known_alias_for_location("solitude"), None);
    }

    #[test]
    fn m71_1_social_stance_tiers() {
        assert_eq!(SocialStanceTier::from_state(false, 0.0), SocialStanceTier::Stranger);
        assert_eq!(SocialStanceTier::from_state(true, 0.0), SocialStanceTier::Acquaintance);
        assert_eq!(SocialStanceTier::from_state(true, 0.4), SocialStanceTier::Friendly);
        assert_eq!(SocialStanceTier::from_state(true, 0.8), SocialStanceTier::TrustedAlly);
        assert_eq!(SocialStanceTier::from_state(false, -0.3), SocialStanceTier::Distrustful);
        assert_eq!(SocialStanceTier::from_state(true, -0.7), SocialStanceTier::Hostile);
    }

    #[test]
    fn m73_1_overheard_stays_stranger_and_never_downgrades_direct() {
        let store = AcquaintanceStore::new();
        let rec = store
            .record_overheard_alias("0x00013BBB", "Эрик", "whiterun", 10.0, Some("Balgruuf"))
            .expect("must record overheard");
        assert!(!rec.acquainted);
        assert_eq!(rec.source, AliasSource::Overheard);
        assert_eq!(rec.known_alias.as_deref(), Some("Эрик"));
        assert_eq!(rec.overheard_from_npc.as_deref(), Some("Balgruuf"));
        let prompt = store.format_stance_prompt_block("0x00013BBB", 0.0, true);
        assert!(prompt.contains("stranger"));
        assert!(prompt.contains("в чужом разговоре"));
        assert!(prompt.contains("Balgruuf"));
        assert!(prompt.contains("Эрик"));
        assert!(prompt.contains("фактически вы НЕ знакомы"));

        // Direct introduction upgrades to acquainted; subsequent overhearing does not downgrade
        store.record_introduction(
            "0x00013BBB",
            "Эрик",
            "whiterun",
            AliasSource::DirectIntroduction,
            11.0,
        );
        let after = store
            .record_overheard_alias("0x00013BBB", "Ворон", "whiterun", 12.0, Some("Irileth"))
            .expect("must keep existing direct acquaintance");
        assert!(after.acquainted);
        assert_eq!(after.known_alias.as_deref(), Some("Эрик"));
    }

    #[test]
    fn m73_1_settlement_tier_gating_matrix() {
        // Remote village: new traveler is local village talk (0 hops only)
        assert_eq!(
            introduction_propagation_policy(SettlementTier::RemoteVillage, 0.0),
            PropagationRadius::MaxHops(0)
        );
        // Major city: a nobody triggers ZERO city-wide rumors
        assert_eq!(
            introduction_propagation_policy(SettlementTier::MajorCity, 0.0),
            PropagationRadius::WitnessesOnly
        );
        assert_eq!(
            introduction_propagation_policy(SettlementTier::MajorCity, 0.69),
            PropagationRadius::WitnessesOnly
        );
        assert_eq!(
            introduction_propagation_policy(SettlementTier::MajorCity, 0.70),
            PropagationRadius::MaxHops(0)
        );
        // Town: threshold 0.35
        assert_eq!(
            introduction_propagation_policy(SettlementTier::Town, 0.2),
            PropagationRadius::WitnessesOnly
        );
        assert_eq!(
            introduction_propagation_policy(SettlementTier::Town, 0.4),
            PropagationRadius::MaxHops(0)
        );
        // Wilderness: never spreads beyond witnesses
        assert_eq!(
            introduction_propagation_policy(SettlementTier::Wilderness, 1.0),
            PropagationRadius::WitnessesOnly
        );
    }

    #[test]
    fn m73_1_personal_alias_conflict_and_multi_alias_rumor_non_collapse() {
        let store = AcquaintanceStore::new();
        // 1. Personal contradiction to the same NPC
        store.record_introduction(
            "0x0001A677",
            "Эрик",
            "whiterun",
            AliasSource::DirectIntroduction,
            10.0,
        );
        let second = store
            .record_introduction(
                "0x0001A677",
                "Ворон",
                "whiterun",
                AliasSource::DirectIntroduction,
                12.0,
            )
            .expect("second intro");
        assert_eq!(second.known_alias.as_deref(), Some("Ворон"));
        assert_eq!(second.conflicting_aliases, vec!["Эрик".to_string()]);
        let prompt_ru = store.format_stance_prompt_block("0x0001A677", 0.0, true);
        assert!(prompt_ru.contains("ПРОТИВОРЕЧИЕ В ИМЕНИ"));
        assert!(prompt_ru.contains("Эрик"));
        assert!(prompt_ru.contains("Ворон"));

        // 2. Separate NPC hears BlastRadius rumors about "Эрик" (Whiterun) & "Ворон" (Riften)
        store.record_rumor_alias(
            "0x00013485",
            RumoredAlias {
                alias: "Эрик".into(),
                origin_location: "whiterun".into(),
                event_id: "ev_1".into(),
                hops: 1,
                certainty: 0.88,
                heard_at_game_time: 24.0,
            },
        );
        let rec = store
            .record_rumor_alias(
                "0x00013485",
                RumoredAlias {
                    alias: "Ворон".into(),
                    origin_location: "riften".into(),
                    event_id: "ev_2".into(),
                    hops: 2,
                    certainty: 0.76,
                    heard_at_game_time: 48.0,
                },
            )
            .expect("rumor record");
        assert!(!rec.acquainted);
        assert_eq!(rec.known_alias, None);
        assert_eq!(rec.heard_rumor_aliases.len(), 2);
        let p = store.format_stance_prompt_block("0x00013485", 0.0, true);
        assert!(p.contains("СЛУХИ О РАЗНЫХ ЛЮДЯХ"));
        assert!(p.contains("Эрик"));
        assert!(p.contains("Ворон"));
        assert!(p.contains("НЕ считай разные имена одним и тем же человеком"));

        // 3. Summary alias stamping round-trip
        let stamped = stamp_local_alias_in_summary("The player cleared the bandit camp", Some("Эрик"), true);
        assert!(stamped.contains("Эрик"));
        assert_eq!(extract_stamped_alias_from_summary(&stamped).as_deref(), Some("Эрик"));
    }
}
