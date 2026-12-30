# Architecture & Layer Boundaries (`living-world-framework`)

## Strict 4-Layer Separation (`P-1` Hexagonal Architecture)

```
┌────────────────────────────────────────────────────────────────────────────┐
│ LAYER 3 — IN-GAME ADAPTER LAYER (`03-game-adapter-sdk/`)                   │
│  Engine-agnostic C++20 interfaces (implemented per game: SKSE / UE5 / RED) │
│  • IGameBridgeClient    • IPerceptionPoller      • IActionExecutor         │
│  • INpcWatchManager     • IAiLeaseController     • ISpatialAudioPlayer     │
│  • IArtifactRuntimeTracker                       • IPttVoiceListener       │
└──────────────────────────▲──────────────────────────┬──────────────────────┘
                           │ GameCommand (50)         │ GameEvent (36)
                           │ `01-contracts/*.schema.json` (JSON over WS)
┌──────────────────────────┴──────────────────────────▼──────────────────────┐
│ LAYER 2 — AI CORE & ORCHESTRATION (`02-ai-core/`)                          │
│  • `domain` (100% pure Rust: 20 Port traits, Orchestrator, ActionGraph,    │
│    PASM, AcquaintanceStore, SocialAuthority, ArtifactCatalog,              │
│    AmbientTopicLedger, LivePerceptionStore, EpistemicTag, MemoryGatekeeper)│
│  • `world-sim` (DailyHopPropagator, BlastRadius, Offline Life Sim)         │
│  • `consequence-engine` (Signal-driven M76 zero-hardcode Director)         │
│  • `adapter-kg-sqlite` (Save-branching Commit DAG, ACLs, FTS5, SQLite)     │
│  • `adapter-llm` / `adapter-asr` / `adapter-tts` / `adapter-mcp-world`     │
│  • `adapter-transport-ws` / `adapter-dashboard-web` / `sidecar` / `launcher`│
└────────────────────────────────────┬───────────────────────────────────────┘
                                     │ HTTP / WS (localhost or LAN Docker)
┌────────────────────────────────────▼───────────────────────────────────────┐
│ LAYER 4 — PORTABLE VOICE & GENAI NODES (`04-voice-nodes/`)                 │
│  • `omnivoice_server` (:8789, Primary Local Zero-Shot TTS, 1.94 GB VRAM)   │
│  • `xtts_server` (:17425, Fallback Local Multilingual TTS)                 │
│  • `rvc_server` (:17426, Optional Streaming RVC v2, OFF by default)        │
│  • `rvc_trainer` (48kHz RMVPE + HuBERT + FAISS .index batch self-trainer)  │
└────────────────────────────────────────────────────────────────────────────┘
```

### Layer 5 — Optional Mobile Companion (`05-mobile-companion/android/`)
Game-agnostic Android companion app (SSE live feed, Knowledge Graph WebView, Push-to-Talk STT, screen-off foreground Neural TTS worker).

## Dependency Direction Rules
1. `01-contracts/` has **zero dependencies** — it is the single source of truth for wire schemas and invariants.
2. `02-ai-core/crates/domain` depends on **zero concrete adapters and zero game engines** (`P-1`). All external I/O goes through its 20 `Port` traits (`ports.rs` + module ports).
3. `03-game-adapter-sdk/` depends **only on C++20 STL + `nlohmann/json`** (header-only) — zero Skyrim, SKSE, UE5, or REDengine headers.
4. `04-voice-nodes/` communicates strictly over HTTP/WS and reads only standard `data/` manifests (`omnivoice_profiles/manifest.json`, `rvc_models/manifest.json`, `training_datasets/`).
