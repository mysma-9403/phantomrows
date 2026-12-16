//! Turning a pair of plans into findings a merge gate can act on.
//!
//! Two kinds of check run here. Absolute checks look at the pull request's
//! plan alone and ask whether it does something production cannot afford.
//! Comparative checks hold it against the baseline recorded from the main
//! branch. Both are filtered through [`Capabilities`], so an engine that
//! cannot reproduce a number never produces a finding that depends on it.

use crate::capabilities::Capabilities;
use crate::plan::{PlanNode, QueryPlan, Shape};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuleId {
    /// The baseline reached a relation through an index and the pull request
    /// does not reach it through any index at all.
    IndexLost,
    /// A relation is read end to end and the relation is large.
    FullScanLarge,
    /// Estimated cost grew by more than the allowed ratio.
    CostRatio,
    /// The estimated row count at the top of the plan moved by more than the
    /// allowed ratio.
    RowsRatio,
    /// The plan is structurally different from the baseline.
    PlanShapeChanged,
    /// The query appears only in the pull request, so there is nothing to
    /// compare it against.
    NewQuery,
    /// The engine cannot produce a comparable plan for this query on a
    /// zero-row shadow. Reported so that it is visibly not checked, rather
    /// than silently passing.
    NotEvaluable,
}

impl RuleId {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::IndexLost => "index-lost",
            Self::FullScanLarge => "full-scan-large",
            Self::CostRatio => "cost-ratio",
            Self::RowsRatio => "rows-ratio",
            Self::PlanShapeChanged => "plan-shape-changed",
            Self::NewQuery => "new-query",
            Self::NotEvaluable => "not-evaluable",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "index-lost" => Self::IndexLost,
            "full-scan-large" | "seqscan-large" => Self::FullScanLarge,
            "cost-ratio" | "cost" => Self::CostRatio,
            "rows-ratio" | "rows" => Self::RowsRatio,
            "plan-shape-changed" | "shape" => Self::PlanShapeChanged,
            "new-query" => Self::NewQuery,
            "not-evaluable" => Self::NotEvaluable,
            _ => return None,
        })
    }

    /// Rules that fail a merge unless the caller says otherwise.
    pub fn default_failing() -> BTreeSet<RuleId> {
        BTreeSet::from([Self::IndexLost, Self::FullScanLarge])
    }

    pub fn all() -> [RuleId; 7] {
        [
            Self::IndexLost,
            Self::FullScanLarge,
            Self::CostRatio,
            Self::RowsRatio,
            Self::PlanShapeChanged,
            Self::NewQuery,
            Self::NotEvaluable,
        ]
    }
}

impl fmt::Display for RuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub rule: RuleId,
    pub severity: Severity,
    pub query: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_shape: Option<Shape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_shape: Option<Shape>,
}

#[derive(Debug, Clone)]
pub struct Thresholds {
    /// Cost may grow by this factor before `cost-ratio` fires.
    pub max_cost_ratio: f64,
    /// Top-level row estimate may move by this factor before `rows-ratio`
    /// fires.
    pub max_rows_ratio: f64,
    /// A relation is "large" at or above this many rows.
    pub large_table_rows: f64,
    /// Which rules fail the run.
    pub fail_on: BTreeSet<RuleId>,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            max_cost_ratio: 2.0,
            max_rows_ratio: 10.0,
            large_table_rows: 100_000.0,
            fail_on: RuleId::default_failing(),
        }
    }
}

impl Thresholds {
    fn severity(&self, rule: RuleId) -> Severity {
        if self.fail_on.contains(&rule) {
            Severity::Error
        } else if rule == RuleId::NotEvaluable || rule == RuleId::NewQuery {
            Severity::Info
        } else {
            Severity::Warning
        }
    }
}

/// Evaluate one query's plan, optionally against its baseline.
///
/// `available_indexes` holds `table.index` for every index the database has,
/// lowercased. Keying by name alone is not enough: index names are per table
/// in MySQL, and a real schema carries backup copies of a table that repeat
/// its index names, so a dropped index still looks present.
/// When it is known, an index the baseline used and the schema no longer
/// contains is reported whatever else changed, because that is a fact about
/// the schema rather than an estimate, and is therefore sound even on an
/// engine whose estimates are not.
pub fn evaluate(
    head: &QueryPlan,
    base: Option<&QueryPlan>,
    caps: &Capabilities,
    th: &Thresholds,
    available_indexes: Option<&BTreeSet<String>>,
) -> Vec<Finding> {
    let mut out = Vec::new();

    // The engine told us it has no plan: MySQL's "Impossible WHERE" on an
    // empty table, for instance. Never let that pass silently, and never
    // compare it against a baseline that does have a plan.
    if let Some(reason) = &head.unavailable {
        out.push(Finding {
            rule: RuleId::NotEvaluable,
            severity: th.severity(RuleId::NotEvaluable),
            query: head.name.clone(),
            message: format!("not checked: {reason}"),
            detail: Some(engine_caveat(caps)),
            base_shape: base.map(QueryPlan::shape),
            head_shape: None,
        });
        return out;
    }

    out.extend(full_scan_findings(head, base, caps, th));

    let Some(base) = base else {
        out.push(Finding {
            rule: RuleId::NewQuery,
            severity: th.severity(RuleId::NewQuery),
            query: head.name.clone(),
            message: "no baseline for this query; recorded for the next run".to_string(),
            detail: None,
            base_shape: None,
            head_shape: Some(head.shape()),
        });
        return out;
    };

    out.extend(index_lost_findings(head, base, th, available_indexes));
    out.extend(shape_findings(head, base, caps, th));
    out.extend(ratio_findings(head, base, caps, th));
    out
}

fn engine_caveat(caps: &Capabilities) -> String {
    if caps.notes.is_empty() {
        String::new()
    } else {
        caps.notes.join("; ")
    }
}

/// A large full scan is only a regression if the pull request introduced it.
///
/// Firing on every pre-existing scan makes the gate useless: real schemas
/// contain reporting queries that are *meant* to read a whole table, and a
/// gate that blocks every pull request because of them gets switched off.
/// So a scan that the baseline already performed is reported as information,
/// and only a new one blocks.
fn full_scan_findings(
    head: &QueryPlan,
    base: Option<&QueryPlan>,
    caps: &Capabilities,
    th: &Thresholds,
) -> Vec<Finding> {
    let already_scanned: BTreeSet<String> = base
        .map(|b| {
            b.root
                .full_scans()
                .iter()
                .filter_map(|n| n.relation.clone())
                .collect()
        })
        .unwrap_or_default();

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for node in head.root.full_scans() {
        let rows = node.rows_read().unwrap_or(0.0);
        if rows < th.large_table_rows || !caps.estimate_is_trustworthy(node) {
            continue;
        }
        let relation = node.relation.clone().unwrap_or_else(|| "?".to_string());
        if !seen.insert(relation.clone()) {
            continue;
        }
        let is_new = !already_scanned.contains(&relation);
        let severity = match (is_new, base.is_some()) {
            (true, true) => th.severity(RuleId::FullScanLarge),
            // Nothing to compare against yet, so say it without blocking.
            (true, false) => Severity::Warning,
            (false, _) => Severity::Info,
        };
        let through = node
            .index
            .as_deref()
            .map(|i| format!(" through all of {i}"))
            .unwrap_or_default();
        let message = if is_new {
            format!(
                "now reads all {} rows of {relation}{through}",
                thousands(rows)
            )
        } else {
            format!(
                "reads all {} rows of {relation}{through}, as the baseline already did",
                thousands(rows)
            )
        };
        out.push(Finding {
            rule: RuleId::FullScanLarge,
            severity,
            query: head.name.clone(),
            message,
            detail: is_new.then(|| match node.index.as_deref() {
                Some(index) => format!(
                    "the predicate could not be turned into a condition on {index}, so every \
                         entry is read and filtered"
                ),
                None => "no index applies to this predicate, and the shadow is carrying \
                             production's row count"
                    .to_string(),
            }),
            base_shape: base.map(QueryPlan::shape),
            head_shape: Some(head.shape()),
        });
    }
    out
}

fn index_lost_findings(
    head: &QueryPlan,
    base: &QueryPlan,
    th: &Thresholds,
    available_indexes: Option<&BTreeSet<String>>,
) -> Vec<Finding> {
    let base_idx = base.root.indexes_used();
    let head_idx = head.root.indexes_used();
    let base_by_table = base.root.indexes_by_table();
    let head_relations_with_index: BTreeSet<&String> = head_idx.iter().map(|(r, _)| r).collect();
    let head_index_names: BTreeSet<&String> = head_idx.iter().map(|(_, i)| i).collect();
    let mut out = Vec::new();

    for (relation, index) in &base_idx {
        // The real table, when the alias could be resolved.
        let table = base_by_table
            .iter()
            .find(|(_, i)| i == index)
            .map(|(t, _)| t.clone())
            .unwrap_or_else(|| relation.clone());
        // An index the schema no longer has. Substituting another index for it
        // is not an estimate the shadow had to get right, so this holds on
        // every engine. Asking only "does the relation still use some index"
        // misses exactly this case: dropping a four-column covering index
        // leaves a one-column index behind, the plan still says "index", and
        // the sort it used to avoid now happens for real.
        let key = format!("{}.{}", table.to_lowercase(), index.to_lowercase());
        let gone = available_indexes.is_some_and(|have| !have.contains(&key));
        if gone {
            let replacement = head_idx
                .iter()
                .find(|(r, _)| r == relation)
                .map(|(_, i)| format!(", falling back to {i}"))
                .unwrap_or_else(|| ", with no index left to use".to_string());
            out.push(Finding {
                rule: RuleId::IndexLost,
                severity: th.severity(RuleId::IndexLost),
                query: head.name.clone(),
                message: format!("{index} no longer exists{replacement}"),
                detail: Some(format!(
                    "the baseline reached {table} through {index}, and the schema in this \
                     change does not have it"
                )),
                base_shape: Some(base.shape()),
                head_shape: Some(head.shape()),
            });
            continue;
        }
        // The index still exists, but the relation is now reached without one.
        if head_relations_with_index.contains(relation) || head_index_names.contains(index) {
            continue;
        }
        out.push(Finding {
            rule: RuleId::IndexLost,
            severity: th.severity(RuleId::IndexLost),
            query: head.name.clone(),
            message: format!("{relation} no longer uses {index}"),
            detail: Some(format!(
                "the baseline reached {relation} through {index}; this plan reaches it \
                 without any index"
            )),
            base_shape: Some(base.shape()),
            head_shape: Some(head.shape()),
        });
    }
    out
}

fn shape_findings(
    head: &QueryPlan,
    base: &QueryPlan,
    caps: &Capabilities,
    th: &Thresholds,
) -> Vec<Finding> {
    let (bs, hs) = (base.shape(), head.shape());
    if bs == hs {
        return Vec::new();
    }
    // On an engine that cannot reproduce selectivity, a shape difference is
    // as likely to come from the shadow's index bias as from the change under
    // review, so it is reported and never gated on.
    let severity = if caps.plan_shape_gating {
        th.severity(RuleId::PlanShapeChanged)
    } else {
        Severity::Info
    };
    vec![Finding {
        rule: RuleId::PlanShapeChanged,
        severity,
        query: head.name.clone(),
        message: "plan structure changed".to_string(),
        detail: (!caps.plan_shape_gating).then(|| engine_caveat(caps)),
        base_shape: Some(bs),
        head_shape: Some(hs),
    }]
}

fn ratio_findings(
    head: &QueryPlan,
    base: &QueryPlan,
    caps: &Capabilities,
    th: &Thresholds,
) -> Vec<Finding> {
    let mut out = Vec::new();
    if caps.cost_comparable {
        if let (Some(b), Some(h)) = (base.root.max_cost(), head.root.max_cost()) {
            if b > 0.0 && h / b > th.max_cost_ratio {
                out.push(Finding {
                    rule: RuleId::CostRatio,
                    severity: th.severity(RuleId::CostRatio),
                    query: head.name.clone(),
                    message: format!("estimated cost grew {:.1}x ({b:.0} to {h:.0})", h / b),
                    detail: None,
                    base_shape: Some(base.shape()),
                    head_shape: Some(head.shape()),
                });
            }
        }
    }
    let trustworthy = caps.estimate_is_trustworthy(&head.root)
        || head.root.walk().any(|n| caps.estimate_is_trustworthy(n));
    if trustworthy {
        if let (Some(b), Some(h)) = (base.root.top_rows(), head.root.top_rows()) {
            if b > 0.0 && h / b > th.max_rows_ratio {
                out.push(Finding {
                    rule: RuleId::RowsRatio,
                    severity: th.severity(RuleId::RowsRatio),
                    query: head.name.clone(),
                    message: format!(
                        "estimated rows grew {:.1}x ({} to {})",
                        h / b,
                        thousands(b),
                        thousands(h)
                    ),
                    detail: None,
                    base_shape: None,
                    head_shape: None,
                });
            }
        }
    }
    out
}

pub(crate) fn thousands(v: f64) -> String {
    let n = v.round().max(0.0) as u128;
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Whether a set of findings should fail the run.
pub fn should_fail(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.severity == Severity::Error)
}

/// Helper for tests and callers that want a node tree quickly.
pub fn plan(name: &str, sql: &str, root: PlanNode) -> QueryPlan {
    QueryPlan {
        name: name.to_string(),
        sql: sql.to_string(),
        root,
        unavailable: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::Engine;

    fn pg() -> Capabilities {
        Capabilities::for_engine(Engine::Postgres)
    }
    fn my() -> Capabilities {
        Capabilities::for_engine(Engine::Mysql)
    }

    fn index_plan(name: &str) -> QueryPlan {
        let mut agg = PlanNode::new("Aggregate");
        let mut scan = PlanNode::new("Index Scan");
        scan.relation = Some("orders".into());
        scan.index = Some("orders_status_idx".into());
        scan.est_rows = Some(50_000.0);
        scan.est_cost = Some(1_200.0);
        agg.est_cost = Some(1_250.0);
        agg.est_rows = Some(1.0);
        agg.children = vec![scan];
        plan(name, "select 1", agg)
    }

    fn scan_plan(name: &str, rows: f64) -> QueryPlan {
        let mut agg = PlanNode::new("Aggregate");
        let mut scan = PlanNode::new("Seq Scan");
        scan.relation = Some("orders".into());
        scan.est_rows = Some(rows);
        scan.est_cost = Some(90_000.0);
        scan.full_scan = true;
        agg.est_cost = Some(92_000.0);
        agg.est_rows = Some(1.0);
        agg.children = vec![scan];
        plan(name, "select 1", agg)
    }

    #[test]
    fn losing_an_index_is_an_error() {
        let f = evaluate(
            &scan_plan("q1", 5_000_000.0),
            Some(&index_plan("q1")),
            &pg(),
            &Thresholds::default(),
            None,
        );
        assert!(
            f.iter()
                .any(|x| x.rule == RuleId::IndexLost && x.severity == Severity::Error)
        );
        assert!(should_fail(&f));
    }

    #[test]
    fn a_large_full_scan_without_a_baseline_is_reported_but_does_not_block() {
        // Nothing to compare against on a first run, and failing on every
        // pre-existing reporting query is how a gate gets switched off.
        let f = evaluate(
            &scan_plan("q1", 5_000_000.0),
            None,
            &pg(),
            &Thresholds::default(),
            None,
        );
        let scan = f
            .iter()
            .find(|x| x.rule == RuleId::FullScanLarge)
            .expect("finding");
        assert!(scan.message.contains("5 000 000"), "{}", scan.message);
        assert_eq!(scan.severity, Severity::Warning);
        assert!(!should_fail(&f));
    }

    #[test]
    fn a_new_full_scan_blocks_when_the_baseline_used_an_index() {
        let f = evaluate(
            &scan_plan("q1", 5_000_000.0),
            Some(&index_plan("q1")),
            &pg(),
            &Thresholds::default(),
            None,
        );
        let scan = f
            .iter()
            .find(|x| x.rule == RuleId::FullScanLarge)
            .expect("finding");
        assert_eq!(scan.severity, Severity::Error);
        assert!(
            scan.message
                .starts_with("now reads all 5 000 000 rows of orders"),
            "{}",
            scan.message
        );
    }

    #[test]
    fn a_scan_the_baseline_already_did_is_information_not_a_failure() {
        // The regression that matters is a scan appearing, not a scan
        // existing. The first end-to-end run reported three blocking
        // findings on queries nobody had touched, because this was absolute.
        let f = evaluate(
            &scan_plan("q1", 5_000_000.0),
            Some(&scan_plan("q1", 5_000_000.0)),
            &pg(),
            &Thresholds::default(),
            None,
        );
        let scan = f
            .iter()
            .find(|x| x.rule == RuleId::FullScanLarge)
            .expect("finding");
        assert_eq!(scan.severity, Severity::Info);
        assert!(
            scan.message.contains("as the baseline already did"),
            "{}",
            scan.message
        );
        assert!(scan.message.contains("5 000 000"), "{}", scan.message);
        assert!(!should_fail(&f));
    }

    #[test]
    fn a_selective_filter_over_a_whole_index_is_still_a_full_read() {
        // The case the first demo pull request exposed. The node emits 2 500
        // rows, so sizing the scan by its own estimate misses it entirely,
        // even though it reads five million index entries to get them.
        let mut leaf = PlanNode::new("Index Only Scan");
        leaf.relation = Some("orders".into());
        leaf.index = Some("orders_status_idx".into());
        leaf.est_rows = Some(2_500.0);
        leaf.relation_rows = Some(5_000_000.0);
        leaf.full_scan = true;
        leaf.est_cost = Some(8_214.0);
        let mut root = PlanNode::new("Aggregate");
        root.est_cost = Some(8_216.0);
        root.children = vec![leaf];
        let head = plan("q04", "select 1", root);

        let f = evaluate(
            &head,
            Some(&index_plan("q04")),
            &pg(),
            &Thresholds::default(),
            None,
        );
        let scan = f
            .iter()
            .find(|x| x.rule == RuleId::FullScanLarge)
            .expect("a full read of five million index entries must be reported");
        assert_eq!(scan.severity, Severity::Error);
        assert!(
            scan.message.contains("through all of orders_status_idx"),
            "{}",
            scan.message
        );
        assert!(
            scan.detail
                .as_deref()
                .unwrap()
                .contains("could not be turned into a condition"),
            "{:?}",
            scan.detail
        );
        assert!(should_fail(&f));
    }

    #[test]
    fn the_same_relation_scanned_twice_is_reported_once() {
        let mut head = scan_plan("q1", 5_000_000.0);
        let extra = head.root.children[0].clone();
        head.root.children.push(extra);
        let f = evaluate(
            &head,
            Some(&index_plan("q1")),
            &pg(),
            &Thresholds::default(),
            None,
        );
        assert_eq!(
            f.iter().filter(|x| x.rule == RuleId::FullScanLarge).count(),
            1
        );
    }

    #[test]
    fn a_small_full_scan_is_not_a_finding() {
        let f = evaluate(
            &scan_plan("q1", 500.0),
            None,
            &pg(),
            &Thresholds::default(),
            None,
        );
        assert!(!f.iter().any(|x| x.rule == RuleId::FullScanLarge));
    }

    #[test]
    fn an_index_the_schema_dropped_is_an_error_even_when_another_is_substituted() {
        // Found against Swapie's real schema: dropping idx_books_active_feed
        // left books_status_index behind, the plan still said "index", and
        // nothing fired. The index being gone is a schema fact, so this holds
        // on MariaDB too, where estimates do not.
        let mut head = index_plan("q1");
        head.root.children[0].index = Some("books_status_index".into());
        let have = BTreeSet::from(["orders.books_status_index".to_string()]);
        let f = evaluate(
            &head,
            Some(&index_plan("q1")),
            &my(),
            &Thresholds::default(),
            Some(&have),
        );
        let lost = f
            .iter()
            .find(|x| x.rule == RuleId::IndexLost)
            .expect("the dropped index must be reported");
        assert_eq!(lost.severity, Severity::Error);
        assert!(
            lost.message
                .contains("orders_status_idx no longer exists, falling back to books_status_index"),
            "{}",
            lost.message
        );
        assert!(should_fail(&f));
    }

    #[test]
    fn a_different_index_choice_with_both_present_is_not_an_error() {
        // The shadow picking another existing index is a cost decision, and
        // on this engine family cost decisions are not trustworthy.
        let mut head = index_plan("q1");
        head.root.children[0].index = Some("orders_other_idx".into());
        let have = BTreeSet::from([
            "orders.orders_status_idx".to_string(),
            "orders.orders_other_idx".to_string(),
        ]);
        let f = evaluate(
            &head,
            Some(&index_plan("q1")),
            &my(),
            &Thresholds::default(),
            Some(&have),
        );
        assert!(!f.iter().any(|x| x.rule == RuleId::IndexLost));
        assert!(!should_fail(&f));
    }

    #[test]
    fn mysql_never_gates_on_plan_shape() {
        let mut head = index_plan("q1");
        head.root.children[0].index = Some("a_different_index".into());
        let f = evaluate(
            &head,
            Some(&index_plan("q1")),
            &my(),
            &Thresholds::default(),
            None,
        );
        let shape = f
            .iter()
            .find(|x| x.rule == RuleId::PlanShapeChanged)
            .expect("finding");
        assert_eq!(shape.severity, Severity::Info);
        assert!(
            shape
                .detail
                .as_deref()
                .unwrap()
                .contains("records_in_range")
        );
        assert!(!should_fail(&f));
    }

    #[test]
    fn postgres_does_gate_on_plan_shape_when_asked() {
        let mut th = Thresholds::default();
        th.fail_on.insert(RuleId::PlanShapeChanged);
        let mut head = index_plan("q1");
        head.root.children[0].index = Some("a_different_index".into());
        let f = evaluate(&head, Some(&index_plan("q1")), &pg(), &th, None);
        assert!(should_fail(&f));
    }

    #[test]
    fn mysql_still_gates_on_a_new_full_scan_because_that_estimate_is_sound() {
        let f = evaluate(
            &scan_plan("q1", 5_000_000.0),
            Some(&index_plan("q1")),
            &my(),
            &Thresholds::default(),
            None,
        );
        assert!(
            f.iter()
                .any(|x| x.rule == RuleId::FullScanLarge && x.severity == Severity::Error)
        );
        assert!(should_fail(&f));
    }

    #[test]
    fn mysql_ignores_a_full_scan_it_cannot_size() {
        // Below the large-table threshold the shadow has told us nothing
        // about the table, so there is nothing worth reporting.
        let f = evaluate(
            &scan_plan("q1", 10.0),
            Some(&index_plan("q1")),
            &my(),
            &Thresholds::default(),
            None,
        );
        assert!(!f.iter().any(|x| x.rule == RuleId::FullScanLarge));
    }

    #[test]
    fn mysql_ignores_cost_ratios_entirely() {
        let mut head = index_plan("q1");
        head.root.est_cost = Some(1_000_000.0);
        let f = evaluate(
            &head,
            Some(&index_plan("q1")),
            &my(),
            &Thresholds::default(),
            None,
        );
        assert!(!f.iter().any(|x| x.rule == RuleId::CostRatio));
    }

    #[test]
    fn postgres_reports_a_cost_blowup() {
        let mut head = index_plan("q1");
        head.root.est_cost = Some(5_000.0);
        let f = evaluate(
            &head,
            Some(&index_plan("q1")),
            &pg(),
            &Thresholds::default(),
            None,
        );
        let c = f
            .iter()
            .find(|x| x.rule == RuleId::CostRatio)
            .expect("finding");
        assert!(c.message.contains("4.0x"), "{}", c.message);
    }

    #[test]
    fn an_unavailable_plan_is_reported_not_passed() {
        let mut head = index_plan("q1");
        head.unavailable = Some("no matching row in const table".into());
        let f = evaluate(
            &head,
            Some(&index_plan("q1")),
            &my(),
            &Thresholds::default(),
            None,
        );
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].rule, RuleId::NotEvaluable);
        assert!(!should_fail(&f));
    }

    #[test]
    fn rule_names_round_trip() {
        for rule in RuleId::all() {
            assert_eq!(RuleId::parse(rule.as_str()), Some(rule));
        }
        assert_eq!(RuleId::parse("seqscan-large"), Some(RuleId::FullScanLarge));
        assert_eq!(RuleId::parse("nonsense"), None);
    }

    #[test]
    fn thousands_groups_digits() {
        assert_eq!(thousands(0.0), "0");
        assert_eq!(thousands(999.0), "999");
        assert_eq!(thousands(1_000.0), "1 000");
        assert_eq!(thousands(4_999_989.4), "4 999 989");
    }
}
