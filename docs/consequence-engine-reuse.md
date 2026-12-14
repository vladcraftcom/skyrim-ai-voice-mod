# Standalone Consequence & Agent Directive Orchestrator Reuse Protocol (`consequence-engine`)

> **Crate:** `core/crates/consequence-engine`  
> **Coupling Guarantee:** **ZERO** Cargo dependencies on `domain`, `world-sim`, `adapter-kg-sqlite`, `adapter-transport-ws`, or any game-specific code.  
> **Normal Dependencies:** `async-trait`, `serde`, `serde_json`, `thiserror`, `uuid` only (verified via `cargo tree -p consequence-engine --edges normal`).

---

## 1. Architecture Overview

`consequence-engine` is a standalone Hexagonal (Ports & Adapters) AI Consequence & Agent Directive Orchestrator designed to drop unchanged into **Skyrim SE**, **S.T.A.L.K.E.R. 2 (UE5)**, or any RPG with a Knowledge Graph and a Game Event Stream.

```text
InboundWorldSignal (from world-sim / game / A-Life)
        │
        ▼
┌──────────────────────────────────────────────────────────┐
│            consequence-engine :: ConsequenceDirector     │
│  - Policy gate (enabled, min_significance, cooldown, cap)│
│  - Optional LLM Director (DirectorLlmPort) + Catalog     │
│  - Zero KG / Zero Game-Stream coupling                   │
└───────────┬─────────────────┬────────────────┬───────────┘
            │                 │                │
            ▼                 ▼                ▼
  KnowledgeAdapterPort  GameStreamAdapterPort  DirectorTelemetryPort
  (read context +       (DeliverContract,      (director:signal_evaluated,
   commit write intents) SpawnCustomArtifact,   director:consequence_committed,
                         NotifyPlayer,          director:directives_dispatched)
                         AgentReactionDirective)
```

---

## 2. Exact Port Contracts (`core/crates/consequence-engine/src/ports.rs`)

### 2.1 `KnowledgeAdapterPort`
Bridges `consequence-engine` to any Knowledge Graph implementation (SQLite Save-DAG in Skyrim, Zone KG in S.T.A.L.K.E.R. 2, etc.):

```rust
#[async_trait]
pub trait KnowledgeAdapterPort: Send + Sync {
    async fn fetch_context(
        &self,
        location_id: &str,
        primary_actor_id: Option<&str>,
    ) -> EngineResult<KnowledgeSnapshot>;

    async fn commit_intents(
        &self,
        consequence_id: &str,
        summary: &str,
        game_time_hours: f64,
        intents: &[KnowledgeWriteIntent],
    ) -> EngineResult<String>;
}
```

### 2.2 `GameStreamAdapterPort`
Dispatches game-agnostic directives (`DeliverContract`, `SpawnCustomArtifact`, `NotifyPlayer`, `AgentReactionDirective`) into the host game engine:

```rust
#[async_trait]
pub trait GameStreamAdapterPort: Send + Sync {
    async fn dispatch_directives(
        &self,
        directives: &[GameDirective],
        game_time_hours: f64,
    ) -> EngineResult<usize>;
}
```

### 2.3 `DirectorLlmPort`
Optional LLM synthesis for bespoke on-the-fly consequences. Use `NoopDirectorLlm` for strict 0-LLM deterministic operation:

```rust
#[async_trait]
pub trait DirectorLlmPort: Send + Sync {
    async fn synthesize_consequence(
        &self,
        signal: &InboundWorldSignal,
        snapshot: &KnowledgeSnapshot,
        fallback_archetype_id: &str,
    ) -> EngineResult<Option<LlmConsequenceDraft>>;
}
```

### 2.4 `DirectorTelemetryPort`
Structured observability callbacks:

```rust
#[async_trait]
pub trait DirectorTelemetryPort: Send + Sync {
    async fn emit(&self, event_name: &str, payload: serde_json::Value);
}
```

---

## 3. Drop-In S.T.A.L.K.E.R. 2 (UE5) Integration Recipe

1. **Add dependency** in your S.T.A.L.K.E.R. 2 sidecar `Cargo.toml`:
   ```toml
   [dependencies]
   consequence-engine = { path = "../skyrim-ai-voice-mod/core/crates/consequence-engine" }
   ```
2. **Select the built-in Zone catalog** (or load a custom JSON `ConsequenceCatalog`):
   ```rust
   let catalog = consequence_engine::catalog_for_game("stalker2");
   ```
3. **Implement your 2 host adapters:**
   - `ZoneKgAdapter` (`impl KnowledgeAdapterPort`): reads local stalkers/factions in `zalissya` / `slag_heap` / `rostok` and writes `SettlementAftermath`, `ActorMemoryFact`, `ActorRelationshipDelta` into your Zone KG.
   - `Ue5GameStreamAdapter` (`impl GameStreamAdapterPort`): translates:
     - `GameDirective::DeliverContract` -> PDA Broadcast message + Quest entry.
     - `GameDirective::SpawnCustomArtifact` -> UE5 `SpawnActor` of `base_archetype_id` with custom name & stat multiplier.
     - `GameDirective::NotifyPlayer` -> PDA / HUD notification.
     - `GameDirective::AgentReactionDirective` -> A-Life / local NPC agent prompt injection.
4. **Construct `ConsequenceDirector`:**
   ```rust
   let director = ConsequenceDirector::new(
       catalog,
       Arc::new(ZoneKgAdapter::new(zone_kg)),
       Arc::new(Ue5GameStreamAdapter::new(ue5_bridge)),
       Arc::new(OpenAiDirectorLlm::new(llm)), // or NoopDirectorLlm
       Arc::new(NoopDirectorTelemetry),
       ConsequencePolicy {
           enabled: true,
           use_llm: true,
           min_significance: 0.70,
           cooldown_secs: 60,
           max_per_session: 20,
       },
   );
   ```
5. **Feed Zone events** as `InboundWorldSignal` into `director.evaluate_signal(&signal, None, None, false).await`.

---

## 4. Reference Skyrim Implementation
See `core/crates/adapter-transport-ws/src/director_adapters.rs` for the complete production reference implementation (`SkyrimKgConsequenceAdapter`, `SkyrimGameStreamAdapter`, `SkyrimLlmDirectorAdapter`, `SkyrimTelemetryAdapter`).
