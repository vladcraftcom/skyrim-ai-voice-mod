use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::RwLock;

/// Curated OpenAI models selectable at runtime from the in-game Cost Control Menu & Dashboard (journal#153).
pub const AVAILABLE_OPENAI_MODELS: &[&str] = &[
    "gpt-4o-mini",
    "gpt-4.1-mini",
    "gpt-4.1",
    "gpt-4o",
    "o4-mini",
];

/// Token usage reported by an LLM provider for a single completion call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

/// Per-1M-token pricing table entry (USD) for an OpenAI model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelPricing {
    pub model_prefix: &'static str,
    pub input_per_million_usd: f64,
    pub output_per_million_usd: f64,
}

/// Standard OpenAI pricing estimates (USD per 1M tokens) used for in-game cost control telemetry.
pub const OPENAI_MODEL_PRICING: &[ModelPricing] = &[
    ModelPricing {
        model_prefix: "gpt-4o-mini",
        input_per_million_usd: 0.15,
        output_per_million_usd: 0.60,
    },
    ModelPricing {
        model_prefix: "gpt-4.1-mini",
        input_per_million_usd: 0.40,
        output_per_million_usd: 1.60,
    },
    ModelPricing {
        model_prefix: "gpt-4.1-nano",
        input_per_million_usd: 0.10,
        output_per_million_usd: 0.40,
    },
    ModelPricing {
        model_prefix: "gpt-4.1",
        input_per_million_usd: 2.00,
        output_per_million_usd: 8.00,
    },
    ModelPricing {
        model_prefix: "gpt-4o",
        input_per_million_usd: 2.50,
        output_per_million_usd: 10.00,
    },
    ModelPricing {
        model_prefix: "o4-mini",
        input_per_million_usd: 1.10,
        output_per_million_usd: 4.40,
    },
];

/// Resolves USD pricing for `model` (falling back to `gpt-4o-mini` rates for unknown/local models).
pub fn pricing_for_model(model: &str) -> ModelPricing {
    let lower = model.to_ascii_lowercase();
    for entry in OPENAI_MODEL_PRICING {
        if lower == entry.model_prefix || lower.starts_with(&format!("{}-", entry.model_prefix)) {
            return *entry;
        }
    }
    OPENAI_MODEL_PRICING[0]
}

/// Estimates USD cost for `usage` under `model`.
pub fn estimate_cost_usd(model: &str, usage: &LlmUsage) -> f64 {
    let p = pricing_for_model(model);
    let input_cost = (usage.prompt_tokens as f64 / 1_000_000.0) * p.input_per_million_usd;
    let output_cost = (usage.completion_tokens as f64 / 1_000_000.0) * p.output_per_million_usd;
    input_cost + output_cost
}

/// Aggregated token & USD telemetry for a single model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelUsageSummary {
    pub model: String,
    pub calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub estimated_usd: f64,
}

/// Complete session snapshot exposed to the Dashboard and Skyrim SKSE in-game Cost Control Menu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostTelemetrySnapshot {
    pub active_model: String,
    pub available_models: Vec<String>,
    pub total_calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub estimated_usd: f64,
    pub per_model: Vec<ModelUsageSummary>,
}

#[derive(Debug, Default)]
struct TrackerState {
    active_model: String,
    per_model: BTreeMap<String, ModelUsageSummary>,
}

/// Thread-safe session token usage & USD cost accumulator + active model state (journal#153).
#[derive(Debug)]
pub struct AiCostTracker {
    state: RwLock<TrackerState>,
}

impl Default for AiCostTracker {
    fn default() -> Self {
        Self::new("gpt-4o-mini")
    }
}

impl AiCostTracker {
    pub fn new(initial_model: impl Into<String>) -> Self {
        Self {
            state: RwLock::new(TrackerState {
                active_model: initial_model.into(),
                per_model: BTreeMap::new(),
            }),
        }
    }

    pub fn active_model(&self) -> String {
        self.state.read().unwrap().active_model.clone()
    }

    pub fn set_active_model(&self, model: impl Into<String>) -> String {
        let mut st = self.state.write().unwrap();
        st.active_model = model.into();
        st.active_model.clone()
    }

    /// Records a single LLM completion's usage under `model` and returns `(delta_usd, snapshot)`.
    pub fn record_usage(&self, model: &str, usage: LlmUsage) -> (f64, CostTelemetrySnapshot) {
        let total_tokens = if usage.total_tokens > 0 {
            usage.total_tokens
        } else {
            usage.prompt_tokens.saturating_add(usage.completion_tokens)
        };
        let normalized = LlmUsage {
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens,
        };
        let delta_usd = estimate_cost_usd(model, &normalized);

        let mut st = self.state.write().unwrap();
        let entry = st
            .per_model
            .entry(model.to_string())
            .or_insert_with(|| ModelUsageSummary {
                model: model.to_string(),
                ..Default::default()
            });
        entry.calls = entry.calls.saturating_add(1);
        entry.prompt_tokens = entry.prompt_tokens.saturating_add(normalized.prompt_tokens);
        entry.completion_tokens = entry
            .completion_tokens
            .saturating_add(normalized.completion_tokens);
        entry.total_tokens = entry.total_tokens.saturating_add(normalized.total_tokens);
        entry.estimated_usd += delta_usd;

        let snap = build_snapshot(&st);
        (delta_usd, snap)
    }

    pub fn snapshot(&self) -> CostTelemetrySnapshot {
        let st = self.state.read().unwrap();
        build_snapshot(&st)
    }

    pub fn reset(&self) -> CostTelemetrySnapshot {
        let mut st = self.state.write().unwrap();
        st.per_model.clear();
        build_snapshot(&st)
    }
}

fn build_snapshot(st: &TrackerState) -> CostTelemetrySnapshot {
    let mut total_calls = 0u64;
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
    let mut total_tokens = 0u64;
    let mut estimated_usd = 0.0f64;
    let mut per_model = Vec::with_capacity(st.per_model.len());

    for m in st.per_model.values() {
        total_calls = total_calls.saturating_add(m.calls);
        prompt_tokens = prompt_tokens.saturating_add(m.prompt_tokens);
        completion_tokens = completion_tokens.saturating_add(m.completion_tokens);
        total_tokens = total_tokens.saturating_add(m.total_tokens);
        estimated_usd += m.estimated_usd;
        per_model.push(m.clone());
    }

    CostTelemetrySnapshot {
        active_model: st.active_model.clone(),
        available_models: AVAILABLE_OPENAI_MODELS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        total_calls,
        prompt_tokens,
        completion_tokens,
        total_tokens,
        estimated_usd,
        per_model,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_tracker_accumulates_per_model_usd_switches_and_resets() {
        let tracker = AiCostTracker::new("gpt-4o-mini");
        assert_eq!(tracker.active_model(), "gpt-4o-mini");

        // 1,000 prompt ($0.00015) + 500 completion ($0.00030) = $0.00045
        let (delta1, snap1) = tracker.record_usage(
            "gpt-4o-mini",
            LlmUsage {
                prompt_tokens: 1_000,
                completion_tokens: 500,
                total_tokens: 1_500,
            },
        );
        assert!((delta1 - 0.00045).abs() < 1e-9);
        assert_eq!(snap1.total_calls, 1);
        assert_eq!(snap1.total_tokens, 1_500);

        // Switch model live to gpt-4.1-mini
        tracker.set_active_model("gpt-4.1-mini");
        assert_eq!(tracker.active_model(), "gpt-4.1-mini");

        // 1,000 prompt ($0.00040) + 500 completion ($0.00080) = $0.00120
        let (delta2, snap2) = tracker.record_usage(
            "gpt-4.1-mini",
            LlmUsage {
                prompt_tokens: 1_000,
                completion_tokens: 500,
                total_tokens: 0, // auto-computed
            },
        );
        assert!((delta2 - 0.00120).abs() < 1e-9);
        assert_eq!(snap2.total_calls, 2);
        assert_eq!(snap2.total_tokens, 3_000);
        assert_eq!(snap2.per_model.len(), 2);
        assert!((snap2.estimated_usd - 0.00165).abs() < 1e-9);

        let cleared = tracker.reset();
        assert_eq!(cleared.total_calls, 0);
        assert_eq!(cleared.total_tokens, 0);
        assert_eq!(cleared.active_model, "gpt-4.1-mini");
    }
}
