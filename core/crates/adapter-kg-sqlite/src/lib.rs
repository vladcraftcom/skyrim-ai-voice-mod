pub mod session_audit;
pub use session_audit::SqliteSessionAuditLog;

use async_trait::async_trait;
use chrono::Utc;
use domain::{
    AclGrant, AclScope, CommitId, CommitRecord, DebugCallbackPort, DomainError, DomainResult,
    DynamicQuest, EDGE_LOCATED_IN, EDGE_ROAD, EntityId, EscalationKey, GraphDelta,
    GraphDistancePropagator, GraphEdge, GraphNode, KnowledgeGraphPort, NodeKind, NoopDebugCallback,
    NpcProfile, PendingWorldAftermath, PropagationPolicyPort, RelationshipEdge, RelationshipTier,
    ReputationSnapshot, SubgraphView, WorldEvent, WorldPack, initial_score_from_social_relation,
    new_commit_id,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

pub struct SqliteKnowledgeGraph {
    conn: Mutex<Connection>,
    world_pack: RwLock<Option<Arc<WorldPack>>>,
    propagator: Arc<dyn PropagationPolicyPort>,
    debug_cb: Arc<dyn DebugCallbackPort>,
    materialized_cache: RwLock<HashMap<CommitId, Arc<MaterializedState>>>,
}

#[derive(Default, Clone)]
struct MaterializedState {
    nodes: BTreeMap<EntityId, GraphNode>,
    edges: Vec<GraphEdge>,
    npcs: BTreeMap<EntityId, NpcProfile>,
    grants: Vec<AclGrant>,
    events: Vec<WorldEvent>,
    aftermath: BTreeMap<EntityId, PendingWorldAftermath>,
    quests: BTreeMap<EntityId, DynamicQuest>,
    triggered_escalations: BTreeSet<EscalationKey>,
    dead_actors: HashSet<EntityId>,
    player_dead: bool,
    relationships: BTreeMap<(EntityId, EntityId), RelationshipEdge>,
}

impl SqliteKnowledgeGraph {
    pub fn open<P: AsRef<Path>>(path: P) -> DomainResult<Self> {
        let conn = Connection::open(path).map_err(|e| DomainError::GraphError(e.to_string()))?;
        let graph = Self {
            conn: Mutex::new(conn),
            world_pack: RwLock::new(None),
            propagator: Arc::new(GraphDistancePropagator),
            debug_cb: Arc::new(NoopDebugCallback),
            materialized_cache: RwLock::new(HashMap::new()),
        };
        graph.init_schema()?;
        Ok(graph)
    }

    pub fn in_memory() -> DomainResult<Self> {
        let conn =
            Connection::open_in_memory().map_err(|e| DomainError::GraphError(e.to_string()))?;
        let graph = Self {
            conn: Mutex::new(conn),
            world_pack: RwLock::new(None),
            propagator: Arc::new(GraphDistancePropagator),
            debug_cb: Arc::new(NoopDebugCallback),
            materialized_cache: RwLock::new(HashMap::new()),
        };
        graph.init_schema()?;
        Ok(graph)
    }

    pub fn with_world_pack(self, world_pack: Arc<WorldPack>) -> Self {
        if let Ok(mut wp) = self.world_pack.write() {
            *wp = Some(world_pack);
        }
        self
    }

    pub fn with_propagator(mut self, propagator: Arc<dyn PropagationPolicyPort>) -> Self {
        self.propagator = propagator;
        self
    }

    pub fn with_debug_callback(mut self, debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = debug_cb;
        self
    }

    fn init_schema(&self) -> DomainResult<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS commits (
                commit_id TEXT PRIMARY KEY,
                parent_id TEXT,
                save_label TEXT,
                game_time REAL NOT NULL,
                created_at TEXT NOT NULL,
                summary TEXT NOT NULL,
                FOREIGN KEY (parent_id) REFERENCES commits(commit_id)
            );

            CREATE TABLE IF NOT EXISTS commit_deltas (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                commit_id TEXT NOT NULL,
                op_type TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                FOREIGN KEY (commit_id) REFERENCES commits(commit_id)
            );

            CREATE INDEX IF NOT EXISTS idx_commit_deltas_commit
                ON commit_deltas(commit_id, seq);

            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS nodes_fts USING fts5(
                commit_id UNINDEXED,
                node_id UNINDEXED,
                label,
                summary
            );

            CREATE TABLE IF NOT EXISTS action_pipelines (
                plan_id TEXT PRIMARY KEY,
                actor_id TEXT NOT NULL,
                location_id TEXT NOT NULL,
                commit_id TEXT NOT NULL,
                status_kind TEXT NOT NULL,
                plan_json TEXT NOT NULL,
                record_json TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_action_pipelines_status
                ON action_pipelines(status_kind, updated_at_ms DESC);
            "#,
        )
        .map_err(|e| DomainError::GraphError(e.to_string()))?;
        Ok(())
    }

    /// Creates a labeled save-point commit from `parent` (used on `OnSave`).
    pub async fn snapshot_save(
        &self,
        parent: &CommitId,
        game_time: f64,
        save_label: String,
    ) -> DomainResult<CommitId> {
        self.append_commit(
            parent,
            game_time,
            format!("Save: {save_label}"),
            Some(save_label),
            Vec::new(),
        )
        .await
    }

    /// FTS5 search strictly filtered by the NPC's ACL-visible nodes at `commit_id` and `current_game_time`.
    pub async fn search_for_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        current_game_time: f64,
        query: &str,
    ) -> DomainResult<Vec<GraphNode>> {
        let visible = self
            .query_for_npc(commit_id, npc_id, current_game_time)
            .await?;
        let visible_map: HashMap<EntityId, GraphNode> = visible
            .nodes
            .into_iter()
            .map(|n| (n.id.clone(), n))
            .collect();

        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;

        let chain = Self::ancestor_chain(&conn, commit_id)?;
        let chain_set: HashSet<String> = chain.into_iter().collect();

        let mut stmt = conn
            .prepare("SELECT commit_id, node_id FROM nodes_fts WHERE nodes_fts MATCH ?1")
            .map_err(|e| DomainError::GraphError(e.to_string()))?;

        let rows = stmt
            .query_map(params![query], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| DomainError::GraphError(e.to_string()))?;

        let mut seen = HashSet::new();
        let mut results = Vec::new();
        for r in rows {
            let (cid, nid) = r.map_err(|e| DomainError::GraphError(e.to_string()))?;
            if chain_set.contains(&cid)
                && seen.insert(nid.clone())
                && let Some(node) = visible_map.get(&nid)
            {
                results.push(node.clone());
            }
        }
        Ok(results)
    }

    /// Returns unmaterialized, non-expired `PendingWorldAftermath` items for `location_id` at `current_game_time`.
    pub async fn list_pending_aftermath_at(
        &self,
        commit_id: &CommitId,
        location_id: &EntityId,
        current_game_time: f64,
    ) -> DomainResult<Vec<PendingWorldAftermath>> {
        let all = self.list_pending_aftermath(commit_id).await?;
        Ok(all
            .into_iter()
            .filter(|a| {
                !a.materialized
                    && &a.location_id == location_id
                    && current_game_time <= a.expires_at_game_time
            })
            .collect())
    }

    fn commit_game_time(conn: &Connection, commit_id: &CommitId) -> DomainResult<f64> {
        conn.query_row(
            "SELECT game_time FROM commits WHERE commit_id = ?1",
            params![commit_id],
            |row| row.get::<_, f64>(0),
        )
        .optional()
        .map_err(|e| DomainError::GraphError(e.to_string()))?
        .ok_or_else(|| DomainError::CommitNotFound(commit_id.clone()))
    }

    fn ancestor_chain(conn: &Connection, commit_id: &CommitId) -> DomainResult<Vec<CommitId>> {
        let mut chain = Vec::new();
        let mut cur = Some(commit_id.clone());
        let mut visited = HashSet::new();

        while let Some(cid) = cur {
            if !visited.insert(cid.clone()) {
                return Err(DomainError::GraphError(format!(
                    "cycle detected in commit DAG at {cid}"
                )));
            }
            let parent: Option<Option<String>> = conn
                .query_row(
                    "SELECT parent_id FROM commits WHERE commit_id = ?1",
                    params![cid],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()
                .map_err(|e| DomainError::GraphError(e.to_string()))?;

            match parent {
                None => return Err(DomainError::CommitNotFound(cid)),
                Some(p) => {
                    chain.push(cid);
                    cur = p;
                }
            }
        }
        chain.reverse();
        Ok(chain)
    }

    fn materialize_cached(&self, commit_id: &CommitId) -> DomainResult<Arc<MaterializedState>> {
        if let Ok(cache) = self.materialized_cache.read()
            && let Some(hit) = cache.get(commit_id)
        {
            return Ok(hit.clone());
        }
        let state = {
            let conn = self
                .conn
                .lock()
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            let chain = Self::ancestor_chain(&conn, commit_id)?;
            // Walk backwards to find the nearest cached ancestor so we only replay new commits!
            let mut start_idx = 0;
            let mut state = MaterializedState::default();
            if let Ok(cache) = self.materialized_cache.read() {
                for (i, cid) in chain.iter().enumerate().rev() {
                    if let Some(cached) = cache.get(cid) {
                        state = (**cached).clone();
                        start_idx = i + 1;
                        break;
                    }
                }
            }
            let mut stmt = conn
                .prepare_cached(
                    "SELECT payload_json FROM commit_deltas WHERE commit_id = ?1 ORDER BY seq ASC",
                )
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            for cid in &chain[start_idx..] {
                let rows = stmt
                    .query_map(params![cid], |row| row.get::<_, String>(0))
                    .map_err(|e| DomainError::GraphError(e.to_string()))?;
                for row in rows {
                    let json = row.map_err(|e| DomainError::GraphError(e.to_string()))?;
                    let delta: GraphDelta = serde_json::from_str(&json)
                        .map_err(|e| DomainError::GraphError(e.to_string()))?;
                    Self::apply_delta(&mut state, delta);
                }
            }
            Arc::new(state)
        };
        if let Ok(mut cache) = self.materialized_cache.write() {
            if cache.len() >= 32 {
                cache.clear();
            }
            cache.insert(commit_id.clone(), state.clone());
        }
        Ok(state)
    }

    fn apply_delta(state: &mut MaterializedState, delta: GraphDelta) {
        match delta {
            GraphDelta::UpsertNode(n) => {
                state.nodes.insert(n.id.clone(), n);
            }
            GraphDelta::UpsertEdge(e) => {
                state.edges.push(e);
            }
            GraphDelta::UpsertNpc(mut npc) => {
                if state.dead_actors.contains(&npc.id) {
                    npc.is_dead = true;
                }
                let npc_node = GraphNode {
                    id: npc.id.clone(),
                    kind: NodeKind::Npc,
                    label: npc.name.clone(),
                    summary: npc.base_lore.clone(),
                    game_time: 0.0,
                    metadata: HashMap::from([
                        (
                            "location".to_string(),
                            serde_json::json!(npc.current_location),
                        ),
                        (
                            "relationship".to_string(),
                            serde_json::json!(npc.player_relationship),
                        ),
                        ("traits".to_string(), serde_json::json!(npc.traits)),
                        (
                            "motivations".to_string(),
                            serde_json::json!(npc.motivations),
                        ),
                        (
                            "speech_style".to_string(),
                            serde_json::json!(npc.speech_style),
                        ),
                        ("is_dead".to_string(), serde_json::json!(npc.is_dead)),
                        ("birthsign".to_string(), serde_json::json!(npc.birthsign)),
                    ]),
                };
                state.nodes.insert(npc.id.clone(), npc_node);
                // Materialize Deep NPC Lore social_links as graph edges (journal#44)
                // and seed directed RelationshipEdges (journal#159).
                state
                    .relationships
                    .entry((npc.id.clone(), "player".to_string()))
                    .or_insert_with(|| RelationshipEdge {
                        source_npc_id: npc.id.clone(),
                        target_id: "player".to_string(),
                        target_name: "Player".to_string(),
                        score: npc.player_relationship.clamp(-100.0, 100.0),
                        tier: RelationshipTier::from_score(npc.player_relationship),
                        reasons: vec![],
                        updated_game_time: 0.0,
                    });
                for (target_id, relation) in &npc.social_links {
                    let edge = GraphEdge {
                        from: npc.id.clone(),
                        to: target_id.clone(),
                        relation: relation.clone(),
                        weight: 1.0,
                    };
                    if !state.edges.contains(&edge) {
                        state.edges.push(edge);
                    }
                    let seed_score = initial_score_from_social_relation(relation);
                    let target_name = state
                        .npcs
                        .get(target_id)
                        .map(|n| n.name.clone())
                        .unwrap_or_else(|| target_id.clone());
                    state
                        .relationships
                        .entry((npc.id.clone(), target_id.clone()))
                        .or_insert_with(|| RelationshipEdge {
                            source_npc_id: npc.id.clone(),
                            target_id: target_id.clone(),
                            target_name,
                            score: seed_score,
                            tier: RelationshipTier::from_score(seed_score),
                            reasons: vec![relation.clone()],
                            updated_game_time: 0.0,
                        });
                }
                state.npcs.insert(npc.id.clone(), npc);
            }
            GraphDelta::GrantAcl(g) => {
                state.grants.push(g);
            }
            GraphDelta::RecordWorldEvent(ev) => {
                state.events.push(ev);
            }
            GraphDelta::AddMemorySummary(m) => {
                state.nodes.insert(
                    m.id.clone(),
                    GraphNode {
                        id: m.id.clone(),
                        kind: NodeKind::MemorySummary,
                        label: format!("memory:{}", m.npc_id),
                        summary: m.summary,
                        game_time: m.game_time,
                        metadata: HashMap::from([(
                            "turn_count".to_string(),
                            serde_json::json!(m.turn_count),
                        )]),
                    },
                );
            }
            GraphDelta::UpdateRelationship(r) => {
                if let Some(npc) = state.npcs.get_mut(&r.npc_id) {
                    npc.player_relationship =
                        (npc.player_relationship + r.delta).clamp(-100.0, 100.0);
                    if let Some(t) = r.add_trait
                        && !npc.traits.contains(&t)
                    {
                        npc.traits.push(t);
                    }
                    if let Some(node) = state.nodes.get_mut(&npc.id) {
                        node.metadata.insert(
                            "relationship".to_string(),
                            serde_json::json!(npc.player_relationship),
                        );
                        node.metadata
                            .insert("traits".to_string(), serde_json::json!(npc.traits));
                    }
                    let new_score = npc.player_relationship;
                    let rel_entry = state
                        .relationships
                        .entry((r.npc_id.clone(), "player".to_string()))
                        .or_insert_with(|| RelationshipEdge {
                            source_npc_id: r.npc_id.clone(),
                            target_id: "player".to_string(),
                            target_name: "Player".to_string(),
                            score: new_score,
                            tier: RelationshipTier::from_score(new_score),
                            reasons: vec![],
                            updated_game_time: 0.0,
                        });
                    rel_entry.score = new_score;
                    rel_entry.tier = RelationshipTier::from_score(new_score);
                    if !r.reason.trim().is_empty() {
                        rel_entry.reasons.push(r.reason);
                        if rel_entry.reasons.len() > 8 {
                            rel_entry.reasons.remove(0);
                        }
                    }
                }
            }
            GraphDelta::AddPendingAftermath(a) => {
                state.aftermath.insert(a.id.clone(), a);
            }
            GraphDelta::MarkAftermathMaterialized { aftermath_id, .. } => {
                if let Some(a) = state.aftermath.get_mut(&aftermath_id) {
                    a.materialized = true;
                }
            }
            GraphDelta::UpsertQuest(q) => {
                state.nodes.insert(
                    q.id.clone(),
                    GraphNode {
                        id: q.id.clone(),
                        kind: NodeKind::Quest,
                        label: q.title.clone(),
                        summary: q.micro_story.clone(),
                        game_time: q.created_at_game_time,
                        metadata: HashMap::from([
                            (
                                "target_location_id".to_string(),
                                serde_json::json!(q.target_location_id),
                            ),
                            ("delivery".to_string(), serde_json::json!(q.delivery)),
                            ("status".to_string(), serde_json::json!(q.status)),
                            ("reward_gold".to_string(), serde_json::json!(q.reward_gold)),
                        ]),
                    },
                );
                state.quests.insert(q.id.clone(), q);
            }
            GraphDelta::RecordEscalation(key) => {
                state.triggered_escalations.insert(key);
            }
            GraphDelta::MarkActorDead {
                actor_id,
                game_time,
            } => {
                state.dead_actors.insert(actor_id.clone());
                if let Some(npc) = state.npcs.get_mut(&actor_id) {
                    npc.is_dead = true;
                }
                if let Some(node) = state.nodes.get_mut(&actor_id) {
                    node.metadata
                        .insert("is_dead".to_string(), serde_json::json!(true));
                    node.metadata
                        .insert("died_at_game_time".to_string(), serde_json::json!(game_time));
                }
            }
            GraphDelta::MarkPlayerDead { .. } => {
                state.player_dead = true;
            }
            GraphDelta::AdjustDirectedRelationship {
                source_npc_id,
                target_id,
                delta,
                reason,
                game_time,
            } => {
                let target_name = if target_id.eq_ignore_ascii_case("player") {
                    "Player".to_string()
                } else {
                    state
                        .npcs
                        .get(&target_id)
                        .map(|n| n.name.clone())
                        .unwrap_or_else(|| target_id.clone())
                };
                let entry = state
                    .relationships
                    .entry((source_npc_id.clone(), target_id.clone()))
                    .or_insert_with(|| RelationshipEdge {
                        source_npc_id: source_npc_id.clone(),
                        target_id: target_id.clone(),
                        target_name: target_name.clone(),
                        score: 0.0,
                        tier: RelationshipTier::Neutral,
                        reasons: vec![],
                        updated_game_time: game_time,
                    });
                entry.target_name = target_name;
                entry.score = (entry.score + delta).clamp(-100.0, 100.0);
                entry.tier = RelationshipTier::from_score(entry.score);
                entry.updated_game_time = game_time;
                if !reason.trim().is_empty() {
                    entry.reasons.push(reason);
                    if entry.reasons.len() > 8 {
                        entry.reasons.remove(0);
                    }
                }
                let updated_score = entry.score;
                if target_id == "player"
                    && let Some(npc) = state.npcs.get_mut(&source_npc_id)
                {
                    npc.player_relationship = updated_score;
                    if let Some(node) = state.nodes.get_mut(&source_npc_id) {
                        node.metadata.insert(
                            "relationship".to_string(),
                            serde_json::json!(updated_score),
                        );
                    }
                }
            }
            GraphDelta::AdjustNpcMood {
                npc_id,
                delta,
                reason: _,
            } => {
                if let Some(npc) = state.npcs.get_mut(&npc_id) {
                    let next = (npc.mood_score as i16 + delta).clamp(0, 100) as u8;
                    npc.mood_score = next;
                    if let Some(node) = state.nodes.get_mut(&npc_id) {
                        node.metadata
                            .insert("mood_score".to_string(), serde_json::json!(next));
                        node.metadata.insert(
                            "emotional_state".to_string(),
                            serde_json::json!(domain::describe_mood_qualitative(next)),
                        );
                    }
                }
            }
        }
    }

    fn delta_op_name(delta: &GraphDelta) -> &'static str {
        match delta {
            GraphDelta::UpsertNode(_) => "upsert_node",
            GraphDelta::UpsertEdge(_) => "upsert_edge",
            GraphDelta::UpsertNpc(_) => "upsert_npc",
            GraphDelta::GrantAcl(_) => "grant_acl",
            GraphDelta::RecordWorldEvent(_) => "record_world_event",
            GraphDelta::AddMemorySummary(_) => "add_memory_summary",
            GraphDelta::UpdateRelationship(_) => "update_relationship",
            GraphDelta::AddPendingAftermath(_) => "add_pending_aftermath",
            GraphDelta::MarkAftermathMaterialized { .. } => "mark_aftermath_materialized",
            GraphDelta::UpsertQuest(_) => "upsert_quest",
            GraphDelta::RecordEscalation(_) => "record_escalation",
            GraphDelta::MarkActorDead { .. } => "mark_actor_dead",
            GraphDelta::MarkPlayerDead { .. } => "mark_player_dead",
            GraphDelta::AdjustDirectedRelationship { .. } => "adjust_directed_relationship",
            GraphDelta::AdjustNpcMood { .. } => "adjust_npc_mood",
        }
    }

    fn insert_commit_internal(
        conn: &mut Connection,
        parent: Option<&CommitId>,
        game_time: f64,
        summary: &str,
        save_label: Option<&str>,
        deltas: &[GraphDelta],
    ) -> DomainResult<CommitId> {
        let commit_id = new_commit_id();
        let created_at = Utc::now().to_rfc3339();

        let tx = conn
            .transaction()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;

        if let Some(p) = parent {
            let exists: Option<String> = tx
                .query_row(
                    "SELECT commit_id FROM commits WHERE commit_id = ?1",
                    params![p],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            if exists.is_none() {
                return Err(DomainError::CommitNotFound(p.clone()));
            }
        }

        tx.execute(
            "INSERT INTO commits (commit_id, parent_id, save_label, game_time, created_at, summary)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![commit_id, parent, save_label, game_time, created_at, summary],
        )
        .map_err(|e| DomainError::GraphError(e.to_string()))?;

        {
            let mut stmt_delta = tx
                .prepare_cached(
                    "INSERT INTO commit_deltas (commit_id, op_type, payload_json) VALUES (?1, ?2, ?3)",
                )
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            let mut stmt_fts = tx
                .prepare_cached(
                    "INSERT INTO nodes_fts (commit_id, node_id, label, summary) VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(|e| DomainError::GraphError(e.to_string()))?;

            for delta in deltas {
                let payload_json = serde_json::to_string(delta)
                    .map_err(|e| DomainError::GraphError(e.to_string()))?;
                stmt_delta
                    .execute(params![commit_id, Self::delta_op_name(delta), payload_json])
                    .map_err(|e| DomainError::GraphError(e.to_string()))?;

                match delta {
                    GraphDelta::UpsertNode(n) => {
                        stmt_fts
                            .execute(params![commit_id, n.id, n.label, n.summary])
                            .map_err(|e| DomainError::GraphError(e.to_string()))?;
                    }
                    GraphDelta::AddMemorySummary(m) => {
                        stmt_fts
                            .execute(params![
                                commit_id,
                                m.id,
                                format!("memory:{}", m.npc_id),
                                m.summary
                            ])
                            .map_err(|e| DomainError::GraphError(e.to_string()))?;
                    }
                    _ => {}
                }
            }
        }

        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('head_commit_id', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![commit_id],
        )
        .map_err(|e| DomainError::GraphError(e.to_string()))?;

        tx.commit()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;

        Ok(commit_id)
    }
}

#[async_trait]
impl KnowledgeGraphPort for SqliteKnowledgeGraph {
    async fn init_from_world_pack(
        &self,
        world_pack: &WorldPack,
        game_time: f64,
    ) -> DomainResult<CommitId> {
        world_pack.validate()?;
        if let Ok(mut wp) = self.world_pack.write() {
            *wp = Some(Arc::new(world_pack.clone()));
        }
        let mut deltas = Vec::new();

        for loc in &world_pack.locations {
            deltas.push(GraphDelta::UpsertNode(GraphNode {
                id: loc.id.clone(),
                kind: NodeKind::Location,
                label: loc.name.clone(),
                summary: format!("{:?} settlement", loc.tier),
                game_time,
                metadata: HashMap::from([("tier".into(), serde_json::json!(loc.tier))]),
            }));
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: loc.id.clone(),
                scope: AclScope::Global,
                known_since_game_time: game_time,
                certainty: 1.0,
                distortion_note: None,
                provenance: Some(domain::EpistemicProvenance::CanonicalKnowledge),
            }));
        }

        for road in &world_pack.roads {
            deltas.push(GraphDelta::UpsertEdge(GraphEdge {
                from: road.from.clone(),
                to: road.to.clone(),
                relation: EDGE_ROAD.into(),
                weight: road.travel_hours as f32,
            }));
        }

        for faction in &world_pack.factions {
            deltas.push(GraphDelta::UpsertNode(GraphNode {
                id: faction.id.clone(),
                kind: NodeKind::Faction,
                label: faction.name.clone(),
                summary: format!("Faction (spread {}h)", faction.internal_spread_hours),
                game_time,
                metadata: HashMap::new(),
            }));
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: faction.id.clone(),
                scope: AclScope::Global,
                known_since_game_time: game_time,
                certainty: 1.0,
                distortion_note: None,
                provenance: Some(domain::EpistemicProvenance::CanonicalKnowledge),
            }));
        }

        for npc in &world_pack.npcs {
            deltas.push(GraphDelta::UpsertNpc(npc.clone()));
            deltas.push(GraphDelta::UpsertEdge(GraphEdge {
                from: npc.id.clone(),
                to: npc.current_location.clone(),
                relation: EDGE_LOCATED_IN.into(),
                weight: 1.0,
            }));
            for f in &npc.factions {
                deltas.push(GraphDelta::UpsertEdge(GraphEdge {
                    from: npc.id.clone(),
                    to: f.clone(),
                    relation: "member_of".into(),
                    weight: 1.0,
                }));
            }
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: npc.id.clone(),
                scope: AclScope::Location(npc.current_location.clone()),
                known_since_game_time: game_time,
                certainty: 1.0,
                distortion_note: None,
                provenance: Some(domain::EpistemicProvenance::CanonicalKnowledge),
            }));
        }

        for lore in &world_pack.global_lore {
            deltas.push(GraphDelta::UpsertNode(lore.clone()));
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: lore.id.clone(),
                scope: AclScope::Global,
                known_since_game_time: game_time,
                certainty: 1.0,
                distortion_note: None,
                provenance: Some(domain::EpistemicProvenance::CanonicalKnowledge),
            }));
        }

        let commit_id = {
            let mut conn = self
                .conn
                .lock()
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            Self::insert_commit_internal(
                &mut conn,
                None,
                game_time,
                &format!("New Game: {}", world_pack.name),
                Some("new_game"),
                &deltas,
            )?
        };

        self.debug_cb
            .emit(
                "kg:commit_created",
                serde_json::json!({
                    "commit_id": commit_id,
                    "parent_id": null,
                    "save_label": "new_game",
                    "deltas": deltas.len(),
                }),
            )
            .await;

        Ok(commit_id)
    }

    async fn append_commit(
        &self,
        parent: &CommitId,
        game_time: f64,
        summary: String,
        save_label: Option<String>,
        deltas: Vec<GraphDelta>,
    ) -> DomainResult<CommitId> {
        let commit_id = {
            let mut conn = self
                .conn
                .lock()
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            Self::insert_commit_internal(
                &mut conn,
                Some(parent),
                game_time,
                &summary,
                save_label.as_deref(),
                &deltas,
            )?
        };

        self.debug_cb
            .emit(
                "kg:commit_created",
                serde_json::json!({
                    "commit_id": commit_id,
                    "parent_id": parent,
                    "save_label": save_label,
                    "summary": summary,
                    "deltas": deltas.len(),
                }),
            )
            .await;

        Ok(commit_id)
    }

    async fn head(&self) -> DomainResult<Option<CommitId>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        conn.query_row(
            "SELECT value FROM meta WHERE key = 'head_commit_id'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| DomainError::GraphError(e.to_string()))
    }

    async fn checkout(&self, commit_id: &CommitId) -> DomainResult<CommitRecord> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let record = conn
            .query_row(
                "SELECT commit_id, parent_id, save_label, game_time, created_at, summary
                 FROM commits WHERE commit_id = ?1",
                params![commit_id],
                |row| {
                    Ok(CommitRecord {
                        commit_id: row.get(0)?,
                        parent_id: row.get(1)?,
                        save_label: row.get(2)?,
                        game_time: row.get(3)?,
                        created_at: row.get(4)?,
                        summary: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(|e| DomainError::GraphError(e.to_string()))?
            .ok_or_else(|| DomainError::CommitNotFound(commit_id.clone()))?;

        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('head_commit_id', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![commit_id],
        )
        .map_err(|e| DomainError::GraphError(e.to_string()))?;

        Ok(record)
    }

    async fn list_commits(&self) -> DomainResult<Vec<CommitRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let mut stmt = conn
            .prepare(
                "SELECT commit_id, parent_id, save_label, game_time, created_at, summary
                 FROM commits ORDER BY rowid ASC",
            )
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(CommitRecord {
                    commit_id: row.get(0)?,
                    parent_id: row.get(1)?,
                    save_label: row.get(2)?,
                    game_time: row.get(3)?,
                    created_at: row.get(4)?,
                    summary: row.get(5)?,
                })
            })
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| DomainError::GraphError(e.to_string()))?);
        }
        Ok(out)
    }

    async fn query_full(&self, commit_id: &CommitId) -> DomainResult<SubgraphView> {
        let commit_time = {
            let conn = self
                .conn
                .lock()
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            Self::commit_game_time(&conn, commit_id)?
        };
        let state = self.materialize_cached(commit_id)?;

        let mut edges = state.edges.clone();
        if let Some(wp) = self.world_pack.read().ok().and_then(|g| g.clone()) {
            let blast_edges =
                self.propagator
                    .compute_blast_radius_edges(&wp, &state.events, commit_time);
            for e in blast_edges {
                if !edges.contains(&e) {
                    edges.push(e);
                }
            }
        }

        Ok(SubgraphView {
            commit_id: commit_id.clone(),
            viewed_as_npc: None,
            npc_profile: None,
            nodes: state.nodes.values().cloned().collect(),
            edges,
            grants: state.grants.clone(),
            reputation: None,
        })
    }

    async fn query_for_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        current_game_time: f64,
    ) -> DomainResult<SubgraphView> {
        let state = self.materialize_cached(commit_id)?;
        let npc = state
            .npcs
            .get(npc_id)
            .cloned()
            .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;

        let factions: HashSet<&str> = npc.factions.iter().map(|s| s.as_str()).collect();
        let wp_opt = self.world_pack.read().ok().and_then(|g| g.clone());

        let (visible_grants, reputation, blast_edges) = if let Some(wp) = wp_opt {
            // P-3 + INV-1 + INV-2: read-time evaluation over all WorldEvents in this commit.
            let (dynamic_grants, rep) = self.propagator.evaluate_for_npc(
                &wp,
                &npc,
                &state.events,
                current_game_time,
            );
            let event_ids: HashSet<&str> = state.events.iter().map(|e| e.id.as_str()).collect();
            let mut combined: Vec<AclGrant> = state
                .grants
                .iter()
                .filter(|g| !event_ids.contains(g.node_id.as_str()))
                .filter(|g| match &g.scope {
                    AclScope::Global => true,
                    AclScope::Npc(id) => id == &npc.id,
                    AclScope::Location(loc) => loc == &npc.current_location,
                    AclScope::Faction(f) => factions.contains(f.as_str()),
                })
                .cloned()
                .collect();
            combined.extend(dynamic_grants);
            let br_edges =
                self.propagator
                    .compute_blast_radius_edges(&wp, &state.events, current_game_time);
            (combined, rep, br_edges)
        } else {
            let static_grants: Vec<AclGrant> = state
                .grants
                .iter()
                .filter(|g| match &g.scope {
                    AclScope::Global => true,
                    AclScope::Npc(id) => id == &npc.id,
                    AclScope::Location(loc) => loc == &npc.current_location,
                    AclScope::Faction(f) => factions.contains(f.as_str()),
                })
                .cloned()
                .collect();
            let fallback_rep = ReputationSnapshot {
                personal: npc.player_relationship,
                local: 0.0,
                factions: npc.factions.iter().map(|f| (f.clone(), 0.0)).collect(),
                global: 0.0,
            };
            (static_grants, fallback_rep, Vec::new())
        };

        let visible_ids: HashSet<&str> = visible_grants
            .iter()
            .map(|g| g.node_id.as_str())
            .collect();

        let nodes: Vec<GraphNode> = state
            .nodes
            .values()
            .filter(|n| visible_ids.contains(n.id.as_str()) || n.id == npc.id)
            .cloned()
            .collect();

        let mut edges: Vec<GraphEdge> = state
            .edges
            .iter()
            .filter(|e| {
                (visible_ids.contains(e.from.as_str()) || e.from == npc.id)
                    && (visible_ids.contains(e.to.as_str()) || e.to == npc.id)
            })
            .cloned()
            .collect();
        for e in blast_edges {
            if (visible_ids.contains(e.from.as_str()) || e.from == npc.id)
                && (visible_ids.contains(e.to.as_str()) || e.to == npc.id)
                && !edges.contains(&e)
            {
                edges.push(e);
            }
        }

        self.debug_cb
            .emit(
                "reputation:evaluated",
                serde_json::json!({
                    "commit_id": commit_id,
                    "npc_id": npc.id,
                    "game_time": current_game_time,
                    "reputation": reputation,
                }),
            )
            .await;

        Ok(SubgraphView {
            commit_id: commit_id.clone(),
            viewed_as_npc: Some(npc.id.clone()),
            npc_profile: Some(npc),
            nodes,
            edges,
            grants: visible_grants,
            reputation: Some(reputation),
        })
    }

    async fn list_world_events(&self, commit_id: &CommitId) -> DomainResult<Vec<WorldEvent>> {
        Ok(self.materialize_cached(commit_id)?.events.clone())
    }

    async fn list_pending_aftermath(
        &self,
        commit_id: &CommitId,
    ) -> DomainResult<Vec<PendingWorldAftermath>> {
        Ok(self
            .materialize_cached(commit_id)?
            .aftermath
            .values()
            .cloned()
            .collect())
    }

    async fn list_quests(&self, commit_id: &CommitId) -> DomainResult<Vec<DynamicQuest>> {
        Ok(self
            .materialize_cached(commit_id)?
            .quests
            .values()
            .cloned()
            .collect())
    }

    async fn list_triggered_escalations(
        &self,
        commit_id: &CommitId,
    ) -> DomainResult<HashSet<EscalationKey>> {
        Ok(self
            .materialize_cached(commit_id)?
            .triggered_escalations
            .iter()
            .cloned()
            .collect())
    }

    async fn get_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
    ) -> DomainResult<Option<NpcProfile>> {
        let state = self.materialize_cached(commit_id)?;
        if let Some(npc) = state.npcs.get(npc_id) {
            return Ok(Some(npc.clone()));
        }
        // INV-4 (journal#98): Dynamic NPCs killed before their first dialogue/activation
        // are tracked in DAG-versioned `dead_actors` so AI calls are still hard-blocked.
        if state.dead_actors.contains(npc_id) {
            return Ok(Some(NpcProfile {
                id: npc_id.clone(),
                name: npc_id.clone(),
                race: "Unknown".into(),
                gender: "Unknown".into(),
                current_location: "unknown".into(),
                factions: vec![],
                traits: vec![],
                base_lore: "Deceased dynamic actor.".into(),
                player_relationship: 0.0,
                capabilities: vec![],
                voice_profile: None,
                backstory: String::new(),
                motivations: vec![],
                values_and_taboos: vec![],
                speech_style: String::new(),
                social_links: vec![],
                knowledge_boundaries: vec![],
                quest_archetypes: vec![],
                is_dead: true,
                birthsign: None,
                mood_score: 50,
            }));
        }
        Ok(None)
    }

    async fn is_player_dead(&self, commit_id: &CommitId) -> DomainResult<bool> {
        Ok(self.materialize_cached(commit_id)?.player_dead)
    }

    async fn get_relationship(
        &self,
        commit_id: &CommitId,
        source_npc_id: &EntityId,
        target_id_or_name: &str,
    ) -> DomainResult<RelationshipEdge> {
        let state = self.materialize_cached(commit_id)?;
        let query = target_id_or_name.trim();

        let (canonical_id, canonical_name) = if query.eq_ignore_ascii_case("player")
            || query.eq_ignore_ascii_case("dragonborn")
            || query.is_empty()
        {
            ("player".to_string(), "Player".to_string())
        } else if let Some(npc) = state.npcs.get(query) {
            (npc.id.clone(), npc.name.clone())
        } else if let Some(npc) = state
            .npcs
            .values()
            .find(|n| n.name.eq_ignore_ascii_case(query) || n.id.eq_ignore_ascii_case(query))
        {
            (npc.id.clone(), npc.name.clone())
        } else {
            (query.to_string(), query.to_string())
        };

        if let Some(mut edge) = state
            .relationships
            .get(&(source_npc_id.clone(), canonical_id.clone()))
            .cloned()
        {
            edge.target_name = canonical_name;
            return Ok(edge);
        }

        Ok(RelationshipEdge {
            source_npc_id: source_npc_id.clone(),
            target_id: canonical_id,
            target_name: canonical_name,
            score: 0.0,
            tier: RelationshipTier::Neutral,
            reasons: vec![],
            updated_game_time: 0.0,
        })
    }

    async fn list_relationships_for_npc(
        &self,
        commit_id: &CommitId,
        source_npc_id: &EntityId,
    ) -> DomainResult<Vec<RelationshipEdge>> {
        let state = self.materialize_cached(commit_id)?;
        Ok(state
            .relationships
            .iter()
            .filter(|((src, _), _)| src == source_npc_id)
            .map(|(_, edge)| {
                let mut e = edge.clone();
                if e.target_id != "player"
                    && let Some(npc) = state.npcs.get(&e.target_id)
                {
                    e.target_name = npc.name.clone();
                }
                e
            })
            .collect())
    }
}

fn action_plan_status_kind(status: &domain::ActionPlanStatus) -> &'static str {
    match status {
        domain::ActionPlanStatus::Running => "running",
        domain::ActionPlanStatus::Completed => "completed",
        domain::ActionPlanStatus::Paused => "paused",
        domain::ActionPlanStatus::Aborted { .. } => "aborted",
    }
}

impl domain::ActionPipelineStorePort for SqliteKnowledgeGraph {
    fn save_action_pipeline(
        &self,
        plan: &domain::ActionGraphPlan,
        record: &domain::ActionPlanExecutionRecord,
        location_id: &str,
        commit_id: &str,
    ) -> DomainResult<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let plan_json =
            serde_json::to_string(plan).map_err(|e| DomainError::GraphError(e.to_string()))?;
        let record_json =
            serde_json::to_string(record).map_err(|e| DomainError::GraphError(e.to_string()))?;
        let status_kind = action_plan_status_kind(&record.status);
        let updated_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        conn.execute(
            r#"
            INSERT INTO action_pipelines (
                plan_id, actor_id, location_id, commit_id, status_kind,
                plan_json, record_json, updated_at_ms
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(plan_id) DO UPDATE SET
                actor_id = excluded.actor_id,
                location_id = excluded.location_id,
                commit_id = excluded.commit_id,
                status_kind = excluded.status_kind,
                plan_json = excluded.plan_json,
                record_json = excluded.record_json,
                updated_at_ms = excluded.updated_at_ms
            "#,
            params![
                plan.plan_id,
                plan.actor_id,
                location_id,
                commit_id,
                status_kind,
                plan_json,
                record_json,
                updated_at_ms
            ],
        )
        .map_err(|e| DomainError::GraphError(e.to_string()))?;
        Ok(())
    }

    fn load_action_pipeline(
        &self,
        plan_id: &str,
    ) -> DomainResult<Option<domain::PersistedActionPipeline>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let mut stmt = conn
            .prepare(
                "SELECT plan_id, actor_id, location_id, commit_id, status_kind, plan_json, record_json, updated_at_ms
                 FROM action_pipelines WHERE plan_id = ?1",
            )
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let row = stmt
            .query_row(params![plan_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            })
            .optional()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let Some((pid, actor_id, location_id, commit_id, status_kind, plan_json, record_json, updated_at_ms)) = row else {
            return Ok(None);
        };
        let plan: domain::ActionGraphPlan =
            serde_json::from_str(&plan_json).map_err(|e| DomainError::GraphError(e.to_string()))?;
        let record: domain::ActionPlanExecutionRecord =
            serde_json::from_str(&record_json).map_err(|e| DomainError::GraphError(e.to_string()))?;
        Ok(Some(domain::PersistedActionPipeline {
            plan_id: pid,
            actor_id,
            location_id,
            commit_id,
            status_kind,
            plan,
            record,
            updated_at_ms,
        }))
    }

    fn list_action_pipelines(
        &self,
        limit: usize,
    ) -> DomainResult<Vec<domain::PersistedActionPipeline>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let mut stmt = conn
            .prepare(
                "SELECT plan_id, actor_id, location_id, commit_id, status_kind, plan_json, record_json, updated_at_ms
                 FROM action_pipelines ORDER BY updated_at_ms DESC LIMIT ?1",
            )
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let rows = stmt
            .query_map(params![limit.max(1) as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            })
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let mut out = Vec::new();
        for item in rows {
            let (pid, actor_id, location_id, commit_id, status_kind, plan_json, record_json, updated_at_ms) =
                item.map_err(|e| DomainError::GraphError(e.to_string()))?;
            let plan: domain::ActionGraphPlan = serde_json::from_str(&plan_json)
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            let record: domain::ActionPlanExecutionRecord = serde_json::from_str(&record_json)
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            out.push(domain::PersistedActionPipeline {
                plan_id: pid,
                actor_id,
                location_id,
                commit_id,
                status_kind,
                plan,
                record,
                updated_at_ms,
            });
        }
        Ok(out)
    }

    fn list_resumable_pipelines(&self) -> DomainResult<Vec<domain::PersistedActionPipeline>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let mut stmt = conn
            .prepare(
                "SELECT plan_id, actor_id, location_id, commit_id, status_kind, plan_json, record_json, updated_at_ms
                 FROM action_pipelines WHERE status_kind IN ('running', 'paused')
                 ORDER BY updated_at_ms ASC",
            )
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            })
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let mut out = Vec::new();
        for item in rows {
            let (pid, actor_id, location_id, commit_id, status_kind, plan_json, record_json, updated_at_ms) =
                item.map_err(|e| DomainError::GraphError(e.to_string()))?;
            let plan: domain::ActionGraphPlan = serde_json::from_str(&plan_json)
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            let record: domain::ActionPlanExecutionRecord = serde_json::from_str(&record_json)
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            out.push(domain::PersistedActionPipeline {
                plan_id: pid,
                actor_id,
                location_id,
                commit_id,
                status_kind,
                plan,
                record,
                updated_at_ms,
            });
        }
        Ok(out)
    }

    fn prune_pipelines_for_commit(&self, active_commit_id: &str) -> DomainResult<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let affected = conn
            .execute(
                "UPDATE action_pipelines SET status_kind = 'aborted'
                 WHERE status_kind IN ('running', 'paused') AND commit_id != ?1",
                params![active_commit_id],
            )
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        Ok(affected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{
        AftermathSpawnSpec, EDGE_BLAST_RADIUS, Faction, Location, MemorySummary,
        PerceptionChannel, PropagationRadius, QuestDelivery, QuestStatus, RelationshipDelta,
        RoadEdge, SettlementTier,
    };
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use uuid::Uuid;

    struct TestDebugCallback {
        labels: Mutex<Vec<String>>,
    }

    impl TestDebugCallback {
        fn new() -> Self {
            Self {
                labels: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl DebugCallbackPort for TestDebugCallback {
        async fn emit(&self, label: &str, payload: serde_json::Value) {
            self.labels.lock().unwrap().push(label.to_string());
            if std::env::var("MULTITOOL_DEBUG_MODE").ok().as_deref() != Some("1") {
                return;
            }
            let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") else {
                return;
            };
            let Some(rest) = url.strip_prefix("http://") else {
                return;
            };
            let Some((host_port, path)) = rest.split_once('/') else {
                return;
            };
            let body = serde_json::json!({
                "uuid": Uuid::new_v4().to_string(),
                "type": "notification",
                "label": label,
                "text": payload.to_string(),
            })
            .to_string();
            if let Ok(mut stream) = TcpStream::connect(host_port) {
                let req = format!(
                    "POST /{path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(req.as_bytes());
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf);
            }
        }
    }

    fn skyrim_world() -> WorldPack {
        WorldPack {
            game_id: "skyrim".into(),
            name: "Skyrim".into(),
            version: "0.1.0".into(),
            locations: vec![
                Location {
                    id: "whiterun".into(),
                    name: "Whiterun".into(),
                    tier: SettlementTier::MajorCity,
                },
                Location {
                    id: "riften".into(),
                    name: "Riften".into(),
                    tier: SettlementTier::MajorCity,
                },
            ],
            roads: vec![RoadEdge {
                from: "whiterun".into(),
                to: "riften".into(),
                travel_hours: 24.0,
            }],
            factions: vec![Faction {
                id: "companions".into(),
                name: "Companions".into(),
                internal_spread_hours: 2.0,
            }],
            npcs: vec![
                NpcProfile {
                    id: "whiterun_guard".into(),
                    name: "Whiterun Guard".into(),
                    race: "Nord".into(),
                    gender: "Male".into(),
                    current_location: "whiterun".into(),
                    factions: vec![],
                    traits: vec!["vigilant".into()],
                    base_lore: "Guards Whiterun.".into(),
                    player_relationship: 0.0,
                    capabilities: vec![],
                    voice_profile: None,
                    backstory: "Veteran of the Whiterun watch.".into(),
                    motivations: vec!["Keep Whiterun safe".into()],
                    values_and_taboos: vec!["No stealing".into()],
                    speech_style: "Gruff".into(),
                    social_links: vec![("riften_guard".into(), "former_comrade".into())],
                    knowledge_boundaries: vec!["Does not know Thieves Guild secrets".into()],
                    quest_archetypes: vec!["bounty".into()],
                    is_dead: false,
                    birthsign: None,
                    mood_score: 50,
                },
                NpcProfile {
                    id: "riften_guard".into(),
                    name: "Riften Guard".into(),
                    race: "Nord".into(),
                    gender: "Male".into(),
                    current_location: "riften".into(),
                    factions: vec![],
                    traits: vec!["suspicious".into()],
                    base_lore: "Guards Riften.".into(),
                    player_relationship: 0.0,
                    capabilities: vec![],
                    voice_profile: None,
                    backstory: String::new(),
                    motivations: vec![],
                    values_and_taboos: vec![],
                    speech_style: String::new(),
                    social_links: vec![],
                    knowledge_boundaries: vec![],
                    quest_archetypes: vec![],
                    is_dead: false,
                    birthsign: None,
                    mood_score: 50,
                },
            ],
            global_lore: vec![GraphNode {
                id: "lore_alduin".into(),
                kind: NodeKind::Lore,
                label: "Dragons Return".into(),
                summary: "Rumors of dragons returning to Skyrim.".into(),
                game_time: 0.0,
                metadata: HashMap::new(),
            }],
            supported_tools: vec![],
            quest_mappings: vec![],
        }
    }

    #[tokio::test]
    async fn dag_branching_isolates_saves_and_rolls_back_drift_and_memory() {
        let cb = Arc::new(TestDebugCallback::new());
        let kg = SqliteKnowledgeGraph::in_memory()
            .unwrap()
            .with_debug_callback(cb.clone());
        let wp = skyrim_world();

        // Save A (root)
        let save_a = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        // Branch B: player slays dragon & gains +25 relationship + memory summary
        let branch_b = kg
            .append_commit(
                &save_a,
                5.0,
                "Dragon slain at Whiterun".into(),
                Some("SaveB_Dragon".into()),
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: "ev_dragon_b".into(),
                        kind: NodeKind::Event,
                        label: "dragon_slain".into(),
                        summary: "Player slew Mirmulnir!".into(),
                        game_time: 5.0,
                        metadata: HashMap::new(),
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "ev_dragon_b".into(),
                        scope: AclScope::Npc("whiterun_guard".into()),
                        known_since_game_time: 5.0,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                    }),
                    GraphDelta::UpdateRelationship(RelationshipDelta {
                        npc_id: "whiterun_guard".into(),
                        delta: 25.0,
                        add_trait: Some("grateful".into()),
                        reason: "Saved Whiterun".into(),
                    }),
                    GraphDelta::AddMemorySummary(MemorySummary {
                        id: "mem_b".into(),
                        npc_id: "whiterun_guard".into(),
                        summary: "Player saved us from the dragon.".into(),
                        game_time: 5.0,
                        turn_count: 3,
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "mem_b".into(),
                        scope: AclScope::Npc("whiterun_guard".into()),
                        known_since_game_time: 5.0,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                    }),
                ],
            )
            .await
            .unwrap();

        // Load Save A (rollback!) and branch into Save C: player stole sweetroll (-15 relationship)
        kg.checkout(&save_a).await.unwrap();
        let branch_c = kg
            .append_commit(
                &save_a,
                6.0,
                "Stole sweetroll".into(),
                Some("SaveC_Thief".into()),
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: "ev_theft_c".into(),
                        kind: NodeKind::Event,
                        label: "theft".into(),
                        summary: "Player stole a sweetroll in Whiterun.".into(),
                        game_time: 6.0,
                        metadata: HashMap::new(),
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "ev_theft_c".into(),
                        scope: AclScope::Npc("whiterun_guard".into()),
                        known_since_game_time: 6.0,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                    }),
                    GraphDelta::UpdateRelationship(RelationshipDelta {
                        npc_id: "whiterun_guard".into(),
                        delta: -15.0,
                        add_trait: Some("annoyed".into()),
                        reason: "Theft".into(),
                    }),
                ],
            )
            .await
            .unwrap();

        // Verify Branch B state: knows dragon + mem_b, does NOT know theft, relationship = +25
        let sub_b = kg
            .query_for_npc(&branch_b, &"whiterun_guard".into(), 5.0)
            .await
            .unwrap();
        let ids_b: HashSet<_> = sub_b.nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(ids_b.contains("ev_dragon_b"));
        assert!(ids_b.contains("mem_b"));
        assert!(!ids_b.contains("ev_theft_c"));
        assert_eq!(sub_b.npc_profile.unwrap().player_relationship, 25.0);

        // Verify Branch C state: knows theft, does NOT know dragon or mem_b, relationship = -15
        let sub_c = kg
            .query_for_npc(&branch_c, &"whiterun_guard".into(), 6.0)
            .await
            .unwrap();
        let ids_c: HashSet<_> = sub_c.nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(ids_c.contains("ev_theft_c"));
        assert!(!ids_c.contains("ev_dragon_b"));
        assert!(!ids_c.contains("mem_b"));
        assert_eq!(sub_c.npc_profile.unwrap().player_relationship, -15.0);

        // Verify social_links materialized as graph edges on init_from_world_pack.
        let full = kg.query_full(&save_a).await.unwrap();
        assert!(full.edges.iter().any(|e| {
            e.from == "whiterun_guard"
                && e.to == "riften_guard"
                && e.relation == "former_comrade"
        }));

        // Verify DAG has 3 commits total and both branches share parent save_a
        let commits = kg.list_commits().await.unwrap();
        assert_eq!(commits.len(), 3);
        assert!(cb.labels.lock().unwrap().contains(&"kg:commit_created".to_string()));
    }

    #[tokio::test]
    async fn p3_read_time_augmentation_no_tick_commits_and_fts5_isolation() {
        let cb = Arc::new(TestDebugCallback::new());
        let kg = SqliteKnowledgeGraph::in_memory()
            .unwrap()
            .with_debug_callback(cb.clone());
        let wp = skyrim_world();

        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();
        let ev = WorldEvent {
            id: "ev_watchtower".into(),
            event_kind: "dragon_slain".into(),
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            game_time: 10.0,
            summary: "Dragon Mirmulnir destroyed at Western Watchtower.".into(),
            significance: 1.0,
            perception_radius_meters: 100.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: 40.0,
            witnesses: vec!["whiterun_guard".into()],
            involved_factions: vec![],
        };

        let c1 = kg
            .append_commit(
                &root,
                10.0,
                "Watchtower battle".into(),
                None,
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: ev.id.clone(),
                        kind: NodeKind::Event,
                        label: ev.event_kind.clone(),
                        summary: ev.summary.clone(),
                        game_time: ev.game_time,
                        metadata: HashMap::new(),
                    }),
                    GraphDelta::RecordWorldEvent(ev),
                ],
            )
            .await
            .unwrap();

        let commit_count_before = kg.list_commits().await.unwrap().len();

        // At t=12h (elapsed=2h < 12.6h): Whiterun guard knows & finds via FTS5; Riften guard knows NOTHING!
        let whiterun_hits = kg
            .search_for_npc(&c1, &"whiterun_guard".into(), 12.0, "Mirmulnir")
            .await
            .unwrap();
        let riften_early = kg
            .query_for_npc(&c1, &"riften_guard".into(), 12.0)
            .await
            .unwrap();
        let riften_hits_early = kg
            .search_for_npc(&c1, &"riften_guard".into(), 12.0, "Mirmulnir")
            .await
            .unwrap();
        assert_eq!(whiterun_hits.len(), 1);
        assert_eq!(riften_hits_early.len(), 0);
        assert_eq!(riften_early.reputation.as_ref().unwrap().local, 0.0);
        assert_eq!(riften_early.reputation.as_ref().unwrap().global, 0.0);

        // At t=30h (elapsed=20h > 12.6h) on the SAME commit c1 (ZERO tick commits added!):
        // Riften guard now sees Mirmulnir, has blast_radius edge to riften, and local/global rep > 0!
        let riften_late = kg
            .query_for_npc(&c1, &"riften_guard".into(), 30.0)
            .await
            .unwrap();
        let riften_hits_after = kg
            .search_for_npc(&c1, &"riften_guard".into(), 30.0, "Mirmulnir")
            .await
            .unwrap();
        assert_eq!(riften_hits_after.len(), 1);
        assert!(riften_late.reputation.as_ref().unwrap().local > 0.0);
        assert!(riften_late.reputation.as_ref().unwrap().global > 0.0);
        assert!(riften_late.edges.iter().any(|e| {
            e.from == "ev_watchtower" && e.to == "riften" && e.relation == EDGE_BLAST_RADIUS
        }));
        assert_eq!(kg.list_commits().await.unwrap().len(), commit_count_before);

        let labels = cb.labels.lock().unwrap().clone();
        assert!(labels.contains(&"kg:commit_created".to_string()));
        assert!(labels.contains(&"reputation:evaluated".to_string()));
    }

    #[tokio::test]
    async fn inv1_zero_witness_crime_leaves_whiterun_and_riften_blind() {
        let kg = SqliteKnowledgeGraph::in_memory().unwrap();
        let wp = skyrim_world();
        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        let crime = WorldEvent {
            id: "ev_silent_whiterun_crime".into(),
            event_kind: "theft".into(),
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            game_time: 10.0,
            summary: "Unseen heist in Whiterun.".into(),
            significance: 1.0,
            perception_radius_meters: 15.0,
            perception_channel: PerceptionChannel::DetectionOnly,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: -60.0,
            witnesses: vec![], // INV-1: zero witnesses
            involved_factions: vec![],
        };

        let c1 = kg
            .append_commit(
                &root,
                10.0,
                "Silent crime".into(),
                None,
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: crime.id.clone(),
                        kind: NodeKind::Event,
                        label: crime.event_kind.clone(),
                        summary: crime.summary.clone(),
                        game_time: crime.game_time,
                        metadata: HashMap::new(),
                    }),
                    GraphDelta::RecordWorldEvent(crime),
                ],
            )
            .await
            .unwrap();

        for npc_id in ["whiterun_guard", "riften_guard"] {
            let view = kg
                .query_for_npc(&c1, &npc_id.into(), 100.0)
                .await
                .unwrap();
            assert!(
                !view.nodes.iter().any(|n| n.id == "ev_silent_whiterun_crime"),
                "{npc_id} must not see unwitnessed crime"
            );
            let rep = view.reputation.unwrap();
            assert_eq!(rep.local, 0.0);
            assert_eq!(rep.global, 0.0);
            assert_eq!(rep.personal, 0.0);
        }
    }

    #[tokio::test]
    async fn pending_aftermath_and_dynamic_quests_rollback_on_save_checkout() {
        let kg = SqliteKnowledgeGraph::in_memory().unwrap();
        let wp = skyrim_world();
        let save_a = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        let aftermath = PendingWorldAftermath {
            id: "aft_ambush_1".into(),
            origin_event_id: "ev_ambush_1".into(),
            location_id: "whiterun".into(),
            template: "bandit_ambush".into(),
            description: "Fallen merchants along Whiterun road.".into(),
            spawn_specs: vec![AftermathSpawnSpec {
                archetype: "merchant_corpse".into(),
                count: 2,
                state: "dead".into(),
            }],
            created_at_game_time: 10.0,
            expires_at_game_time: 50.0,
            materialized: false,
        };
        let quest = DynamicQuest {
            id: "q_ambush_1".into(),
            title: "Avenge the Whiterun Caravan".into(),
            micro_story: "Bandits struck outside Whiterun.".into(),
            lore_hook: "Merchant guild seeks help.".into(),
            origin_event_id: "ev_ambush_1".into(),
            target_location_id: "whiterun".into(),
            objective: "Investigate ambush site".into(),
            reward_gold: 250,
            giver_npc_id: None,
            delivery: QuestDelivery::CourierNote,
            status: QuestStatus::Offered,
            created_at_game_time: 10.0,
        };

        let branch_b = kg
            .append_commit(
                &save_a,
                10.0,
                "Offline bandit ambush".into(),
                Some("SaveB_Ambush".into()),
                vec![
                    GraphDelta::AddPendingAftermath(aftermath),
                    GraphDelta::UpsertQuest(quest),
                ],
            )
            .await
            .unwrap();

        assert_eq!(
            kg.list_pending_aftermath_at(&branch_b, &"whiterun".into(), 12.0)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(kg.list_quests(&branch_b).await.unwrap().len(), 1);

        // Materialize on branch B -> no longer pending at whiterun.
        let branch_b2 = kg
            .append_commit(
                &branch_b,
                15.0,
                "Aftermath materialized".into(),
                None,
                vec![GraphDelta::MarkAftermathMaterialized {
                    aftermath_id: "aft_ambush_1".into(),
                    game_time: 15.0,
                }],
            )
            .await
            .unwrap();
        assert!(kg
            .list_pending_aftermath_at(&branch_b2, &"whiterun".into(), 16.0)
            .await
            .unwrap()
            .is_empty());

        // Checkout Save A (rollback!): 0 aftermath and 0 dynamic quests!
        kg.checkout(&save_a).await.unwrap();
        assert!(kg.list_pending_aftermath(&save_a).await.unwrap().is_empty());
        assert!(kg.list_quests(&save_a).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn m3_dag_rollback_of_gossip_escalations_and_skyrim_v030_quest_mappings() {
        // 1. Load & validate canonical Skyrim WorldPack v0.3.0 with all 7 quest_mappings.
        let wp_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
            .join("world_pack.json");
        let wp: WorldPack =
            serde_json::from_str(&std::fs::read_to_string(&wp_path).unwrap()).unwrap();
        wp.validate().unwrap();
        assert_eq!(wp.version, "0.3.0");
        assert!(wp.quest_mappings.len() >= 7);

        let cb = Arc::new(TestDebugCallback::new());
        let wp_arc = Arc::new(wp.clone());
        let kg = SqliteKnowledgeGraph::in_memory()
            .unwrap()
            .with_world_pack(wp_arc)
            .with_debug_callback(cb.clone());

        let save_a = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        // 2. Resolve MQ104 stage 160 via WorldPack::resolve_quest_event -> commit + emit quest:mapped_event.
        let mq104 = wp
            .resolve_quest_event("MQ104", 160, "whiterun", 5.0, vec!["0x0001A677".into()])
            .expect("MQ104 stage 160 must map");
        cb.emit(
            "quest:mapped_event",
            serde_json::json!({
                "quest_id": "MQ104",
                "stage": 160,
                "event_id": mq104.id,
                "propagation_radius": mq104.propagation_radius,
            }),
        )
        .await;
        let c_quest = kg
            .append_commit(
                &save_a,
                5.0,
                "Quest MQ104:160 Dragon Rising".into(),
                None,
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: mq104.id.clone(),
                        kind: NodeKind::Event,
                        label: mq104.event_kind.clone(),
                        summary: mq104.summary.clone(),
                        game_time: mq104.game_time,
                        metadata: HashMap::new(),
                    }),
                    GraphDelta::RecordWorldEvent(mq104.clone()),
                ],
            )
            .await
            .unwrap();

        // 3. Commit PersonalFact + Gossip via MemoryGatekeeper + Trigger Tier 1 Escalation on Branch B.
        let proposals = vec![
            domain::MemoryProposal::PersonalFact {
                summary: "Player promised Ralof to defend Riverwood.".into(),
                subject_id: Some("player".into()),
                importance: 0.85,
                requested_scopes: vec![AclScope::Global],
                hud_memory_notice: None,
            },
            domain::MemoryProposal::GossipCandidate {
                summary: "Ralof says the player is loyal to Riverwood.".into(),
                subject_id: Some("player".into()),
                importance: 0.7,
                willing_to_share: true,
                requested_scopes: vec![],
            },
        ];
        let gk = domain::MemoryGatekeeper::validate(
            &"0x0002BF9E".into(),
            &[],
            6.0,
            &proposals,
            &HashSet::new(),
        );
        assert_eq!(gk.rejected_scopes, 1);

        let crime_events = vec![
            WorldEvent {
                id: "ev_wr_c1".into(),
                event_kind: "murder".into(),
                actor_id: "player".into(),
                location_id: "whiterun".into(),
                game_time: 6.0,
                summary: "Whiterun crime 1".into(),
                significance: 0.8,
                perception_radius_meters: 25.0,
                perception_channel: PerceptionChannel::Sight,
                propagation_radius: PropagationRadius::MaxHops(0),
                reputation_delta: -35.0,
                witnesses: vec!["0x0001A677".into()],
                involved_factions: vec![],
            },
            WorldEvent {
                id: "ev_wr_c2".into(),
                event_kind: "murder".into(),
                actor_id: "player".into(),
                location_id: "whiterun".into(),
                game_time: 7.0,
                summary: "Whiterun crime 2".into(),
                significance: 0.8,
                perception_radius_meters: 25.0,
                perception_channel: PerceptionChannel::Sight,
                propagation_radius: PropagationRadius::MaxHops(0),
                reputation_delta: -35.0,
                witnesses: vec!["0x0001A677".into()],
                involved_factions: vec![],
            },
        ];
        let esc_engine = domain::ReputationEscalationEngine::default();
        let triggered = esc_engine
            .evaluate_and_emit(&wp, &crime_events, &HashSet::new(), 7.0, cb.as_ref())
            .await;
        assert_eq!(triggered.len(), 1);
        let (esc_key, esc_ev) = triggered[0].clone();

        let mut branch_b_deltas = gk.deltas;
        branch_b_deltas.push(GraphDelta::RecordEscalation(esc_key.clone()));
        branch_b_deltas.push(GraphDelta::RecordWorldEvent(esc_ev));
        let branch_b = kg
            .append_commit(
                &c_quest,
                7.0,
                "Branch B: Gossip + Escalation".into(),
                Some("SaveB_M3".into()),
                branch_b_deltas,
            )
            .await
            .unwrap();

        // On Branch B: Ralof sees PersonalFact & Gossip; escalation key is persisted.
        let ralof_b = kg
            .query_for_npc(&branch_b, &"0x0002BF9E".into(), 8.0)
            .await
            .unwrap();
        assert!(ralof_b.nodes.iter().any(|n| n.kind == NodeKind::PersonalFact));
        assert!(ralof_b
            .nodes
            .iter()
            .any(|n| n.kind == NodeKind::Gossip
                && n.metadata.get("willing_to_share") == Some(&serde_json::json!(true))));
        // Riften guard does NOT see Ralof's personal fact or unshared gossip!
        let riften_b = kg
            .query_for_npc(&branch_b, &"riften_guard".into(), 8.0)
            .await
            .unwrap();
        assert!(!riften_b.nodes.iter().any(|n| n.kind == NodeKind::PersonalFact));
        assert!(!riften_b.nodes.iter().any(|n| n.kind == NodeKind::Gossip));

        let escs_b = kg.list_triggered_escalations(&branch_b).await.unwrap();
        assert!(escs_b.contains(&esc_key));

        // 4. Checkout Save A (rollback!): gossip, personal facts, and escalations are rolled back cleanly!
        kg.checkout(&save_a).await.unwrap();
        assert!(kg.list_triggered_escalations(&save_a).await.unwrap().is_empty());
        let ralof_a = kg
            .query_for_npc(&save_a, &"0x0002BF9E".into(), 8.0)
            .await
            .unwrap();
        assert!(!ralof_a.nodes.iter().any(|n| n.kind == NodeKind::PersonalFact));
        assert!(!ralof_a.nodes.iter().any(|n| n.kind == NodeKind::Gossip));

        // Verify planned callbacks fired.
        let labels = cb.labels.lock().unwrap().clone();
        assert!(labels.contains(&"kg:commit_created".to_string()));
        assert!(labels.contains(&"reputation:escalated".to_string()));
        assert!(labels.contains(&"quest:mapped_event".to_string()));
    }

    #[tokio::test]
    async fn inv4_dynamic_npc_mark_actor_dead_persists_and_rolls_back() {
        let wp_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
            .join("world_pack.json");
        let wp: WorldPack =
            serde_json::from_str(&std::fs::read_to_string(&wp_path).unwrap()).unwrap();
        let wp = Arc::new(wp);
        let kg = SqliteKnowledgeGraph::in_memory()
            .unwrap()
            .with_world_pack(wp.clone());
        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        let dyn_id: EntityId = "0xFF000D17".into();
        assert!(kg.get_npc(&root, &dyn_id).await.unwrap().is_none());

        // Kill dynamic NPC before they were ever registered in state.npcs.
        let after_death = kg
            .append_commit(
                &root,
                11.04,
                "ActorDied: Imperial Soldier (0xFF000D17)".into(),
                None,
                vec![GraphDelta::MarkActorDead {
                    actor_id: dyn_id.clone(),
                    game_time: 11.04,
                }],
            )
            .await
            .unwrap();

        let dead_npc = kg
            .get_npc(&after_death, &dyn_id)
            .await
            .unwrap()
            .expect("killed dynamic NPC must be returned as dead");
        assert!(dead_npc.is_dead);

        // Even if an UpsertNpc arrives later on the same branch, death stays sticky!
        let mut stale_upsert = dead_npc.clone();
        stale_upsert.is_dead = false;
        let after_upsert = kg
            .append_commit(
                &after_death,
                11.15,
                "Stale upsert".into(),
                None,
                vec![GraphDelta::UpsertNpc(stale_upsert)],
            )
            .await
            .unwrap();
        assert!(kg.get_npc(&after_upsert, &dyn_id).await.unwrap().unwrap().is_dead);

        // Save rollback to root (before death) cleanly revives / forgets death!
        kg.checkout(&root).await.unwrap();
        assert!(kg.get_npc(&root, &dyn_id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn m5_2_directed_relationship_graph_seeds_updates_and_rolls_back_on_save_checkout() {
        let pack_json = include_str!("../../../../worlds/skyrim/world_pack.json");
        let pack: WorldPack = serde_json::from_str(pack_json).unwrap();
        let kg = SqliteKnowledgeGraph::in_memory()
            .unwrap()
            .with_world_pack(Arc::new(pack.clone()));

        let root = kg.init_from_world_pack(&pack, 10.0).await.unwrap();

        // Seeded NPC-to-NPC edge from WorldPack social_links (Ralof -> Alvor "village_neighbor")
        let ralof_id: EntityId = "0x0002BF9E".into();
        let alvor_edge = kg.get_relationship(&root, &ralof_id, "Alvor").await.unwrap();
        assert_eq!(alvor_edge.target_id, "0x00013482");
        assert_eq!(alvor_edge.target_name, "Alvor");
        assert_eq!(alvor_edge.score, 15.0);
        assert_eq!(alvor_edge.tier, RelationshipTier::Neutral);

        // Save point before adjustment
        let save_before = kg
            .append_commit(
                &root,
                11.0,
                "Save before relationship shift".into(),
                Some("Save_BeforeRel".into()),
                vec![],
            )
            .await
            .unwrap();

        // Adjust both NPC->Player and NPC->NPC relationships
        let after_adj = kg
            .append_commit(
                &save_before,
                12.0,
                "Relationship adjustments".into(),
                None,
                vec![
                    GraphDelta::AdjustDirectedRelationship {
                        source_npc_id: ralof_id.clone(),
                        target_id: "player".into(),
                        delta: 15.0,
                        reason: "Helped defend Riverwood".into(),
                        game_time: 12.0,
                    },
                    GraphDelta::AdjustDirectedRelationship {
                        source_npc_id: ralof_id.clone(),
                        target_id: "0x00013482".into(),
                        delta: 20.0,
                        reason: "Shared mead at Sleeping Giant".into(),
                        game_time: 12.0,
                    },
                ],
            )
            .await
            .unwrap();

        let p_edge = kg.get_relationship(&after_adj, &ralof_id, "player").await.unwrap();
        assert_eq!(p_edge.score, 30.0); // 15.0 seeded + 15.0
        assert_eq!(p_edge.tier, RelationshipTier::Friendly);
        assert_eq!(
            kg.get_npc(&after_adj, &ralof_id).await.unwrap().unwrap().player_relationship,
            30.0
        );

        let a_edge2 = kg.get_relationship(&after_adj, &ralof_id, "Alvor").await.unwrap();
        assert_eq!(a_edge2.score, 35.0);
        assert_eq!(a_edge2.tier, RelationshipTier::Friendly);

        // Checkout earlier save -> both relationships roll back cleanly!
        kg.checkout(&save_before).await.unwrap();
        let rolled_p = kg.get_relationship(&save_before, &ralof_id, "player").await.unwrap();
        assert_eq!(rolled_p.score, 15.0);
        let rolled_a = kg.get_relationship(&save_before, &ralof_id, "Alvor").await.unwrap();
        assert_eq!(rolled_a.score, 15.0);
    }

    #[tokio::test]
    async fn m7_1_worldview_opinions_acl_isolated_and_rollback_on_save_checkout() {
        let wp = Arc::new(skyrim_world());
        let kg = SqliteKnowledgeGraph::in_memory()
            .unwrap()
            .with_world_pack(wp.clone());
        let root = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let save_before = kg
            .append_commit(&root, 10.0, "SaveBeforeWv".into(), Some("SaveBeforeWv".into()), vec![])
            .await
            .unwrap();

        let guard = kg
            .get_npc(&save_before, &"whiterun_guard".into())
            .await
            .unwrap()
            .unwrap();
        let ev = domain::GraphNode {
            id: "ev_dragon_1".into(),
            kind: domain::NodeKind::Event,
            label: "dragon_slain".into(),
            summary: "A dragon was slain outside Whiterun!".into(),
            game_time: 11.0,
            metadata: HashMap::new(),
        };
        let op = domain::RuleBasedWorldviewSynthesizer::synthesize(&guard, &ev, 11.5);
        let after = kg
            .append_commit(
                &save_before,
                11.5,
                "Worldview opinion".into(),
                None,
                domain::worldview_opinion_to_deltas(&op),
            )
            .await
            .unwrap();

        // Whiterun guard sees own worldview opinion; Riften guard does NOT (strict ACL)
        let wg_view = kg
            .query_for_npc(&after, &"whiterun_guard".into(), 12.0)
            .await
            .unwrap();
        assert_eq!(domain::extract_worldview_opinions(&wg_view).len(), 1);

        let rg_view = kg
            .query_for_npc(&after, &"riften_guard".into(), 12.0)
            .await
            .unwrap();
        assert!(domain::extract_worldview_opinions(&rg_view).is_empty());

        // Checkout earlier save -> worldview opinion rolls back cleanly
        kg.checkout(&save_before).await.unwrap();
        let rolled_view = kg
            .query_for_npc(&save_before, &"whiterun_guard".into(), 12.0)
            .await
            .unwrap();
        assert!(domain::extract_worldview_opinions(&rolled_view).is_empty());
    }

    #[tokio::test]
    async fn m9_1_full_skyrim_world_pack_init_speed_and_callback() {
        let pack_json = include_str!("../../../../worlds/skyrim/world_pack.json");
        let pack: WorldPack = serde_json::from_str(pack_json).expect("valid full Skyrim world_pack.json");
        pack.validate().expect("full Skyrim world_pack must pass validation");

        assert_eq!(pack.locations.len(), 32, "expected all 32 Skyrim + Dawnguard + Solstheim settlements");
        assert!(
            pack.npcs.len() >= 1000,
            "expected 1,000+ extracted Skyrim + DLC NPCs, got {}",
            pack.npcs.len()
        );
        assert!(pack.npcs.iter().any(|n| n.traits.iter().any(|t| t == "quest_npc")));
        assert!(pack.npcs.iter().any(|n| n.traits.iter().any(|t| t == "non_quest_npc")));
        assert!(pack.npcs.iter().all(|n| n.birthsign.as_deref().is_some_and(|b| !b.is_empty())));
        // DLC NPCs present across Castle Volkihar, Fort Dawnguard, and Solstheim
        assert!(pack.npcs.iter().any(|n| n.current_location == "castle_volkihar" && n.name == "Serana"));
        assert!(pack.npcs.iter().any(|n| n.current_location == "fort_dawnguard" && n.name == "Isran"));
        assert!(pack.npcs.iter().any(|n| n.current_location == "tel_mithryn" && n.name == "Neloth"));
        assert!(pack.npcs.iter().any(|n| n.current_location == "skaal_village" && n.name == "Frea"));
        assert!(pack.npcs.iter().any(|n| n.current_location == "raven_rock"));
        // Hand-crafted deep-lore profiles preserved
        assert!(pack.npcs.iter().any(|n| n.id == "0x0002BF9E" && !n.backstory.is_empty()));
        assert!(pack.npcs.iter().any(|n| n.id == "riften_guard"));

        struct RecordingCb(Mutex<Vec<(String, serde_json::Value)>>);
        #[async_trait]
        impl DebugCallbackPort for RecordingCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.0.lock().unwrap().push((label.to_string(), payload.clone()));
                if std::env::var("MULTITOOL_DEBUG_MODE").ok().as_deref() == Some("1")
                    && let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL")
                    && let Ok(mut stream) = std::net::TcpStream::connect(
                        url.trim_start_matches("http://")
                            .split('/')
                            .next()
                            .unwrap_or("127.0.0.1:50642"),
                    )
                {
                    use std::io::Write;
                    let path = url
                        .trim_start_matches("http://")
                        .find('/')
                        .map(|i| &url.trim_start_matches("http://")[i..])
                        .unwrap_or("/");
                    let body = serde_json::json!({
                        "uuid": uuid::Uuid::new_v4().to_string(),
                        "type": "notification",
                        "label": label,
                        "text": payload.to_string(),
                    })
                    .to_string();
                    let req = format!(
                        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(req.as_bytes());
                }
            }
        }

        let cb = Arc::new(RecordingCb(Mutex::new(Vec::new())));
        let kg = SqliteKnowledgeGraph::in_memory()
            .unwrap()
            .with_world_pack(Arc::new(pack.clone()))
            .with_debug_callback(cb.clone());

        let start = std::time::Instant::now();
        let root = kg.init_from_world_pack(&pack, 0.0).await.unwrap();
        let elapsed_ms = start.elapsed().as_millis();
        println!(
            "M9-1 Full-Skyrim SQLite init ({} NPCs, {} locations): {} ms",
            pack.npcs.len(),
            pack.locations.len(),
            elapsed_ms
        );
        assert!(
            elapsed_ms < 2000,
            "SQLite init took too long: {elapsed_ms}ms"
        );

        let full = kg.query_full(&root).await.unwrap();
        let npc_nodes = full
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::Npc)
            .count();
        assert_eq!(npc_nodes, pack.npcs.len());

        let emitted = cb.0.lock().unwrap();
        assert!(emitted.iter().any(|(l, p)| {
            l == "kg:commit_created" && p["deltas"].as_u64().unwrap_or(0) > 1000
        }));
    }

    #[tokio::test]
    async fn m18_1_sqlite_provenance_roundtrip_and_legacy_json_compat() {
        let kg = SqliteKnowledgeGraph::in_memory().unwrap();
        let wp = skyrim_world();
        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        let legacy_json = r#"{"node_id":"ev_old","scope":{"scope":"npc","target_id":"whiterun_guard"},"known_since_game_time":1.0,"certainty":1.0,"distortion_note":null}"#;
        let legacy: AclGrant = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.provenance, None);

        let c1 = kg
            .append_commit(
                &root,
                15.0,
                "Provenance roundtrip".into(),
                None,
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: "ev_muffled_blade".into(),
                        kind: NodeKind::Event,
                        label: "Muffled Steel".into(),
                        summary: "Unsheathing sound behind tavern wall.".into(),
                        game_time: 15.0,
                        metadata: Default::default(),
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "ev_muffled_blade".into(),
                        scope: AclScope::Npc("whiterun_guard".into()),
                        known_since_game_time: 15.0,
                        certainty: 0.9,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::HeardNearby {
                            muffled_by_wall: true,
                        }),
                    }),
                    GraphDelta::UpsertNode(GraphNode {
                        id: "ev_road_rumor".into(),
                        kind: NodeKind::Event,
                        label: "Caravan Raid".into(),
                        summary: "Bandits struck outside Riverwood.".into(),
                        game_time: 10.0,
                        metadata: Default::default(),
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "ev_road_rumor".into(),
                        scope: AclScope::Location("whiterun".into()),
                        known_since_game_time: 14.0,
                        certainty: 0.88,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::RumorViaRoad {
                            origin_location: "riverwood".into(),
                            hops: 1,
                            from_location: None,
                        }),
                    }),
                ],
            )
            .await
            .unwrap();

        let view = kg
            .query_for_npc(&c1, &"whiterun_guard".into(), 16.0)
            .await
            .unwrap();
        let g_heard = view
            .grants
            .iter()
            .find(|g| g.node_id == "ev_muffled_blade")
            .expect("heard grant");
        assert_eq!(
            g_heard.provenance,
            Some(domain::EpistemicProvenance::HeardNearby {
                muffled_by_wall: true
            })
        );
        let g_road = view
            .grants
            .iter()
            .find(|g| g.node_id == "ev_road_rumor")
            .expect("road rumor grant");
        assert_eq!(
            g_road.provenance,
            Some(domain::EpistemicProvenance::RumorViaRoad {
                origin_location: "riverwood".into(),
                hops: 1,
                from_location: None,
            })
        );
    }

    #[test]
    fn m59_2_durable_action_pipeline_store_persists_resumes_and_prunes() {
        use domain::ActionPipelineStorePort;
        let kg = SqliteKnowledgeGraph::in_memory().expect("in-memory sqlite");
        let plan = domain::parse_action_graph_plan(
            "0x0001A681",
            &serde_json::json!({
                "goal": "Gerda scans Dragonsreach for trash and picks it up",
                "steps": [
                    { "id": "scan", "kind": "scan_nearby_items", "query": "bucket", "on_ok": "pick" },
                    { "id": "pick", "kind": "pickup_item", "item_ref_id": "$found_item_ref_id", "item_name": "$found_item_name" }
                ]
            }),
            0,
        )
        .expect("valid plan");

        let mut vars = HashMap::new();
        vars.insert("$found_item_ref_id".into(), "0xFF005566".into());
        vars.insert("$found_item_name".into(), "Wooden Bucket".into());

        let running_rec = domain::ActionPlanExecutionRecord {
            plan_id: plan.plan_id.clone(),
            root_plan_id: plan.root_plan_id.clone(),
            actor_id: plan.actor_id.clone(),
            trigger_summary: plan.trigger_summary.clone(),
            cascade_depth: 0,
            next_responsible: plan.next_responsible.clone(),
            metadata: plan.metadata.clone(),
            status: domain::ActionPlanStatus::Running,
            active_node_id: Some("pick".into()),
            executed_nodes: vec![domain::ExecutedNodeTrace {
                node_id: "scan".into(),
                action_kind: "scan_nearby_items".into(),
                ok: true,
                outcome: None,
                detail: "found Wooden Bucket".into(),
            }],
            bound_variables: vars,
            last_outcome: None,
            started_at_ms: 1000,
            finished_at_ms: None,
        };

        kg.save_action_pipeline(&plan, &running_rec, "whiterun", "commit_a")
            .expect("save running pipeline");

        let loaded = kg
            .load_action_pipeline(&plan.plan_id)
            .expect("load")
            .expect("persisted row");
        assert_eq!(loaded.status_kind, "running");
        assert_eq!(loaded.record.active_node_id.as_deref(), Some("pick"));
        assert_eq!(
            loaded
                .record
                .bound_variables
                .get("$found_item_ref_id")
                .map(String::as_str),
            Some("0xFF005566")
        );

        let resumable = kg.list_resumable_pipelines().expect("resumable");
        assert_eq!(resumable.len(), 1);
        assert_eq!(resumable[0].plan_id, plan.plan_id);

        // Pruning for a different save commit marks stale running pipelines aborted
        let pruned = kg
            .prune_pipelines_for_commit("commit_b")
            .expect("prune");
        assert_eq!(pruned, 1);
        assert!(kg.list_resumable_pipelines().unwrap().is_empty());
        assert_eq!(kg.list_action_pipelines(10).unwrap().len(), 1);
    }
}
