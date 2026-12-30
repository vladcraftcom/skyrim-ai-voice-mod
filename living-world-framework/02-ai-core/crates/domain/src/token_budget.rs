use crate::model::{NodeKind, SubgraphView};
use crate::ports::LlmMessage;
use serde::{Deserialize, Serialize};
use std::sync::RwLock;

/// Configurable token-limiting & context-compaction policy for multi-step PASM dialogue loops
/// (implements journal#161; integrates with `AiCostTracker` from journal#153).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenBudgetPolicy {
    /// Maximum total character budget for per-turn dialogue + knowledge context.
    pub max_context_chars: usize,
    /// Maximum recent conversation turns retained per NPC.
    pub max_recent_turns_per_npc: usize,
    /// Maximum characters allowed for any single `role: "tool"` observation payload.
    pub max_tool_observation_chars: usize,
    /// Whether transient tool call/observation messages are pruned after the turn completes.
    pub prune_tool_observations_after_turn: bool,
    /// Optional session USD soft cap (emits `budget:soft_cap_reached` when crossed).
    pub session_usd_soft_cap: Option<f64>,
}

impl Default for TokenBudgetPolicy {
    fn default() -> Self {
        Self {
            max_context_chars: 8_000,
            max_recent_turns_per_npc: 12,
            max_tool_observation_chars: 600,
            prune_tool_observations_after_turn: true,
            session_usd_soft_cap: Some(1.00),
        }
    }
}

/// Thread-safe runtime store for `TokenBudgetPolicy`, inspectable & tunable live via Dashboard API.
#[derive(Debug, Default)]
pub struct TokenBudgetStore {
    policy: RwLock<TokenBudgetPolicy>,
}

impl TokenBudgetStore {
    pub fn new(policy: TokenBudgetPolicy) -> Self {
        Self {
            policy: RwLock::new(policy),
        }
    }

    pub fn get(&self) -> TokenBudgetPolicy {
        self.policy.read().unwrap().clone()
    }

    pub fn set(&self, mut policy: TokenBudgetPolicy) -> TokenBudgetPolicy {
        policy.max_context_chars = policy.max_context_chars.max(256);
        policy.max_recent_turns_per_npc = policy.max_recent_turns_per_npc.max(1);
        policy.max_tool_observation_chars = policy.max_tool_observation_chars.max(64);
        *self.policy.write().unwrap() = policy.clone();
        policy
    }
}

/// Deterministic fast token estimator (~4 chars per token).
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// Truncates an oversized `role: "tool"` observation payload cleanly to `max_chars`,
/// returning `(possibly_truncated_text, dropped_char_count)`.
pub fn prune_tool_observation(raw: &str, max_chars: usize) -> (String, usize) {
    let total = raw.chars().count();
    if total <= max_chars {
        return (raw.to_string(), 0);
    }
    let dropped = total - max_chars;
    let prefix: String = raw.chars().take(max_chars).collect();
    (format!("{prefix}...[truncated {dropped} chars]"), dropped)
}

fn message_char_len(msg: &LlmMessage) -> usize {
    match msg {
        LlmMessage::System { content } | LlmMessage::User { content } => content.chars().count(),
        LlmMessage::Assistant {
            content,
            tool_calls,
        } => {
            let c = content.as_ref().map(|s| s.chars().count()).unwrap_or(0);
            let tc: usize = tool_calls
                .iter()
                .map(|t| t.name.len() + t.arguments.to_string().len())
                .sum();
            c + tc
        }
        LlmMessage::Tool { name, content, .. } => name.len() + content.chars().count(),
    }
}

/// Compacts `turn_messages` so total character count stays within `max_context_chars`,
/// dropping oldest messages first while preserving tool-call / tool-result pairing:
/// an `Assistant` with non-empty `tool_calls` is always dropped together with its
/// immediately following `Tool` response messages, so the returned slice NEVER starts
/// with an orphaned `LlmMessage::Tool` (which OpenAI/Anthropic APIs reject with HTTP 400).
/// Returns `(compacted_messages, dropped_message_count)`.
pub fn compact_turn_messages(
    messages: &[LlmMessage],
    max_context_chars: usize,
) -> (Vec<LlmMessage>, usize) {
    let total_chars: usize = messages.iter().map(message_char_len).sum();
    if total_chars <= max_context_chars || messages.len() <= 2 {
        return (messages.to_vec(), 0);
    }

    let mut out: Vec<LlmMessage> = messages.to_vec();
    let mut dropped = 0usize;
    let mut current_chars = total_chars;

    while current_chars > max_context_chars && out.len() > 2 {
        let removed = out.remove(0);
        let removed_had_tool_calls = matches!(
            &removed,
            LlmMessage::Assistant { tool_calls, .. } if !tool_calls.is_empty()
        );
        current_chars = current_chars.saturating_sub(message_char_len(&removed));
        dropped += 1;

        // If we dropped an Assistant message with tool_calls, also drop all immediately
        // following Tool result messages so we never leave orphaned role:"tool" messages.
        if removed_had_tool_calls {
            while matches!(out.first(), Some(LlmMessage::Tool { .. })) {
                let orphan = out.remove(0);
                current_chars = current_chars.saturating_sub(message_char_len(&orphan));
                dropped += 1;
            }
        }
    }

    // Final safety invariant: never return a slice starting with an orphaned Tool message.
    while matches!(out.first(), Some(LlmMessage::Tool { .. })) {
        let orphan = out.remove(0);
        let _ = orphan;
        dropped += 1;
    }

    (out, dropped)
}

/// Trims lower-priority / oldest `SubgraphView` knowledge nodes when total summary text exceeds
/// `max_context_chars`, preserving `MemorySummary` and newest `Event` nodes first.
/// Returns `(trimmed_view, dropped_node_count)`.
pub fn trim_knowledge_nodes(
    knowledge: &SubgraphView,
    max_context_chars: usize,
) -> (SubgraphView, usize) {
    let total_chars: usize = knowledge
        .nodes
        .iter()
        .map(|n| n.label.len() + n.summary.chars().count() + 16)
        .sum();
    if total_chars <= max_context_chars {
        return (knowledge.clone(), 0);
    }

    let mut indexed: Vec<(usize, &crate::model::GraphNode)> =
        knowledge.nodes.iter().enumerate().collect();
    // Sort by priority: MemorySummary > Event (newest first) > other kinds (newest first)
    indexed.sort_by(|(_, a), (_, b)| {
        let rank = |k: &NodeKind| match k {
            NodeKind::MemorySummary => 0,
            NodeKind::Event => 1,
            NodeKind::PersonalFact | NodeKind::Gossip => 2,
            _ => 3,
        };
        rank(&a.kind)
            .cmp(&rank(&b.kind))
            .then_with(|| b.game_time.total_cmp(&a.game_time))
    });

    let mut kept_indices = Vec::new();
    let mut acc = 0usize;
    for (idx, node) in indexed {
        let cost = node.label.len() + node.summary.chars().count() + 16;
        if acc + cost <= max_context_chars || kept_indices.is_empty() {
            acc += cost;
            kept_indices.push(idx);
        }
    }
    kept_indices.sort_unstable();

    let dropped = knowledge.nodes.len().saturating_sub(kept_indices.len());
    let mut trimmed = knowledge.clone();
    trimmed.nodes = kept_indices
        .into_iter()
        .map(|i| knowledge.nodes[i].clone())
        .collect();
    (trimmed, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::GraphNode;
    use std::collections::HashMap;

    #[test]
    fn token_budget_prunes_tool_observations_and_compacts_context() {
        let long_obs = "A".repeat(1200);
        let (pruned, dropped_chars) = prune_tool_observation(&long_obs, 200);
        assert_eq!(dropped_chars, 1000);
        assert!(pruned.ends_with("...[truncated 1000 chars]"));
        assert!(estimate_tokens(&pruned) < estimate_tokens(&long_obs));

        let msgs = vec![
            LlmMessage::User {
                content: "X".repeat(300),
            },
            LlmMessage::Assistant {
                content: Some("Y".repeat(300)),
                tool_calls: vec![crate::ports::ToolCall {
                    id: "t1".into(),
                    name: "perceive_surroundings".into(),
                    arguments: serde_json::json!({}),
                }],
            },
            LlmMessage::Tool {
                tool_call_id: "t1".into(),
                name: "perceive_surroundings".into(),
                content: "Z".repeat(200),
            },
            LlmMessage::Assistant {
                content: Some("Recent reply".into()),
                tool_calls: vec![],
            },
        ];
        let (compacted, dropped_msgs) = compact_turn_messages(&msgs, 300);
        // Dropping Assistant(tool_calls=[t1]) MUST also drop its paired Tool(t1) so no orphan Tool remains.
        assert_eq!(dropped_msgs, 3);
        assert_eq!(compacted.len(), 1);
        assert!(!matches!(compacted.first(), Some(LlmMessage::Tool { .. })));

        let mut nodes = Vec::new();
        for i in 0..10 {
            nodes.push(GraphNode {
                id: format!("ev_{i}"),
                kind: NodeKind::Event,
                label: "event".into(),
                summary: format!("Event #{i}: {}", "details ".repeat(20)),
                game_time: i as f64,
                metadata: HashMap::new(),
            });
        }
        let view = SubgraphView {
            commit_id: "c1".into(),
            viewed_as_npc: Some("ralof".into()),
            npc_profile: None,
            nodes,
            edges: vec![],
            grants: vec![],
            reputation: None,
        };
        let (trimmed, dropped_nodes) = trim_knowledge_nodes(&view, 400);
        assert!(dropped_nodes > 0);
        assert!(trimmed.nodes.len() < view.nodes.len());
        // Newest event (ev_9) should be retained
        assert!(trimmed.nodes.iter().any(|n| n.id == "ev_9"));
    }
}
