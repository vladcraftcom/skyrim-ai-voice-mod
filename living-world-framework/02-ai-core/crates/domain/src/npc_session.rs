use crate::model::{CommitId, EntityId};
use crate::ports::{LlmMessage, ToolCall};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::RwLock;
use uuid::Uuid;

/// A single durable conversational turn persisted in an NPC's long-lived thread (M24-2, journal#466).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpcConversationTurn {
    pub message: LlmMessage,
    pub game_time_hours: f64,
}

/// Durable per-NPC agent session (`npc_id -> conversation_id`, journal#466).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpcConversationThread {
    pub npc_id: EntityId,
    pub conversation_id: String,
    pub branch_commit_id: CommitId,
    #[serde(default)]
    pub compacted_summary: Option<String>,
    #[serde(default)]
    pub turns: Vec<NpcConversationTurn>,
    #[serde(default)]
    pub total_turns_recorded: u64,
    #[serde(default)]
    pub compaction_count: u32,
    #[serde(default)]
    pub updated_game_time: f64,
}

/// Telemetry returned whenever a durable NPC thread compacts older turns to stay within budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpcSessionCompactionOutcome {
    pub npc_id: EntityId,
    pub conversation_id: String,
    pub compacted_turns: usize,
    pub remaining_turns: usize,
    pub compaction_count: u32,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct PersistedSessionsState {
    active_threads: HashMap<EntityId, NpcConversationThread>,
    commit_snapshots: HashMap<CommitId, HashMap<EntityId, NpcConversationThread>>,
}

/// Thread-safe, disk-backed durable per-NPC conversation store with save/KG-branch snapshots
/// and automatic context compaction (M24-2, journal#466).
pub struct NpcConversationStore {
    path: Option<PathBuf>,
    max_turns_before_compact: usize,
    keep_recent_turns: usize,
    state: RwLock<PersistedSessionsState>,
}

impl Default for NpcConversationStore {
    fn default() -> Self {
        Self::in_memory(24)
    }
}

impl NpcConversationStore {
    /// Creates an in-memory store (for tests and ephemeral runs).
    pub fn in_memory(max_turns_before_compact: usize) -> Self {
        let max_turns = max_turns_before_compact.max(4);
        Self {
            path: None,
            max_turns_before_compact: max_turns,
            keep_recent_turns: (max_turns / 2).max(2),
            state: RwLock::new(PersistedSessionsState::default()),
        }
    }

    /// Opens or creates a disk-persisted durable NPC session store.
    pub fn open(path: PathBuf, max_turns_before_compact: usize) -> Self {
        let loaded = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<PersistedSessionsState>(&s).ok())
            .unwrap_or_default();
        let max_turns = max_turns_before_compact.max(4);
        Self {
            path: Some(path),
            max_turns_before_compact: max_turns,
            keep_recent_turns: (max_turns / 2).max(2),
            state: RwLock::new(loaded),
        }
    }

    fn persist_locked(&self, state: &PersistedSessionsState) {
        let Some(ref path) = self.path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(state) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    fn sanitize_id(npc_id: &str) -> String {
        npc_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(24)
            .collect()
    }

    /// Returns the NPC's durable thread, creating a stable `conversation_id` on first contact.
    /// Returns `(thread, resumed)` where `resumed == true` if an existing thread was continued.
    pub fn get_or_create_thread(
        &self,
        npc_id: &str,
        commit_id: &str,
        game_time_hours: f64,
    ) -> (NpcConversationThread, bool) {
        let mut guard = self.state.write().unwrap();
        if let Some(existing) = guard.active_threads.get(npc_id).cloned() {
            return (existing, true);
        }
        let conv_id = format!(
            "conv_{}_{}",
            Self::sanitize_id(npc_id),
            &Uuid::new_v4().simple().to_string()[..8]
        );
        let thread = NpcConversationThread {
            npc_id: npc_id.to_string(),
            conversation_id: conv_id,
            branch_commit_id: commit_id.to_string(),
            compacted_summary: None,
            turns: Vec::new(),
            total_turns_recorded: 0,
            compaction_count: 0,
            updated_game_time: game_time_hours,
        };
        guard
            .active_threads
            .insert(npc_id.to_string(), thread.clone());
        self.persist_locked(&guard);
        (thread, false)
    }

    /// Looks up the active thread for `npc_id` without creating one.
    pub fn get_thread(&self, npc_id: &str) -> Option<NpcConversationThread> {
        self.state
            .read()
            .unwrap()
            .active_threads
            .get(npc_id)
            .cloned()
    }

    /// Builds the `Vec<LlmMessage>` history prefix (compacted summary + recent turns) to inject
    /// into `LlmRequest::turn_messages` so the NPC continues its exact same conversation thread.
    pub fn build_history_messages(&self, npc_id: &str) -> Vec<LlmMessage> {
        let guard = self.state.read().unwrap();
        let Some(thread) = guard.active_threads.get(npc_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(ref summary) = thread.compacted_summary
            && !summary.trim().is_empty()
        {
            out.push(LlmMessage::System {
                content: format!(
                    "[DURABLE NPC CONVERSATION SUMMARY ({})]: {}",
                    thread.conversation_id, summary
                ),
            });
        }
        for turn in &thread.turns {
            out.push(turn.message.clone());
        }
        out
    }

    /// Appends completed turn messages to `npc_id`'s durable thread, compacts older turns if the
    /// thread exceeds `max_turns_before_compact`, snapshots the state under `commit_id`, and persists.
    pub fn append_turns(
        &self,
        npc_id: &str,
        commit_id: &str,
        game_time_hours: f64,
        new_messages: Vec<LlmMessage>,
    ) -> Option<NpcSessionCompactionOutcome> {
        if new_messages.is_empty() {
            return None;
        }
        let mut guard = self.state.write().unwrap();
        let thread = guard
            .active_threads
            .entry(npc_id.to_string())
            .or_insert_with(|| NpcConversationThread {
                npc_id: npc_id.to_string(),
                conversation_id: format!(
                    "conv_{}_{}",
                    Self::sanitize_id(npc_id),
                    &Uuid::new_v4().simple().to_string()[..8]
                ),
                branch_commit_id: commit_id.to_string(),
                compacted_summary: None,
                turns: Vec::new(),
                total_turns_recorded: 0,
                compaction_count: 0,
                updated_game_time: game_time_hours,
            });

        thread.branch_commit_id = commit_id.to_string();
        thread.updated_game_time = game_time_hours;
        for msg in new_messages {
            thread.turns.push(NpcConversationTurn {
                message: msg,
                game_time_hours,
            });
            thread.total_turns_recorded = thread.total_turns_recorded.saturating_add(1);
        }

        let mut compaction_outcome = None;
        if thread.turns.len() > self.max_turns_before_compact {
            let drain_count = thread.turns.len().saturating_sub(self.keep_recent_turns);
            if drain_count > 0 {
                let drained: Vec<NpcConversationTurn> = thread.turns.drain(..drain_count).collect();
                let digest = summarize_turns_for_compaction(&drained);
                let merged = match thread.compacted_summary.take() {
                    Some(prev) if !prev.trim().is_empty() => {
                        let combined = format!("{prev} | {digest}");
                        // Keep compacted summary bounded to ~1200 chars.
                        if combined.chars().count() > 1200 {
                            combined
                                .chars()
                                .rev()
                                .take(1200)
                                .collect::<String>()
                                .chars()
                                .rev()
                                .collect()
                        } else {
                            combined
                        }
                    }
                    _ => digest,
                };
                thread.compacted_summary = Some(merged);
                thread.compaction_count = thread.compaction_count.saturating_add(1);
                compaction_outcome = Some(NpcSessionCompactionOutcome {
                    npc_id: npc_id.to_string(),
                    conversation_id: thread.conversation_id.clone(),
                    compacted_turns: drain_count,
                    remaining_turns: thread.turns.len(),
                    compaction_count: thread.compaction_count,
                });
            }
        }

        if !commit_id.trim().is_empty() {
            let snap = guard.active_threads.clone();
            guard.commit_snapshots.insert(commit_id.to_string(), snap);
        }
        self.persist_locked(&guard);
        compaction_outcome
    }

    /// Explicitly snapshots all active NPC threads under `commit_id` (e.g. on `SessionSave`).
    pub fn snapshot_commit(&self, commit_id: &str) {
        if commit_id.trim().is_empty() {
            return;
        }
        let mut guard = self.state.write().unwrap();
        let snap = guard.active_threads.clone();
        guard.commit_snapshots.insert(commit_id.to_string(), snap);
        self.persist_locked(&guard);
    }

    /// Restores the exact NPC conversation threads captured at `commit_id` (e.g. on save rollback).
    /// Returns `true` if a snapshot existed and was restored.
    pub fn restore_commit(&self, commit_id: &str) -> bool {
        let mut guard = self.state.write().unwrap();
        if let Some(snap) = guard.commit_snapshots.get(commit_id).cloned() {
            guard.active_threads = snap;
            self.persist_locked(&guard);
            return true;
        }
        false
    }

    /// Lists all active durable NPC conversation threads (for dashboard inspection).
    pub fn list_threads(&self) -> Vec<NpcConversationThread> {
        let mut out: Vec<NpcConversationThread> = self
            .state
            .read()
            .unwrap()
            .active_threads
            .values()
            .cloned()
            .collect();
        out.sort_by(|a, b| b.updated_game_time.total_cmp(&a.updated_game_time));
        out
    }
}

fn summarize_turns_for_compaction(turns: &[NpcConversationTurn]) -> String {
    let mut parts = Vec::new();
    for t in turns {
        let snippet = match &t.message {
            LlmMessage::User { content } => {
                format!("Player: {}", truncate_chars(content.trim(), 90))
            }
            LlmMessage::Assistant {
                content,
                tool_calls,
            } => {
                let text = content.as_deref().unwrap_or("").trim();
                if !text.is_empty() {
                    format!("NPC: {}", truncate_chars(text, 90))
                } else if !tool_calls.is_empty() {
                    let names: Vec<&str> = tool_calls.iter().map(|c: &ToolCall| c.name.as_str()).collect();
                    format!("NPC tools: [{}]", names.join(", "))
                } else {
                    continue;
                }
            }
            LlmMessage::Tool { name, .. } => format!("Tool({name})"),
            LlmMessage::System { .. } => continue,
        };
        parts.push(snippet);
    }
    parts.join("; ")
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m24_2_durable_npc_session_persists_reloads_rolls_back_and_compacts() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "skyrim_ai_m24_2_sessions_{}",
            Uuid::new_v4().simple()
        ));
        let path = tmp_dir.join("npc_sessions.json");

        let store = NpcConversationStore::open(path.clone(), 4);
        let (t1, resumed1) = store.get_or_create_thread("0x0001A66A", "commit_1", 10.0);
        assert!(!resumed1);
        let conv_id = t1.conversation_id.clone();

        // Turn 1 recorded on commit_1
        assert!(store
            .append_turns(
                "0x0001A66A",
                "commit_1",
                10.0,
                vec![
                    LlmMessage::User {
                        content: "Hello Amren, how is your family sword?".into(),
                    },
                    LlmMessage::Assistant {
                        content: Some("Bandits still have it, friend.".into()),
                        tool_calls: vec![],
                    },
                ],
            )
            .is_none());

        // Turn 2 + Turn 3 on commit_2 triggers compaction (> 4 messages)
        let compact = store.append_turns(
            "0x0001A66A",
            "commit_2",
            12.0,
            vec![
                LlmMessage::User {
                    content: "I found a lead at Halted Stream Camp.".into(),
                },
                LlmMessage::Assistant {
                    content: Some("Be careful out there!".into()),
                    tool_calls: vec![],
                },
                LlmMessage::User {
                    content: "I will bring it back tonight.".into(),
                },
            ],
        );
        let compact = compact.expect("expected compaction after exceeding 4 turns");
        assert_eq!(compact.conversation_id, conv_id);
        assert_eq!(compact.compaction_count, 1);
        assert!(compact.compacted_turns >= 2);

        // Simulate sidecar restart: reload from disk -> exact same conversation_id & history!
        let reloaded = NpcConversationStore::open(path.clone(), 4);
        let (t2, resumed2) = reloaded.get_or_create_thread("0x0001A66A", "commit_2", 12.5);
        assert!(resumed2);
        assert_eq!(t2.conversation_id, conv_id);
        assert!(t2.compacted_summary.is_some());
        let hist = reloaded.build_history_messages("0x0001A66A");
        assert!(matches!(&hist[0], LlmMessage::System { content } if content.contains("DURABLE NPC CONVERSATION SUMMARY")));

        // Save-branch rollback to commit_1 restores exact pre-compaction state!
        assert!(reloaded.restore_commit("commit_1"));
        let rolled = reloaded.get_thread("0x0001A66A").unwrap();
        assert_eq!(rolled.conversation_id, conv_id);
        assert_eq!(rolled.turns.len(), 2);
        assert!(rolled.compacted_summary.is_none());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
