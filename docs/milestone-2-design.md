# Milestone 2 — Живой мир (Blast Radius, Zero-Witness, 4-слойная репутация, Offline World Simulation, Dynamic Quests & Полный сбор событий Skyrim)

> Связанные записи: `journal#36` (`INV-1`), `journal#37`/`#40` (`P-2`), `journal#39` (`INV-2`), `journal#41` (`P-3`), `journal#42` (`WorldSimulationEngine`), `journal#43` (`Dynamic Quests`), `journal#44` (`Deep NPC Lore`)  
> Карты: **Mind Map #1**, **Mind Map #2**, **Plan Chain Flowchart #5**

---

## 1. Единая модель `WorldEvent` и Градоориентированный граф (`P-2`, `INV-1`, `INV-2`, `journal#51`)

### Градо- и поселенческо-ориентированная топология (`Settlement-Centric KG`, `journal#51`)
- **Все населённые пункты (`NodeKind::Location`: крупные города `MajorCity`, городки `Town`, сёла `RemoteVillage` и ключевые локации `Wilderness`)** выступают как **мастер-узлы (hub nodes)** графа знаний, соединённые дорогами (`relation = "road"`). NPC привязаны к своему населённому пункту рёбрами `located_in`.
- **Явные рёбра `blast_radius` (`EDGE_BLAST_RADIUS = "blast_radius"`):** каждое увиденное свидетелями событие (`NodeKind::Event`) связывается с каждым задетым населённым пунктом явным ребром `GraphEdge { from: event_id, to: location_id, relation: "blast_radius", weight: certainty }`.
  - Если `witnesses.is_empty()` (`INV-1`) → **0 рёбер `blast_radius`** (событие скрыто от всех городов).
  - Если `PropagationRadius::WitnessesOnly` → только рёбра `witnessed_by` к прямым свидетелям, **0 городских `blast_radius`-рёбер**.
  - Если `PropagationRadius::MaxHops(n)` → `blast_radius`-рёбра к городу-источнику и городам не далее `n` хопов по мере дохождения слуха.
  - Если `PropagationRadius::Unbounded` → `blast_radius`-рёбра ко всем городам-мастер-узлам по мере дохождения волны к `current_game_time` (вес ребра затухает по хопам).
- При чтении `query_for_npc(commit_id, npc_id, current_game_time)` (`P-3`) и в Dashboard `query_full` эти `blast_radius`-линки присутствуют как первоклассные рёбра графа.

```rust
pub enum PerceptionChannel {
    Hearing,
    Sight,
    DetectionOnly,
    FactionChannel,
}

pub enum PropagationRadius {
    WitnessesOnly,      // 0 hops (личный диалог, шёпот)
    MaxHops(u32),       // 1..N хопов по дорогам (убийство стражника в Вайтране = 0..1 hop)
    Unbounded,          // Весь мир (нападение Империи, падение города, дракон)
}

pub struct WorldEvent {
    pub id: EntityId,
    pub event_kind: String,
    pub actor_id: EntityId,
    pub location_id: EntityId,
    pub game_time: f64,
    pub summary: String,
    pub significance: f32,
    pub perception_radius_meters: f32,
    pub perception_channel: PerceptionChannel,
    pub propagation_radius: PropagationRadius,
    pub reputation_delta: f32,          // Влияние на репутацию (-100..+100), затухает по хопам
    pub witnesses: Vec<EntityId>,       // INV-1: если пуст -> НИКТО не узнаёт, слух не идёт!
    pub involved_factions: Vec<EntityId>,
}
```

### Инварианты
- **`INV-1` (Zero-Witness Silence):** если `event.witnesses.is_empty()` — событие **никогда** не попадает в `query_for_npc` ни одному NPC и **никогда** не меняет репутацию.
- **`P-3` (Read-Time Augmentation):** `KnowledgeGraphPort::query_for_npc(commit_id, npc_id, current_game_time)` сам применяет `PropagationPolicyPort` поверх всех `WorldEvent` в коммите и возвращает:
  1. Только те события, где `npc_id` свидетель (`certainty = 1.0`) ИЛИ до его `current_location` / `factions` успела дойти волна в пределах `propagation_radius` к моменту `current_game_time`.
  2. **`ReputationSnapshot`** (`INV-2`):
     - `personal: f32` (личное отношение NPC)
     - `local: f32` (локальная репутация в `npc.current_location`, вычисленная из дошедших сюда событий)
     - `factions: HashMap<EntityId, f32>` (репутация в каждой фракции NPC)
     - `global: f32` (общемирная слава от `PropagationRadius::Unbounded` событий, дошедших до этого NPC)

---

## 2. `WorldSimulationEngine` + `PendingWorldAftermath` + Dynamic Quests (`journal#42`, `#43`)

- **Расширенный каталог офлайн-событий:**
  1. `bandit_ambush` (разбойное нападение на тракте)
  2. `missing_scout` (пропавший разведчик/охотник)
  3. `monster_raid` (нападение монстров/нежити на хутор)
  4. `faction_skirmish` (стычка фракций Империя vs Братья Бури)
  5. `lost_caravan` (разгромленный торговый караван / дефицит)
  6. `artifact_discovery` (таинственная находка в руинах)
  7. `kidnapping` (похищение жителя)
- **Результат офлайн-симуляции (в одном DAG-коммите):**
  1. `WorldEvent` (с выжившими свидетелями и `propagation_radius`, чтобы города узнали о событии по дорогам).
  2. `PendingWorldAftermath { id, location_id, template, spawn_specs, expires_at_game_time, materialized: bool }` — при приходе `GameEvent::LocationEntered { location_id }` Domain Core отправляет `GameCommand::MaterializeAftermath` в `GameAdapterPort`.
  3. `DynamicQuest { id, title, micro_story, lore_hook, origin_event_id, target_location_id, objective, reward_gold, giver_npc_id?, delivery: AnyNpc | CourierNote, status: Offered | Active | Completed }`:
     - При `CourierNote` → отправляет `GameCommand::SpawnCourierNote { quest_id, sender, title, body }` (гонец с запиской в Skyrim / ПДА в S.T.A.L.K.E.R. / SMS в GTA).
     - При `AnyNpc` → любой NPC, до которого дошёл слух, видит квест в своей аугментации и может выдать его игроку в диалоге!

---

## 3. Глубокий лор NPC (`journal#44`)

Расширяем `NpcProfile` (с `#[serde(default)]` для полной обратной совместимости):
- `backstory: String`
- `motivations: Vec<String>`
- `values_and_taboos: Vec<String>`
- `speech_style: String`
- `social_links: Vec<(EntityId, String)>` (материализуются как рёбра в графе!)
- `knowledge_boundaries: Vec<String>`
- `quest_archetypes: Vec<String>`

---

## 4. Полный сбор событий и `WitnessResolver` в `SkyrimSKSEAdapter` (`plugin/`)

- **`WitnessResolver`** (`plugin/src/WitnessResolver.h/.cpp`):
  - Конверсия дистанции: `1 метр ≈ 70.0 Skyrim units`.
  - Сканирует живых `RE::Actor` в текущей ячейке в пределах `perception_radius_meters * 70.0f` (исключая игрока и мёртвых).
  - Для `DetectionOnly` (воровство) проверяет `actor->RequestDetectionLevel(player) > 0`.
  - Возвращает список `FormID` (`0x...`) реальных свидетелей.
- **Новые SKSE Event Sinks (`plugin/src/WorldEventListener.h/.cpp`):**
  - `RE::TESHitEvent` (нанесённый игроком урон NPC — с анти-спам дебаунсом 2 сек на пару, радиус `25м`)
  - `RE::TESDeathEvent` (убийство NPC игроком, радиус `30м`)
  - `RE::TESCombatEvent` (начало боя, радиус `25м`)
  - `RE::TESQuestStageEvent` (смена стадии квеста)
  - `RE::TESContainerChangedEvent` (взятие/выбрасывание/кража предметов)
  - Смена ячейки/локации → отправка `location_entered` → триггер `MaterializeAftermath`!
- **Новые outbound команды в `SidecarClient`:**
  - `materialize_aftermath` → лог + HUD-уведомление + (базовый спавн/хук для Skyrim)
  - `spawn_courier_note` → HUD-уведомление + текст записки гонца в консоли/игре.

---

## 5. Planned Callbacks (для Debug Pipeline)
1. `reputation:evaluated` — при вычислении 4-слойной репутации на чтении (`P-3`)
2. `sim:offline_event` — при генерации офлайн-события в `WorldSimulationEngine`
3. `quest:generated` — при синтезе динамического квеста (Any-NPC или Courier Note)
4. `aftermath:materialized` — при входе игрока в локацию и материализации `PendingWorldAftermath`
5. `ws:game_event_received` — при приёме реальных событий боя/смерти/квеста/локации от Skyrim SKSE
