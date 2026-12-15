use crate::{
    AclScope, CommitId, CommitRecord, DebugCallbackPort, DomainResult, DynamicQuest, EntityId,
    EscalationKey, GraphDelta, KnowledgeGraphPort, NodeKind, NpcProfile, PendingWorldAftermath,
    RelationshipEdge, SubgraphView, WorldEvent, WorldPack,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Classification of real-time Knowledge Graph activity for live Skyrim map visualization
/// (M31-1 / journal#615).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KgActivityOp {
    /// An NPC / agent queried the KG (`query_for_npc`).
    Read,
    /// Existing KG state was mutated (ACL rumor grant, relationship/mood update, edge, death).
    Write,
    /// Brand-new nodes were created on the KG (world event, quest, memory, aftermath, NPC).
    Create,
}

impl KgActivityOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Create => "create",
        }
    }
}

/// Real-time KG activity event streamed to the live Skyrim map dashboard & Android companion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KgActivityEvent {
    pub id: String,
    pub op: KgActivityOp,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<EntityId>,
    #[serde(default)]
    pub node_ids: Vec<EntityId>,
    #[serde(default)]
    pub edge_pairs: Vec<(EntityId, EntityId)>,
    pub game_time: f64,
    pub timestamp_ms: u64,
}

/// Outbound sink receiving live KG activity pulses from [`ObservingKnowledgeGraph`].
pub trait KgActivitySink: Send + Sync {
    fn on_activity(&self, event: KgActivityEvent);
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn push_unique(vec: &mut Vec<EntityId>, seen: &mut HashSet<EntityId>, id: EntityId, cap: usize) {
    if id.is_empty() || vec.len() >= cap {
        return;
    }
    if seen.insert(id.clone()) {
        vec.push(id);
    }
}

fn push_unique_edge(
    vec: &mut Vec<(EntityId, EntityId)>,
    seen: &mut HashSet<(EntityId, EntityId)>,
    from: EntityId,
    to: EntityId,
    cap: usize,
) {
    if from.is_empty() || to.is_empty() || from == to || vec.len() >= cap {
        return;
    }
    let pair = (from, to);
    if seen.insert(pair.clone()) {
        vec.push(pair);
    }
}

/// Hexagonal decorator around any [`KnowledgeGraphPort`] that observes real-time `Read`, `Write`,
/// and `Create` activity and publishes [`KgActivityEvent`]s without duplicating KG logic (P-1).
///
/// Intentionally does NOT emit `Read` on `query_full` (used by dashboard polling) so the
/// dashboard never triggers a self-feedback loop.
pub struct ObservingKnowledgeGraph {
    inner: Arc<dyn KnowledgeGraphPort>,
    sink: Arc<dyn KgActivitySink>,
    debug_cb: Option<Arc<dyn DebugCallbackPort>>,
}

impl ObservingKnowledgeGraph {
    pub fn new(inner: Arc<dyn KnowledgeGraphPort>, sink: Arc<dyn KgActivitySink>) -> Self {
        Self {
            inner,
            sink,
            debug_cb: None,
        }
    }

    pub fn with_debug_callback(mut self, debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = Some(debug_cb);
        self
    }

    async fn emit(&self, ev: KgActivityEvent) {
        if let Some(ref cb) = self.debug_cb {
            cb.emit(
                "kg:activity_emitted",
                serde_json::json!({
                    "op": ev.op.as_str(),
                    "node_count": ev.node_ids.len(),
                    "edge_count": ev.edge_pairs.len(),
                    "summary": ev.summary,
                    "actor_id": ev.actor_id,
                }),
            )
            .await;
        }
        self.sink.on_activity(ev);
    }
}

#[async_trait]
impl KnowledgeGraphPort for ObservingKnowledgeGraph {
    async fn init_from_world_pack(
        &self,
        world_pack: &WorldPack,
        game_time: f64,
    ) -> DomainResult<CommitId> {
        self.inner.init_from_world_pack(world_pack, game_time).await
    }

    async fn append_commit(
        &self,
        parent: &CommitId,
        game_time: f64,
        summary: String,
        save_label: Option<String>,
        deltas: Vec<GraphDelta>,
    ) -> DomainResult<CommitId> {
        const MAX_NODES: usize = 48;
        const MAX_EDGES: usize = 32;

        let mut create_nodes = Vec::new();
        let mut create_seen = HashSet::new();
        let mut create_edges = Vec::new();
        let mut create_edge_seen = HashSet::new();

        let mut write_nodes = Vec::new();
        let mut write_seen = HashSet::new();
        let mut write_edges = Vec::new();
        let mut write_edge_seen = HashSet::new();

        let mut actor_id: Option<EntityId> = None;

        for d in &deltas {
            match d {
                GraphDelta::RecordWorldEvent(ev) => {
                    if actor_id.is_none() && !ev.actor_id.is_empty() {
                        actor_id = Some(ev.actor_id.clone());
                    }
                    push_unique(&mut create_nodes, &mut create_seen, ev.id.clone(), MAX_NODES);
                    push_unique(
                        &mut create_nodes,
                        &mut create_seen,
                        ev.location_id.clone(),
                        MAX_NODES,
                    );
                    push_unique_edge(
                        &mut create_edges,
                        &mut create_edge_seen,
                        ev.id.clone(),
                        ev.location_id.clone(),
                        MAX_EDGES,
                    );
                    for w in &ev.witnesses {
                        push_unique(&mut create_nodes, &mut create_seen, w.clone(), MAX_NODES);
                        push_unique_edge(
                            &mut create_edges,
                            &mut create_edge_seen,
                            ev.id.clone(),
                            w.clone(),
                            MAX_EDGES,
                        );
                    }
                }
                GraphDelta::UpsertNode(n) => {
                    push_unique(&mut create_nodes, &mut create_seen, n.id.clone(), MAX_NODES);
                    if let Some(loc) = n
                        .metadata
                        .get("location_id")
                        .or_else(|| n.metadata.get("location"))
                        .and_then(|v| v.as_str())
                    {
                        push_unique(
                            &mut create_nodes,
                            &mut create_seen,
                            loc.to_string(),
                            MAX_NODES,
                        );
                        push_unique_edge(
                            &mut create_edges,
                            &mut create_edge_seen,
                            n.id.clone(),
                            loc.to_string(),
                            MAX_EDGES,
                        );
                    }
                }
                GraphDelta::UpsertNpc(npc) => {
                    if actor_id.is_none() {
                        actor_id = Some(npc.id.clone());
                    }
                    push_unique(
                        &mut create_nodes,
                        &mut create_seen,
                        npc.id.clone(),
                        MAX_NODES,
                    );
                    push_unique(
                        &mut create_nodes,
                        &mut create_seen,
                        npc.current_location.clone(),
                        MAX_NODES,
                    );
                    push_unique_edge(
                        &mut create_edges,
                        &mut create_edge_seen,
                        npc.id.clone(),
                        npc.current_location.clone(),
                        MAX_EDGES,
                    );
                }
                GraphDelta::UpsertQuest(q) => {
                    push_unique(&mut create_nodes, &mut create_seen, q.id.clone(), MAX_NODES);
                    push_unique(
                        &mut create_nodes,
                        &mut create_seen,
                        q.target_location_id.clone(),
                        MAX_NODES,
                    );
                    push_unique_edge(
                        &mut create_edges,
                        &mut create_edge_seen,
                        q.id.clone(),
                        q.target_location_id.clone(),
                        MAX_EDGES,
                    );
                }
                GraphDelta::AddMemorySummary(m) => {
                    if actor_id.is_none() {
                        actor_id = Some(m.npc_id.clone());
                    }
                    push_unique(&mut create_nodes, &mut create_seen, m.id.clone(), MAX_NODES);
                    push_unique(
                        &mut create_nodes,
                        &mut create_seen,
                        m.npc_id.clone(),
                        MAX_NODES,
                    );
                    push_unique_edge(
                        &mut create_edges,
                        &mut create_edge_seen,
                        m.npc_id.clone(),
                        m.id.clone(),
                        MAX_EDGES,
                    );
                }
                GraphDelta::AddPendingAftermath(a) => {
                    push_unique(&mut create_nodes, &mut create_seen, a.id.clone(), MAX_NODES);
                    push_unique(
                        &mut create_nodes,
                        &mut create_seen,
                        a.location_id.clone(),
                        MAX_NODES,
                    );
                    push_unique_edge(
                        &mut create_edges,
                        &mut create_edge_seen,
                        a.id.clone(),
                        a.location_id.clone(),
                        MAX_EDGES,
                    );
                }
                GraphDelta::UpsertEdge(e) => {
                    push_unique(&mut write_nodes, &mut write_seen, e.from.clone(), MAX_NODES);
                    push_unique(&mut write_nodes, &mut write_seen, e.to.clone(), MAX_NODES);
                    push_unique_edge(
                        &mut write_edges,
                        &mut write_edge_seen,
                        e.from.clone(),
                        e.to.clone(),
                        MAX_EDGES,
                    );
                }
                GraphDelta::GrantAcl(g) => {
                    push_unique(
                        &mut write_nodes,
                        &mut write_seen,
                        g.node_id.clone(),
                        MAX_NODES,
                    );
                    let target = match &g.scope {
                        AclScope::Npc(id) | AclScope::Location(id) | AclScope::Faction(id) => {
                            Some(id.clone())
                        }
                        AclScope::Global => None,
                    };
                    if let Some(tid) = target {
                        push_unique(&mut write_nodes, &mut write_seen, tid.clone(), MAX_NODES);
                        push_unique_edge(
                            &mut write_edges,
                            &mut write_edge_seen,
                            g.node_id.clone(),
                            tid.clone(),
                            MAX_EDGES,
                        );
                        // M32-1 (journal#625): When a rumor hops along a settlement road edge,
                        // highlight the actual city-to-city road edge `(from_location -> target)`
                        // on the Skyrim parchment map.
                        if let Some(crate::EpistemicProvenance::RumorViaRoad {
                            from_location: Some(prev),
                            ..
                        }) = &g.provenance
                        {
                            push_unique(&mut write_nodes, &mut write_seen, prev.clone(), MAX_NODES);
                            push_unique_edge(
                                &mut write_edges,
                                &mut write_edge_seen,
                                prev.clone(),
                                tid,
                                MAX_EDGES,
                            );
                        }
                    }
                }
                GraphDelta::UpdateRelationship(r) => {
                    if actor_id.is_none() {
                        actor_id = Some(r.npc_id.clone());
                    }
                    push_unique(
                        &mut write_nodes,
                        &mut write_seen,
                        r.npc_id.clone(),
                        MAX_NODES,
                    );
                }
                GraphDelta::AdjustDirectedRelationship {
                    source_npc_id,
                    target_id,
                    ..
                } => {
                    if actor_id.is_none() {
                        actor_id = Some(source_npc_id.clone());
                    }
                    push_unique(
                        &mut write_nodes,
                        &mut write_seen,
                        source_npc_id.clone(),
                        MAX_NODES,
                    );
                    push_unique(
                        &mut write_nodes,
                        &mut write_seen,
                        target_id.clone(),
                        MAX_NODES,
                    );
                    push_unique_edge(
                        &mut write_edges,
                        &mut write_edge_seen,
                        source_npc_id.clone(),
                        target_id.clone(),
                        MAX_EDGES,
                    );
                }
                GraphDelta::AdjustNpcMood { npc_id, .. } => {
                    if actor_id.is_none() {
                        actor_id = Some(npc_id.clone());
                    }
                    push_unique(&mut write_nodes, &mut write_seen, npc_id.clone(), MAX_NODES);
                }
                GraphDelta::MarkActorDead { actor_id: dead, .. } => {
                    push_unique(&mut write_nodes, &mut write_seen, dead.clone(), MAX_NODES);
                }
                GraphDelta::MarkPlayerDead { .. } => {
                    push_unique(&mut write_nodes, &mut write_seen, "player".into(), MAX_NODES);
                }
                GraphDelta::MarkAftermathMaterialized { aftermath_id, .. } => {
                    push_unique(
                        &mut write_nodes,
                        &mut write_seen,
                        aftermath_id.clone(),
                        MAX_NODES,
                    );
                }
                GraphDelta::RecordEscalation(k) => {
                    push_unique(
                        &mut write_nodes,
                        &mut write_seen,
                        k.location_id.clone(),
                        MAX_NODES,
                    );
                }
            }
        }

        let summary_clone = summary.clone();
        let commit_id = self
            .inner
            .append_commit(parent, game_time, summary, save_label, deltas)
            .await?;

        let ts = now_epoch_ms();
        if !create_nodes.is_empty() {
            self.emit(KgActivityEvent {
                id: format!("kga_{}", &Uuid::new_v4().simple().to_string()[..10]),
                op: KgActivityOp::Create,
                summary: summary_clone.clone(),
                actor_id: actor_id.clone(),
                node_ids: create_nodes,
                edge_pairs: create_edges,
                game_time,
                timestamp_ms: ts,
            })
            .await;
        }
        if !write_nodes.is_empty() {
            self.emit(KgActivityEvent {
                id: format!("kga_{}", &Uuid::new_v4().simple().to_string()[..10]),
                op: KgActivityOp::Write,
                summary: summary_clone,
                actor_id,
                node_ids: write_nodes,
                edge_pairs: write_edges,
                game_time,
                timestamp_ms: ts,
            })
            .await;
        }

        Ok(commit_id)
    }

    async fn head(&self) -> DomainResult<Option<CommitId>> {
        self.inner.head().await
    }

    async fn checkout(&self, commit_id: &CommitId) -> DomainResult<CommitRecord> {
        self.inner.checkout(commit_id).await
    }

    async fn list_commits(&self) -> DomainResult<Vec<CommitRecord>> {
        self.inner.list_commits().await
    }

    async fn query_full(&self, commit_id: &CommitId) -> DomainResult<SubgraphView> {
        self.inner.query_full(commit_id).await
    }

    async fn query_for_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        current_game_time: f64,
    ) -> DomainResult<SubgraphView> {
        let view = self
            .inner
            .query_for_npc(commit_id, npc_id, current_game_time)
            .await?;

        const MAX_READ_NODES: usize = 24;
        const MAX_READ_EDGES: usize = 12;

        let mut node_ids = Vec::new();
        let mut seen = HashSet::new();
        let mut edge_pairs = Vec::new();
        let mut edge_seen = HashSet::new();

        push_unique(&mut node_ids, &mut seen, npc_id.clone(), MAX_READ_NODES);
        let npc_label = view
            .npc_profile
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| npc_id.clone());

        if let Some(ref prof) = view.npc_profile {
            if !prof.current_location.is_empty() {
                push_unique(
                    &mut node_ids,
                    &mut seen,
                    prof.current_location.clone(),
                    MAX_READ_NODES,
                );
                push_unique_edge(
                    &mut edge_pairs,
                    &mut edge_seen,
                    npc_id.clone(),
                    prof.current_location.clone(),
                    MAX_READ_EDGES,
                );
            }
        }

        // Prioritize dynamic/epistemic nodes actually read by the NPC (events, memories, quests, gossip, opinions)
        for n in &view.nodes {
            if matches!(
                n.kind,
                NodeKind::Event
                    | NodeKind::Quest
                    | NodeKind::MemorySummary
                    | NodeKind::PersonalFact
                    | NodeKind::Gossip
                    | NodeKind::Item
            ) {
                push_unique(&mut node_ids, &mut seen, n.id.clone(), MAX_READ_NODES);
                push_unique_edge(
                    &mut edge_pairs,
                    &mut edge_seen,
                    npc_id.clone(),
                    n.id.clone(),
                    MAX_READ_EDGES,
                );
            }
        }

        self.emit(KgActivityEvent {
            id: format!("kga_{}", &Uuid::new_v4().simple().to_string()[..10]),
            op: KgActivityOp::Read,
            summary: format!("{} read {} KG node(s)", npc_label, node_ids.len()),
            actor_id: Some(npc_id.clone()),
            node_ids,
            edge_pairs,
            game_time: current_game_time,
            timestamp_ms: now_epoch_ms(),
        })
        .await;

        Ok(view)
    }

    async fn list_world_events(&self, commit_id: &CommitId) -> DomainResult<Vec<WorldEvent>> {
        self.inner.list_world_events(commit_id).await
    }

    async fn list_pending_aftermath(
        &self,
        commit_id: &CommitId,
    ) -> DomainResult<Vec<PendingWorldAftermath>> {
        self.inner.list_pending_aftermath(commit_id).await
    }

    async fn list_quests(&self, commit_id: &CommitId) -> DomainResult<Vec<DynamicQuest>> {
        self.inner.list_quests(commit_id).await
    }

    async fn list_triggered_escalations(
        &self,
        commit_id: &CommitId,
    ) -> DomainResult<HashSet<EscalationKey>> {
        self.inner.list_triggered_escalations(commit_id).await
    }

    async fn get_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
    ) -> DomainResult<Option<NpcProfile>> {
        self.inner.get_npc(commit_id, npc_id).await
    }

    async fn is_player_dead(&self, commit_id: &CommitId) -> DomainResult<bool> {
        self.inner.is_player_dead(commit_id).await
    }

    async fn get_relationship(
        &self,
        commit_id: &CommitId,
        source_npc_id: &EntityId,
        target_id_or_name: &str,
    ) -> DomainResult<RelationshipEdge> {
        self.inner
            .get_relationship(commit_id, source_npc_id, target_id_or_name)
            .await
    }

    async fn list_relationships_for_npc(
        &self,
        commit_id: &CommitId,
        source_npc_id: &EntityId,
    ) -> DomainResult<Vec<RelationshipEdge>> {
        self.inner
            .list_relationships_for_npc(commit_id, source_npc_id)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AclGrant, EpistemicProvenance, GraphNode, PerceptionChannel, PropagationRadius,
        RelationshipDelta,
    };
    use std::sync::Mutex;

    struct RecordingSink {
        events: Mutex<Vec<KgActivityEvent>>,
    }

    impl KgActivitySink for RecordingSink {
        fn on_activity(&self, event: KgActivityEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    struct StubKg {
        head: Mutex<Option<CommitId>>,
    }

    #[async_trait]
    impl KnowledgeGraphPort for StubKg {
        async fn init_from_world_pack(&self, _: &WorldPack, _: f64) -> DomainResult<CommitId> {
            let id = CommitId::from("c_root");
            *self.head.lock().unwrap() = Some(id.clone());
            Ok(id)
        }
        async fn append_commit(
            &self,
            _: &CommitId,
            _: f64,
            _: String,
            _: Option<String>,
            _: Vec<GraphDelta>,
        ) -> DomainResult<CommitId> {
            let id = CommitId::from("c_next");
            *self.head.lock().unwrap() = Some(id.clone());
            Ok(id)
        }
        async fn head(&self) -> DomainResult<Option<CommitId>> {
            Ok(self.head.lock().unwrap().clone())
        }
        async fn checkout(&self, cid: &CommitId) -> DomainResult<CommitRecord> {
            Ok(CommitRecord {
                commit_id: cid.clone(),
                parent_id: None,
                save_label: None,
                game_time: 1.0,
                created_at: "now".into(),
                summary: "stub".into(),
            })
        }
        async fn list_commits(&self) -> DomainResult<Vec<CommitRecord>> {
            Ok(vec![])
        }
        async fn query_full(&self, cid: &CommitId) -> DomainResult<SubgraphView> {
            Ok(SubgraphView {
                commit_id: cid.clone(),
                viewed_as_npc: None,
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            })
        }
        async fn query_for_npc(
            &self,
            cid: &CommitId,
            npc_id: &EntityId,
            _: f64,
        ) -> DomainResult<SubgraphView> {
            Ok(SubgraphView {
                commit_id: cid.clone(),
                viewed_as_npc: Some(npc_id.clone()),
                npc_profile: Some(
                    serde_json::from_value(serde_json::json!({
                        "id": npc_id,
                        "name": "Ralof",
                        "race": "Nord",
                        "gender": "Male",
                        "current_location": "riverwood",
                        "factions": ["stormcloaks"],
                        "traits": [],
                        "base_lore": "Nord warrior",
                        "player_relationship": 10.0,
                        "capabilities": [],
                        "voice_profile": null
                    }))
                    .unwrap(),
                ),
                nodes: vec![GraphNode {
                    id: "ev_dragon_01".into(),
                    kind: NodeKind::Event,
                    label: "Dragon Slain".into(),
                    summary: "A dragon fell".into(),
                    game_time: 12.0,
                    metadata: std::collections::HashMap::new(),
                }],
                edges: vec![],
                grants: vec![],
                reputation: None,
            })
        }
        async fn list_world_events(&self, _: &CommitId) -> DomainResult<Vec<WorldEvent>> {
            Ok(vec![])
        }
        async fn list_pending_aftermath(
            &self,
            _: &CommitId,
        ) -> DomainResult<Vec<PendingWorldAftermath>> {
            Ok(vec![])
        }
        async fn list_quests(&self, _: &CommitId) -> DomainResult<Vec<DynamicQuest>> {
            Ok(vec![])
        }
        async fn list_triggered_escalations(
            &self,
            _: &CommitId,
        ) -> DomainResult<HashSet<EscalationKey>> {
            Ok(HashSet::new())
        }
        async fn get_npc(&self, _: &CommitId, _: &EntityId) -> DomainResult<Option<NpcProfile>> {
            Ok(None)
        }
        async fn is_player_dead(&self, _: &CommitId) -> DomainResult<bool> {
            Ok(false)
        }
        async fn get_relationship(
            &self,
            _: &CommitId,
            src: &EntityId,
            tgt: &str,
        ) -> DomainResult<RelationshipEdge> {
            Ok(RelationshipEdge {
                source_npc_id: src.clone(),
                target_id: tgt.into(),
                target_name: tgt.into(),
                score: 0.0,
                tier: crate::RelationshipTier::Neutral,
                reasons: vec![],
                updated_game_time: 0.0,
            })
        }
        async fn list_relationships_for_npc(
            &self,
            _: &CommitId,
            _: &EntityId,
        ) -> DomainResult<Vec<RelationshipEdge>> {
            Ok(vec![])
        }
    }

    #[tokio::test]
    async fn m31_1_observing_kg_emits_create_write_and_read_without_polling_loop() {
        let sink = Arc::new(RecordingSink {
            events: Mutex::new(Vec::new()),
        });
        let kg = ObservingKnowledgeGraph::new(
            Arc::new(StubKg {
                head: Mutex::new(Some(CommitId::from("c_root"))),
            }),
            sink.clone(),
        );

        // 1. query_full must NOT emit Read (no dashboard polling feedback loop)
        let _ = kg.query_full(&CommitId::from("c_root")).await.unwrap();
        assert!(sink.events.lock().unwrap().is_empty());

        // 2. append_commit with both Create (RecordWorldEvent) and Write (GrantAcl + UpdateRelationship)
        let _ = kg
            .append_commit(
                &CommitId::from("c_root"),
                12.0,
                "WorldEvent: dragon_slain @ whiterun".into(),
                None,
                vec![
                    GraphDelta::RecordWorldEvent(WorldEvent {
                        id: "ev_dragon_01".into(),
                        event_kind: "dragon_slain".into(),
                        actor_id: "player".into(),
                        location_id: "whiterun".into(),
                        game_time: 12.0,
                        summary: "Dragon slain".into(),
                        significance: 1.0,
                        witnesses: vec!["0x0001A677".into()],
                        involved_factions: vec![],
                        propagation_radius: PropagationRadius::Unbounded,
                        perception_channel: PerceptionChannel::Sight,
                        perception_radius_meters: 40.0,
                        reputation_delta: 35.0,
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "ev_dragon_01".into(),
                        scope: AclScope::Location("riverwood".into()),
                        known_since_game_time: 14.0,
                        certainty: 0.88,
                        distortion_note: None,
                        provenance: Some(EpistemicProvenance::RumorViaRoad {
                            hops: 1,
                            origin_location: "whiterun".into(),
                            from_location: Some("whiterun".into()),
                        }),
                    }),
                    GraphDelta::UpdateRelationship(RelationshipDelta {
                        npc_id: "0x0002BF9E".into(),
                        delta: 5.0,
                        add_trait: None,
                        reason: "heroism".into(),
                    }),
                ],
            )
            .await
            .unwrap();

        // 3. query_for_npc emits Read with NPC, location, and dynamic event nodes
        let _ = kg
            .query_for_npc(&CommitId::from("c_next"), &"0x0002BF9E".into(), 14.0)
            .await
            .unwrap();

        let recorded = sink.events.lock().unwrap().clone();
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[0].op, KgActivityOp::Create);
        assert!(recorded[0].node_ids.contains(&"ev_dragon_01".to_string()));
        assert!(recorded[0].node_ids.contains(&"whiterun".to_string()));
        assert!(recorded[0]
            .edge_pairs
            .contains(&("ev_dragon_01".into(), "whiterun".into())));

        assert_eq!(recorded[1].op, KgActivityOp::Write);
        assert!(recorded[1].node_ids.contains(&"riverwood".to_string()));
        assert!(recorded[1].node_ids.contains(&"0x0002BF9E".to_string()));
        assert!(recorded[1]
            .edge_pairs
            .contains(&("ev_dragon_01".into(), "riverwood".into())));

        assert_eq!(recorded[2].op, KgActivityOp::Read);
        assert_eq!(recorded[2].actor_id.as_deref(), Some("0x0002BF9E"));
        assert!(recorded[2].node_ids.contains(&"0x0002BF9E".to_string()));
        assert!(recorded[2].node_ids.contains(&"riverwood".to_string()));
        assert!(recorded[2].node_ids.contains(&"ev_dragon_01".to_string()));
    }
}
