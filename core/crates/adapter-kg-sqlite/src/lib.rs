use async_trait::async_trait;
use chrono::Utc;
use domain::{
    AclGrant, AclScope, CommitId, CommitRecord, DebugCallbackPort, DomainError, DomainResult,
    EntityId, GraphDelta, GraphEdge, GraphNode, KnowledgeGraphPort, NodeKind, NoopDebugCallback,
    NpcProfile, SubgraphView, WorldEvent, WorldPack, new_commit_id,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub struct SqliteKnowledgeGraph {
    conn: Mutex<Connection>,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

#[derive(Default)]
struct MaterializedState {
    nodes: BTreeMap<EntityId, GraphNode>,
    edges: Vec<GraphEdge>,
    npcs: BTreeMap<EntityId, NpcProfile>,
    grants: Vec<AclGrant>,
    events: Vec<WorldEvent>,
}

impl SqliteKnowledgeGraph {
    pub fn open<P: AsRef<Path>>(path: P) -> DomainResult<Self> {
        let conn = Connection::open(path).map_err(|e| DomainError::GraphError(e.to_string()))?;
        let graph = Self {
            conn: Mutex::new(conn),
            debug_cb: Arc::new(NoopDebugCallback),
        };
        graph.init_schema()?;
        Ok(graph)
    }

    pub fn in_memory() -> DomainResult<Self> {
        let conn =
            Connection::open_in_memory().map_err(|e| DomainError::GraphError(e.to_string()))?;
        let graph = Self {
            conn: Mutex::new(conn),
            debug_cb: Arc::new(NoopDebugCallback),
        };
        graph.init_schema()?;
        Ok(graph)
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

    /// FTS5 search strictly filtered by the NPC's ACL-visible nodes at `commit_id`.
    pub async fn search_for_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        query: &str,
    ) -> DomainResult<Vec<GraphNode>> {
        let visible = self.query_for_npc(commit_id, npc_id).await?;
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

    fn materialize(conn: &Connection, commit_id: &CommitId) -> DomainResult<MaterializedState> {
        let chain = Self::ancestor_chain(conn, commit_id)?;
        let mut state = MaterializedState::default();

        let mut stmt = conn
            .prepare("SELECT payload_json FROM commit_deltas WHERE commit_id = ?1 ORDER BY seq ASC")
            .map_err(|e| DomainError::GraphError(e.to_string()))?;

        for cid in chain {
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
            GraphDelta::UpsertNpc(npc) => {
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
                    ]),
                };
                state.nodes.insert(npc.id.clone(), npc_node);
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

        for delta in deltas {
            let payload_json = serde_json::to_string(delta)
                .map_err(|e| DomainError::GraphError(e.to_string()))?;
            tx.execute(
                "INSERT INTO commit_deltas (commit_id, op_type, payload_json) VALUES (?1, ?2, ?3)",
                params![commit_id, Self::delta_op_name(delta), payload_json],
            )
            .map_err(|e| DomainError::GraphError(e.to_string()))?;

            match delta {
                GraphDelta::UpsertNode(n) => {
                    tx.execute(
                        "INSERT INTO nodes_fts (commit_id, node_id, label, summary) VALUES (?1, ?2, ?3, ?4)",
                        params![commit_id, n.id, n.label, n.summary],
                    )
                    .map_err(|e| DomainError::GraphError(e.to_string()))?;
                }
                GraphDelta::AddMemorySummary(m) => {
                    tx.execute(
                        "INSERT INTO nodes_fts (commit_id, node_id, label, summary) VALUES (?1, ?2, ?3, ?4)",
                        params![commit_id, m.id, format!("memory:{}", m.npc_id), m.summary],
                    )
                    .map_err(|e| DomainError::GraphError(e.to_string()))?;
                }
                _ => {}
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
            }));
        }

        for road in &world_pack.roads {
            deltas.push(GraphDelta::UpsertEdge(GraphEdge {
                from: road.from.clone(),
                to: road.to.clone(),
                relation: "road".into(),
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
            }));
        }

        for npc in &world_pack.npcs {
            deltas.push(GraphDelta::UpsertNpc(npc.clone()));
            deltas.push(GraphDelta::UpsertEdge(GraphEdge {
                from: npc.id.clone(),
                to: npc.current_location.clone(),
                relation: "located_in".into(),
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
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let state = Self::materialize(&conn, commit_id)?;
        Ok(SubgraphView {
            commit_id: commit_id.clone(),
            viewed_as_npc: None,
            npc_profile: None,
            nodes: state.nodes.into_values().collect(),
            edges: state.edges,
            grants: state.grants,
        })
    }

    async fn query_for_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
    ) -> DomainResult<SubgraphView> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        let state = Self::materialize(&conn, commit_id)?;
        let npc = state
            .npcs
            .get(npc_id)
            .cloned()
            .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;

        let factions: HashSet<&str> = npc.factions.iter().map(|s| s.as_str()).collect();
        let visible_grants: Vec<AclGrant> = state
            .grants
            .into_iter()
            .filter(|g| match &g.scope {
                AclScope::Global => true,
                AclScope::Npc(id) => id == &npc.id,
                AclScope::Location(loc) => loc == &npc.current_location,
                AclScope::Faction(f) => factions.contains(f.as_str()),
            })
            .collect();

        let visible_ids: HashSet<&str> = visible_grants
            .iter()
            .map(|g| g.node_id.as_str())
            .collect();

        let nodes: Vec<GraphNode> = state
            .nodes
            .into_values()
            .filter(|n| visible_ids.contains(n.id.as_str()) || n.id == npc.id)
            .collect();

        let edges: Vec<GraphEdge> = state
            .edges
            .into_iter()
            .filter(|e| {
                (visible_ids.contains(e.from.as_str()) || e.from == npc.id)
                    && (visible_ids.contains(e.to.as_str()) || e.to == npc.id)
            })
            .collect();

        Ok(SubgraphView {
            commit_id: commit_id.clone(),
            viewed_as_npc: Some(npc.id.clone()),
            npc_profile: Some(npc),
            nodes,
            edges,
            grants: visible_grants,
        })
    }

    async fn list_world_events(&self, commit_id: &CommitId) -> DomainResult<Vec<WorldEvent>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        Ok(Self::materialize(&conn, commit_id)?.events)
    }

    async fn get_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
    ) -> DomainResult<Option<NpcProfile>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| DomainError::GraphError(e.to_string()))?;
        Ok(Self::materialize(&conn, commit_id)?
            .npcs
            .get(npc_id)
            .cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{
        Faction, GraphDistancePropagator, Location, MemorySummary, PropagationPolicyPort,
        RelationshipDelta, RoadEdge, SettlementTier,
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
            .query_for_npc(&branch_b, &"whiterun_guard".into())
            .await
            .unwrap();
        let ids_b: HashSet<_> = sub_b.nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(ids_b.contains("ev_dragon_b"));
        assert!(ids_b.contains("mem_b"));
        assert!(!ids_b.contains("ev_theft_c"));
        assert_eq!(sub_b.npc_profile.unwrap().player_relationship, 25.0);

        // Verify Branch C state: knows theft, does NOT know dragon or mem_b, relationship = -15
        let sub_c = kg
            .query_for_npc(&branch_c, &"whiterun_guard".into())
            .await
            .unwrap();
        let ids_c: HashSet<_> = sub_c.nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(ids_c.contains("ev_theft_c"));
        assert!(!ids_c.contains("ev_dragon_b"));
        assert!(!ids_c.contains("mem_b"));
        assert_eq!(sub_c.npc_profile.unwrap().player_relationship, -15.0);

        // Verify DAG has 3 commits total and both branches share parent save_a
        let commits = kg.list_commits().await.unwrap();
        assert_eq!(commits.len(), 3);
        assert!(cb.labels.lock().unwrap().contains(&"kg:commit_created".to_string()));
    }

    #[tokio::test]
    async fn per_npc_acl_and_fts5_isolate_riften_until_rumor_arrives() {
        let cb = Arc::new(TestDebugCallback::new());
        let kg = SqliteKnowledgeGraph::in_memory()
            .unwrap()
            .with_debug_callback(cb.clone());
        let wp = skyrim_world();
        let prop = GraphDistancePropagator;

        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();
        let ev = WorldEvent {
            id: "ev_watchtower".into(),
            event_kind: "dragon_slain".into(),
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            game_time: 10.0,
            summary: "Dragon Mirmulnir destroyed at Western Watchtower.".into(),
            significance: 1.0,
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
                    GraphDelta::RecordWorldEvent(ev.clone()),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: ev.id.clone(),
                        scope: AclScope::Npc("whiterun_guard".into()),
                        known_since_game_time: 10.0,
                        certainty: 1.0,
                        distortion_note: None,
                    }),
                ],
            )
            .await
            .unwrap();

        // At t=10h: Whiterun guard finds "Mirmulnir" via FTS5, Riften guard gets 0 hits!
        let whiterun_hits = kg
            .search_for_npc(&c1, &"whiterun_guard".into(), "Mirmulnir")
            .await
            .unwrap();
        let riften_hits_early = kg
            .search_for_npc(&c1, &"riften_guard".into(), "Mirmulnir")
            .await
            .unwrap();
        assert_eq!(whiterun_hits.len(), 1);
        assert_eq!(riften_hits_early.len(), 0);

        // Advance time to t=30h (travel_hours=24 * 0.75 * 0.7 = 12.6h -> rumor reaches Riften!)
        let full = kg.query_full(&c1).await.unwrap();
        let new_grants = prop.compute_new_grants(&wp, &[ev], &full.grants, 30.0);
        assert!(new_grants
            .iter()
            .any(|g| g.scope == AclScope::Location("riften".into())));

        let c2 = kg
            .append_commit(
                &c1,
                30.0,
                "Rumor reached Riften".into(),
                None,
                new_grants.into_iter().map(GraphDelta::GrantAcl).collect(),
            )
            .await
            .unwrap();

        cb.emit(
            "rumor:propagated",
            serde_json::json!({ "commit_id": c2, "reached": "riften" }),
        )
        .await;

        let riften_hits_after = kg
            .search_for_npc(&c2, &"riften_guard".into(), "Mirmulnir")
            .await
            .unwrap();
        assert_eq!(riften_hits_after.len(), 1);
    }
}
