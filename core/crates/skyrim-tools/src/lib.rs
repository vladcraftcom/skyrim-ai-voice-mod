//! Skyrim SE-specific utilities (Bethesda BSA v105 / `.fuz` / `.xwm` voice extractor &
//! ESL-flagged `SkyrimAIVoiceMod.esp` quest-slot generator) kept strictly inside the
//! Skyrim adapter repo while all game-agnostic AI core lives in `codefather-labs/living-world-framework`.

pub mod bsa_extractor;

#[cfg(test)]
mod skyrim_pack_tests {
    use domain::{
        CraftingRole, WorldPack, canonical_location_name, load_glossary_from_file,
        load_persona_pack_from_file, loaded_persona_count, normalize_localized_text,
        npc_crafting_role,
    };
    use std::path::PathBuf;

    fn skyrim_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
    }

    #[test]
    fn m77_2_skyrim_packs_load_losslessly_via_upstream_framework() {
        let dir = skyrim_dir();

        // 1. WorldPack (1,031 NPCs, 32 settlements)
        let wp_raw = std::fs::read_to_string(dir.join("world_pack.json")).expect("read world_pack");
        let wp: WorldPack = serde_json::from_str(&wp_raw).expect("valid Skyrim WorldPack");
        wp.validate().expect("WorldPack validates");
        assert_eq!(wp.game_id, "skyrim");
        assert!(wp.npcs.len() >= 800, "expected full Skyrim NPC cast, got {}", wp.npcs.len());

        // 2. PersonaPack (41 flagship Skyrim NPCs + RU voice overrides + crafting roles)
        let count = load_persona_pack_from_file(&dir.join("persona_pack.json"))
            .expect("load Skyrim persona_pack.json");
        assert_eq!(count, 41);
        assert_eq!(loaded_persona_count(), 41);
        assert_eq!(
            npc_crafting_role("0x00013BBB", "Farengar Secret-Fire"),
            Some(CraftingRole::CourtWizard)
        );
        assert_eq!(
            npc_crafting_role("0x0001A677", "Jarl Balgruuf the Greater"),
            Some(CraftingRole::RulerSteward)
        );

        // 3. Glossary (42 Tamriel locations + 100 RU phonetic repair rules)
        let loc_count = load_glossary_from_file(&dir.join("glossary.json"))
            .expect("load Skyrim glossary.json");
        assert_eq!(loc_count, 42);
        assert_eq!(canonical_location_name("whiterun", "ru"), "Вайтран");
        assert_eq!(
            normalize_localized_text("Витеррун и Двумер в Драгонсреач", "ru").text,
            "Вайтран и Двемер в Драконий Предел"
        );

        // 4. Authentic Skyrim map SVG
        let svg = std::fs::read_to_string(dir.join("skyrim-map.svg")).expect("read skyrim-map.svg");
        assert!(svg.contains("<svg"), "valid SVG backdrop");
    }
}
