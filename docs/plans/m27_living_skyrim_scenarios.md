# Milestone 27 — Living Skyrim 2.0 Scenario Pattern Catalog (44 Reusable Patterns)

Synthesized by 5 specialized scenario-design subagents per `journal#520`, `journal#510`, `journal#512`, and `journal#507`.
Covers all **15 Skyrim holds/settlements** and all **9 Tamriel provinces**, split cleanly into:
- **Layer 1 (`Visibility::Invisible`):** Off-stage shadow arcs & Tamriel macro geopolitics entering Skyrim via border holds, docks, and caravans.
- **Layer 2 (`Visibility::Visible`):** Physically embodied in-Skyrim scenes queued for **arrival-aware just-in-time cueing** (`PendingScenarioQueue` -> `LocationEntered` -> `SpawnActors` / `SpawnSkirmish`).

## 1. Civic, Economic, Cultural & Infrastructure (10 Patterns — 15/15 Settlements)
1. `lumber_tariff_deadlock` (`visible`, `economy`) — Riverwood, Falkreath, Dragon Bridge, Ivarstead — `spawn_actors` (mill workers + guards)
2. `bridge_masonry_repair` (`visible`, `infrastructure`) — Dragon Bridge, Whiterun, Windhelm, Markarth — `spawn_actors` (masons + lookout)
3. `dockside_customs_brawl` (`visible`, `civic`) — Solitude, Windhelm, Riften, Dawnstar — `spawn_skirmish` (non-lethal dockhand vs watch)
4. `bardic_skald_flyting` (`visible`, `culture`) — Solitude, Whiterun, Riften, Winterhold — `spawn_actors` (traveling bard + patrons)
5. `ore_vein_strike_rush` (`visible`, `economy`) — Markarth, Dawnstar, Shor's Stone, Karthwasten — `spawn_actors` (prospectors + guards)
6. `jarls_grain_requisition` (`invisible`, `civic`) — Whiterun, Rorikstead, Riverwood, Ivarstead
7. `marsh_causeway_drainage` (`invisible`, `infrastructure`) — Morthal, Dawnstar, Winterhold, Falkreath
8. `chapel_ancestral_vigil` (`invisible`, `culture`) — Falkreath, Windhelm, Winterhold, Morthal
9. `smuggled_skooma_crackdown` (`invisible`, `economy`) — Riften, Markarth, Solitude, Karthwasten
10. `pilgrim_wayshrine_escort` (`visible`, `civic`) — Ivarstead, Rorikstead, Shor's Stone, Winterhold — `spawn_actors` (pilgrims + escorts)

## 2. Crime, Underworld & Law-Enforcement (8 Patterns)
11. `skooma_smuggling_drop` (`invisible`, `underworld`) — Riften, Windhelm, Dawnstar, Whiterun
12. `pickpocket_ring` (`invisible`, `crime`) — Riften, Whiterun, Solitude, Markarth
13. `mine_labor_revolt` (`visible`, `unrest`) — Markarth, Karthwasten, Shor's Stone — `spawn_skirmish` (strikers vs overseers)
14. `rowdy_tavern_brawl` (`visible`, `unrest`) — All settlements with inn — `spawn_skirmish` (brawlers vs watch)
15. `corrupt_guard_shakedown` (`visible`, `crime`) — Riften, Markarth, Windhelm, Falkreath — `spawn_actors` (corrupt watchmen)
16. `jailbreak_fugitive_sighting` (`visible`, `crime`) — Markarth, Whiterun, Falkreath, Solitude, Dragon Bridge — `spawn_actors` (escaped fugitive)
17. `thieves_guild_heist_rumor` (`invisible`, `underworld`) — Solitude, Whiterun, Riften, Windhelm, Markarth
18. `dark_brotherhood_whisper` (`invisible`, `underworld`) — Windhelm, Falkreath, Solitude, Dawnstar, Morthal

## 3. Hold & Faction Conflicts (8 Patterns)
19. `legion_stormcloak_skirmish` (`visible`, `military`) — Dragon Bridge, Rorikstead, Whiterun, Falkreath — `spawn_skirmish` (Imperial vs Stormcloak)
20. `war_tax_requisition_dispute` (`visible`, `politics`) — Whiterun, Riverwood, Ivarstead, Solitude, Windhelm, Shor's Stone — `spawn_actors` (checkpoint)
21. `companions_silver_hand_ambush` (`visible`, `faction`) — Whiterun, Riverwood, Rorikstead, Falkreath — `spawn_skirmish`
22. `thalmor_talos_inquisition` (`visible`, `politics`) — Solitude, Dragon Bridge, Falkreath, Markarth, Whiterun — `spawn_actors` (`thalmor_agent`)
23. `forsworn_reach_raid` (`visible`, `military`) — Markarth, Karthwasten — `spawn_skirmish` (Forsworn vs guards)
24. `clan_feud_escalation` (`invisible`, `politics`) — Whiterun, Rorikstead, Riverwood
25. `cartel_trade_embargo` (`invisible`, `faction`) — Riften, Markarth, Shor's Stone, Karthwasten
26. `dawnguard_vampire_scare` (`visible`, `faction`) — Morthal, Dawnstar, Riften, Falkreath — `spawn_actors` (dusk screening)

## 4. Wilderness, Arcane & Supernatural (8 Patterns)
27. `college_ward_surge` (`invisible`, `arcane`) — Winterhold, Dawnstar
28. `barrow_necromancer_ritual` (`visible`, `supernatural`) — Falkreath, Whiterun, Morthal, Rorikstead — `spawn_actors` (`necromancer`)
29. `road_predator_encroachment` (`visible`, `wilderness`) — Ivarstead, Winterhold, Dawnstar, Dragon Bridge — `spawn_skirmish` (wolves/troll vs patrol)
30. `dwemer_centurion_tremor` (`visible`, `arcane`) — Markarth, Karthwasten — `spawn_actors`
31. `spriggan_grove_retaliation` (`visible`, `wilderness`) — Riverwood, Falkreath — `spawn_skirmish`
32. `dragon_pass_sighting` (`invisible`, `supernatural`) — Ivarstead, Whiterun, Shor's Stone
33. `daedric_nightmare_wave` (`invisible`, `supernatural`) — Dawnstar, Morthal, Windhelm
34. `marsh_wisp_haunting` (`visible`, `supernatural`) — Morthal, Dragon Bridge, Solitude — `spawn_actors`

## 5. Tamriel-Wide Macro Geopolitics (10 Invisible Shadow Arcs — 9/9 Provinces)
35. `ebony_ash_yam_trade_scandal` (Morrowind <-> Skyrim -> entry: `windhelm`, `riften`; macro actors: Great House Redoran, East Empire Company)
36. `imperial_dunmer_diplomatic_rift` (Cyrodiil <-> Morrowind -> entry: `riften`, `windhelm`; macro actors: Imperial Elder Council, Grand Council of Blacklight)
37. `daggerfall_border_raid` (High Rock <-> Hammerfell -> entry: `markarth`, `solitude`; macro actors: King of Daggerfall, Forebear Council of Sentinel)
38. `high_rock_skyrim_tariff_treaty` (High Rock <-> Skyrim -> entry: `solitude`, `dawnstar`; macro actors: King of Wayrest, Solitude Merchant Admiralty)
39. `hammerfell_corsair_blockade` (Hammerfell <-> Summerset Isles -> entry: `solitude`, `dawnstar`, `markarth`; macro actors: Redguard Corsair League, Aldmeri Navy Command)
40. `white_gold_concordat_edict` (Summerset Isles <-> Cyrodiil -> entry: `solitude`, `falkreath`, `markarth`; macro actors: Thalmor Justiciar Command, Imperial Elder Council)
41. `black_marsh_border_skirmish` (Black Marsh <-> Morrowind -> entry: `riften`, `windhelm`; macro actors: An-Xileel Council, Great House Redoran)
42. `valenwood_green_pact_embargo` (Valenwood <-> Cyrodiil -> entry: `falkreath`, `solitude`; macro actors: Camoran Throne, Colovian Estates Syndicate)
43. `elsweyr_moon_sugar_caravan_purge` (Elsweyr <-> Cyrodiil -> entry: `falkreath`, `riften`; macro actors: Mane's Regency, Imperial Legion Customs)
44. `colovian_imperial_war_levy` (Cyrodiil <-> Skyrim -> entry: `falkreath`, `markarth`; macro actors: Imperial Elder Council, Imperial Legion Quartermastery)
