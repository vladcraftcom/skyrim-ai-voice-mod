# Standalone Knowledge Graph & Living World — Integration & Reuse Protocol

This document is the **exhaustive protocol** for embedding our game-agnostic, save-versioned **Knowledge Graph (KG)** and **Living World Simulation** engine into any RPG or open-world game — using **Skyrim Special Edition (`1.7.104.0`)** as the verified reference implementation and **S.T.A.L.K.E.R. 2: Heart of Chornobyl (`ZoneVoice`)** as the primary reuse target.

---

## 1. Standalone Architecture Overview (P-1 Hexagonal Core)

Our Knowledge Graph is a **100% game-agnostic Rust module** (`core/crates/domain` + `core/crates/adapter-kg-sqlite`) wrapped by a single zero-dependency native binary (`sidecar.exe`) that loads any game's world topology, factions, NPCs, lore, and quest mappings from a portable JSON **`WorldPack`** (`WORLD_PACK_PATH`).

### Core Architectural Principles & Invariants

| ID | Principle / Invariant | What It Guarantees |
|---|---|---|
| **P-1** | Strict Hexagonal Architecture | `domain` depends only on Rust port traits (`KnowledgeGraphPort`, `LLMPort`, `TTSPort`, `WorldActionMCPPort`, `PropagationPolicyPort`, `SimulationPolicyPort`). Zero game-engine dependencies in core. |
| **Save-DAG** | Branching Graph Versioning | Every game save stores a `commit_id` (UUID). Loading an earlier save (`SessionLoad`) calls `kg.checkout(commit_id)` — rewinding memories, deaths, rumors, and reputations cleanly across timelines. |
| **P-2** | Unified Two-Stage Event Blast Radius | Local, regional, and global events use one `WorldEvent` type with: (1) **Immediate Perception** (`perception_radius_meters`, `perception_channel`, `witnesses`) and (2) **Delayed Propagation** (`WitnessesOnly`, `MaxHops(n)`, `FactionOnly`, `Unbounded`) traveling along `roads` (`travel_hours`) with certainty decay & secondhand distortion. |
| **INV-1** | Zero-Witness Silence | If `witnesses` is empty (`[]`), **0 settlement `blast_radius` edges** and **0 rumor grants** are created. Unseen crimes never leak to guards or other settlements. |
| **P-3** | Read-Time ACL Augmentation | `KnowledgeGraphPort::query_for_npc(commit_id, npc_id, game_time)` filters nodes, edges, rumors (`known_since_game_time <= game_time`), and reputation at read time. LLM agents never see forbidden facts. |
| **INV-2** | 4-Layer Delayed Reputation | Computed dynamically per NPC from their visible ACL subgraph: **Personal** (direct relationship), **Local** (settlement), **Faction** (per faction), and **Global** (worldwide). |
| **INV-3** | Action-Observed World Truth | AI agents never assert physical world facts directly into the KG; they emit `GameCommand`s, and only reactive `GameEvent`s observed from the game engine update world truth. |
| **INV-4** | DAG-Versioned Death Gating | `ActorDeath` / `PlayerDied` mark actors dead in the DAG. Dead NPCs (or a dead player) incur **0 LLM calls**, 0 banter, and 0 ambient speech until an earlier save is loaded. |
| **P-4** | Two-Tier KG Write (`Propose -> Validate -> Commit`) | Conversation Scribe proposes personal memories and clamped relationship drift (`[-0.15, +0.15]` per turn); Gatekeeper enforces scope boundaries so LLMs cannot forge global rumors. |
| **P-5** | Ephemeral Live Perception (`LivePerceptionStore`) | Real-time 1.5s LOS/hearing/distance/weapon/sneak/corpse snapshots live strictly in RAM (**0 SQLite commits**) and drive zero-LLM sensory triggers + proximity scoping. |

---

## 2. Two Ways to Embed the Knowledge Graph

### Mode A (Recommended — Zero Rust Code): Native Sidecar over WebSocket + HTTP REST

Best for Python, C++, C#, Lua/UE4SS, or GDScript game adapters (including **S.T.A.L.K.E.R. 2 `ZoneVoice`**):

1. Build or copy `sidecar.exe`:
   ```powershell
   cargo build --release --manifest-path core/Cargo.toml -p sidecar
   # Output: core/target/release/sidecar.exe
   ```
2. Author your game's `worlds/<your_game>/world_pack.json` (schema in Section 3).
3. Launch `sidecar.exe` with environment variables:
   ```powershell
   $env:WORLD_PACK_PATH = "C:\path\to\worlds\stalker2\world_pack.json"
   $env:KG_DB_PATH      = "C:\path\to\data\stalker2_kg.sqlite"   # optional (in-memory if omitted)
   $env:WS_BIND_ADDR    = "127.0.0.1:17420"                       # default
   $env:DASH_BIND_ADDR  = "127.0.0.1:17421"                       # default
   # Optional: omit OPENAI_API_KEY for 100% Zero-LLM pure KG & Offline World Sim mode
   .\sidecar.exe
   ```
4. Connect your game adapter (or Python bridge like `tools/zv_server.py`) to:
   - **Bidirectional WebSocket IPC:** `ws://127.0.0.1:17420/ws/game`
     - Inbound from game: JSON `Envelope<GameEvent>`
     - Outbound to game: JSON `Envelope<GameCommand>`
   - **HTTP REST Query & Inspection API:** `http://127.0.0.1:17421`
     - `GET /api/graph?commit_id=<uuid>&npc_id=<id>&game_time=<hours>` — Full graph or **per-NPC ACL-filtered subgraph** (exact facts + certainty + distortion + 4-layer reputation for that NPC!).
     - `GET /api/commits` — Save-DAG commit history & current `HEAD`.
     - `GET /api/npcs` — All registered NPCs in current `HEAD`.
     - `POST /api/sim/step` — Advance Zero-LLM offline world simulation + rumor propagation.
     - `GET /api/sim/rumor-waves?event_id=<id>` — Live rumor wave propagation state per settlement.
     - `GET /api/worldview?npc_id=<id>` — Synthesized subjective NPC worldview opinions.
     - `GET /api/dialogues` — Full dialogue traces with actual prompts & active KG nodes.
     - `GET /api/health` — Readiness & active `world_pack` info.
   - **Live Visual Dashboard:** Open `http://127.0.0.1:17421/` in any browser to inspect settlements, NPCs, per-NPC ACL subgraphs, rumor waves, and Save-DAG branches.

### Mode B (Direct Rust Crate Embedding)

If your host application is written in Rust, depend directly on the two standalone crates:

```toml
[dependencies]
domain = { path = "../skyrim-ai-voice-mod/core/crates/domain" }
adapter-kg-sqlite = { path = "../skyrim-ai-voice-mod/core/crates/adapter-kg-sqlite" }
```

Minimal initialization:
```rust
let pack: domain::WorldPack = serde_json::from_str(&std::fs::read_to_string("world_pack.json")?)?;
pack.validate()?;
let kg = adapter_kg_sqlite::SqliteKnowledgeGraph::open("game_kg.sqlite")?
    .with_world_pack(std::sync::Arc::new(pack.clone()));
let head = kg.init_from_world_pack(&pack, 0.0).await?;
let npc_view = kg.query_for_npc(&head, &"stalker_gaffer".into(), 12.0).await?;
```

---

## 3. Portable `WorldPack` JSON Schema

Every game defines its static world topology and cast in a single JSON file validated by `WorldPack::validate()` (`core/crates/domain/src/world_pack.rs`):

```json
{
  "game_id": "stalker2",
  "name": "The Chornobyl Exclusion Zone",
  "version": "1.0.0",
  "locations": [
    {
      "id": "zalissya",
      "name": "Zalissya",
      "tier": "town"
    }
  ],
  "roads": [
    { "from": "zalissya", "to": "rostok", "travel_hours": 6.0 }
  ],
  "factions": [
    {
      "id": "loners",
      "name": "Free Stalkers",
      "internal_spread_hours": 6.0
    }
  ],
  "npcs": [
    {
      "id": "stalker_gaffer",
      "name": "Gaffer",
      "race": "Human",
      "gender": "Male",
      "current_location": "zalissya",
      "factions": ["loners"],
      "traits": ["veteran", "leader"],
      "base_lore": "Unofficial leader of Zalissya.",
      "player_relationship": 0.1,
      "capabilities": ["give_currency", "send_async_message", "look_at", "think_aloud"],
      "backstory": "Survived three Emissions in the Lesser Zone.",
      "motivations": ["Keep Zalissya safe from Ward and bandits"],
      "values_and_taboos": ["Never betray a fellow stalker"],
      "speech_style": "Gruff, short sentences, Zone slang",
      "social_links": [
        { "target_npc_id": "stalker_hamster", "relation": "rival_trader", "trust": 0.35 }
      ],
      "knowledge_boundaries": ["Does not know classified SIRCAA lab secrets"],
      "quest_archetypes": ["missing_scout", "mutant_lair"],
      "birthsign": null
    }
  ],
  "global_lore": [
    {
      "id": "lore_emissions",
      "kind": "lore",
      "label": "Zone Emissions",
      "summary": "Periodic lethal psi-energy storms sweeping the Zone.",
      "game_time": 0.0,
      "metadata": {}
    }
  ],
  "supported_tools": ["give_currency", "send_async_message", "look_at", "think_aloud"],
  "quest_mappings": [
    {
      "quest_id": "MQ_ZalissyaDefense",
      "stage": 100,
      "event_kind": "settlement_saved",
      "summary_template": "Skif defended {location} from the Monolith assault.",
      "origin_location_id": "zalissya",
      "propagation_radius": { "kind": "max_hops", "hops": 2 },
      "involved_factions": ["loners", "monolith"],
      "reputation_delta": 35.0,
      "significance": 0.95
    }
  ]
}
```

### Validation Rules (`WorldPack::validate()`)
- `game_id` must be non-empty.
- Every `road.from` and `road.to` must reference an existing `location.id`, with `travel_hours >= 0.0`.
- Every `npc.current_location` must reference an existing `location.id`.
- Every `quest_mapping.origin_location_id` (if present) must reference an existing `location.id`.
- `birthsign` is optional (`Option<String>`, `#[serde(default)]`) — used in Elder Scrolls games, omitted/`null` in others.

---

## 4. WebSocket Wire Protocol (`Envelope<GameEvent>` / `Envelope<GameCommand>`)

Every message on `ws://127.0.0.1:17420/ws/game` uses a uniform envelope (`core/crates/domain/src/protocol.rs`):

```json
{
  "id": "550e8400-e29b-41d4-a716-446655440000",
  "ts_game": 24.5,
  "body": {
    "type": "<snake_case_variant>",
    "payload": { ... }
  }
}
```

---

## 5. Skyrim SE Reference Implementation — Complete Collected Game Events Catalog

In Skyrim SE `1.7.104.0`, the SKSE C++ adapter (`plugin/src/`) extracts static world data once (`tools/extract_skyrim_world_pack.mjs` -> 1,030 NPCs across 32 settlements from `Skyrim.esm`, `Dawnguard.esm`, `HearthFires.esm`, `Dragonborn.esm`) and streams live runtime events from 4 C++ components:

1. **`main.cpp` (`SKSE::SerializationInterface` & `MessagingInterface`)** — Save/Load/NewGame/Revert lifecycle.
2. **`WorldEventListener.cpp` (`RE::ScriptEventSourceHolder`)** — 6 native Skyrim event sinks (`TESHitEvent`, `TESDeathEvent`, `TESCombatEvent`, `TESQuestStageEvent`, `TESContainerChangedEvent`, `TESCellFullyLoadedEvent`) paired with **`WitnessResolver.cpp`** (physical Raycast LOS + wall-attenuated hearing + `RequestDetectionLevel`).
3. **`PerceptionPoller.cpp` (`SKSE::GetTaskInterface` @ 1500ms)** — Ephemeral per-NPC live sensory snapshot (`LivePerceptionStore`).
4. **`DialogueListener.cpp` (`TESActivateEvent`, `MenuOpenCloseEvent`)** — NPC activation, dialogue pre-warming, player utterances, and in-game Cost Control Menu.

### Complete Table of All 18 Inbound `GameEvent` Types

| `GameEvent` (`body.type`) | Skyrim Source Hook | KG / Sidecar Effect | Mandatory for KG-Only? |
|---|---|---|---|
| `session_new_game` | `MessagingInterface::kNewGame` | Initializes fresh root `CommitId` from `WorldPack`, clears `LivePerceptionStore`. | **Yes** |
| `session_save` | `SerializationInterface::OnSaveGame` | Creates named save commit in SQLite DAG; returns `save_commit_ack { commit_id }` to persist in co-save. | **Yes** |
| `session_load` | `OnLoadGame` / `kPostLoadGame` | Calls `kg.checkout(commit_id)` (or clean fork if unknown save), clears `LivePerceptionStore`, arms AI Life Loop. | **Yes** |
| `world_event_occurred` | Generic / Scripted / Offline Sim | Records arbitrary `WorldEvent` with full P-2 Blast Radius, witnesses (INV-1), and faction tags; checks reputation escalation. | **Yes** |
| `combat_hit` | `TESHitEvent` & `TESCombatEvent` (2s debounce) | If bystanders witnessed: `MaxHops(0)` local event. If zero bystanders: `WitnessesOnly` (only victim knows, INV-1). | **Yes** |
| `actor_death` | `TESDeathEvent` (5s dedup, non-player) | Records `actor_death` (`MaxHops(1)`, `-35` rep if player killer) + `GraphDelta::MarkActorDead` (INV-4 hard AI gate). | **Yes** |
| `player_died` | `TESDeathEvent` (victim == player) | Commits `GraphDelta::MarkPlayerDead` (INV-4): pauses all AI calls until `session_load`. | **Yes** |
| `crime_detected` | `TESContainerChangedEvent` (owned container) | `DetectionOnly` witnesses (INV-1: 0 witnesses = silent theft), `MaxHops(0)`, `-25` rep, fires Layer-1 sensory trigger. | **Yes** |
| `quest_stage_changed` | `TESQuestStageEvent` | Resolves via `WorldPack.quest_mappings` (or fallback `MaxHops(2)`), records `WorldEvent`, checks escalation. | **Yes** |
| `location_entered` | `TESCellFullyLoadedEvent` | Materializes deferred offline aftermaths (`MaterializeAftermath`) + triggers lazy worldview synthesis. | **Yes** |
| `game_time_advanced` | Calendar / Sleep / Fast-Travel / Sim | Propagates all witnessed `WorldEvent`s along `roads` (`travel_hours`) & `factions` -> new `AclGrant`s. | **Yes** |
| `perception_snapshot` | `PerceptionPoller` (every 1.5s) | Updates RAM-only `LivePerceptionStore` (0 KG commits, P-5), runs Zero-LLM Sensory Trigger Engine, feeds proximity circle. | Recommended |
| `npc_activated` / `dialogue_started` | `TESActivateEvent` / `MenuOpenCloseEvent` | Auto-registers unknown NPC into KG if missing, pre-warms per-NPC ACL subgraph & eligible tools. | If using Sidecar LLM |
| `player_utterance` | Voice ASR / Chat UI | Runs PASM bounded agentic dialogue turn + P-4 Scribe/Gatekeeper memory commit + dispatches `GameCommand`s. | If using Sidecar LLM |
| `radiant_banter_triggered` | Proximity / AI Life Loop | Runs 2-NPC dialogue over their private ACL subgraphs + exchanges 1 gossip item between them. | Optional |
| `social_gossip_tick` | Offline Sim Timer | Zero-LLM gossip transfer along `social_links` inside same settlement. | Optional |
| `simulation_tick` | Offline Sim Timer | Zero-LLM A-Life 3.0 off-screen event + procedural quest + deferred aftermath generation. | Optional |
| `command_ack` / `player_consent_result` / `set_llm_model` / `request_ai_cost_menu` | `GameCommandExecutor` / In-Game UI | Closes execution feedback loop (INV-3) and in-game model/cost UI. | Optional |

### Outbound `GameCommand` Types (Sidecar -> Game)

When the Sidecar processes events or AI turns, it pushes `GameCommand`s back over WebSocket:
- **Save Sync:** `save_commit_ack` (`commit_id`, `save_name`)
- **Speech:** `npc_speak` (addressed reply), `npc_speak_ambient` (unaddressed 3D spatial self-talk)
- **World Simulation:** `materialize_aftermath` (spawns raiders/wreckage on cell entry), `spawn_courier_note` (Skyrim courier / STALKER PDA message / GTA SMS)
- **Physical Actions & UI:** `execute_world_action`, `look_at`, `transfer_currency`, `request_player_consent`, `spawn_actor`, `spawn_item`, `load_save`, `show_notification`, `console_notice`, `show_ai_cost_menu`

### Concrete JSON Examples

#### 1. Recording a Witnessed vs. Silent Event (`world_event_occurred`)
```json
{
  "id": "a1b2c3d4-0001-4000-8000-000000000001",
  "ts_game": 14.5,
  "body": {
    "type": "world_event_occurred",
    "payload": {
      "id": "ev_emission_zalissya_01",
      "event_kind": "emission_survived",
      "actor_id": "player",
      "location_id": "zalissya",
      "game_time": 14.5,
      "summary": "Skif dragged two wounded loners into the Zalissya shelter seconds before an Emission hit.",
      "significance": 0.9,
      "perception_radius_meters": 45.0,
      "perception_channel": "sight",
      "propagation_radius": { "kind": "max_hops", "hops": 2 },
      "reputation_delta": 25.0,
      "witnesses": ["stalker_gaffer", "stalker_warlock"],
      "involved_factions": ["loners"]
    }
  }
}
```
> **INV-1 Rule:** Set `"witnesses": []` for an unseen theft/assassination — the KG will store the event node for auditability, attach **0 `blast_radius` edges**, grant **0 ACLs**, and leave reputation untouched (`0.0`).

#### 2. Advancing Game Time to Propagate Rumors (`game_time_advanced`)
```json
{
  "id": "a1b2c3d4-0002-4000-8000-000000000002",
  "ts_game": 24.0,
  "body": {
    "type": "game_time_advanced",
    "payload": { "new_game_time_hours": 24.0 }
  }
}
```

#### 3. Querying What a Specific NPC Knows (HTTP REST — Zero LLM)
```http
GET http://127.0.0.1:17421/api/graph?npc_id=stalker_barkeep&game_time=24.0
```
Returns:
- `nodes`: ONLY the facts, events, lore, and opinions this NPC is allowed to know at `t=24.0h` (with `certainty` and `distortion_note` if heard secondhand!).
- `edges`: `road`, `member_of`, `located_in`, `blast_radius`, `social_link`.
- `reputation`: `{ personal, local, factions: { ... }, global }` computed strictly from this NPC's visible subgraph (INV-2).

---

## 6. S.T.A.L.K.E.R. 2 (`ZoneVoice`) Integration Blueprint

Because `ZoneVoice` already has a Python server (`tools/zv_server.py`) and an in-game UE4SS / Lua bridge, **Mode A (Native Sidecar)** requires **zero Rust changes**:

### Step 1: Create `worlds/stalker2/world_pack.json`
Define the Zone's hub topology, roads (in in-game travel hours), factions, and key NPCs:
- **Locations:** `zalissya`, `slag_heap`, `rostok`, `malachite`, `chemical_plant`, `zaton_sultansk`, `zaton_shevchenko`, `yaniv`, `pripyat`, `cordon_rookie_village`, `wild_island`.
- **Roads:** Connect adjacent hubs (`zalissya <-> slag_heap: 4h`, `slag_heap <-> rostok: 6h`, `rostok <-> yaniv: 8h`, `rostok <-> malachite: 5h`, etc.).
- **Factions:** `loners`, `ward`, `spark`, `duty`, `freedom`, `bandits`, `monolith`, `noontide`, `mercenaries`, `ipsf`.
- **NPCs:** Populate named traders/leaders (`stalker_gaffer`, `stalker_warlock`, `stalker_hamster`, `stalker_barkeep`, `stalker_siderovich`, `stalker_richter`, `stalker_scar`, etc.) with `current_location`, `factions`, `traits`, `backstory`, `motivations`, and `social_links`.

### Step 2: Launch `sidecar.exe` Alongside `tools/zv_server.py`
```powershell
$env:WORLD_PACK_PATH = "C:\path\to\worlds\stalker2\world_pack.json"
$env:KG_DB_PATH      = "C:\path\to\data\stalker2_kg.sqlite"
# Leave OPENAI_API_KEY unset if ZoneVoice uses its own LLM/TTS pipeline!
.\sidecar.exe
```

### Step 3: Wire `tools/zv_server.py` to the Sidecar (2-Way Bridge)
1. **Maintain a persistent WebSocket client** to `ws://127.0.0.1:17420/ws/game` (using `websockets` or `aiohttp`).
2. **Forward Zone Events from UE4SS/Lua -> `GameEvent`:**
   - **Save / Load:** `session_save` (store returned `commit_id` in ZoneVoice save metadata) & `session_load` (rewinds KG to exact save branch).
   - **Combat & Kills:** `combat_hit` and `actor_death` (pass visible nearby stalker IDs as `witnesses`; empty `[]` for stealth sniper kill -> INV-1!).
   - **Player Death:** `player_died` (INV-4 pauses AI until reload).
   - **Zone-Specific World Events (`world_event_occurred`):**
     - Emission / Blowout (`event_kind: "emission"`, `Unbounded`)
     - Mutant Pack Attack (`event_kind: "mutant_raid"`, `MaxHops(1)`)
     - Faction Skirmish (`event_kind: "faction_skirmish"`, `MaxHops(2)`, `involved_factions: ["ward", "spark"]`)
     - Rare Artifact Recovery (`event_kind: "artifact_found"`, `MaxHops(1)`)
     - Stash Looted / Theft (`crime_detected`, `DetectionOnly` witnesses)
   - **Hub Entry & Time:** `location_entered` when Skif enters a hub; `game_time_advanced` periodically or after sleep/fast-travel.
   - **Live Awareness (Optional):** `perception_snapshot` every 1.5–2.0s with nearby stalkers' distance, LOS, weapon drawn, and combat state.
3. **Inject Per-NPC Knowledge into `ZoneVoice` Prompts:**
   - Right before `ZoneVoice` calls its own LLM for an NPC reply, call:
     ```python
     resp = await http.get(
         "http://127.0.0.1:17421/api/graph",
         params={"npc_id": npc_id, "game_time": current_game_hours},
     )
     subgraph = resp.json()
     ```
   - Inject `subgraph["nodes"]` (filtered facts + secondhand `distortion_note` + `certainty`) and `subgraph["reputation"]` (`personal`, `local`, `factions`, `global`) directly into the NPC's system prompt.
   - **Result:** Stalkers in Rostok will organically hear about Skif's deeds in Zalissya 6 in-game hours later with realistic rumor distortion, dead stalkers stay dead until reload, unseen stealth kills never leak, and every save file has its own branched timeline!
4. **Consume Outbound `GameCommand`s:**
   - Map `spawn_courier_note` -> **In-Game PDA Message** to Skif!
   - Map `npc_speak_ambient` -> **3D Spatial Stalker Bark / Campfire Comment**!
   - Map `materialize_aftermath` -> **A-Life Encounter / Aftermath Spawn** when entering a hub!

---

## 7. Verification Checklist for Any New Game Adapter

Before shipping a new game's KG integration, verify these 5 invariants:
1. **Schema:** `WorldPack::validate()` passes with 0 errors and `sidecar.exe` boots in `< 200ms`.
2. **INV-1 (Zero-Witness):** Emit a crime/kill with `witnesses: []`, advance `game_time` by `+48h`, and verify `GET /api/graph?npc_id=<other_npc>` does **NOT** contain the event and reputation delta is `0.0`.
3. **P-2 (Delayed Rumors):** Emit a witnessed event at Hub A (`MaxHops(2)`), check Hub B at `t=0` (NOT known), advance time past `road.travel_hours`, check Hub B again (known with `certainty < 1.0`).
4. **Save-DAG Rollback:** Save (`commit_1`), kill an NPC (`commit_2`), send `session_load(commit_1)` -> verify NPC is alive again and `commit_2` death event is gone.
5. **Zero-Skyrim Leakage:** Verify all escalation summaries and graph nodes reference your `WorldPack.name` and contain zero foreign game strings.
