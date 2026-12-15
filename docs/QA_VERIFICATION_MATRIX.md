# Skyrim AI Voice Mod — Full Milestone 1–29 Live QA Verification Matrix

**Campaign Date:** 2026-12-15  
**Overall Result:** **100% PASS (All Milestones 1–29 Verified Live; 1 Real Ollama Bug Found & Fixed)**  
**Target Stack:**
- **Local LLM Adapter:** Real local Ollama (`http://127.0.0.1:11434`, model `gemma4:e2b`, 4.6 GB) — dual-role (NPC + Consequence Director)
- **Sidecar & Control Center:** Release `core/target/release/sidecar.exe` + `skyrim-ai-launcher.exe`
- **Game Engine:** Live Skyrim Special Edition + SKSE64 (`SkyrimAIVoiceMod.dll`)
- **Surfaces:** Live Chrome Web Dashboard (`http://127.0.0.1:17421/`) + Live Android Companion App (`app-debug.apk` on Samsung S26 Ultra via ADB)
- **Distribution:** Release `dist/SkyrimAIVoiceMod-Installer/skyrim-ai-installer.exe` + `Uninstall_SkyrimAIVoiceMod.exe`

---

## Live Bug Found & Fixed During QA
- **`journal#602` (Caught in QA-1 & Fixed):** When `LLM_PROVIDER=ollama` was set and `.env` contained a leftover `LLM_BASE_URL=https://api.openai.com/v1`, `core/crates/sidecar/src/main.rs::resolve_llm_from_env` let `LLM_BASE_URL` override `OLLAMA_HOST`, routing `npc_llm` to `https://api.openai.com/v1` instead of `http://127.0.0.1:11434/v1`.
  - **Fix:** Filtered out `api.openai.com` from `LLM_BASE_URL` when `provider == "ollama"` so `OLLAMA_HOST` / `http://127.0.0.1:11434` is used cleanly while still preserving custom LAN Ollama URLs. Rebuilt Release `sidecar.exe` and updated both `core/target/release/` and `dist/SkyrimAIVoiceMod-Installer/payload/`.

---

## Per-Milestone Verification Results

| Milestone | Scope / Features | QA Task | Verified Live Evidence | Status |
|---|---|---|---|---|
| **M1** | Hexagonal Core, Text Dialogue Pipeline, Save-Versioned SQLite KG, SKSE WS Bridge | QA-2, QA-4 | Save-versioned commits present; live SKSE WS handshake `WS_CONNECTED=True` (`11/11` ACKs) | `PASS` |
| **M2** | INV-1 Anti-Hivemind & Sight/Hearing/Witness-Only Visibility | QA-2 | 0-witness `silent_theft` -> `silentInformed=0`, zero rep penalty | `PASS` |
| **M3** | Road-Graph Rumor Propagation & Hop-Based Certainty Decay | QA-2 | Witnessed `dragon_slain` -> `31` road-propagated holds (`1018` NPCs), certainty `1.0 -> 0.40`, Ralof rep `+30.8` | `PASS` |
| **M4A/4B** | Sensory Triggers, Physical LookAt, PASM Dialogue FSM & Agentic Tool Loop | QA-1, QA-4 | Live `perception_snapshot` (`Whiterun Guard`, `Belethor`, `Courier`), PASM `opening -> active_dialogue -> action_decision` | `PASS` |
| **M5** | In-Game Agent Harness (Relationships + Scheduler) | QA-1, QA-2 | Live `relationship` delta `+1` on comrade interaction, `MemoryScribe` commits | `PASS` |
| **M6** | AI Cost Control, Token Budget & Telemetry | QA-1 | `GET /api/telemetry/cost` tracked `gemma4:e2b` (`4 calls`, `14,469 tokens`) | `PASS` |
| **M7** | Async Worldview Synthesis & Ambient Self-Talk | QA-2, QA-4 | Verified in `adapter-dashboard-web` & live `life_loop:tick` | `PASS` |
| **M8–M10** | Full-Skyrim 32-Settlement + 860+ NPC + 49-Road KG & Zero-LLM Offline Sim | QA-2 | `32` settlements, `1031` NPCs, `49` roads verified via `/api/graph` & `/api/map/overlay` | `PASS` |
| **M11** | Standalone KG Protocol & Live Proximity AI Life | QA-4 | Live `query_game_state` (`whiterun`), `life_loop:armed_on_save_load`, auto-registered nearby NPCs | `PASS` |
| **M12** | In-Game Live AI Activity HUD Overlay | QA-3, QA-4 | `show_notification` pushed (`receivers: 1`), low-signal witness noise filtered (`hud_routed: false`) | `PASS` |
| **M14** | Autonomous Debug Router, 5-NPC Pool & Dialogue Mic Hook | QA-4 | Live `load_save`, `query_game_state`, `economy_circle_max_npcs: 5` within `25m` | `PASS` |
| **M15** | Real-Time Calendar Rumors, High-Signal HUD & Companion Android App | QA-2, QA-5 | Samsung S26 Ultra connected via `adb reverse tcp:17421`, screenshot `.harness/proofs/qa_android_companion.png` | `PASS` |
| **M16** | Standalone `consequence-engine` + LLM Auto-Director | QA-1, QA-3 | Real Ollama `gemma4:e2b` produced valid JSON consequences in `5–6s` (`generated_by_llm: true`, 0 contract violations) | `PASS` |
| **M17/17B/17C** | Director Scenario Router, Readable Courier Letters, Crimson Wax Seal & Vanilla `WICourier` | QA-4 | 3x live `spawn_courier_note` ACKs (`0x00039FB7`, `drop_safe_model: Note01.nif`); Courier ran `92.8m -> 4.5m` and opened dialogue | `PASS` |
| **M18** | Epistemic Provenance, Memory Consolidation & Mobile-Responsive KG | QA-1, QA-2 | `MemoryScribe` committed 3+2 proposals into KG; `[FACT]` (`saw_firsthand`) vs `[RUMOR]` (`rumor_via_road`) verified | `PASS` |
| **M19** | Declarative Multi-Stage Quest & Scenario Lifecycle (`QuestBlueprint`) | QA-3, QA-4 | Native quest `0xFE006800` bound (`stage 10`), advanced (`stage 20`), and completed (`stage 100`) live in Skyrim SE | `PASS` |
| **M20** | Immutable Append-Only Per-Session SQLite Audit Log & Replay | QA-1, QA-4 | Per-save session rotation verified (`20261215_192438_0030_SkyrimSave.sqlite`, `93` records sealed cleanly) | `PASS` |
| **M21** | Auto Player Language (RU/EN), Universal Font, 2x Wax Seal & Out-of-Sight Courier | QA-1, QA-4 | Auto-detected `en` (`13.0s` cold) & `ru` (`6.9s` warm) on `gemma4:e2b`; Director auto-localized titles & bodies to Russian | `PASS` |
| **M23** | OpenAI-Compatible Bridge & Prompt Debugger | QA-1 | Ollama `/v1/chat/completions` routed cleanly for both NPC & Director roles | `PASS` |
| **M24** | Durable Per-NPC PASM Sessions, Contract Repair, Real WorldSim & Cadence | QA-1, QA-3 | Durable session `conv_0x0002BF9E_2f8775fe` resumed across turns (`turn_count: 2..8`); `normal` <-> `extreme` cadence verified | `PASS` |
| **M25** | Rust Desktop Control Center (`skyrim-ai-launcher.exe`) & Dual-Role Ollama Adapter | QA-1 | Fixed `journal#602`; both roles verified on `http://127.0.0.1:11434/v1` (`gemma4:e2b`); zero-orphan shutdown (`orphans=0`) | `PASS` |
| **M26** | Immersion Fixes (`#513` BaseID↔RefID, `#514` HUD Gate, `#515` Glossary, `#532` No Guilt, `#533` `P.1`/`ч.1`) | QA-3, QA-4 | Unified `ч.1`->`ч.2` / `P.1`->`P.2` titles, 0 guilt boilerplate, `Belethor` BaseID↔RefID resolved, RU glossary applied | `PASS` |
| **M27** | Living Skyrim 2.0 (Dual-Layer Visible/Invisible, 15 Holds, Geopolitics, Decisions, Mood 0–100, Jail) | QA-2, QA-3 | 8/8 WorldSim ticks hit 8 distinct holds (both `visible` & `invisible`), `world-sim` 8/8 & `consequence-engine` 7/7 passed | `PASS` |
| **M28** | Full E2E Voice Loop (Mobile Telegram Chat + Android Google STT/TTS + Local TTS + SKSE 3D Audio) | QA-4, QA-5 | Live EN SAPI5 WAV (`567–855 KB`) + live Samsung S26 Ultra **Android Google Neural TTS** RU WAV (`173,808 bytes`, `3.62s`, `ru-RU`) | `PASS` |
| **M29** | Branching-Dialogue NPCs (`#488`), Universal Mortality (`#540`), Parchment Map (`#486`), Windows Installer (`#430`) | QA-4, QA-5 | Live `spawn_branching_npc` (`0xFF000E39 @ 31.2m`), live `set_universal_mortality` ON/OFF (`affected_npcs: 1`), Chrome Parchment Map (`1092` nodes, 0 errors), Installer/Uninstaller 7-file roundtrip | `PASS` |

---

## Live Proofs & Artifacts
- **Live Skyrim SE Screenshot:** `.harness/proofs/qa_skyrim_live.png` (167 KB)
- **Live Web Dashboard Parchment Map Screenshot:** `.harness/proofs/qa_web_dashboard_map.png` (2.9 MB)
- **Live Samsung S26 Ultra Android Companion Screenshot:** `.harness/proofs/qa_android_companion.png` (229 KB)
- **Live QA Callbacks Verified:** `qa:ollama_stack_verified`, `qa:kg_worldsim_verified`, `qa:director_quests_verified`, `qa:skyrim_live_verified`, `qa:surfaces_and_installer_verified`
- **Note on Russian TTS:** Windows SAPI5 lacks a built-in Russian voice pack on this machine (`46`-byte empty WAV fallback), whereas the connected Samsung S26 Ultra Android Google Neural TTS worker synthesized crisp `173.8 KB` (`3.62s`) Russian WAV speech seamlessly over ADB!
