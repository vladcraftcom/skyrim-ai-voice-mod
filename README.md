# Skyrim AI Voice Mod (Skyrim SE Adapter for Living World AI Framework)

> **Powered by [`codefather-labs/living-world-framework`](https://github.com/codefather-labs/living-world-framework)** — all game-agnostic AI core crates (`domain`, `world-sim`, `consequence-engine`, `adapter-*`, `sidecar`, `living-world-launcher`) are consumed directly as upstream Cargo dependencies with zero duplicated core logic.

## Architecture (Thin Skyrim SE Adapter)

- **`plugin/`** — C++20 SKSE64 / CommonLibSSE-NG native DLL (`SkyrimAIVoiceMod.dll`) bridging Skyrim SE to the framework's canonical WebSocket protocol (`ws://127.0.0.1:17420/ws/game`, 36 `GameEvent` ↔ 50 `GameCommand`).
- **`worlds/skyrim/`** — Complete Skyrim data packs loaded dynamically by the upstream framework:
  - `world_pack.json` (1,031 NPCs, 32 settlements, roads, factions)
  - `persona_pack.json` (41 flagship Skyrim NPCs + RU voice overrides + crafting roles)
  - `glossary.json` (42 Tamriel/Skyrim locations + 100 RU phonetic repair rules)
  - `skyrim-map.svg` (authentic Skyrim topographic map backdrop)
- **`core/crates/`** — Only 5 thin Skyrim-specific crates:
  - `skyrim-sidecar` (`sidecar.exe`) — sets `worlds/skyrim/*` defaults and runs `sidecar::run_sidecar()` from upstream `living-world-framework`.
  - `skyrim-launcher` (`skyrim-ai-launcher.exe`) — runs `living_world_launcher::run_launcher()`.
  - `skyrim-tools` (`bsa_dataset_extract`, `generate_quest_esp`) — Bethesda BSA v105 / `.fuz` / `.xwm` extractor & ESL quest-slot `.esp` generator.
  - `installer` (`skyrim-ai-installer`, `Uninstall_SkyrimAIVoiceMod`) — Windows installer.
  - `mcp-skyrim-dev` — Skyrim dev MCP bridge.

## Build & Verify

```bash
cargo check --manifest-path core/Cargo.toml --workspace --tests
cargo test  --manifest-path core/Cargo.toml --workspace
cargo build --manifest-path core/Cargo.toml --release --bin sidecar --bin skyrim-ai-launcher
```
