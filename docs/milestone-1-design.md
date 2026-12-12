# Milestone 1 — Детальный технический дизайн

> Связанные записи: `journal#2`–`journal#17`  
> Карты: **Mind Map #1**, **Mind Map #2**

---

## 1. Структура Cargo Workspace (`core/`)

```
core/
├── Cargo.toml                        # Workspace root
└── crates/
    ├── domain/                       # ZERO external engine/DB/HTTP deps (serde, uuid, thiserror, async-trait)
    │   └── src/
    │       ├── model/                # EntityId, NpcProfile, Location, Faction, WorldEvent, MemorySummary
    │       ├── protocol/             # GameEvent (inbound), GameCommand (outbound), SaveLifecycle
    │       ├── ports/                # KnowledgeGraphPort, PropagationPolicyPort, ASRPort, LLMPort,
    │       │                         # TTSPort, LipSyncPort, VisionPort, WorldActionMCPPort, TransportPort
    │       ├── world_pack.rs         # Portable WorldPack schema (locations, roads, factions, npc lore, tools)
    │       ├── rumor.rs              # Event-driven RumorPropagator (Dijkstra/wave propagation on game_time)
    │       └── orchestrator.rs       # AgentOrchestrator (ASR pre-warm, group/radiant, interact, drift/summary)
    ├── adapter-kg-sqlite/            # Bundled rusqlite: DAG commits per save + per-NPC ACL + FTS5
    ├── adapter-llm/                  # OpenAI-compatible HTTP client (llama.cpp/Ollama/cloud) + MockLLM
    ├── adapter-asr/                  # ASRPort mock/stub (ready for whisper-rs in M2)
    ├── adapter-tts/                  # TTSPort voice-profile resolver + mock/stub (ready for ElevenLabs/XTTS)
    ├── adapter-mcp-world/            # WorldActionMCPPort (full catalog from journal#10 + policy validator)
    ├── adapter-transport-ws/         # WebSocket IPC server (axum/tokio-tungstenite) for GameAdapterPort
    ├── adapter-dashboard-web/        # Embedded Multitool-style SPA + REST/SSE API (axum)
    ├── adapter-sim-headless/         # Headless game simulator for automated E2E tests without Skyrim
    └── sidecar/                      # Single native binary wiring all adapters + env-gated debug router
worlds/
└── skyrim/
    └── world_pack.json               # Starter Skyrim topology (Helgen, Riverwood, Whiterun, Falkreath, Riften, Windhelm, Solitude + roads + factions + Ralof/Hadvar/Alvor/Balgruuf/etc.)
```

---

## 2. Схема Knowledge Graph (SQLite: DAG-версионирование + Per-NPC ACL)

### 2.1. Git-подобное DAG-версионирование (`1 сейв = 1 commit_id`)
- `commits(commit_id TEXT PRIMARY KEY, parent_id TEXT, save_label TEXT, game_time REAL, created_at TEXT)`
- `commit_deltas(id INTEGER PRIMARY KEY, commit_id TEXT NOT NULL, op_type TEXT NOT NULL, payload_json TEXT NOT NULL)`
  - `op_type`: `UPSERT_NODE`, `UPSERT_EDGE`, `GRANT_ACL`, `UPDATE_NPC_TRAIT`, `ADD_MEMORY_SUMMARY`, `ADVANCE_RUMOR`
- **Материализация / переключение ветки (`checkout(commit_id)`):**
  - Идём по цепочке `parent_id` от корня (World Pack) до `commit_id`, применяем дельты поверх in-memory / materialized индекса (с опциональными периодическими снапшотами для мгновенного переключения).
  - При `OnSave` — создаём/фиксируем `commit_id` с `save_label` и возвращаем его в `SkyrimSKSEAdapter`, который записывает 36-байтовый UUID прямо в `.skse` co-save.
  - При `OnLoad(commit_id)` — переключаем `HEAD` на `commit_id`. Ветка другого сохранения остаётся нетронутой и полностью доступной в дашборде!

### 2.2. Модель Per-NPC ACL (видимость знаний)
Каждый факт/событие хранится один раз как `Node(kind=Event|Quest|MemorySummary)`. Видимость управляется таблицей/рёбрами ACL:
- `Scope`:
  - `Npc(npc_id)` — свидетель или участник (`certainty = 1.0`)
  - `Location(location_id)` — новость дошла до поселения (`certainty` зависит от числа хопов)
  - `Faction(faction_id)` — новость дошла по каналам фракции
  - `Global` — общеизвестный базовый лор мира
- `query_for_npc(commit_id, npc_id)` возвращает строго объединение узлов, где есть `GRANT_ACL` для:
  1. `Npc(npc_id)`
  2. `Location(npc.current_location)`
  3. `Faction(f)` для всех `f ∈ npc.factions`
  4. `Global`
- **Инвариант анти-всезнания:** если событие произошло в Вайтране и волна слухов ещё не дошла до Рифтена, `query_for_npc(head, riften_guard)` возвращает **0** записей об этом событии.

---

## 3. Протокол WebSocket IPC (`SkyrimSKSEAdapter ↔ Rust sidecar`)

Локальный WebSocket: `ws://127.0.0.1:17420/ws/game` (JSON envelope `{ "id": "uuid", "type": "...", "ts_game": 12.5, "payload": { ... } }`).

**Inbound (`Game → Core`):**
- `session_new_game { game_id: "skyrim", world_pack: "skyrim" }` → Core создаёт root `commit_id`
- `session_save { save_name }` → Core возвращает `save_commit_ack { commit_id }` (SKSE пишет в co-save)
- `session_load { commit_id, save_name }` → Core переключает `HEAD` на `commit_id`
- `dialogue_started { npc_id, npc_name, location_id, scene_context }` → запускает **ASR pre-warming**
- `npc_activated { npc_id, npc_name, location_id, nearby_npcs }`
- `world_event { event_kind, actor_id, location_id, witnesses: [npc_id], significance, summary }`
- `game_time_advanced { new_game_time_hours }` → запускает тик `RumorPropagator`
- `player_utterance { npc_id, text, mode: "speech" | "interact" }` → запускает `AgentOrchestrator`

**Outbound (`Core → Game`):**
- `save_commit_ack { commit_id }`
- `npc_speak { npc_id, text, audio_path?, duration_ms, voice_profile }`
- `execute_world_action { request_id, npc_id, tool_name, args }` (из `WorldActionMCPPort`)
- `console_notice { text }` (для отладки в консоли Skyrim)

---

## 4. Multitool-style Web Dashboard (`adapter-dashboard-web`)

Поднимается в том же бинарнике на `http://127.0.0.1:17421/`:
- **API:**
  - `GET /api/commits` — дерево версий/сейвов (DAG)
  - `GET /api/graph?commit_id=...&view_as_npc=...` — узлы и рёбра графа (полный мир или строго ACL-подграф выбранного NPC!)
  - `GET /api/journal?commit_id=...` — хронологический журнал `GameEvent`, волн слухов, диалогов и MCP-вызовов
  - `GET /api/pipeline/status` — текущее состояние пайплайна и активных превормов
  - `GET /api/events/stream` — SSE-поток обновлений в реальном времени
- **UI (встроенная статика без сборки Node у игрока):**
  - Интерактивный canvas-граф (стиль Multitool: цветовая кодировка типов узлов, подсветка волн слухов, селектор **«Глазами NPC X»**).
  - Переключатель **Версии / Сейва** (DAG-дерево веток).
  - Вкладка **Журнал событий** и вкладка **Симулятор / Тест-чат** (можно отправить реплику NPC или сдвинуть игровое время прямо из дашборда).

---

## 5. План верификации и Planned Callbacks (для Debug Pipeline)

> **Важно:** в Planning Pipeline мы только *планируем* callbacks и debug router; реализация и инструментация выполняются строго в Debug Pipeline.

- **Env-gated Debug Router** (`MULTITOOL_DEBUG_MODE=1`, `MULTITOOL_STEP_DEBUG=0` default-off, bearer auth):
  - `GET /debug/status` — текущее состояние шага, активный `commit_id`, очередь событий
  - `POST /debug/approve` — продолжить с breakpoint'а (при `MULTITOOL_STEP_DEBUG=1`)
- **Planned Callbacks** (отправляются на `MULTITOOL_CALLBACK_URL` в интеграционных тестах и live debug-прогонах):
  1. `kg:commit_created` — при создании/ветвлении коммита графа
  2. `rumor:propagated` — при достижении волной слуха новой локации/фракции
  3. `pipeline:prewarm_ready` — когда контекст NPC и список MCP-ручек прогреты во время ASR
  4. `mcp:action_dispatched` — когда NPC-агент вызвал MCP-ручку мира и она прошла валидацию
  5. `ws:game_event_received` — при получении реального события от `SkyrimSKSEAdapter` (включая `OnSave`/`OnLoad` с `commit_id`)
