//! Fail-closed assertion engine for `trail assert`.
//!
//! Specifications may be a single rule object, an array of rules, or a
//! `{ "checks": [ ... ] }` wrapper. Every rule must cite a non-empty `why`
//! so each bound records its origin. A check that depends on live traces is
//! probed synchronously with a loopback TCP connect; an unreachable or
//! invalid endpoint yields [`AssertStatus::SourceUnreachable`] and can never
//! be reported as a pass.

mod evaluate;
mod filters;
mod parse;
mod probe;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use evaluate::{evaluate_assert_file, evaluate_assert_rules};
pub use parse::parse_assert_rules;

/// Maximum number of archive events considered by a single check. The archive
/// query layer caps at the same bound.
const MAX_ASSERT_EVENTS: usize = 5_000;

/// A single assertion rule read from a JSON spec.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssertRule {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub group_by: Option<String>,
    #[serde(default)]
    pub filter: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub expect: Option<ExpectSpec>,
    #[serde(default)]
    pub require_live_traces: Option<bool>,
    #[serde(default)]
    pub why: String,
}

/// Backwards-compatible alias for the canonical rule type.
pub type AssertSpec = AssertRule;

/// Declarative expectations attached to an [`AssertRule`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectSpec {
    #[serde(default)]
    pub distinct: Option<String>,
    #[serde(default)]
    pub gte: Option<i64>,
    #[serde(default)]
    pub lte: Option<i64>,
    #[serde(default)]
    pub eq: Option<i64>,
    #[serde(default)]
    pub count_gte: Option<usize>,
    #[serde(default)]
    pub count_lte: Option<usize>,
    #[serde(default)]
    pub max_p99_ms: Option<i64>,
    #[serde(default)]
    pub zero_failures: bool,
}

impl ExpectSpec {
    /// Bounds that apply to a distinct-value count or an event count.
    fn has_value_bounds(&self) -> bool {
        self.gte.is_some() || self.lte.is_some() || self.eq.is_some()
    }

    fn value_bounds_text(&self) -> String {
        let mut parts = Vec::new();
        if let Some(gte) = self.gte {
            parts.push(format!("gte {gte}"));
        }
        if let Some(lte) = self.lte {
            parts.push(format!("lte {lte}"));
        }
        if let Some(eq) = self.eq {
            parts.push(format!("eq {eq}"));
        }
        if parts.is_empty() {
            "no numeric bound".to_owned()
        } else {
            parts.join(", ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssertStatus {
    Pass,
    Failed,
    SourceUnreachable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssertOutcome {
    pub name: String,
    pub status: AssertStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssertSuiteReport {
    pub overall: AssertStatus,
    pub results: Vec<AssertOutcome>,
}

#[cfg(test)]
#[path = "../assert_engine_tests.rs"]
mod tests;
