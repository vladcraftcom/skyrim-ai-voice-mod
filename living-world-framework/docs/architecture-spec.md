# Архитектурная спецификация — Портативная гексагональная платформа AI NPC

> Актуально на: 2026-12-12  
> Связанные записи журнала: `journal#2`–`journal#14`  
> Карты: **Mind Map #1** (*Hexagonal AI NPC Voice & World Architecture*), **Mind Map #2** (*Adopted AI NPC Features Catalog*)

---

## 1. Главный принцип (`P-1`, `journal#4`)

**Строгая гексагональная архитектура (Ports & Adapters):**
- **Domain Core** зависит **только** от абстрактных портов (`trait` в Rust) и не имеет ни одной прямой зависимости на конкретный игровой движок, ASR, LLM, TTS, СУБД графа, транспорт или набор игровых команд.
- Любой внешний компонент — заменяемый адаптер. Подмена реализации (или замена на мок/headless-симулятор в тестах) выполняется исключительно реализацией соответствующего порта без изменения доменной логики.
- **Переносимость между играми:** один Domain Core обслуживает Skyrim (SKSE64), а в будущем — S.T.A.L.K.E.R., GTA и другие игры через замену `GameAdapterPort` + декларативного **World Pack**.

---

## 2. Технологический стек (`journal#5`)

- **Domain Core + Sidecar:** **Rust** (один нативный `.exe` без Python/venv/pip/Docker у конечного игрока).
- **Встроенное хранилище графа:** embedded SQLite (`rusqlite` bundled) — единый файл/БД без внешних серверов.
- **Game Adapter (Skyrim):** тонкий C++23 SKSE64-плагин (`CommonLibSSE-NG v20.0.0`), общающийся с Rust sidecar по IPC (`TransportPort`).

---

## 3. Каталог портов и сменных адаптеров

| Порт | Направление | Контракт / Ответственность | Адаптеры (текущие / будущие) |
|---|---|---|---|
| **`GameAdapterPort`** | Inbound / Outbound | Нормализованные `GameEvent` из игры, отправка `GameCommand` в игру, загрузка World Pack, lifecycle сохранений (`OnNewGame`, `OnSave`, `OnLoad`) | `SkyrimSKSEAdapter`, `HeadlessSimAdapter` (тесты), будущие `StalkerAdapter`, `GTAAdapter` |
| **`TransportPort`** | Infra | Двусторонний IPC между игрой и Rust sidecar | `WebSocketTransport`, `NamedPipeTransport`, `InMemoryTransport` |
| **`KnowledgeGraphPort`** | Outbound | Персистентный граф сущностей/событий, **per-NPC ACL**, **DAG-версионирование по сохранениям** | `SqliteGraphAdapter`, `InMemoryGraphAdapter` |
| **`PropagationPolicyPort`** | Domain/Policy | Правила и скорости распространения слухов по графу локаций/дорог/фракций + искажения | `GraphDistancePropagator`, `InstantPropagator` |
| **`AudioInputPort`** | Inbound | Захват аудио с микрофона игрока (VAD / push-to-talk) | `CpalAudioAdapter`, `MockAudioAdapter` |
| **`ASRPort`** | Outbound | Аудио → текст + язык + тайминги | `WhisperRsAdapter` (локальный), `MockASRAdapter` |
| **`LLMPort`** | Outbound | Генерация реплики и tool calls по контексту NPC | `OpenAICompatibleAdapter` (`llama.cpp` / Ollama / OpenRouter / cloud), `MockLLMAdapter` |
| **`TTSPort`** | Outbound | Текст + голосовой профиль NPC → аудио (+ фонемы/длительность), опционально voice cloning | `ElevenLabsAdapter` (POC), локальные `Piper`/`XTTS`/`Kokoro`, `MockTTSAdapter` |
| **`LipSyncPort`** | Outbound | Аудио/фонемы → данные анимации рта под целевую игру | `JawDurationAdapter` (MVP), `FaceFXLipAdapter` |
| **`VisionPort`** | Outbound (opt) | Скриншот сцены → мультимодальный контекст для LLM | `ScreenCaptureVisionAdapter`, `NoopVisionAdapter` |
| **`WorldActionMCPPort`** | Outbound | Семантические MCP-ручки мира → валидация прав/лора → `GameCommand` | Per-game MCP-адаптер поверх `GameAdapterPort` |
| **`DashboardPort`** | Inbound | Локальный веб-интерфейс наблюдаемости (встроен в sidecar бинарник) | `WebDashboardAdapter` (`axum` + встроенная статика) |

---

## 4. Ключевые подсистемы Domain Core

### 4.1. Permissioned Knowledge Graph + DAG-версионирование (`journal#2`, `journal#3`)
- **Сущности:** `NPC`, `Player`, `Location`, `Faction`, `Event`, `Quest`, `Item`, `MemorySummary`.
- **Per-NPC ACL (никакого «коллективного разума»):**
  - Каждый факт/событие хранится один раз, а доступ управляется записями видимости (`npc_id`, `location_id`, `faction_id`, `global`) с метаданными (`known_since_game_time`, `certainty`, `distortion`).
  - Запрос контекста для NPC `X` возвращает строго его разрешённый подграф (свидетель/участник + дошедшие до его локации/фракции слухи + его базовый лор и личные отношения).
- **Git-подобное DAG-версионирование (`1 сохранение = 1 версия графа`):**
  - Каждое изменение состояния мира создаёт коммит `(commit_id, parent_commit_id, game_time, delta)`.
  - `OnNewGame` → новый корневой `commit_id` от базового World Pack.
  - `OnSave` → адаптер сохраняет активный `commit_id` в метаданных сейва (в Skyrim — через `SKSE::SerializationInterface` в `.skse` co-save).
  - `OnLoad(commit_id)` → Domain Core переключает `HEAD` графа на ветку этого сохранения. Загрузка старого сейва и уход по другой ветке не конфликтуют с другими сохранениями.

### 4.2. Event-Driven распространение слухов (`journal#2`)
- В World Pack каждой игры описан граф локаций (столицы, тракты, деревни/глубинки, фракционные каналы) с весами доставки в игровых часах/днях.
- При получении `GameEvent` свидетели получают знание мгновенно (`t = 0`, `certainty = 1.0`).
- По мере прихода событий `GameTimeAdvanced` из `GameAdapterPort`, `RumorPropagator` продвигает волну новости по рёбрам графа локаций, добавляя ACL-видимость для достигнутых поселений/фракций (с возможным снижением `certainty` в глубинках).

### 4.3. Дашборд наблюдаемости в стиле Multitool (`journal#6`)
Встроенный локальный веб-дашборд (`adapter-dashboard-web`):
1. **Интерактивный Knowledge Graph** (визуально в стиле графа Multitool) + фильтр **«Глазами NPC X»** (показывает, что знает и чего не знает выбранный NPC).
2. **Переключатель версий графа (Saves / DAG):** `1 сохранение игры = 1 версия графа`, просмотр и сравнение веток.
3. **Журнал сессии:** хронология `GameEvent`, волн распространения слухов, диалогов, решений LLM и вызовов MCP-ручек.
4. **Mind Maps & Flowcharts:** топология распространения слухов и живой статус шагов AI-пайплайна.

---

## 5. Каталог принятых фич (`journal#7`–`journal#14`, Mind Map #2)

1. **`journal#8` — Pre-warmed Context & MCP Tool Eligibility during ASR:** прогрев ACL-подграфа и расчёт доступных MCP-ручек параллельно с транскрибацией речи для минимизации задержки ответа.
2. **`journal#9` — Group & Radiant NPC-to-NPC Dialogue (без hivemind):** групповые диалоги и автономные беседы NPC между собой, где каждый участник опирается строго на свой ACL-подграф.
3. **`journal#10` — Extended `WorldActionMCPPort` Catalog:**
   - *Инвентарь / экономика:* `drop_item`, `pickup_item`, `give_item`, `request_item`, `give_currency`, `request_currency`, `open_trade`
   - *Движение / поведение:* `follow_player`, `unfollow`, `lead_to_location`, `sit`, `attack_target`, `flee`, `cast_ability`
   - *Мир / нарратив:* `advance_quest_stage`, `send_async_message` (курьер в Skyrim, ПДА в S.T.A.L.K.E.R., SMS в GTA)
4. **`journal#11` — Immediate-Scene Context & Optional `VisionPort`:** передача текущих анимаций/занятий, погоды, времени, ближайших предметов + опциональный скриншот сцены для мультимодальных LLM.
5. **`journal#12` — Automated Memory Summarization & Dynamic NPC Personality/Relationship Drift:** сжатие длинных диалогов в компактные узлы памяти и плавная эволюция личности/отношений NPC в виде версионируемых DAG-коммитов.
6. **`journal#13` — Action-Narration / Interact Input Mode:** свободное описание физических действий игрока (голосом или текстом) с резолвингом в валидируемые `GameCommand` / `GameEvent`.
7. **`journal#14` — TTS Voice Profiles & Auto Voice Cloning:** детерминированный подбор голоса по профилю/расе/полу NPC + опциональное авто-клонирование голоса для кастомных/модовых NPC.
