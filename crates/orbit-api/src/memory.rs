//! Memory v2 retrieval and configuration helpers.

use orbit_domain::{AgentSpec, MemorySpec, MemoryStrategy};
use orbit_store::agent_memory::AgentMemoryEntry;
use serde_json::Value;

pub const MEMORY_KINDS: [&str; 5] = ["short_term", "summary", "fact", "preference", "state"];

pub fn is_memory_kind(value: &str) -> bool {
    MEMORY_KINDS.contains(&value)
}

#[derive(Debug, Clone)]
pub struct MemoryConfig {
    pub enabled: bool,
    pub strategy: MemoryStrategy,
    pub retention_days: Option<i64>,
    pub max_entries: usize,
    pub max_context_bytes: usize,
}

impl MemoryConfig {
    pub fn from_spec(memory: &MemorySpec) -> Self {
        Self {
            enabled: memory.enabled,
            strategy: memory.strategy,
            retention_days: memory.retention_days.map(i64::from),
            max_entries: memory.max_entries_or_default() as usize,
            max_context_bytes: memory.max_context_bytes_or_default() as usize,
        }
    }

    pub fn from_spec_value(spec: &Value) -> Self {
        let memory = spec.get("memory");
        let enabled = memory
            .and_then(|value| value.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let strategy = match memory
            .and_then(|value| value.get("strategy"))
            .and_then(Value::as_str)
            .unwrap_or("none")
        {
            "short_term" => MemoryStrategy::ShortTerm,
            "summary" => MemoryStrategy::Summary,
            _ => MemoryStrategy::None,
        };
        let retention_days = memory
            .and_then(|value| value.get("retentionDays"))
            .and_then(Value::as_u64)
            .filter(|days| (1..=3650).contains(days))
            .map(|days| days as i64);
        let max_entries = memory
            .and_then(|value| value.get("maxEntries"))
            .and_then(Value::as_u64)
            .filter(|entries| (1..=50).contains(entries))
            .map(|entries| entries as usize)
            .unwrap_or(MemorySpec::DEFAULT_MAX_ENTRIES as usize);
        let max_context_bytes = memory
            .and_then(|value| value.get("maxContextBytes"))
            .and_then(Value::as_u64)
            .filter(|bytes| (512..=65_536).contains(bytes))
            .map(|bytes| bytes as usize)
            .unwrap_or(MemorySpec::DEFAULT_MAX_CONTEXT_BYTES as usize);
        Self {
            enabled,
            strategy,
            retention_days,
            max_entries,
            max_context_bytes,
        }
    }

    pub fn from_agent_spec(spec: &AgentSpec) -> Self {
        Self::from_spec(&spec.memory)
    }

    pub fn strategy_label(&self) -> &'static str {
        match self.strategy {
            MemoryStrategy::None => "none",
            MemoryStrategy::ShortTerm => "short_term",
            MemoryStrategy::Summary => "summary",
        }
    }
}

fn tokens(query: &str) -> Vec<String> {
    let mut out: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(str::trim)
        .filter(|token| token.chars().count() >= 3)
        .map(|token| token.to_lowercase())
        .collect();
    out.sort();
    out.dedup();
    out.truncate(64);
    out
}

fn kind_weight(kind: &str) -> i64 {
    match kind {
        "preference" => 40,
        "fact" => 35,
        "state" => 30,
        "summary" => 20,
        "short_term" => 10,
        _ => 0,
    }
}

fn truncate_utf8(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// Select a bounded, task-relevant set of memory entries. Curated knowledge
/// (`preference`, `fact`, `state`) gets a base boost, task-token overlap boosts
/// episodic entries, and recency breaks ties. The injected byte budget is strict.
pub fn select_memory(
    entries: Vec<AgentMemoryEntry>,
    query: Option<&str>,
    max_entries: usize,
    max_bytes: usize,
) -> Vec<AgentMemoryEntry> {
    if entries.is_empty() || max_entries == 0 || max_bytes == 0 {
        return Vec::new();
    }
    let query = query.unwrap_or("");
    let query_lower = query.to_lowercase();
    let terms = tokens(query);
    let now = chrono::Utc::now();
    let mut ranked: Vec<(i64, AgentMemoryEntry)> = entries
        .into_iter()
        .map(|entry| {
            let content_lower = entry.content.to_lowercase();
            let overlap = terms
                .iter()
                .filter(|term| content_lower.contains(term.as_str()))
                .count() as i64;
            let metadata_task = entry
                .metadata
                .get("task")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let task_overlap = terms
                .iter()
                .filter(|term| metadata_task.contains(term.as_str()))
                .count() as i64;
            let age_days = ((now - entry.created_at).num_hours() / 24).max(0);
            let recency = (30 - age_days.min(30)).max(0);
            let phrase_bonus = if query_lower.len() >= 8 && content_lower.contains(&query_lower) {
                25
            } else {
                0
            };
            let score =
                kind_weight(&entry.kind) + overlap * 15 + task_overlap * 8 + phrase_bonus + recency;
            (score, entry)
        })
        .collect();
    ranked.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then_with(|| right.created_at.cmp(&left.created_at))
            .then_with(|| right.id.cmp(&left.id))
    });

    let mut selected = Vec::new();
    let mut used = 0usize;
    for (_, mut entry) in ranked {
        if selected.len() >= max_entries {
            break;
        }
        let remaining = max_bytes.saturating_sub(used);
        if remaining < 128 {
            break;
        }
        if entry.content.len() > remaining {
            if selected.is_empty() && max_bytes >= 128 {
                // Keep the beginning of the single best matching entry.
                let cut = truncate_utf8(&entry.content, max_bytes.saturating_sub("…".len()));
                entry.content = format!("{cut}…");
            } else {
                continue;
            }
        }
        used += entry.content.len();
        selected.push(entry);
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration as ChronoDuration, Utc};
    use uuid::Uuid;

    fn entry(kind: &str, content: &str, age_days: i64) -> AgentMemoryEntry {
        AgentMemoryEntry {
            id: Uuid::now_v7(),
            org_id: Uuid::nil(),
            agent_id: Uuid::nil(),
            kind: kind.into(),
            content: content.into(),
            metadata: serde_json::json!({}),
            created_at: Utc::now() - ChronoDuration::days(age_days),
            expires_at: None,
        }
    }

    #[test]
    fn curated_entries_and_task_overlap_win_over_recent_noise() {
        let entries = vec![
            entry("short_term", "unrelated recent run", 0),
            entry("preference", "Always answer in Dutch", 20),
            entry("summary", "Deployed the billing release to staging", 5),
        ];
        let chosen = select_memory(entries, Some("billing release"), 2, 10_000);
        let kinds: Vec<&str> = chosen.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, vec!["summary", "preference"]);
    }

    #[test]
    fn byte_budget_is_strict_and_truncates_the_first_entry() {
        let entries = vec![entry("fact", &"x".repeat(4096), 0)];
        let chosen = select_memory(entries, None, 8, 512);
        assert_eq!(chosen.len(), 1);
        assert!(chosen[0].content.len() <= 512);
        assert!(chosen[0].content.ends_with('…'));
    }

    #[test]
    fn config_defaults_and_bounds() {
        let cfg = MemoryConfig::from_spec_value(&serde_json::json!({
            "memory": { "enabled": true, "strategy": "short_term", "retentionDays": 30,
                        "maxEntries": 5, "maxContextBytes": 4096 }
        }));
        assert_eq!(cfg.retention_days, Some(30));
        assert_eq!(cfg.max_entries, 5);
        assert_eq!(cfg.max_context_bytes, 4096);
        assert_eq!(cfg.strategy_label(), "short_term");
        let invalid = MemoryConfig::from_spec_value(&serde_json::json!({
            "memory": { "maxEntries": 500, "maxContextBytes": 1 }
        }));
        assert_eq!(
            invalid.max_entries,
            MemorySpec::DEFAULT_MAX_ENTRIES as usize
        );
        assert_eq!(
            invalid.max_context_bytes,
            MemorySpec::DEFAULT_MAX_CONTEXT_BYTES as usize
        );
    }
}
