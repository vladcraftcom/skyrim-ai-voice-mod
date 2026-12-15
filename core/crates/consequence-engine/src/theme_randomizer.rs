//! Weighted, anti-repeat Quest & World-Event Theme Randomizer (M36-3, journal#671, #676).
//!
//! Prevents small local LLMs from collapsing every generated quest and courier bulletin into
//! repetitive political skirmishes by selecting ONE concrete, non-political-first creative
//! category per consequence and injecting ONLY that theme's lens into the PASM Director prompt.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Creative quest / world-event theme categories weighted toward everyday Skyrim adventure,
/// mystery, exploration, craft, and human drama — with Hold Politics capped at <= 15%.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestThemeCategory {
    MysteryInvestigation,
    AncientRuinAnomaly,
    MonsterWildlifeThreat,
    CraftGuildRivalry,
    TradeCaravanEconomy,
    PersonalHumanDrama,
    CivicFestivalProject,
    HoldPoliticsDiplomacy,
}

impl QuestThemeCategory {
    pub const ALL: &'static [(QuestThemeCategory, u32)] = &[
        (QuestThemeCategory::MysteryInvestigation, 16),
        (QuestThemeCategory::AncientRuinAnomaly, 15),
        (QuestThemeCategory::MonsterWildlifeThreat, 15),
        (QuestThemeCategory::CraftGuildRivalry, 14),
        (QuestThemeCategory::TradeCaravanEconomy, 13),
        (QuestThemeCategory::PersonalHumanDrama, 13),
        (QuestThemeCategory::CivicFestivalProject, 10),
        (QuestThemeCategory::HoldPoliticsDiplomacy, 4),
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::MysteryInvestigation => "mystery_investigation",
            Self::AncientRuinAnomaly => "ancient_ruin_anomaly",
            Self::MonsterWildlifeThreat => "monster_wildlife_threat",
            Self::CraftGuildRivalry => "craft_guild_rivalry",
            Self::TradeCaravanEconomy => "trade_caravan_economy",
            Self::PersonalHumanDrama => "personal_human_drama",
            Self::CivicFestivalProject => "civic_festival_project",
            Self::HoldPoliticsDiplomacy => "hold_politics_diplomacy",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::MysteryInvestigation => "Local Mystery & Detective Investigation",
            Self::AncientRuinAnomaly => "Ancient Nordic / Dwemer Ruin or Magical Anomaly",
            Self::MonsterWildlifeThreat => "Monster, Beast or Wildlife Threat",
            Self::CraftGuildRivalry => "Craft, Alchemy, Smithing or Guild Rivalry",
            Self::TradeCaravanEconomy => "Caravan, Harvest or Trade Economy Crisis",
            Self::PersonalHumanDrama => "Personal Human Drama & Family Secret",
            Self::CivicFestivalProject => "Civic Festival, Tournament or Infrastructure Project",
            Self::HoldPoliticsDiplomacy => "Hold Politics & Border Diplomacy",
        }
    }

    /// Focused creative lens injected into the PASM Director prompt (ONLY this theme, never
    /// mentioning unrelated political tropes when a non-political theme is chosen).
    pub fn prompt_lens(self) -> &'static str {
        match self {
            Self::MysteryInvestigation => {
                "THEME LENS [Local Mystery & Investigation]: Frame this as a grounded local mystery — \
                 a missing traveler, forged ledger, unexplained nocturnal sightings, or hidden trail of clues. \
                 Keep it personal and investigative; avoid civil-war or Jarl politics."
            }
            Self::AncientRuinAnomaly => {
                "THEME LENS [Ancient Ruin & Magical Anomaly]: Frame this around an unearthed Nordic barrow, \
                 Dwemer mechanism humming underground, strange standing-stone resonance, or alchemical/arcane phenomenon. \
                 Focus on wonder, scholarship, and arcane risk; avoid hold politics."
            }
            Self::MonsterWildlifeThreat => {
                "THEME LENS [Monster & Wildlife Threat]: Frame this around a dangerous predator pack, \
                 ice wraiths, rogue spriggan grove, giant migration, or cursed beast troubling hunters and roads. \
                 Focus on tracking, survival, and bounty work; avoid political factions."
            }
            Self::CraftGuildRivalry => {
                "THEME LENS [Craft & Guild Rivalry]: Frame this around smiths, alchemists, enchanters, \
                 bards, or master artisans competing over a rare ore vein, lost blueprint, spoiled reagent batch, \
                 or guild commission. Keep it grounded in everyday Tamriel craft."
            }
            Self::TradeCaravanEconomy => {
                "THEME LENS [Trade & Caravan Economy]: Frame this around a delayed Khajiit or Nordic caravan, \
                 grain/salt/ore shortage, flooded bridge, toll dispute, or sunken river barge. \
                 Focus on merchants, laborers, and supply lines."
            }
            Self::PersonalHumanDrama => {
                "THEME LENS [Personal Human Drama]: Frame this around a human story — a lost family heirloom, \
                 eloped lovers, estranged siblings, unpaid debt of honor, or an old soldier's final wish. \
                 Focus on relatable characters and emotional stakes, not politics."
            }
            Self::CivicFestivalProject => {
                "THEME LENS [Civic Festival & Project]: Frame this around a hold market fair, mead-brewing contest, \
                 archery tournament, shrine restoration, or watchtower repair needing supplies or champions. \
                 Keep the tone lively, constructive, and community-focused."
            }
            Self::HoldPoliticsDiplomacy => {
                "THEME LENS [Hold Diplomacy & Law]: Frame this around a specific civic decree, border envoy, \
                 tax audit, or hold guard jurisdiction dispute with concrete local consequences."
            }
        }
    }
}

/// Stateful weighted randomizer with a 3-slot sliding anti-repeat history window.
#[derive(Debug, Clone)]
pub struct QuestThemeRandomizer {
    rng_state: u64,
    recent: VecDeque<QuestThemeCategory>,
    history_window: usize,
}

impl Default for QuestThemeRandomizer {
    fn default() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self::with_seed(nanos ^ 0xA076_1D64_78BD_642F)
    }
}

impl QuestThemeRandomizer {
    pub fn with_seed(seed: u64) -> Self {
        Self {
            rng_state: if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed },
            recent: VecDeque::with_capacity(4),
            history_window: 3,
        }
    }

    fn next_u64(&mut self) -> u64 {
        // SplitMix64 step — fast, zero external RNG dependency, great statistical uniformity.
        self.rng_state = self.rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Selects the next `QuestThemeCategory`, excluding the last `history_window` (3) categories
    /// so consecutive quests/letters never repeat the same theme, and keeping politics rare.
    pub fn select_next(&mut self) -> QuestThemeCategory {
        let candidates: Vec<(QuestThemeCategory, u32)> = QuestThemeCategory::ALL
            .iter()
            .copied()
            .filter(|(cat, _)| !self.recent.contains(cat))
            .collect();

        let pool = if candidates.is_empty() {
            QuestThemeCategory::ALL.to_vec()
        } else {
            candidates
        };

        let total_weight: u32 = pool.iter().map(|(_, w)| *w).sum();
        let roll = (self.next_u64() % (total_weight.max(1) as u64)) as u32;
        let mut acc = 0u32;
        let mut picked = pool[0].0;
        for (cat, w) in pool {
            acc += w;
            if roll < acc {
                picked = cat;
                break;
            }
        }

        self.recent.push_back(picked);
        while self.recent.len() > self.history_window {
            self.recent.pop_front();
        }
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn m36_3_theme_randomizer_enforces_diversity_anti_repeat_and_politics_cap() {
        let mut rng = QuestThemeRandomizer::with_seed(42);
        let mut draws = Vec::with_capacity(100);
        for _ in 0..100 {
            draws.push(rng.select_next());
        }

        // 1. Zero back-to-back repeats (in fact, zero repeats within 3-slot window).
        for pair in draws.windows(2) {
            assert_ne!(pair[0], pair[1], "consecutive quest themes must never repeat");
        }

        // 2. HoldPoliticsDiplomacy stays <= 15% of total draws.
        let politics_count = draws
            .iter()
            .filter(|c| **c == QuestThemeCategory::HoldPoliticsDiplomacy)
            .count();
        assert!(
            politics_count <= 15,
            "HoldPoliticsDiplomacy must be <= 15% of draws, got {politics_count}/100"
        );

        // 3. At least 6 distinct categories appear in the first 20 draws.
        let first_20_unique: HashSet<QuestThemeCategory> = draws[..20].iter().copied().collect();
        assert!(
            first_20_unique.len() >= 6,
            "expected >= 6 distinct categories in 20 draws, got {}",
            first_20_unique.len()
        );

        // 4. Every non-political lens provides concrete guidance.
        for &(cat, _) in QuestThemeCategory::ALL {
            assert!(!cat.prompt_lens().is_empty());
            assert!(!cat.display_name().is_empty());
        }
    }
}
