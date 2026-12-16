//! What a shadow database of a given engine can be trusted to reproduce.
//!
//! These values are not preferences. They are the measurements in
//! `bench/RESULTS.md`, encoded so that the rules cannot gate on something the
//! engine demonstrably does not reproduce:
//!
//! * PostgreSQL 18 with the `phantomrows` planner hook matched production on
//!   12 of 12 plan shapes and 12 of 12 row estimates, and 0 of 12 without the
//!   hook. Everything is comparable.
//! * MySQL 8.4 and MariaDB 11.4 reproduce table cardinality and, for
//!   predicates with no usable index, histogram selectivity exactly. They
//!   reproduce *no* indexed range selectivity: `records_in_range()` dives
//!   into real B-tree pages, and a zero-row table has none, so every indexed
//!   range comes back as one row. The error is one-sided - the shadow always
//!   underestimates and therefore always prefers an index - so a shadow that
//!   nonetheless reports a full table scan is trustworthy, and a shadow that
//!   reports cheap index access says nothing at all.

use crate::envelope::Engine;
use crate::plan::PlanNode;

#[derive(Debug, Clone)]
pub struct Capabilities {
    pub engine: Engine,
    /// Whether a plan-shape difference is strong enough to fail a merge.
    pub plan_shape_gating: bool,
    /// Whether two cost numbers from this engine may be divided.
    pub cost_comparable: bool,
    /// Whether an indexed range reproduces its selectivity.
    pub range_selectivity: bool,
    /// Whether a unique-key lookup produces a comparable plan at all.
    pub const_lookups: bool,
    pub notes: &'static [&'static str],
}

impl Capabilities {
    pub fn for_engine(engine: Engine) -> Self {
        match engine {
            Engine::Postgres => Self {
                engine,
                plan_shape_gating: true,
                cost_comparable: true,
                range_selectivity: true,
                const_lookups: true,
                notes: &[],
            },
            Engine::Mysql | Engine::Mariadb => Self {
                engine,
                plan_shape_gating: false,
                cost_comparable: false,
                range_selectivity: false,
                const_lookups: false,
                notes: &[
                    "indexed range selectivity is not reproducible on a zero-row shadow: \
                     InnoDB answers records_in_range() by diving into real B-tree pages",
                    "per-value skew on an indexed equality is not reproducible: index \
                     statistics hold one average per distinct key",
                    "a unique-key lookup answers \"Impossible WHERE\" on an empty table \
                     and has no plan to compare",
                ],
            },
        }
    }

    /// Whether this node's row estimate may be compared with production's.
    ///
    /// On the MySQL family only a full scan qualifies: its estimate comes from
    /// the injected table cardinality and, for a predicate with no usable
    /// index, the injected histogram. Every index access path goes through
    /// page dives instead and is worthless on an empty table.
    pub fn estimate_is_trustworthy(&self, node: &PlanNode) -> bool {
        match self.engine {
            Engine::Postgres => true,
            Engine::Mysql | Engine::Mariadb => node.full_scan,
        }
    }

    /// Whether the whole plan carries estimates worth gating on.
    pub fn plan_is_gateable(&self, root: &PlanNode) -> bool {
        match self.engine {
            Engine::Postgres => true,
            Engine::Mysql | Engine::Mariadb => root.walk().any(|n| n.full_scan),
        }
    }

    pub fn summary(&self) -> String {
        if self.plan_shape_gating {
            format!("{}: full plan-shape gating", self.engine)
        } else {
            format!(
                "{}: scan detection only, selectivity is not reproducible",
                self.engine
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postgres_trusts_every_node() {
        let caps = Capabilities::for_engine(Engine::Postgres);
        let node = PlanNode::new("Index Scan");
        assert!(caps.estimate_is_trustworthy(&node));
        assert!(caps.plan_is_gateable(&node));
    }

    #[test]
    fn mysql_trusts_only_a_full_scan() {
        let caps = Capabilities::for_engine(Engine::Mysql);
        let indexed = PlanNode::new("ref");
        let mut scanned = PlanNode::new("ALL");
        scanned.full_scan = true;
        assert!(!caps.estimate_is_trustworthy(&indexed));
        assert!(caps.estimate_is_trustworthy(&scanned));
        assert!(!caps.plan_is_gateable(&indexed));
        assert!(caps.plan_is_gateable(&scanned));
    }

    #[test]
    fn mysql_carries_its_limitations_in_the_binary() {
        let caps = Capabilities::for_engine(Engine::Mariadb);
        assert!(!caps.notes.is_empty());
        assert!(caps.notes.iter().any(|n| n.contains("records_in_range")));
    }
}
