# Universal Game Integration Blueprint — Living World AI & Voice Pipeline

> **Purpose:** Self-contained, game-agnostic master engineering specification for integrating our entire AI NPC, Epistemic Knowledge Graph, Multi-Agent Action Graph, WorldSim, Artifact, and Authentic Voice Pipeline into **any future game** (e.g., *The Witcher 3 / REDengine*, *S.T.A.L.K.E.R. 2 / UE5*, *Cyberpunk 2077*, *Kingdom Come*, *Fallout*, or custom Unity/Unreal/Godot RPGs) — and for extracting the reusable core into a **standalone game-agnostic repository**.
>
> **Core Principle (`P-1`):** ~90% of the system (`core/crates/domain`, `adapter-kg-sqlite`, `world-sim`, `consequence-engine`, `adapter-llm`, `adapter-asr`, `adapter-tts`, `adapter-mcp-world`, `tools/omnivoice_server`, `tools/rvc_trainer`) is **100% engine- and genre-agnostic**. Integrating a new game requires ONLY:
> 1. A game-specific **`world_pack.json`** + **`personas`** + **`artifact_catalog`** data pack.
> 2. A thin **Game Engine Plugin / Mod** speaking our JSON WebSocket protocol (`ws://127.0.0.1:17420/ws/game`).
> 3. Extracting clean voice clips from the target game's audio archives to build zero-shot **`OmniVoice` `.pt` profiles**.

---

## 1. Standalone Core Extraction Map (Multi-Game Repository Split)

When extracting this engine into a standalone reusable repository (e.g. `living-world-ai-core`), the boundary is already enforced by Cargo workspace crates:

| Layer | Crates / Folders | Reusable As-Is? | Game-Specific Replacement |
|---|---|---|---|
| **Domain Core** | `core/crates/domain` | **98% As-Is** | Move Skyrim-specific seed lists out of `personas.rs` / `world_pack.rs` into external JSON packs. |
| **Persistence (SQLite DAG)** | `core/crates/adapter-kg-sqlite` | **100% As-Is** | None. |
| **Offline World Simulation** | `core/crates/world-sim` | **100% As-Is** | Supply target game's `world_pack.json` (settlements, tiers, roads, factions, NPCs). |
| **Consequence Orchestrator** | `core/crates/consequence-engine` | **100% As-Is** | Follow M76 zero-hardcode signal rule (`is_bait`, `signal_tags` → `director_llm`). |
| **AI & Voice Adapters** | `adapter-llm`, `adapter-asr`, `adapter-tts`, `adapter-mcp-world` | **100% As-Is** | None. |
| **Transport & Dashboard** | `adapter-transport-ws`, `adapter-dashboard-web`, `sidecar` | **95% As-Is** | Swap map image/coordinates in dashboard + remove any Skyrim FormID fallback defaults into `world_pack.json`. |
| **Voice Microservices** | `tools/omnivoice_server`, `tools/xtts_server`, `tools/rvc_server`, `tools/rvc_trainer` | **100% As-Is** | Swap only the archive unpacker (`.bsa` → UE5 `.pak`/`.wem`, REDengine `.bundle`/`.wem`, etc.). |
| **Desktop Launcher** | `core/crates/launcher` | **95% As-Is** | Point game launch path & branding to target game. |
| **Game Adapter Plugin** | `plugin/` (Skyrim SKSE C++) | **Per-Game** | Implement thin native plugin (UE5 C++/Lua, REDscript/RED4ext, ScriptHook, BepInEx, etc.) implementing Section 8 WS protocol. |

---

## 2. Architectural Principles, Invariants & Hard Constraints

Every new game integration MUST preserve these non-negotiable guarantees:

| ID / Constant | Scope | Rule / Hard Constraint |
|---|---|---|
| **`P-1`** | Workspace | Strict Hexagonal Architecture: `domain` depends ONLY on Port traits (`ports.rs`). Zero engine IDs/types inside `domain`. All entity IDs are opaque `EntityId` strings, distances in meters, time in `game_time_hours: f64`. |
| **`P-3`** | KG / WorldSim | Read-time blast-radius evaluation: fact visibility and 4-layer `ReputationSnapshot` are computed at query time for `(npc_id, current_game_time)`. |
| **`P-5`** | Perception | Live sensory perception (`LivePerceptionStore`) is strictly ephemeral RAM with TTL (`DEFAULT_PERCEPTION_TTL_MS`) — NEVER persisted into the KG DAG. |
| **`INV-1`** | Epistemic | **Zero-Witness Silence & Zero Save-Name Leak:** Unwitnessed events produce zero KG edges. The player's save-file/character name is NEVER injected into NPC prompts unless that NPC learned an alias via `DirectIntroduction`, `Overheard` (10m), or `Rumor`. |
| **`INV-2`** | Reputation | **Delayed Multi-Layered Reputation:** Personal opinion, faction standing, regional reputation, and global notoriety propagate along settlement roads over in-game time — zero instant global flips. |
| **`INV-3`** | Execution | **Closed-Loop Action-Observed Truth:** Physical world/inventory mutations are committed ONLY after receiving `CommandAck` / `NpcInventoryUpdated` from the game plugin — zero regex parsing of LLM speech. |
| **`INV-4`** | Mortality | **Universal Actor Mortality:** Dead NPCs (and dead player on active branch until save reload) are hard-gated out of dialogue, handoffs, banter, and living rumor propagation. |
| **`Agency`** (`journal#1141`) | PASM | **Preserve Full NPC Free Will:** PASM rejects ONLY objective mechanical/contract errors (unknown RefIDs, unauthorized crafting role, invalid catalog template, ping-pong loops) — NEVER forces a downstream NPC to obey an upstream NPC's request. |
| **`M76`** (`journal#1246`) | Director | **Zero-Hardcode Signal-Driven Consequences:** Never hardcode antagonist/responder lookup tables. Tag rumors/events with semantic signals (`is_bait`, `signal_tags`) so `director_llm` dynamically generates quests, responders, and encounters. |
| **`HEARING_RADIUS_METERS`** | Acquaintance | `10.0m` 3D acoustic eavesdropping radius (`Overheard` alias while remaining `Stranger`). |
| **`AMBIENT_EVENT_DEDUP_MS`** | Banter / Worldview | `900_000 ms` (15 min) per-location spoken-event lock (max 1 NPC speaks aloud per event per hub) + 8-line per-location banter anti-repetition ring buffer. |
| **Physical Reachability** | Action Graph | `ApproachActor`: same interior cell OR `<= 30m` exterior; `TransferItem`: `<= 5m` proximity (`target_unreachable`). |
| **Action Graph Guardrails** | Action Graph | Bounded `DEFAULT_MAX_ACTION_GRAPH_NODES`, `DEFAULT_MAX_CASCADE_DEPTH`, `MAX_ACTION_GRAPH_METADATA_BYTES`, `MAX_EXPECTED_ARTIFACT_BYTES`, `is_handoff_ping_pong`, `MAX_TURN_RELATIONSHIP_DELTA`, strict separation between `next_responsible` (control flow) and `metadata` (world payload only). |
| **Pre-Synthesis** (`journal#1062`) | Voice | Multi-turn NPC-to-NPC dialogue MUST pre-synthesize ALL turns to WAV before starting 3D audio playback (plus lookahead during `ApproachActor`) so there are zero silences mid-scene. |

---

## 3. Internal Interfaces (All 20 Hexagonal Port Traits)

All boundaries between `domain` and external adapters are defined in `core/crates/domain/src/ports.rs` and domain submodules:

| Port Trait | Module | Responsibilities & Key Methods |
|---|---|---|
| **`KnowledgeGraphPort`** | `domain::ports` | Save-versioned Commit DAG + per-NPC ACL KG (`init_from_world_pack`, `append_commit`, `head`, `checkout`, `list_commits`, `query_full`, `query_for_npc`, `list_world_events`, `list_pending_aftermath`, `list_quests`, `list_triggered_escalations`, `get_npc`, `is_player_dead`, `get_relationship`, `list_relationships_for_npc`). |
| **`PropagationPolicyPort`** | `domain::ports` | Rumor propagation waves & read-time blast-radius (`propagation_mode`, `compute_new_grants`, `evaluate_for_npc -> (Vec<AclGrant>, ReputationSnapshot)`, `compute_blast_radius_edges`). |
| **`SimulationPolicyPort`** | `domain::ports` | Offline Life Simulation / A-Life tick (`simulate_tick(world_pack, player_location, current_game_time, seed) -> Option<SimulatedOutcome>`). |
| **`LLMPort`** | `domain::ports` | LLM inference (`generate(LlmRequest) -> LlmResponse`, `active_model`, `set_model`, `take_last_native_audio`). |
| **`StreamingVoicePort`** | `domain::ports` | Ultra-low-latency streaming voice-to-voice (`stream_audio_turn(LlmRequest, wav_or_pcm, on_chunk) -> StreamingVoiceTurnOutcome`). |
| **`ASRPort`** | `domain::ports` | Speech-to-text (`transcribe(audio_pcm, sample_rate) -> AsrResult`). |
| **`TTSPort`** | `domain::ports` | Voice profile resolution & synthesis (`resolve_voice_profile(NpcProfile) -> VoiceProfile`, `synthesize(text, profile) -> TtsResult`). |
| **`VoiceConverterPort`** | `domain::ports` | Optional Voice-to-Voice conversion (`is_enabled`, `endpoint_url`, `convert_pcm_chunk`, `convert_wav`; defaults to `NoopVoiceConverter`). |
| **`LipSyncPort`** | `domain::ports` | Jaw/viseme keyframe generation (`generate_lipsync(text, duration_ms) -> LipSyncData`). |
| **`VisionPort`** | `domain::ports` | Optional screenshot/scene visual description (`capture_scene_description(SceneContext) -> Option<String>`). |
| **`WorldActionMCPPort`** | `domain::ports` | Tool eligibility & command translation (`eligible_tools`, `validate_and_translate -> GameCommand`). |
| **`TransportPort`** | `domain::ports` | Outbound command transport (`send_command(GameCommand)`). |
| **`GameAdapterPort`** | `domain::ports` | Full game adapter handle (`game_id`, `world_pack`, `dispatch_command`, `next_event`). |
| **`ActionExecutionPort`** | `domain::action_graph` | Closed-loop execution of `ActionKind` steps against live game (`CommandAck`). |
| **`ActionPipelineStorePort`** | `domain::action_graph` | Durable SQLite persistence of `PersistedActionPipeline` checkpoints (`action_pipelines` table). |
| **`AcquaintanceStorePort`** | `domain::acquaintance` | SQLite persistence of per-NPC `NpcAcquaintanceRecord` (`npc_acquaintances` table). |
| **`ArtifactStorePort`** | `domain::artifacts` | SQLite persistence of `ArtifactInstance` & attunement state (`ai_artifacts` table). |
| **`MemoryExtractorPort`** | `domain::memory` | Two-tier `Propose → Validate → Commit` memory extraction (`LlmMemoryExtractor`, `MemoryGatekeeper`). |
| **`SessionAuditPort`** | `domain::audit` | Immutable per-session raw audit log (`AuditingKgWrapper`, `AuditingLlmWrapper`, `audit_log` table). |
| **`DebugCallbackPort`** | `domain::ports` | Debug-only HTTP callback emitter (`NoopDebugCallback` in production; active only when `MULTITOOL_DEBUG_MODE=1`). |

---

## 4. Core Internal Data Structures

- **LLM & Multi-Step PASM Contract (`domain::ports`):**
  - `ToolKind::Query` (read-only pre-speech query returning `role: "tool"` observation and looping back) vs `ToolKind::Action` (side-effecting world action).
  - `LlmMessage`: `System` | `User` | `Assistant { content, tool_calls }` | `Tool { tool_call_id, name, content }`.
  - `LlmRequest { npc, knowledge: SubgraphView, scene, user_message, system_directives, available_tools, vision_context, history_messages, turn_messages, state_augmentation, rendered_system_prompt, conversation_id }`.
- **Epistemic Acquaintance & 3-Tier Alias Propagation (`domain::acquaintance`):**
  - `AliasSource`: `DirectIntroduction` | `Overheard` | `Rumor`.
  - `SocialStanceTier`: `Hostile` | `Wary` | `Stranger` | `Acquaintance` | `Trusted` | `Confidant`.
  - `NpcAcquaintanceRecord { npc_id, known_alias, alias_source, has_direct_interaction, heard_rumor_aliases: Vec<RumoredAlias>, conflicting_aliases: Vec<String>, stance_tier }`.
- **Multi-Agent Action Graph (`domain::action_graph`):**
  - `ActionGraphPlan { plan_id, root_actor_id, nodes: Vec<ActionNode>, entry_node_id, next_responsible: Option<HandoffTarget>, metadata: Value, expected_artifact: Option<String> }`.
  - `ActionKind`: `ApproachActor`, `ApproachLocation`, `WaitForArrival`, `TalkToNpc`, `SpeakAmbient`, `PickupItem`, `TransferItem`, `CraftCustomItem`, `OpenNpcInventory`, `RecruitCompanion`, `DismissCompanion`, `EquipItem`, `CastSpell`, `WaitSeconds`, `EvaluateCondition`.
  - `PersistedActionPipeline { plan_id, status: ActionPlanStatus, active_node_id, blackboard, metadata, executed_count, cascade_depth, prior_segments }`.
- **Two-Layer Social Authority (`domain::authority`):**
  - `ActorAuthorityLink` (interpersonal hierarchy: boss/employee, commander/subordinate) + `ActorFactionEntry` (governing/ruling rank vs vendor/independent) → `AuthorityAssessment { relation: AuthorityRelation, binding_obligation: bool, rationale }`.
- **AI Artifacts (`domain::artifacts`):**
  - `ArtifactCatalog` → `ItemVisualTemplate` (`ItemTemplateCategory`, `ItemQualityTier`, `CraftingRole`) + `ArtifactBehaviorDescriptor { trigger: ArtifactTriggerKind, effect: ArtifactEffectKind }`.
  - `ArtifactInstance { artifact_id, template_id, custom_name, owner_id, attuned_target_id, behavior }`.
- **Ephemeral Perception & Anti-Slop Ledger (`domain::perception`, `domain::orchestrator`):**
  - `NpcLiveAwareness { npc_id, world_pos_meters: [f32; 3], seen_entities, nearby_items, heard_signals, my_inventory, authority }`.
  - `AmbientTopicLedger`: per-location 15-min `claim_spoken_event` dedup, bounded 8-line `recent_banter_lines` ring buffer, and 5-angle `next_banter_angle_index`.

---

## 5. All Core Graphs & Living World Mechanics

1. **Save-Branching Epistemic Knowledge Graph (`adapter-kg-sqlite`):** Git-like `CommitId` DAG rewound on `SessionLoad`; ACL-filtered per-NPC subgraphs; FTS5 search; two-tier `Propose → Validate → Commit` memory gatekeeper; periodic episodic-to-belief consolidation (`consolidation.rs`).
2. **WorldSim Road Graph & Signal-Driven Consequence Engine (`world-sim`, `consequence-engine`):** Settlement/road graph (`SettlementTier`: `RemoteVillage`, `Town`, `MajorCity`, `Stronghold`), `DailyHopPropagator` (1 road hop per in-game day), `BlastRadius` (`WitnessesOnly`, `MaxHops(n)`, `RegionWide`, `Global`), seeded honeypot rumors (`seed_rumor`), declarative multi-stage quest lifecycle, async world messages (courier letters / PDA messages / notice boards), and M76 zero-hardcode signal-driven `director_llm` responder/quest generation.
3. **3-Tier Epistemic Acquaintance & Alias Propagation (`acquaintance.rs`):**
   - *Tier 1:* Direct introduction records `DirectIntroduction` + `has_direct_interaction = true`; bystanders within `10.0m` 3D radius record `Overheard` + private `overheard_conversation` fact while remaining `Stranger`.
   - *Tier 2:* `SettlementTier` local gating (`RemoteVillage` spreads newcomer names locally `MaxHops(0)`; `MajorCity` keeps nobodies `WitnessesOnly`).
   - *Tier 3:* Notable deeds stamp the local alias onto propagating rumors (`stamp_local_alias_in_summary`). Separate hub aliases NEVER auto-collapse (`heard_rumor_aliases`); lying to the same NPC triggers `conflicting_aliases`.
4. **Multi-Agent Action Graph & PASM (`action_graph.rs`, `behavior_protocols.rs`):** On-demand progressive disclosure via `plan_action` (returns manual + live `SocialAuthority` + caller-relative 3D distances), durable SQLite DAG execution, pure-ID `next_responsible` handoff cascades, object-only `metadata` buffer, strict known-ID validation against `LivePerceptionStore`, role-aware exit self-check, physical reachability gate, and universal `RecruitCompanion`/`DismissCompanion`.
5. **Catalog-Driven AI Artifacts & Private Remote-Link (`artifacts.rs`):** Role-gated crafting (`inspect_item_catalog` → `open_npc_inventory` → `NpcInventoryUpdated` verification → `CraftCustomItem`), plus **`RemoteNpcLink`** devices (Skyrim communication staff / S.T.A.L.K.E.R. encrypted walkie-talkie / Witcher megascope / Cyberpunk holo-call) where holding PTT while the device is active routes speech privately ONLY to the attuned remote NPC.
6. **Anti-Slop Natural Radiant Banter (`orchestrator.rs`, M75):** Preserves lively ambient chatter (`banter_cooldown_secs: 8`, 20-NPC circle) while eliminating cloned worldview monologues (`AmbientTopicLedger` 15-min dedup), rotating 5 organic scene angles, injecting per-location `[ЗАПРЕТ ПОВТОРОВ]` (last 8 lines), and enforcing single-language RU/EN anti-slop & anti-echo Turn 1/Turn 2 rules.

---

## 6. Software Node Stack & One-Click Launcher Orchestration

### 6.1 Node Topology
| Category | Software Node | Port / Endpoint | Role & Default Status |
|---|---|---|---|
| **LLM (`npc_llm` / `live_llm` / `director_llm`)** | OpenAI-compatible API OR local **Ollama** (`:11434`) | Cloud HTTPS / `127.0.0.1:11434` | 3 independent routing lanes (dialogue/PASM, low-latency Realtime, offline Director/Extractor). |
| **Primary Local TTS (Default)** | **`k2-fsa/OmniVoice`** (`tools/omnivoice_server/server.py`) | **`:17427`** (`/health`, `/synthesize`, `/v1/audio/speech`) | **Production default (`LocalOmniVoice`)**: zero-shot voice cloning from pre-encoded `.pt` prompts, `1.94 GB VRAM`, `~834 ms`, `speed: 1.28`. |
| **Fallback Local TTS** | **XTTS-v2** (`tools/xtts_server/server.py`) | **`:17425`** (`/health`, `/synthesize`) | Optional multilingual local cloner. |
| **Cloud TTS / Realtime** | OpenAI TTS / Realtime Streaming | OpenAI API | Lowest latency when no local GPU is present. |
| **Optional Voice-to-Voice** | **Streaming RVC v2** (`tools/rvc_server/server.py`) | **`:17426`** (`/health`, `/convert_pcm`, `/convert_wav`, `/ws/convert`) | **OFF by default (`RVC_ENABLED=0`)** for OmniVoice (`journal#974` ear-QA showed parity without RVC's `+2.2s` latency). Useful ONLY if wrapping generic Cloud OpenAI Realtime voices. |
| **ASR / PTT** | Whisper / OpenAI STT + Hold-`V` / Gamepad Mic / Android App | Game Plugin / `:17421` | Streams player voice (nearby or private `RemoteNpcLink` channel). |
| **Core Engine** | Rust **`sidecar`** (`core/crates/sidecar`) | WS **`:17420`**, HTTP **`:17421`** | Runs all domain engines, SQLite KG, LifeLoop, and Web Dashboard. |

### 6.2 One-Click Launcher Startup Order (`core/crates/launcher/src/process_manager.rs`)
1. Start **Ollama** (if local LLM selected) and verify model.
2. Start selected **Voice Engine** (`LocalOmniVoice` default → poll `/health` until `ready: true`; or `LocalXttsCuda`).
3. Start optional **RVC v2** (only if `rvc_enabled == true`) → poll `/health`.
4. Start **`sidecar`** LAST with all env vars (`SKYRIM_AI_LANGUAGE`, `TTS_ENGINE`, `OMNIVOICE_URL`, `RVC_ENABLED`, `KG_DB_PATH`, LLM keys).
5. **Zero-Orphan Shutdown:** Attach every child to Windows `KillOnCloseJob` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) and run `taskkill /F /T /PID` before `child.kill()` on `Stop All`.

---

## 7. Universal Game-Archive Voice Extraction & Self-Training Playbook

> Full deep-dive with journal references: [VOICE_SELF_TRAINING_GUIDE.md](VOICE_SELF_TRAINING_GUIDE.md).

Because internet voice repositories rarely contain localized/minor game actors (or ship low-quality models without `.index`), always extract clean studio references directly from the target game's archives:

1. **Unpack Target Game Audio Archives:**
   - Skyrim SE: `.bsa` / `.fuz` (`core/crates/adapter-tts/src/bin/bsa_dataset_extract.rs`).
   - UE5 / S.T.A.L.K.E.R. 2 / Witcher 3 / Cyberpunk: unpack `.pak`/`.bundle` Wwise `.wem` → decode via `vgmstream-cli` to `.wav`.
2. **Apply the M48 Clean-Dialogue Hygiene Filter (`journal#855`, CRITICAL):**
   - **Never sort by longest file!** Longest game audio clips are often bard songs, guitar tunes, tavern singing, megaphone announcements, or screaming sermons that poison voice timbre.
   - **Reject patterns:** `song`, `sing`, `guitar`, `drunk`, `shout`, `scream`, `yell`, `taunt`, `combat`, `hit_`, `death_`, `pain`, `wounded`, `cough`, `breath`, `radio_`, `megaphone`, `grenade`, `blowout`, plus clips `< 3.0s` or `> 15.0s`.
   - **Rank by ideal conversational length (`~6–11s`, target `~8.5s` for OmniVoice).**
3. **Path A — Instant Zero-Shot `OmniVoice` `.pt` Profiles (Recommended First, `tools/omnivoice_server/build_profiles.py`):**
   - Resample best `~8.5s` clean clip per actor to `24 kHz mono PCM16` (max `11.5s`).
   - Run `OmniVoice.create_voice_clone_prompt(ref_audio)` (auto-Whisper `ref_text` + speaker embedding) → save `<actor>.pt` + `data/omnivoice_profiles/manifest.json`.
   - Zero GPU training needed; scales to 100+ actors in minutes.
4. **Path B — Optional Full GPU Fine-Tuning (`RVC v2`, `tools/rvc_trainer/train_rvc.py` + `batch_train.py`):**
   - Collect `3–7 min` (`>= 180s`) clean 48 kHz WAVs per actor → slice to `3.0–3.7s` 48 kHz + 16 kHz copies → extract **RMVPE F0** + **768-dim HuBERT** → fine-tune `SynthesizerTrnMs768NSFsid` + `MultiPeriodDiscriminatorV2` from `pretrained_v2/f0G48k.pth` & `f0D48k.pth` (`150 epochs`, `batch_size=4`, **FP16 AMP**, ~4–8 min/voice on RTX 4060) → build **FAISS IVF-Flat `.index`** (`index_rate=0.75`) → register monotonically (`v1..vN`, non-destructive `_r2` filenames) in `data/rvc_models/manifest.json`.

---

## 8. Universal Game-Bridge Protocol (`ws://127.0.0.1:17420/ws/game`) & Rollout Plan

### Wire Protocol (`core/crates/domain/src/protocol.rs`)
- **Game → Sidecar (`GameEvent`):** `SessionNewGame`, `SessionSave`, `SessionLoad`, `GameTimeAdvanced`, `LocationEntered`, `PlayerUtterance` (optional `artifact_id`), `DialogueStarted`, `DialogueEnded`, `NpcActivated`, `BookOpened`, `PerceptionSnapshot` (`world_pos_meters`, `is_interior`, nearby actors/items/authority), `NpcInventoryUpdated`, `UiMenuStateChanged`, `WorldEventOccurred`, `CombatHit`, `ActorDeath`, `PlayerDied`, `CrimeDetected`, `QuestStageChanged`, `NpcWatchEvent`, `CommandAck`, `RadiantBanterTriggered`, `SocialGossipTick`, `SimulationTick`.
- **Sidecar → Game (`GameCommand`):** `SpeakLine` (3D WAV + subtitle), `NpcSpeakAmbient`, `LookAtActor`, `ApproachActor` (`MovementPace`), `ApproachLocation`, `PickupItem`, `TransferItem`, `OpenNpcInventory`, `CloseGameMenu`, `EquipItem`, `CastSpell`, `RegisterNpcWatch`, `ClearNpcWatch`, `SetAiLease`, `CraftCustomItem`, `RecruitCompanion`, `DismissCompanion`, `DeliverCourierLetter`, `ShowNotification`, `UpdateQuestObjective`.

### Cross-Game Mapping Examples
| Concept | Skyrim SE (SKSE) | S.T.A.L.K.E.R. 2 (UE5) | The Witcher 3 (REDengine) |
|---|---|---|---|
| **Hubs & `SettlementTier`** | Whiterun (`MajorCity`), Riverwood (`RemoteVillage`) | Rostok (`MajorCity`), Zalissya (`RemoteVillage`) | Novigrad (`MajorCity`), White Orchard (`RemoteVillage`) |
| **Async World Messages** | Vanilla Courier + Wax-Seal Note | Encrypted PDA Message | Notice Board / Messenger Letter |
| **`RemoteNpcLink` Artifact** | Attunable Communication Staff | Encrypted Walkie-Talkie / Radio | Attunable Megascope / Xenovox |
| **AI Lease & Watch** | Vanilla AI Package Interceptor + SKSE Watch | A-Life 2.0 / `AAIController` Blackboard Lease | REDengine BehaviorTree / Community Schedule Override |
| **3D Spatial Voice** | XAudio2 3D Emitter + Lip-Sync | UE5 `UAudioComponent` on Skeletal Mesh | Wwise 3D Emitter on Actor Head Bone |

### Recommended 4-Phase Rollout for Any New Game
1. **Phase 1 — Data Pack + Epistemic Core:** Author `world_pack.json` (with `settlement_tier`, roads, factions, NPCs), connect WS client (`SessionSave`/`SessionLoad`, `PerceptionSnapshot` with 3D `world_pos_meters` & `is_interior`, `PlayerUtterance`) → immediately unlocks Save-Branching KG, DailyHop Rumors, 3-Tier Alias Propagation, and M75 Anti-Slop Banter.
2. **Phase 2 — Authentic Voice Stack:** Extract clean `6–11s` actor clips from game archives using Section 7 filter, build `OmniVoice` `.pt` profiles, wire 3D spatial WAV playback + pre-synthesis (`journal#1062`) + Hold-`V` PTT.
3. **Phase 3 — Physical Action Graph & Companions:** Implement `CommandAck` (`INV-3`), AI lease, `ApproachActor`/`TalkToNpc`/`PickupItem`/`TransferItem`, `SocialAuthority` links, and `RecruitCompanion`/`DismissCompanion`.
4. **Phase 4 — Artifacts, Remote-Link & Zero-Hardcode Director:** Wire `OpenNpcInventory`/`NpcInventoryUpdated`, role-gated `CraftCustomItem`, `RemoteNpcLink` private PTT channel, and M76 signal-driven `director_llm` emergent quests.
