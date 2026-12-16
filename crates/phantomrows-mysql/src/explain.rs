//! Translating `EXPLAIN FORMAT=JSON` into the shared plan model.
//!
//! MySQL and MariaDB nest dictionaries rather than listing children, and
//! differ from each other in the details: MariaDB wraps even a single-table
//! plan in `nested_loop`, calls the row estimate `rows` where MySQL calls it
//! `rows_examined_per_scan`, and puts the cost under `cost` rather than
//! `cost_info.query_cost`. Both dialects reduce to the same tree here, so a
//! baseline recorded on one reads on the other.

use anyhow::{Context, Result};
use mysql_async::Conn;
use mysql_async::prelude::Queryable;
use phantomrows_core::plan::{PlanNode, QueryPlan};
use serde_json::Value;

/// Wrapper keys that describe a step rather than a table access.
const WRAPPERS: &[&str] = &[
    "ordering_operation",
    "grouping_operation",
    "duplicates_removal",
    "materialized_from_subquery",
    "filesort",
    "read_sorted_file",
    "temporary_table",
    "union_result",
];

pub async fn explain(
    conn: &mut Conn,
    name: &str,
    sql: &str,
    setup: &[String],
) -> Result<QueryPlan> {
    let trimmed = sql.trim().trim_end_matches(';');
    for stmt in setup {
        conn.query_drop(stmt.trim_end_matches(';'))
            .await
            .with_context(|| format!("{name}: session setup failed: {stmt}"))?;
    }
    let raw: Option<String> = conn
        .query_first(format!("EXPLAIN FORMAT=JSON {trimmed}"))
        .await
        .with_context(|| format!("{name}: EXPLAIN failed"))?;
    let raw = raw.with_context(|| format!("{name}: EXPLAIN returned no plan"))?;

    let (mut root, unavailable) =
        parse_plan(&raw).with_context(|| format!("{name}: could not parse the plan"))?;
    // MySQL reports the alias, not the table, so the statement is the only
    // place the real table name can come from.
    root.resolve_aliases(trimmed);
    Ok(QueryPlan {
        name: name.to_string(),
        sql: trimmed.to_string(),
        root,
        unavailable,
    })
}

/// Every index in the connected database. See the PostgreSQL counterpart.
pub async fn available_indexes(conn: &mut Conn) -> Result<std::collections::BTreeSet<String>> {
    let rows: Vec<String> = conn
        .query(
            "SELECT DISTINCT CONCAT(LOWER(table_name), '.', LOWER(index_name)) \
               FROM information_schema.statistics WHERE table_schema = DATABASE()",
        )
        .await
        .context("could not list indexes")?;
    Ok(rows.into_iter().collect())
}

pub async fn explain_many(
    conn: &mut Conn,
    queries: &[(String, String)],
    setup: &[String],
) -> Result<Vec<QueryPlan>> {
    let mut out = Vec::with_capacity(queries.len());
    for (name, sql) in queries {
        out.push(explain(conn, name, sql, setup).await?);
    }
    Ok(out)
}

/// Returns the plan tree and, when the engine produced a message instead of a
/// plan, the reason it is not comparable.
pub fn parse_plan(raw: &str) -> Result<(PlanNode, Option<String>)> {
    let value: Value = serde_json::from_str(raw).context("EXPLAIN output was not JSON")?;
    let block = value
        .get("query_block")
        .or(Some(&value))
        .context("EXPLAIN JSON has no query_block")?;

    match parse_block(block) {
        Some(node) => {
            let unavailable = node
                .note
                .as_ref()
                .filter(|_| node.relation.is_none() && node.children.is_empty())
                .cloned();
            Ok((node, unavailable))
        }
        None => {
            // A message with no table at all: "Impossible WHERE", "no
            // matching row in const table". Measured on both engines for a
            // unique-key lookup against an empty table.
            let message = block
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the engine returned no plan")
                .to_string();
            let mut node = PlanNode::new("no plan");
            node.note = Some(message.clone());
            Ok((node, Some(message)))
        }
    }
}

fn parse_block(v: &Value) -> Option<PlanNode> {
    if let Some(inner) = v.get("query_block") {
        return parse_block(inner);
    }
    for key in WRAPPERS {
        if let Some(inner) = v.get(*key) {
            let mut node = PlanNode::new(*key);
            node.children.extend(parse_block(inner));
            return Some(node);
        }
    }
    if let Some(items) = v.get("nested_loop").and_then(Value::as_array) {
        let children: Vec<PlanNode> = items.iter().filter_map(parse_block).collect();
        // MariaDB wraps a single table in nested_loop and MySQL does not.
        // Unwrapping keeps one baseline readable on both.
        if children.len() == 1 {
            return children.into_iter().next();
        }
        let mut node = PlanNode::new("nested_loop");
        node.join_type = Some("Inner".to_string());
        node.children = children;
        return Some(node);
    }
    if let Some(items) = v.get("block-nl-join").and_then(Value::as_object) {
        let mut node = PlanNode::new("block-nl-join");
        node.children
            .extend(parse_block(&Value::Object(items.clone())));
        return Some(node);
    }
    if let Some(table) = v.get("table") {
        return Some(table_node(table));
    }
    None
}

fn table_node(t: &Value) -> PlanNode {
    let access = t
        .get("access_type")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut node = PlanNode::new(access);
    node.relation = t
        .get("table_name")
        .and_then(Value::as_str)
        .map(str::to_string);
    node.index = t
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if t.get("using_index")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        node.strategy = Some("covering".to_string());
    }
    node.est_rows = t
        .get("rows_produced_per_join")
        .or_else(|| t.get("rows_examined_per_scan"))
        .or_else(|| t.get("rows"))
        .and_then(Value::as_f64);
    node.est_cost = t
        .get("cost_info")
        .and_then(|c| c.get("query_cost").or_else(|| c.get("read_cost")))
        .or_else(|| t.get("cost"))
        .and_then(|c| match c {
            Value::String(s) => s.parse::<f64>().ok().map(Value::from),
            other => Some(other.clone()),
        })
        .and_then(|c| c.as_f64());
    // "ALL" reads the whole table and "index" reads the whole index. Both read
    // everything, and both are sized from the injected table cardinality, so
    // both are verdicts this engine family can be trusted on.
    node.full_scan = matches!(access, "ALL" | "index");
    if let Some(msg) = t.get("message").and_then(Value::as_str) {
        node.note = Some(msg.to_string());
    }
    // A join's inner side hangs off the table in some MariaDB shapes.
    for key in WRAPPERS {
        if let Some(inner) = t.get(*key) {
            if let Some(child) = parse_block(inner) {
                node.children.push(child);
            }
        }
    }
    node
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from mysql:8.4.13 during the benchmark: production, a
    /// predicate with no index at all.
    const MYSQL_FULL_SCAN: &str = r#"{
      "query_block": {
        "select_id": 1,
        "cost_info": {"query_cost": "501180.91"},
        "table": {
          "table_name": "orders",
          "access_type": "ALL",
          "rows_examined_per_scan": 5929820,
          "rows_produced_per_join": 1976408,
          "filtered": "33.33",
          "cost_info": {"read_cost": "303641.11", "eval_cost": "197539.80"},
          "attached_condition": "(`shop`.`orders`.`total_cents` > 250000)"
        }
      }
    }"#;

    /// Captured from mariadb:11.4.14: the same engine family, different shape.
    const MARIADB_SINGLE_TABLE: &str = r#"{
      "query_block": {
        "select_id": 1,
        "cost": 766.4704383,
        "nested_loop": [
          {
            "table": {
              "table_name": "orders",
              "access_type": "ref",
              "possible_keys": ["orders_status_idx"],
              "key": "orders_status_idx",
              "key_length": "66",
              "used_key_parts": ["status"],
              "ref": ["const"],
              "loops": 1,
              "rows": 5000000,
              "cost": 766.4704383,
              "filtered": 100,
              "using_index": true
            }
          }
        ]
      }
    }"#;

    const MYSQL_JOIN: &str = r#"{
      "query_block": {
        "select_id": 1,
        "nested_loop": [
          {"table": {"table_name": "c", "access_type": "ref", "key": "customers_country_idx",
                     "rows_examined_per_scan": 18760, "using_index": true}},
          {"table": {"table_name": "o", "access_type": "ref", "key": "orders_customer_id_idx",
                     "rows_examined_per_scan": 25, "using_index": true}}
        ]
      }
    }"#;

    const IMPOSSIBLE_WHERE: &str = r#"{
      "query_block": {"select_id": 1, "message": "no matching row in const table"}
    }"#;

    const MYSQL_GROUPING: &str = r#"{
      "query_block": {
        "select_id": 1,
        "grouping_operation": {
          "using_filesort": false,
          "table": {"table_name": "orders", "access_type": "index",
                    "key": "orders_customer_id_idx", "rows_examined_per_scan": 5929820,
                    "using_index": true}
        }
      }
    }"#;

    #[test]
    fn a_full_scan_is_recognised_and_sized() {
        let (root, unavailable) = parse_plan(MYSQL_FULL_SCAN).unwrap();
        assert!(unavailable.is_none());
        assert_eq!(root.operator, "ALL");
        assert_eq!(root.relation.as_deref(), Some("orders"));
        assert!(root.full_scan);
        assert_eq!(root.est_rows, Some(1_976_408.0));
        assert!(root.index.is_none());
    }

    #[test]
    fn mariadbs_single_table_wrapper_is_unwrapped() {
        // Without this, a MariaDB plan and the identical MySQL plan would
        // compare as different shapes.
        let (root, _) = parse_plan(MARIADB_SINGLE_TABLE).unwrap();
        assert_eq!(root.operator, "ref");
        assert_eq!(root.relation.as_deref(), Some("orders"));
        assert_eq!(root.index.as_deref(), Some("orders_status_idx"));
        assert_eq!(root.strategy.as_deref(), Some("covering"));
        assert_eq!(root.est_rows, Some(5_000_000.0));
        assert_eq!(root.est_cost, Some(766.470_438_3));
        assert!(!root.full_scan);
    }

    #[test]
    fn a_two_table_join_keeps_its_order() {
        let (root, _) = parse_plan(MYSQL_JOIN).unwrap();
        assert_eq!(root.operator, "nested_loop");
        assert_eq!(root.children.len(), 2);
        assert_eq!(root.children[0].relation.as_deref(), Some("c"));
        assert_eq!(root.children[1].relation.as_deref(), Some("o"));
        assert_eq!(
            root.shape().summary(),
            "nested_loop join=Inner > ref rel=c index=customers_country_idx strategy=covering > \
             ref rel=o index=orders_customer_id_idx strategy=covering"
        );
    }

    #[test]
    fn an_impossible_where_is_flagged_as_not_comparable() {
        // The measured behaviour of a unique-key lookup against an empty
        // shadow on both MySQL and MariaDB.
        let (root, unavailable) = parse_plan(IMPOSSIBLE_WHERE).unwrap();
        assert_eq!(
            unavailable.as_deref(),
            Some("no matching row in const table")
        );
        assert_eq!(root.operator, "no plan");
    }

    #[test]
    fn a_grouping_operation_becomes_a_parent_node() {
        let (root, _) = parse_plan(MYSQL_GROUPING).unwrap();
        assert_eq!(root.operator, "grouping_operation");
        assert_eq!(root.children.len(), 1);
        assert_eq!(root.children[0].operator, "index");
        assert!(
            root.children[0].full_scan,
            "access_type=index reads the whole index, which is a full read"
        );
    }

    #[test]
    fn ref_and_range_access_are_not_full_reads() {
        let (maria, _) = parse_plan(MARIADB_SINGLE_TABLE).unwrap();
        assert!(
            !maria.full_scan,
            "ref access seeks, it does not read everything"
        );
        let (join, _) = parse_plan(MYSQL_JOIN).unwrap();
        assert!(join.walk().all(|n| !n.full_scan));
    }

    #[test]
    fn cost_is_read_from_either_dialect() {
        let (mysql, _) = parse_plan(MYSQL_FULL_SCAN).unwrap();
        assert_eq!(mysql.est_cost, Some(303_641.11));
        let (maria, _) = parse_plan(MARIADB_SINGLE_TABLE).unwrap();
        assert_eq!(maria.est_cost, Some(766.470_438_3));
    }

    #[test]
    fn malformed_output_is_an_error() {
        assert!(parse_plan("{").is_err());
    }

    #[test]
    fn an_unknown_wrapper_does_not_lose_the_table() {
        let raw = r#"{"query_block":{"ordering_operation":{"table":{"table_name":"t",
                     "access_type":"ALL","rows":10}}}}"#;
        let (root, _) = parse_plan(raw).unwrap();
        assert_eq!(root.operator, "ordering_operation");
        assert!(root.walk().any(|n| n.full_scan));
    }
}
