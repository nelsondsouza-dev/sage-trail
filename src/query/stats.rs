use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::archive::TrailArchive;
use crate::error::{Result, TrailError};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostSummary {
    pub known_nano_usd: Option<i64>,
    pub unknown_count: usize,
    pub display: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatsBucket {
    pub key: String,
    pub count: usize,
    pub latency_ms_p50: Option<i64>,
    pub latency_ms_p90: Option<i64>,
    pub latency_ms_p99: Option<i64>,
    pub latency_ms_max: Option<i64>,
    pub cost: CostSummary,
}

/// Aggregate latency and cost statistics, grouped by an allowed dimension.
pub fn compute_stats(
    archive: &TrailArchive,
    group_by: &str,
    since_ms: Option<i64>,
) -> Result<Vec<StatsBucket>> {
    let dimension = group_by.trim().to_ascii_lowercase();
    match dimension.as_str() {
        "name" | "agent" | "model" | "harness" | "source" | "step" => {}
        other => {
            return Err(TrailError::Validation(format!(
                "unknown stats group_by: {other}"
            )));
        }
    }

    let mut buckets: BTreeMap<String, BucketAccumulator> = BTreeMap::new();
    archive.for_each_stats_sample(&dimension, since_ms, |key, duration_ms, cost_nano_usd| {
        buckets
            .entry(key)
            .or_default()
            .push_sample(duration_ms, cost_nano_usd);
    })?;

    Ok(buckets
        .into_iter()
        .map(|(key, accumulator)| accumulator.finish(key))
        .collect())
}

#[derive(Default)]
struct BucketAccumulator {
    count: usize,
    durations: Vec<i64>,
    known_cost_nano_usd: Option<i64>,
    unknown_cost_count: usize,
}

impl BucketAccumulator {
    fn push_sample(&mut self, duration_ms: Option<i64>, cost_nano_usd: Option<i64>) {
        self.count += 1;
        if let Some(duration) = duration_ms {
            if duration >= 0 {
                self.durations.push(duration);
            }
        }
        match cost_nano_usd {
            Some(cost) => {
                self.known_cost_nano_usd =
                    Some(self.known_cost_nano_usd.unwrap_or(0).saturating_add(cost));
            }
            None => self.unknown_cost_count += 1,
        }
    }

    fn finish(mut self, key: String) -> StatsBucket {
        self.durations.sort_unstable();
        let max = self.durations.last().copied();
        let known_nano_usd = self.known_cost_nano_usd;
        let cost = CostSummary {
            known_nano_usd,
            unknown_count: self.unknown_cost_count,
            display: format_cost(known_nano_usd, self.unknown_cost_count),
        };
        StatsBucket {
            key,
            count: self.count,
            latency_ms_p50: nearest_rank(&self.durations, 50),
            latency_ms_p90: nearest_rank(&self.durations, 90),
            latency_ms_p99: nearest_rank(&self.durations, 99),
            latency_ms_max: max,
            cost,
        }
    }
}

/// Exact nearest-rank percentile over an ascending-sorted sample slice.
fn nearest_rank(sorted: &[i64], percentile: usize) -> Option<i64> {
    if sorted.is_empty() {
        return None;
    }
    let count = sorted.len();
    let rank = (percentile.saturating_mul(count).saturating_add(99)) / 100;
    let index = rank.saturating_sub(1).min(count - 1);
    sorted.get(index).copied()
}

fn format_cost(known_nano_usd: Option<i64>, unknown_count: usize) -> String {
    let Some(nano) = known_nano_usd else {
        return "unknown".to_owned();
    };
    let sign = if nano < 0 { "-" } else { "" };
    let absolute = nano.unsigned_abs();
    let whole = absolute / 1_000_000_000;
    let fraction = absolute % 1_000_000_000;
    let mut display = if fraction == 0 {
        format!("{sign}${whole}")
    } else {
        let digits = format!("{fraction:09}");
        let trimmed = digits.trim_end_matches('0');
        format!("{sign}${whole}.{trimmed}")
    };
    if unknown_count > 0 {
        display.push_str(&format!(" (+{unknown_count} unknown)"));
    }
    display
}
