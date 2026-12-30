# Living World AI Framework

A **100% game-agnostic, multi-engine AI NPC, Epistemic Knowledge Graph, Multi-Agent Action Graph, WorldSim, Artifact & Authentic Voice Framework** extracted from `skyrim-ai-voice-mod` and structured for drop-in reuse across any open-world RPG or immersive sim (*S.T.A.L.K.E.R. 2 / UE5*, *The Witcher 3 / REDengine*, *Cyberpunk 2077*, *Fallout*, *Skyrim SE*, or custom Unity/Unreal/Godot games).

## Core Promise: One Shared Ubiquitous Language Across Every Game
Every game integration reuses not only the mechanics, but the **exact same canonical names** for every graph, node, entity, Port trait, and WebSocket message:
- **Graphs & Ledgers:** `KnowledgeGraphPort` (Save-Branching Commit DAG + ACLs + FTS5), `ActionGraphPlan` (durable SQLite DAG), `WorldPack` (settlements + roads + `DailyHopPropagator`), `AcquaintanceStore` (3-tier alias propagation), `AmbientTopicLedger` (15-min event dedup + 8-line anti-slop ring buffer).
- **Nodes & Entities:** `CommitRecord`, `KnowledgeNode`, `ActionNode`, `ActionKind`, `NpcProfile`, `NpcAcquaintanceRecord`, `NpcAuthoritySnapshot`, `ArtifactInstance`, `NpcLiveAwareness`.
- **Wire Protocol (`ws://127.0.0.1:17420/ws/game`):** 36 canonical `GameEvent` variants (`Game → AI Core`) and 50 canonical `GameCommand` variants (`AI Core → Game`).

## Layered Repository Architecture

```
living-world-framework/
├── 01-contracts/           # Language-agnostic JSON Schemas (Envelope, GameEvent, GameCommand, WorldPack...) + Invariants + HTTP/Debug API
├── 02-ai-core/             # Standalone compilable Rust Cargo workspace (Hexagonal Core + Adapters + Sidecar + Launcher)
├── 03-game-adapter-sdk/    # Engine-agnostic C++20 header-only In-Game Layer SDK + UE5/REDengine stubs + headless-game-sim.mjs
├── 04-voice-nodes/         # Portable Docker + Python voice microservices (OmniVoice :8789, XTTS-v2 :17425, optional RVC v2 :17426, Trainer)
├── 05-mobile-companion/    # Game-agnostic Android companion app (SSE live feed, KG WebView, PTT STT, Neural TTS worker)
├── scripts/                # Portable native voice setup, RVC manifest scanner & stack startup scripts
├── worlds/                 # Reference WorldPack fixture (`world_pack.json`) for standalone tests
├── docs/                   # Complete architecture, porting, voice self-training, harness-bridge & subsystem specs
├── ARCHITECTURE.md         # Layer boundaries, dependency rules & data flow
└── .env.example            # Template environment configuration matching sidecar env vars 1:1 (zero secrets)
```

## Quick Start (Standalone Core Verification)

```bash
# 1. Verify the standalone Rust AI Core compiles & passes domain tests
cargo check --manifest-path 02-ai-core/Cargo.toml --workspace
cargo test  --manifest-path 02-ai-core/Cargo.toml -p domain

# 2. Start local authentic voice cloning (OmniVoice CUDA — default, 1.94 GB VRAM, RVC off by default)
# See 04-voice-nodes/ and docs/VOICE_SELF_TRAINING_GUIDE.md

# 3. Connect any game plugin implementing 03-game-adapter-sdk/ to ws://127.0.0.1:17420/ws/game
```

## Extracting as a Standalone Git Repository
This directory is 100% self-contained. To publish it as its own Git repository:
```bash
git subtree split --prefix=living-world-framework -b standalone-framework
# or copy living-world-framework/ to a new folder and run `git init`
```
