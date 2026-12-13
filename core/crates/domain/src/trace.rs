use crate::model::{CommitId, EntityId};
use crate::prompt_engine::RenderedBlock;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::RwLock;

pub const DEFAULT_MAX_DIALOGUE_TRACES: usize = 100;

/// Category of an AI cognition/dialogue turn captured for dashboard inspection (journal#200).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogueTraceKind {
    PlayerDialogue,
    AmbientMonologue,
    WorldviewSynthesis,
    ProactiveCallback,
    RadiantBanter,
}

/// One bounded PASM / tool-loop step inside an AI dialogue turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DialogueStepTrace {
    pub step: usize,
    pub phase: String,
    pub state_augmentation: String,
    #[serde(default)]
    pub tool_calls: Vec<String>,
    #[serde(default)]
    pub reply_excerpt: String,
}

/// Complete observability record for one AI turn: input, reply, actual prompt,
/// PASM steps, active KG node IDs injected into the prompt, and token/cost telemetry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DialogueTraceRecord {
    pub id: String,
    pub timestamp_ms: u64,
    pub commit_id: CommitId,
    pub game_time: f64,
    pub npc_id: EntityId,
    pub npc_name: String,
    pub kind: DialogueTraceKind,
    pub input_text: String,
    pub reply_text: String,
    pub rendered_system_prompt: String,
    #[serde(default)]
    pub prompt_blocks: Vec<RenderedBlock>,
    #[serde(default)]
    pub pasm_steps: Vec<DialogueStepTrace>,
    #[serde(default)]
    pub active_node_ids: Vec<EntityId>,
    pub model: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub estimated_usd: f64,
}

/// Thread-safe bounded ring-buffer of recent `DialogueTraceRecord`s for the Web Dashboard.
#[derive(Debug)]
pub struct DialogueTraceStore {
    max_entries: usize,
    records: RwLock<VecDeque<DialogueTraceRecord>>,
}

impl Default for DialogueTraceStore {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_DIALOGUE_TRACES)
    }
}

impl DialogueTraceStore {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            records: RwLock::new(VecDeque::new()),
        }
    }

    pub fn push(&self, record: DialogueTraceRecord) {
        if let Ok(mut guard) = self.records.write() {
            if guard.len() >= self.max_entries {
                guard.pop_front();
            }
            guard.push_back(record);
        }
    }

    /// Returns matching traces newest-first.
    pub fn list(
        &self,
        npc_id: Option<&str>,
        commit_id: Option<&str>,
    ) -> Vec<DialogueTraceRecord> {
        let Ok(guard) = self.records.read() else {
            return Vec::new();
        };
        guard
            .iter()
            .rev()
            .filter(|r| npc_id.is_none_or(|n| r.npc_id == n))
            .filter(|r| commit_id.is_none_or(|c| r.commit_id == c))
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.records.read().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, npc_id: &str, commit_id: &str) -> DialogueTraceRecord {
        DialogueTraceRecord {
            id: id.into(),
            timestamp_ms: 1000,
            commit_id: commit_id.into(),
            game_time: 10.0,
            npc_id: npc_id.into(),
            npc_name: "Ralof".into(),
            kind: DialogueTraceKind::PlayerDialogue,
            input_text: "Hello".into(),
            reply_text: "Well met.".into(),
            rendered_system_prompt: "You are Ralof.".into(),
            prompt_blocks: vec![],
            pasm_steps: vec![],
            active_node_ids: vec!["ev_1".into(), "loc_riverwood".into()],
            model: "mock-llm".into(),
            prompt_tokens: 100,
            completion_tokens: 20,
            estimated_usd: 0.0001,
        }
    }

    #[test]
    fn ring_buffer_evicts_oldest_and_filters_newest_first() {
        let store = DialogueTraceStore::new(2);
        store.push(sample("t1", "ralof", "c1"));
        store.push(sample("t2", "hadvar", "c2"));
        store.push(sample("t3", "ralof", "c3"));

        assert_eq!(store.len(), 2);
        let all = store.list(None, None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, "t3");
        assert_eq!(all[1].id, "t2");

        let ralof_only = store.list(Some("ralof"), None);
        assert_eq!(ralof_only.len(), 1);
        assert_eq!(ralof_only[0].id, "t3");
    }
}
