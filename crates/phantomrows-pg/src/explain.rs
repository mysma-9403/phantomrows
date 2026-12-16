//! Capturing plans and translating PostgreSQL's `EXPLAIN (FORMAT JSON)` into
//! the shared plan model.

use anyhow::{Context, Result, bail};
use phantomrows_core::plan::{PlanNode, QueryPlan};
use serde_json::Value;
use tokio_postgres::{Client, SimpleQueryMessage};

/// Run `EXPLAIN (FORMAT JSON)` for one statement.
///
/// `setup` runs first in the same session, which is how a caller turns the
/// planner hook off to attribute a plan change to it.
pub async fn explain(
    client: &Client,
    name: &str,
    sql: &str,
    setup: &[String],
) -> Result<QueryPlan> {
    let trimmed = sql.trim().trim_end_matches(';');
    if trimmed.is_empty() {
        bail!("{name}: the query file is empty");
    }
    let mut script = String::new();
    for stmt in setup {
        script.push_str(stmt);
        if !stmt.trim_end().ends_with(';') {
            script.push(';');
        }
        script.push('\n');
    }
    script.push_str("EXPLAIN (FORMAT JSON, COSTS TRUE) ");
    script.push_str(trimmed);
    script.push(';');

    // The simple query protocol returns every column as text, which avoids a
    // json type mapping, and allows the setup statements in the same round
    // trip.
    let messages = client
        .simple_query(&script)
        .await
        .with_context(|| format!("{name}: EXPLAIN failed"))?;

    let raw = messages
        .iter()
        .filter_map(|m| match m {
            SimpleQueryMessage::Row(row) => row.get(0),
            _ => None,
        })
        .next_back()
        .with_context(|| format!("{name}: EXPLAIN returned no plan"))?;

    let root = parse_plan(raw).with_context(|| format!("{name}: could not parse the plan"))?;
    Ok(QueryPlan {
        name: name.to_string(),
        sql: trimmed.to_string(),
        root,
        unavailable: None,
    })
}

/// Explain a batch of named statements, stopping at the first failure.
pub async fn explain_many(
    client: &Client,
    queries: &[(String, String)],
    setup: &[String],
) -> Result<Vec<QueryPlan>> {
    let mut out = Vec::with_capacity(queries.len());
    for (name, sql) in queries {
        out.push(explain(client, name, sql, setup).await?);
    }
    Ok(out)
}

/// Translate `EXPLAIN (FORMAT JSON)` output into the shared model.
pub fn parse_plan(raw: &str) -> Result<PlanNode> {
    let value: Value = serde_json::from_str(raw).context("EXPLAIN output was not JSON")?;
    let plan = value
        .as_array()
        .and_then(|a| a.first())
        .and_then(|o| o.get("Plan"))
        .or_else(|| value.get("Plan"))
        .context("EXPLAIN JSON has no Plan object")?;
    Ok(node_from(plan))
}

fn node_from(v: &Value) -> PlanNode {
    let operator = v
        .get("Node Type")
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
        .to_string();

    let mut node = PlanNode::new(operator);
    node.relation = string_field(v, "Relation Name");
    node.index = string_field(v, "Index Name");
    node.join_type = string_field(v, "Join Type");
    node.direction = string_field(v, "Scan Direction");
    node.est_rows = v.get("Plan Rows").and_then(Value::as_f64);
    node.est_cost = v.get("Total Cost").and_then(Value::as_f64);

    // A parallel plan reports the same operator with "Parallel Aware", and
    // the aggregate's partial mode decides whether a Gather sits above it.
    // Both change the shape of the plan, so both belong in it.
    let mut strategy_bits = Vec::new();
    if let Some(s) = string_field(v, "Strategy") {
        strategy_bits.push(s);
    }
    if let Some(p) = string_field(v, "Partial Mode") {
        if p != "Simple" {
            strategy_bits.push(p);
        }
    }
    if v.get("Parallel Aware")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        strategy_bits.push("Parallel".to_string());
    }
    if !strategy_bits.is_empty() {
        node.strategy = Some(strategy_bits.join("/"));
    }

    node.full_scan = node.operator == "Seq Scan";

    if v.get("Disabled").and_then(Value::as_bool).unwrap_or(false) {
        node.note = Some("disabled".to_string());
    }

    if let Some(children) = v.get("Plans").and_then(Value::as_array) {
        node.children = children.iter().map(node_from).collect();
    }
    node
}

fn string_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured verbatim from postgres:18 during the benchmark run: the
    /// shadow database with production statistics injected and the hook on.
    const PARALLEL_AGG: &str = r#"[
      {
        "Plan": {
          "Node Type": "Aggregate",
          "Strategy": "Plain",
          "Partial Mode": "Finalize",
          "Parallel Aware": false,
          "Startup Cost": 67905.95,
          "Total Cost": 67905.96,
          "Plan Rows": 1,
          "Plan Width": 8,
          "Disabled": false,
          "Plans": [
            {
              "Node Type": "Gather",
              "Parent Relationship": "Outer",
              "Parallel Aware": false,
              "Total Cost": 67905.95,
              "Plan Rows": 2,
              "Workers Planned": 2,
              "Plans": [
                {
                  "Node Type": "Aggregate",
                  "Strategy": "Plain",
                  "Partial Mode": "Partial",
                  "Parallel Aware": false,
                  "Total Cost": 66905.75,
                  "Plan Rows": 1,
                  "Plans": [
                    {
                      "Node Type": "Index Only Scan",
                      "Parallel Aware": true,
                      "Scan Direction": "Forward",
                      "Index Name": "orders_status_idx",
                      "Relation Name": "orders",
                      "Alias": "orders",
                      "Total Cost": 61697.42,
                      "Plan Rows": 2083329,
                      "Plan Width": 0
                    }
                  ]
                }
              ]
            }
          ]
        }
      }
    ]"#;

    const EMPTY_SHADOW: &str = r#"[
      {"Plan": {
        "Node Type": "Aggregate", "Strategy": "Plain", "Partial Mode": "Simple",
        "Total Cost": 0.01, "Plan Rows": 1,
        "Plans": [
          {"Node Type": "Seq Scan", "Relation Name": "orders", "Alias": "orders",
           "Total Cost": 0.00, "Plan Rows": 1}
        ]}}
    ]"#;

    #[test]
    fn parses_a_real_parallel_plan() {
        let root = parse_plan(PARALLEL_AGG).unwrap();
        assert_eq!(root.operator, "Aggregate");
        assert_eq!(root.strategy.as_deref(), Some("Plain/Finalize"));
        assert_eq!(root.est_cost, Some(67905.96));
        let ops: Vec<&str> = root.walk().map(|n| n.operator.as_str()).collect();
        assert_eq!(ops, ["Aggregate", "Gather", "Aggregate", "Index Only Scan"]);
        let leaf = root.walk().last().unwrap();
        assert_eq!(leaf.index.as_deref(), Some("orders_status_idx"));
        assert_eq!(leaf.relation.as_deref(), Some("orders"));
        assert_eq!(leaf.est_rows, Some(2_083_329.0));
        assert_eq!(leaf.strategy.as_deref(), Some("Parallel"));
        assert!(!leaf.full_scan);
    }

    #[test]
    fn a_seq_scan_is_marked_as_a_full_scan() {
        let root = parse_plan(EMPTY_SHADOW).unwrap();
        let scans = root.full_scans();
        assert_eq!(scans.len(), 1);
        assert_eq!(scans[0].relation.as_deref(), Some("orders"));
    }

    #[test]
    fn the_two_plans_have_different_shapes() {
        // This is the hook attribution from bench/RESULTS.md, as a unit test:
        // identical injected statistics, one with the hook and one without.
        let with_hook = parse_plan(PARALLEL_AGG).unwrap();
        let without = parse_plan(EMPTY_SHADOW).unwrap();
        assert_ne!(with_hook.shape(), without.shape());
        assert_eq!(
            without.shape().summary(),
            "Aggregate strategy=Plain > Seq Scan rel=orders"
        );
    }

    #[test]
    fn partial_mode_simple_is_not_noise_in_the_shape() {
        let root = parse_plan(EMPTY_SHADOW).unwrap();
        assert_eq!(root.strategy.as_deref(), Some("Plain"));
    }

    #[test]
    fn a_bare_plan_object_is_accepted_too() {
        let root = parse_plan(r#"{"Plan":{"Node Type":"Result"}}"#).unwrap();
        assert_eq!(root.operator, "Result");
    }

    #[test]
    fn malformed_output_is_an_error_not_a_guess() {
        assert!(parse_plan("not json").is_err());
        assert!(parse_plan("[]").is_err());
        assert!(parse_plan(r#"[{"NoPlan":1}]"#).is_err());
    }

    #[test]
    fn a_disabled_node_is_recorded() {
        let root = parse_plan(r#"[{"Plan":{"Node Type":"Seq Scan","Disabled":true}}]"#).unwrap();
        assert_eq!(root.note.as_deref(), Some("disabled"));
    }
}
