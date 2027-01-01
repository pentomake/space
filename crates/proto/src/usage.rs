use serde::{Deserialize, Serialize};

use crate::HarnessId;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub runs: u64,
}

impl UsageTotals {
    pub fn total(&self) -> u64 {
        self.input.saturating_add(self.output)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageModelRow {
    pub harness: HarnessId,
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub runs: u64,
}

impl UsageModelRow {
    pub fn total(&self) -> u64 {
        self.input.saturating_add(self.output)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucket {
    pub label: String,

    pub at: i64,
    pub input: u64,
    pub output: u64,
}

impl UsageBucket {
    pub fn total(&self) -> u64 {
        self.input.saturating_add(self.output)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStreak {
    pub current: u32,
    pub longest: u32,
    pub active_days: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    #[serde(default)]
    pub lifetime: UsageTotals,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_day: Option<UsageBucket>,

    #[serde(default)]
    pub by_model: Vec<UsageModelRow>,

    #[serde(default)]
    pub daily: Vec<UsageBucket>,
    #[serde(default)]
    pub streak: UsageStreak,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_uses_camel_case_and_tolerates_missing_lists() {
        let summary: UsageSummary = serde_json::from_str(
            r#"{"lifetime":{"input":10,"output":5,"runs":2},
                "streak":{"current":1,"longest":3,"activeDays":4}}"#,
        )
        .unwrap();
        assert_eq!(summary.lifetime.total(), 15);
        assert!(summary.by_model.is_empty());
        assert!(summary.daily.is_empty());
        assert_eq!(summary.streak.active_days, 4);
        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["lifetime"]["input"], 10);
        assert_eq!(json["streak"]["activeDays"], 4);

        assert!(json.get("range").is_none());
        assert!(json.get("totals").is_none());
        assert!(json.get("series").is_none());
    }
}
