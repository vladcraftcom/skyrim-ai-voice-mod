# Master Architecture, Mechanics & Porting Guide (Skyrim AI Pipeline → S.T.A.L.K.E.R. 2)

> **Audience:** Engineering agents & developers porting the full AI NPC, Epistemic Knowledge Graph, Multi-Agent Action Graph, WorldSim, Artifact, and Voice Pipeline from `skyrim-ai-voice-mod` into **S.T.A.L.K.E.R. 2 (UE5)** or any other open-world RPG.
> **Repository:** `skyrim-ai-voice-mod` (Rust workspace in `core/`, Skyrim SKSE C++ game adapter in `plugin/`, deep-dive specs in `docs/`).

---

## 1. Executive Architecture: Strict Hexagonal Split (`P-1`)

The entire AI engine is a **100% game-agnostic Rust workspace** (`core/Cargo.toml`) communicating with the game engine over a single **bidirectional JSON WebSocket bridge** (`ws://127.0.0.1:17420/ws/game`) plus an HTTP/WebSocket **Control Dashboard & Dev API** (`http://127.0.0.1:17421`).

```
┌────────────────────────────────────────────────────────────────────────────┐
│ GAME ENGINE PLUGIN (Game-Specific Thin Adapter)                            │
│  Skyrim SE: plugin/ (SKSE64 C++)   |   S.T.A.L.K.E.R. 2: UE5 C++/Lua Mod  │
│  - Emits GameEvent (perception, speech, save/load, deaths, watch, UI)      │
│  - Executes GameCommand (approach, speak_3d, transfer, craft, recruit...)  │
│  - Returns CommandAck (closed-loop world truth, INV-3)                     │
└──────────────────────────▲──────────────────────────┬──────────────────────┘
                           │ GameCommand (JSON WS)    │ GameEvent (JSON WS)
                           │                          ▼
┌────────────────────────────────────────────────────────────────────────────┐
│ RUST SIDECAR (`core/crates/sidecar`, `adapter-transport-ws`,               │
│               `adapter-dashboard-web`)                                     │
│  ┌──────────────────────────────────────────────────────────────────────┐  │
│  │ `core/crates/domain` (100% Game-Agnostic Core)                       │  │
│  │  • AgentOrchestrator (dialogue, banter, worldview, tool loop, PASM)  │  │
│  │  • ActionGraphRunner + ActionGraphGuardrails (durable DAG plans)     │  │
│  │  • AcquaintanceStore (INV-1 zero name leak, 3-tier alias spread)     │  │
│  │  • ArtifactCatalog + CraftCustomItem + RemoteNpcLink                 │  │
│  │  • SocialAuthority (2-layer interpersonal + faction authority)       │  │
│  │  • LivePerceptionStore (ephemeral 3D sight/hearing/inventory)        │  │
│  │  • AmbientTopicLedger (15-min cell event dedup + 8-line anti-slop)   │  │
│  │  • DialogueStateMachine + EpistemicTag + MemoryGatekeeper            │  │
│  │  • PromptTemplateEngine + Personas + LanguageTracker + TokenBudget   │  │
│  └──────────────────────────────────────────────────────────────────────┘  │
│  ┌─────────────────────┐  ┌──────────────────────┐  ┌───────────────────┐  │
│  │ `adapter-kg-sqlite` │  │ `world-sim` +        │  │ `adapter-llm`     │  │
│  │ Save-branching DAG  │  │ `consequence-engine` │  │ `adapter-asr`     │  │
│  │ + FTS5 + SQLite     │  │ Daily hop rumors,    │  │ `adapter-tts`     │  │
│  │ tables (acquaint.,  │  │ BlastRadius,         │  │ `adapter-mcp-     │  │
│  │ artifacts, plans)   │  │ quest_lifecycle      │  │  world`           │  │
│  └─────────────────────┘  └──────────────────────┘  └───────────────────┘  │
└────────────────────────────────────────────────────────────────────────────┘
```

### Workspace Crates (`core/Cargo.toml`)
| Crate | Responsibility | Game-Specific? |
|---|---|---|
| `core/crates/domain` | All core models, traits (`ports.rs`), orchestrator, Action Graph, PASM, Acquaintance, Artifacts, Authority, Perception, Epistemic/Memory/Prompts, Protocol (`GameEvent` / `GameCommand`). | **No (100% portable)** (only `personas.rs` / `world_pack.rs` contain swap-out Skyrim seed data) |
| `core/crates/adapter-kg-sqlite` | SQLite persistence: Save-branching Commit DAG, ACL-filtered KG nodes/edges, FTS5 search, `npc_acquaintances`, `action_pipelines`, `ai_artifacts`, `audit_log`. | **No (100% portable)** |
| `core/crates/world-sim` | Settlement/road graph (`WorldPack`), `DailyHopPropagator` (1 hop/in-game day), `BlastRadius` rumor waves, regional reputation, offline simulation ticks. | **No (100% portable)** |
| `core/crates/consequence-engine` | Standalone reactive consequence orchestrator, seeded rumors, delayed world reactions, async messages (courier letters / PDA messages). | **No (100% portable)** |
| `core/crates/adapter-llm` | OpenAI-compatible & Ollama LLM adapters, dual-speed routing (`npc_llm`, `live_llm`, `director_llm`), tool calling, structured JSON contracts. | **No (100% portable)** |
| `core/crates/adapter-asr` | Whisper / OpenAI STT + Push-to-Talk audio capture (`Hold V` / DualSense mic / Android companion). | **No (100% portable)** |
| `core/crates/adapter-tts` | Local GPU OmniVoice zero-shot cloning (124+ profiles), XTTS-v2, RVC v2 voice conversion, OpenAI TTS, WAV pre-synthesis. | **No (100% portable)** |
| `core/crates/adapter-mcp-world` | In-process tool executor exposing `plan_action`, `execute_action_pipeline`, `inspect_item_catalog`, `inspect_my_inventory`, `open_npc_inventory`, `scan_nearby_actors`, `scan_nearby_items`, `record_protagonist_introduction`, `offer_dynamic_quest`, etc. | **No (100% portable)** |
| `core/crates/adapter-transport-ws` | WebSocket server (`17420`), live `ActionExecutionPort` bridge to game, LifeLoop background scheduler, artifact runtime router, seeded rumor evaluator, debug/dev HTTP handlers. | **95% portable** (thin Skyrim item/form fallback mapping can be abstracted via `WorldPack`) |
| `core/crates/adapter-dashboard-web` | Web dashboard (`17421`) with live KG map highlighting, actor inspector, cost control, life-loop config, chat & audio debug. | **95% portable** (swap map image/coordinates for Zone map) |
| `core/crates/sidecar` | Main binary wiring all adapters from `.env` + `world_pack.json`. | **Thin wiring** |

---

## 2. Core Architectural Invariants (Non-Negotiable)

1. **`P-1` Hexagonal Isolation:** `domain` NEVER imports engine IDs or game-specific structs. All IDs are opaque strings (`EntityId`), distances are in meters, time is in `game_time_hours: f64`.
2. **`INV-1` Zero-Witness Silence & Epistemic Isolation:**
   - An NPC ONLY knows what they directly witnessed, were told in dialogue, or learned through delayed rumor propagation (`BlastRadius`).
   - **Zero default save-name leak:** The player's save-file name is NEVER injected into NPC prompts unless that specific NPC learned an alias via `DirectIntroduction`, `Overheard` (10m 3D eavesdropping), or `Rumor` (deed-driven BlastRadius).
3. **`INV-2` Delayed Multi-Layered Reputation:** Personal opinion (`relationship_score`), faction standing, and regional reputation propagate over in-game time along settlement roads — never instant global flips.
4. **`INV-3` Action-Observed World Truth:** Every physical command (`ApproachActor`, `PickupItem`, `TransferItem`, `CraftCustomItem`, `RecruitCompanion`, `OpenNpcInventory`) is **closed-loop**: the game executes it and returns `CommandAck` (or `NpcInventoryUpdated`) before the AI treats the world state as changed.
5. **`INV-4` Universal Actor Mortality:** Dead NPCs are permanently gated out of dialogue, handoffs, banter, and rumors as living speakers.
6. **Full NPC Agency (`journal#1141`):** PASM validation gates reject ONLY objective mechanical/contract errors (unknown IDs, invalid catalog template, unauthorized crafting role, ping-pong loops) — NEVER force a downstream NPC to obey an upstream NPC's request.

---

## 3. All Graphs & Data Structures

### 3.1 Epistemic Knowledge Graph (Save-Branching Commit DAG + ACLs)
- **Files:** `core/crates/domain/src/model.rs`, `core/crates/domain/src/memory.rs`, `core/crates/domain/src/consolidation.rs`, `core/crates/adapter-kg-sqlite/src/lib.rs`
- **Deep Dive:** [knowledge-graph-integration-guide.md](knowledge-graph-integration-guide.md)
- **How it works:**
  - Every `SessionSave` creates a `CommitId` snapshot node in a Git-like commit DAG; `SessionLoad` rewinds the active `head_commit_id` to that save's exact branch so reloading an earlier save never leaks future memories.
  - Every fact (`KnowledgeNode`) has an **ACL (`known_by` / `VisibilityScope`)**, `FactKind` (`PersonalFact`, `WorldEvent`, `Rumor`, `Gossip`, `Worldview`), provenance (`source_actor`, `confidence`, `created_at_game_hours`), and FTS5 full-text index.
  - **Two-Tier Memory Extractor (`Propose → Validate → Commit`):** `LlmMemoryExtractor` proposes facts & relationship deltas (`MAX_TURN_RELATIONSHIP_DELTA`); `MemoryGatekeeper` validates anti-hallucination constraints before committing to KG.
  - **Memory Consolidation (`consolidation.rs`):** Periodically promotes repeated episodic memories within `DEFAULT_CONSOLIDATION_WINDOW_HOURS` into stable beliefs/worldview nodes.

### 3.2 Settlement Road Graph & BlastRadius Rumor Propagation
- **Files:** `core/crates/world-sim/`, `core/crates/domain/src/rumor.rs`, `core/crates/domain/src/world_pack.rs`
- **Deep Dive:** [consequence-engine-reuse.md](consequence-engine-reuse.md)
- **How it works:**
  - `WorldPack` defines settlements (with `SettlementTier`: `RemoteVillage`, `Town`, `MajorCity`, `Stronghold`), connecting roads/edges, factions, and NPC roster.
  - **Daily In-Game Cron (`DailyHopPropagator`):** Advances rumors **1 road hop per in-game day** based on `BlastRadius` (`WitnessesOnly`, `MaxHops(n)`, `RegionWide`, `Global`), degrading fidelity/adding provenance along the way.
  - **Seeded Honeypot Rumors (`seed_rumor`):** Players or NPCs can deliberately plant bait rumors that propagate across the graph.
  - **M76 Architectural Principle (`journal#1246` — IMPORTANT FOR S.T.A.L.K.E.R. 2!):** Do **NOT** hardcode antagonist/responder lookup tables! Use semantic signal flags (`is_bait`, `signal_tags`) on propagated rumors so `director_llm` dynamically decides WHO responds, HOW they react, and WHAT emergent quest/encounter spawns.

### 3.3 Epistemic Acquaintance & 3-Tier Alias Propagation Graph (M71 + M73)
- **Files:** `core/crates/domain/src/acquaintance.rs`, `core/crates/adapter-kg-sqlite/src/lib.rs` (`npc_acquaintances` table)
- **Deep Dive:** [epistemic-acquaintance-spec.md](epistemic-acquaintance-spec.md)
- **How it works:**
  - Tracks per-NPC `NpcAcquaintanceRecord`: `known_alias`, `alias_source` (`DirectIntroduction` | `Overheard` | `Rumor`), `has_direct_interaction`, `heard_rumor_aliases: Vec<RumoredAlias>`, `conflicting_aliases: Vec<String>`, and 6-tier `SocialStanceTier` (`Hostile`, `Wary`, `Stranger`, `Acquaintance`, `Trusted`, `Confidant`).
  - **Tier 1 (Direct + 10m 3D Eavesdropping):** When the player introduces themselves to NPC A (`record_protagonist_introduction` or regex extraction):
    - NPC A records `DirectIntroduction` + `has_direct_interaction = true` + private KG `direct_introduction` fact.
    - Nearby NPCs within `HEARING_RADIUS_METERS = 10.0m` (using live 3D `world_pos_meters`) record `Overheard` while **staying `Stranger`** (`has_direct_interaction = false`) + private KG `overheard_conversation` fact (so they know they merely overheard the name and haven't met the player).
  - **Tier 2 (Settlement-Tier Local Gating):** `introduction_propagation_policy(tier, is_notable)` — in a `RemoteVillage` (e.g. Riverwood / Rookie Village), an unknown newcomer's name spreads locally (`MaxHops(0)`); in a `MajorCity` (e.g. Whiterun / Rostok), a nobody's intro stays `WitnessesOnly`.
  - **Tier 3 (Deed-Driven BlastRadius & Multi-Alias Isolation):** Notable deeds stamp the locally known alias (`stamp_local_alias_in_summary`) onto the propagating rumor. Different aliases from different hubs **NEVER auto-collapse** into one identity — they are stored separately in `heard_rumor_aliases` (and if the player personally gives a second name to the same NPC, `conflicting_aliases` flags the lie!).

### 3.4 Multi-Agent Action Graph Engine & PASM (M51, M59–M64, M66, M68–M70, M72)
- **Files:** `core/crates/domain/src/action_graph.rs`, `core/crates/domain/src/behavior_protocols.rs`, `core/crates/domain/src/orchestrator.rs`, `core/crates/adapter-transport-ws/src/lib.rs`
- **Deep Dive:** [action-graph-framework-spec.md](action-graph-framework-spec.md)
- **How it works:**
  - **Progressive Disclosure:** NPCs do NOT carry the giant Action Graph manual in their base prompt. When an NPC decides to act physically or delegate, they call `plan_action(goal)` → receives `ACTION_GRAPH_PASM_MANUAL`, live `SocialAuthority` assessment, and current `nearby_actors`/`nearby_items` with **true 3D caller-relative distances (`world_pos_meters`)**.
  - **Execution:** NPC submits a structured DAG via `execute_action_pipeline`:
    - `ActionKind` primitives: `ApproachActor`, `ApproachLocation`, `WaitForArrival`, `TalkToNpc`, `SpeakAmbient`, `PickupItem`, `TransferItem`, `CraftCustomItem`, `OpenNpcInventory`, `RecruitCompanion`, `DismissCompanion`, `EquipItem`, `CastSpell`, `WaitSeconds`, `EvaluateCondition`.
    - **Durable SQLite Persistence (`action_pipelines`):** Every node transition checkpoints `$last_outcome`, `blackboard`, and `metadata` to SQLite so multi-step plans survive interruptions.
    - **Control-Flow vs World Payload Separation (`journal#1125`):**
      - `next_responsible`: Pure actor ID for handoff chaining (e.g., Commander → Guard → Technician). Max cascade depth `DEFAULT_MAX_CASCADE_DEPTH`, ping-pong detector `is_handoff_ping_pong`.
      - `metadata`: Free-form JSON world payload ONLY (items, locations, `crafted_artifacts`, human-readable descriptions for non-visual NPCs).
    - **Strict PASM Validation Gates:**
      1. `validate_action_pipeline_known_ids`: Every actor/item RefID in steps, `next_responsible`, and `metadata` MUST exist in live perception or owned inventory (zero hallucinated IDs).
      2. `validate_action_pipeline_craft_steps`: Only authorized `CraftingRole` NPCs may craft from `ArtifactCatalog`, and only valid template IDs.
      3. Role-aware exit self-check on `next_responsible: null` (`journal#1142`).
      4. `expected_artifact` obligation gate (binding when `DirectSuperior`/`InstitutionalSuperior`, optional for `CommercialPeer`/`Peer` per M68 `SocialAuthority`).
    - **Physical Reachability Gate (M70):** `ApproachActor` validates same-interior-cell or `<= 30m` exterior reachability; `TransferItem` enforces `<= 5m` proximity (`target_unreachable`).
    - **Full Pre-Synthesis Before Playback (`journal#1062`):** Multi-turn `TalkToNpc` / banter dialogues pre-synthesize ALL turns to WAV before starting 3D audio playback (and lookahead-synthesize while the NPC walks via `ApproachActor`), eliminating awkward 5-second silences mid-conversation.

---

## 4. All Pipelines & Subsystems

### 4.1 Dialogue & Turn Orchestration Pipeline (`orchestrator.rs`)
1. **Input:** `PlayerUtterance` (from Hold-`V` PTT, DualSense mic, Android companion, or Remote-Link Staff) or `NpcActivated`.
2. **Pre-Reply Grounding:**
   - Fresh KG query (ACL-filtered to this NPC + FTS5 query).
   - `LivePerceptionStore` snapshot (seen actors, 3D distances, nearby ground items, `my_inventory`, `open_ui_menus`).
   - `AcquaintanceStore` lookup (known alias or `Stranger` — never save name!).
   - `EpistemicTag` classifier (`epistemic.rs`): tags player speech (`Claim`, `Command`, `Threat`, `Rumor`, `SelfIntroduction`, `Question`, `Trade`, etc.).
3. **Single-Language Prompt Assembly (`prompt_engine.rs`, `language.rs`):**
   - Entire system prompt is rendered in the active game language (`ru` or `en`), including `ANTI_FOURTH_WALL_AND_NATURAL_SPEECH_DIRECTIVE` and rule #5 (`ZERO HALLUCINATION / HONEST IN-WORLD IGNORANCE`).
4. **Agentic Tool Loop (PASM):**
   - Tools available on demand: `scan_nearby_actors`, `scan_nearby_items`, `inspect_my_inventory`, `inspect_item_catalog`, `open_npc_inventory`, `plan_action`, `execute_action_pipeline`, `record_protagonist_introduction`, `offer_dynamic_quest`, `verify_claim_with_npc`.
5. **Post-Reply:**
   - Pre-synthesized 3D TTS playback (`SpeakLine`).
   - Async `MemoryExtractor` (`Propose → Validate → Commit`) + `AcquaintanceStore` update.

### 4.2 Two-Layer Social Authority (`authority.rs`, M68)
- **Deep Dive:** [social-authority-spec.md](social-authority-spec.md)
- Resolves `AuthorityRelation` (`DirectSuperior`, `InstitutionalSuperior`, `CommercialPeer`, `Peer`, `Subordinate`) from two live game layers:
  1. Direct interpersonal links (`ActorAuthorityLink`: e.g. Boss/Employee, Commander/Subordinate).
  2. Faction hierarchy (`ActorFactionEntry`: governing/ruling faction rank vs vendor/independent flag).
- Exposed inside `plan_action` so NPCs know whether an upstream order is binding or negotiable.

### 4.3 Catalog-Driven AI Artifact Framework & Attunable Remote-Link Devices (`artifacts.rs`, M65–M67)
- **Deep Dive:** [ai-artifact-framework-spec.md](ai-artifact-framework-spec.md)
- **How it works:**
  - `ArtifactCatalog` defines game-agnostic templates (`ItemTemplateCategory`, `ItemQualityTier`, `ArtifactTriggerKind`, `ArtifactEffectKind`).
  - Authorized craft NPCs (`CraftingRole`: e.g., Mage/Blacksmith in Skyrim → Technician/Scientist in S.T.A.L.K.E.R. 2) inspect the catalog via `inspect_item_catalog`, verify player-delivered components via `open_npc_inventory` + `NpcInventoryUpdated` (`INV-3`) + `inspect_my_inventory`, and craft via `CraftCustomItem` inside an Action Graph.
  - **Attunable Remote-Link (`RemoteNpcLink`):** An item (Skyrim staff → S.T.A.L.K.E.R. 2 **Encrypted Walkie-Talkie / PDA Radio**) that attunes to a target NPC and lets the player hold PTT while the device is active/drawn to route voice **privately** ONLY to that remote NPC across the map (zero nearby eavesdropping).

### 4.4 Universal Any-NPC Companion / Follower System (M72)
- **Deep Dive:** [companion-follower-spec.md](companion-follower-spec.md)
- Action-Graph-only `RecruitCompanion` (`combat_ally: bool`) & `DismissCompanion`.
- Respects full NPC agency & trust/lore gating; sets ally faction/team on recruit and cleanly restores vanilla AI schedule/smart-terrain on dismissal.

### 4.5 Anti-Slop Natural Radiant Banter & Cell-Wide Topic Deduplication (`AmbientTopicLedger`, M75)
- **Files:** `core/crates/domain/src/orchestrator.rs` (`AmbientTopicLedger`, `synthesize_worldview_for_npc`, `handle_radiant_banter`)
- **How it works:**
  - **Zero Cloned Monologues:** `AmbientTopicLedger::claim_spoken_event(location_id, event_id, now_ms)` enforces a 15-minute (`AMBIENT_EVENT_DEDUP_MS = 900_000`) per-location lock so at most **1 NPC** speaks aloud about any given `WorldEvent`; others silently update their KG (`ambient:monologue_deduplicated`).
  - **5 Rotating Organic Scene Angles:** Replaces robotic `"Greet X casually"` with rotating natural openers (everyday craft/prices/weather, personal friction/debt, local gossip/irony, mid-thought dry humor, or a fresh unspoken event).
  - **Per-Location Anti-Repetition Ring Buffer:** Stores the last 8 spoken banter lines per settlement and injects `[ЗАПРЕТ ПОВТОРОВ]` / `ANTI-REPETITION` into prompts, paired with a strict Turn 1 & Turn 2 cliché/echo ban.
  - **Lively Cadence:** Designed to stay snappy (`banter_cooldown_secs: 8`, `economy_circle_max_npcs: 20`, `economy_circle_radius_m: 60.0`) without quality degradation.

### 4.6 Voice & 3D Spatial Audio Pipeline
- **Deep Dive:** [docker-voice-nodes.md](docker-voice-nodes.md)
- Supports local GPU **OmniVoice** (zero-shot voice cloning from extracted game voice lines), **XTTS-v2**, **RVC v2**, and **OpenAI TTS**.
- Serialized 3D audio queue (`SpeakLine` / `NpcSpeakAmbient`) with lip-sync / positional emitter attachment on the game side.
- PC Push-to-Talk (`Hold V` + DualSense Mic) and Android Companion App (`mobile/android/`).

---

## 5. Game Bridge Contract (`domain/src/protocol.rs`)

Any new game adapter (such as **S.T.A.L.K.E.R. 2 UE5**) ONLY needs to implement this JSON WebSocket contract (`ws://127.0.0.1:17420/ws/game`):

### Inbound Events (`Game → Sidecar`, `GameEvent`)
- **Session Lifecycle:** `SessionNewGame`, `SessionSave`, `SessionLoad`, `GameTimeAdvanced`, `LocationEntered`
- **Player & Dialogue:** `PlayerUtterance` (with optional `artifact_id` for Remote-Link private channel), `DialogueStarted`, `DialogueEnded`, `NpcActivated`, `BookOpened` (or PDA note read), `PlayerConsentResult`
- **Live Sensory & UI:** `PerceptionSnapshot` (`location_id`, `is_interior`, `observations: Vec<NpcLiveAwareness>` with 3D `world_pos_meters`, nearby actors, nearby items, authority links), `NpcInventoryUpdated`, `UiMenuStateChanged`
- **World & Combat:** `WorldEventOccurred`, `CombatHit`, `ActorDeath`, `PlayerDied`, `CrimeDetected`, `QuestStageChanged`
- **Action Graph Watch Callbacks (M60):** `NpcWatchEvent` (`PathComplete`, `Blocked`, `CombatStarted`, `PlayerActivated`, `ItemChanged`, `Arrived`) + `CommandAck` (`request_id`, `command`, `success`, `detail`, `data`)
- **Autonomous Life:** `RadiantBanterTriggered`, `SocialGossipTick`, `SimulationTick`

### Outbound Commands (`Sidecar → Game`, `GameCommand`)
- **Speech & Audio:** `SpeakLine` (3D WAV path + subtitle + actor_id), `NpcSpeakAmbient`, `LookAtActor`
- **Physical Action Graph Execution:** `ApproachActor` (with `MovementPace` + reachability check), `ApproachLocation`, `PickupItem`, `TransferItem`, `OpenNpcInventory`, `CloseGameMenu`, `EquipItem`, `CastSpell`
- **AI Lease & Watch:** `RegisterNpcWatch`, `ClearNpcWatch`, `SetAiLease` (pause/restore vanilla BehaviorTree/AI Package)
- **Artifacts & Companions:** `CraftCustomItem` / `SpawnCustomItem`, `RecruitCompanion` (`combat_ally`), `DismissCompanion`
- **World & UI:** `DeliverCourierLetter` (→ PDA message in S.T.A.L.K.E.R. 2), `ShowNotification`, `UpdateQuestObjective`

---

## 6. S.T.A.L.K.E.R. 2 (UE5) Porting Checklist

1. **Zero-Change Reuse (~90% of codebase):** Point `sidecar` at a new `stalker2_world_pack.json` (Zone hubs: Lesser Zone / Zalissya, Garbage / Slag Heap, Rostok, Zaton, Yaniv, Pripyat; factions: Loners, Duty, Freedom, Ward, Spark, Monolith, Bandits) and Zone `NpcPersonaCard`s.
2. **UE5 Game Plugin (replaces `plugin/` SKSE C++):**
   - WebSocket client connecting to `ws://127.0.0.1:17420/ws/game`.
   - Save/Load hooks → `SessionSave` / `SessionLoad`.
   - Periodic 3D sphere poller → `PerceptionSnapshot` (`world_pos_meters`, interior flag, nearby items, faction/squad authority).
   - A-Life 2.0 / `AAIController` lease + `UPathFollowingComponent` watch callbacks → `CommandAck` & `NpcWatchEvent`.
   - `UAudioComponent` 3D spatial WAV playback attached to NPC skeletal mesh.
   - PDA / Trade widget hooks → `OpenNpcInventory`, `NpcInventoryUpdated`, `UiMenuStateChanged`, `CloseGameMenu`.
   - Walkie-Talkie / Radio item hook → `RemoteNpcLink` private PTT routing.
3. **Deep-Dive Specs in `docs/`:**
   - [product-capabilities-index.md](product-capabilities-index.md) — Full subsystem matrix
   - [architecture-spec.md](architecture-spec.md) — Crate boundaries & ports
   - [knowledge-graph-integration-guide.md](knowledge-graph-integration-guide.md) — DAG KG, ACLs, FTS5
   - [action-graph-framework-spec.md](action-graph-framework-spec.md) — Action Graph, PASM, Reachability, UI Menu MCP
   - [ai-artifact-framework-spec.md](ai-artifact-framework-spec.md) — Catalog-Driven Artifacts & RemoteNpcLink
   - [epistemic-acquaintance-spec.md](epistemic-acquaintance-spec.md) — 3-Tier Alias Propagation & Social Stance
   - [social-authority-spec.md](social-authority-spec.md) — Two-Layer Social Authority
   - [companion-follower-spec.md](companion-follower-spec.md) — Universal Any-NPC Companion System
   - [consequence-engine-reuse.md](consequence-engine-reuse.md) — WorldSim & Consequence Engine (with Zone example)
   - [docker-voice-nodes.md](docker-voice-nodes.md) — OmniVoice / RVC / XTTS voice stack
