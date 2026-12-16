//! The plan model every engine is translated into.
//!
//! PostgreSQL emits a nested `Plans` array, MySQL nests dictionaries under
//! `nested_loop` / `grouping_operation`, and MariaDB adds its own wrapper.
//! Each engine crate flattens its own dialect into [`PlanNode`] so that
//! everything downstream - shape comparison, rules, reports - is written once.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanNode {
    /// `Seq Scan`, `Index Scan`, `Hash Join` for PostgreSQL; the access type
    /// (`ALL`, `ref`, `range`, `const`) for the MySQL family.
    pub operator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
    /// The real table behind `relation` when that is an alias.
    ///
    /// PostgreSQL reports both; MySQL reports only the alias, so `FROM books
    /// b` arrives as `b`. Index names are per table in MySQL, two tables can
    /// carry the same index name, and telling a dropped index from a renamed
    /// one needs the table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_table: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub est_rows: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub est_cost: Option<f64>,
    /// True when the node reads a whole relation or a whole index.
    ///
    /// A sequential scan qualifies, and so does an index scan with no index
    /// condition: `WHERE lower(status) = 'x'` can still be answered from an
    /// index on `status`, by reading all of it and filtering. That reads
    /// everything just as a sequential scan does.
    #[serde(default)]
    pub full_scan: bool,
    /// How many rows the relation holds, from the catalog.
    ///
    /// `est_rows` on a scan node is what the node *emits* after its filter,
    /// so a selective predicate against a huge table emits almost nothing.
    /// Sizing a scan by that number misses the most dangerous case there is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation_rows: Option<f64>,
    /// Something the engine said instead of a plan, such as MySQL's
    /// "Impossible WHERE noticed after reading const tables".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<PlanNode>,
}

impl PlanNode {
    pub fn new(operator: impl Into<String>) -> Self {
        Self {
            operator: operator.into(),
            relation: None,
            base_table: None,
            index: None,
            join_type: None,
            strategy: None,
            direction: None,
            est_rows: None,
            est_cost: None,
            full_scan: false,
            relation_rows: None,
            note: None,
            children: Vec::new(),
        }
    }

    /// Depth-first walk, parents before children.
    pub fn walk(&self) -> impl Iterator<Item = &PlanNode> {
        let mut stack = vec![self];
        std::iter::from_fn(move || {
            let node = stack.pop()?;
            stack.extend(node.children.iter().rev());
            Some(node)
        })
    }

    pub fn indexes_used(&self) -> BTreeSet<(String, String)> {
        self.walk()
            .filter_map(|n| match (&n.relation, &n.index) {
                (Some(r), Some(i)) => Some((r.clone(), i.clone())),
                _ => None,
            })
            .collect()
    }

    /// Index use keyed by the real table, for questions about the schema
    /// rather than about the plan.
    pub fn indexes_by_table(&self) -> BTreeSet<(String, String)> {
        self.walk()
            .filter_map(|n| {
                let table = n.base_table.as_ref().or(n.relation.as_ref())?;
                Some((table.clone(), n.index.clone()?))
            })
            .collect()
    }

    /// Fill in `base_table` by reading the aliases out of the statement.
    ///
    /// Handles the `FROM tbl alias` and `JOIN tbl AS alias` forms, which is
    /// what application SQL actually looks like. A node whose alias cannot be
    /// resolved keeps `base_table` empty, and callers fall back to the alias.
    pub fn resolve_aliases(&mut self, sql: &str) {
        let map = alias_map(sql);
        self.apply_aliases(&map);
    }

    fn apply_aliases(&mut self, map: &std::collections::BTreeMap<String, String>) {
        if let Some(rel) = &self.relation {
            if let Some(table) = map.get(&rel.to_lowercase()) {
                self.base_table = Some(table.clone());
            }
        }
        for child in &mut self.children {
            child.apply_aliases(map);
        }
    }

    pub fn relations(&self) -> BTreeSet<String> {
        self.walk().filter_map(|n| n.relation.clone()).collect()
    }

    pub fn full_scans(&self) -> Vec<&PlanNode> {
        self.walk().filter(|n| n.full_scan).collect()
    }

    /// How many rows a scan node actually reads: the relation's size when it
    /// is known, and the node's own estimate otherwise.
    pub fn rows_read(&self) -> Option<f64> {
        self.relation_rows.or(self.est_rows)
    }

    /// Attach catalog row counts to every scan node, by relation name.
    pub fn annotate_relation_rows(&mut self, sizes: &std::collections::BTreeMap<String, f64>) {
        if let Some(rel) = &self.relation {
            if let Some(rows) = sizes.get(rel) {
                self.relation_rows = Some(*rows);
            }
        }
        for child in &mut self.children {
            child.annotate_relation_rows(sizes);
        }
    }

    /// Highest cost anywhere in the tree. PostgreSQL puts the total at the
    /// root; the MySQL family attaches per-table costs, so take the maximum
    /// rather than trusting a single position.
    pub fn max_cost(&self) -> Option<f64> {
        self.walk()
            .filter_map(|n| n.est_cost)
            .fold(None, |acc, c| Some(acc.map_or(c, |a: f64| a.max(c))))
    }

    pub fn top_rows(&self) -> Option<f64> {
        self.est_rows
            .or_else(|| self.walk().find_map(|n| n.est_rows))
    }

    /// The cost- and estimate-free reduction that the gate compares.
    ///
    /// Everything that changes when a query gets slower in a way a plan can
    /// express is kept: which operator, over which relation, through which
    /// index, with which join and grouping strategy. Everything that moves
    /// on its own between two runs of the same query is dropped.
    pub fn shape(&self) -> Shape {
        let mut out = String::new();
        self.write_shape(&mut out, 0);
        Shape(out)
    }

    fn write_shape(&self, out: &mut String, depth: usize) {
        for _ in 0..depth {
            out.push_str("  ");
        }
        out.push_str(&self.operator);
        for (label, value) in [
            ("rel", self.relation.as_deref()),
            ("index", self.index.as_deref()),
            ("join", self.join_type.as_deref()),
            ("strategy", self.strategy.as_deref()),
            ("direction", self.direction.as_deref()),
        ] {
            if let Some(v) = value {
                out.push(' ');
                out.push_str(label);
                out.push('=');
                out.push_str(v);
            }
        }
        if let Some(note) = &self.note {
            out.push_str(" note=");
            out.push_str(note);
        }
        out.push('\n');
        for child in &self.children {
            child.write_shape(out, depth + 1);
        }
    }
}

/// Map alias to table for the `FROM t a` and `JOIN t AS a` forms.
pub fn alias_map(sql: &str) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let words: Vec<String> = sql
        .replace(['(', ')', ','], " ")
        .split_whitespace()
        .map(|w| w.trim_matches('`').to_string())
        .collect();
    let mut i = 0;
    while i < words.len() {
        let kw = words[i].to_lowercase();
        if kw == "from" || kw == "join" {
            if let Some(table) = words.get(i + 1) {
                let table_l = table.to_lowercase();
                // The table is its own alias, so an unaliased name resolves too.
                out.insert(table_l.clone(), table.clone());
                let mut j = i + 2;
                if words.get(j).map(|w| w.to_lowercase()) == Some("as".to_string()) {
                    j += 1;
                }
                if let Some(alias) = words.get(j) {
                    let a = alias.to_lowercase();
                    let reserved = matches!(
                        a.as_str(),
                        "where"
                            | "on"
                            | "join"
                            | "inner"
                            | "left"
                            | "right"
                            | "group"
                            | "order"
                            | "limit"
                            | "union"
                            | "having"
                            | "set"
                            | "using"
                            | "straight_join"
                            | "cross"
                            | "natural"
                            | "for"
                            | "select"
                    );
                    if !reserved && a.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        out.insert(a, table.clone());
                    }
                }
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    out
}

/// A plan reduced to what the gate compares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shape(pub String);

impl Shape {
    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.0.lines()
    }

    /// One-line form for tables and PR comments.
    pub fn summary(&self) -> String {
        let parts: Vec<&str> = self.0.lines().map(str::trim).collect();
        parts.join(" > ")
    }
}

impl fmt::Display for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryPlan {
    /// Stable identifier, normally the query file's stem.
    pub name: String,
    pub sql: String,
    pub root: PlanNode,
    /// Set when the engine refused to produce a comparable plan at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

impl QueryPlan {
    pub fn shape(&self) -> Shape {
        self.root.shape()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(rel: &str, rows: f64) -> PlanNode {
        let mut n = PlanNode::new("Seq Scan");
        n.relation = Some(rel.into());
        n.est_rows = Some(rows);
        n.full_scan = true;
        n
    }

    fn idx(rel: &str, index: &str) -> PlanNode {
        let mut n = PlanNode::new("Index Scan");
        n.relation = Some(rel.into());
        n.index = Some(index.into());
        n
    }

    #[test]
    fn shape_ignores_costs_and_estimates() {
        let mut a = PlanNode::new("Aggregate");
        a.est_cost = Some(10.0);
        a.children = vec![scan("orders", 1.0)];
        let mut b = PlanNode::new("Aggregate");
        b.est_cost = Some(99_999.0);
        b.children = vec![scan("orders", 5_000_000.0)];
        assert_eq!(a.shape(), b.shape());
    }

    #[test]
    fn shape_notices_a_lost_index() {
        let mut with = PlanNode::new("Aggregate");
        with.children = vec![idx("orders", "orders_status_idx")];
        let mut without = PlanNode::new("Aggregate");
        without.children = vec![scan("orders", 5_000_000.0)];
        assert_ne!(with.shape(), without.shape());
    }

    #[test]
    fn walk_visits_every_node_parents_first() {
        let mut root = PlanNode::new("Gather");
        let mut mid = PlanNode::new("Nested Loop");
        mid.children = vec![idx("a", "a_pkey"), scan("b", 10.0)];
        root.children = vec![mid];
        let ops: Vec<&str> = root.walk().map(|n| n.operator.as_str()).collect();
        assert_eq!(ops, ["Gather", "Nested Loop", "Index Scan", "Seq Scan"]);
    }

    #[test]
    fn index_and_relation_inventories() {
        let mut root = PlanNode::new("Nested Loop");
        root.children = vec![idx("orders", "orders_pkey"), scan("customers", 200_000.0)];
        assert_eq!(
            root.indexes_used(),
            BTreeSet::from([("orders".to_string(), "orders_pkey".to_string())])
        );
        assert_eq!(
            root.relations(),
            BTreeSet::from(["orders".to_string(), "customers".to_string()])
        );
        assert_eq!(root.full_scans().len(), 1);
    }

    #[test]
    fn max_cost_survives_costs_hanging_off_children() {
        let mut root = PlanNode::new("Nested Loop");
        let mut a = idx("orders", "orders_pkey");
        a.est_cost = Some(4.0);
        let mut b = scan("customers", 10.0);
        b.est_cost = Some(812.5);
        root.children = vec![a, b];
        assert_eq!(root.max_cost(), Some(812.5));
    }

    #[test]
    fn rows_read_prefers_the_relation_size_over_the_filtered_output() {
        let mut n = scan("orders", 42.0);
        assert_eq!(n.rows_read(), Some(42.0));
        n.relation_rows = Some(5_000_000.0);
        assert_eq!(n.rows_read(), Some(5_000_000.0));
    }

    #[test]
    fn annotation_reaches_nested_scan_nodes() {
        use std::collections::BTreeMap;
        let mut root = PlanNode::new("Aggregate");
        root.children = vec![scan("orders", 1.0), idx("customers", "customers_pkey")];
        let sizes = BTreeMap::from([
            ("orders".to_string(), 5_000_000.0),
            ("customers".to_string(), 200_000.0),
        ]);
        root.annotate_relation_rows(&sizes);
        assert_eq!(root.children[0].relation_rows, Some(5_000_000.0));
        assert_eq!(root.children[1].relation_rows, Some(200_000.0));
        assert_eq!(root.relation_rows, None);
    }

    #[test]
    fn aliases_resolve_to_their_tables() {
        let m = alias_map(
            "SELECT b.id FROM books b JOIN users AS u ON u.id = b.user_id WHERE b.status = 'active'",
        );
        assert_eq!(m.get("b").map(String::as_str), Some("books"));
        assert_eq!(m.get("u").map(String::as_str), Some("users"));
        assert_eq!(m.get("books").map(String::as_str), Some("books"));
    }

    #[test]
    fn an_unaliased_table_is_not_confused_with_a_keyword() {
        let m = alias_map("SELECT COUNT(*) FROM book_views WHERE view_date >= '2026-12-01'");
        assert_eq!(m.get("book_views").map(String::as_str), Some("book_views"));
        assert!(!m.contains_key("where"));
    }

    #[test]
    fn resolve_fills_in_the_real_table() {
        let mut root = PlanNode::new("ref");
        root.relation = Some("b".into());
        root.index = Some("idx_books_active_feed".into());
        root.resolve_aliases("SELECT b.id FROM books b WHERE b.status = 'active'");
        assert_eq!(root.base_table.as_deref(), Some("books"));
        assert_eq!(
            root.indexes_by_table(),
            BTreeSet::from([("books".to_string(), "idx_books_active_feed".to_string())])
        );
    }

    #[test]
    fn summary_is_one_line() {
        let mut root = PlanNode::new("Aggregate");
        root.children = vec![scan("orders", 1.0)];
        assert_eq!(root.shape().summary(), "Aggregate > Seq Scan rel=orders");
    }
}
