//! The portable statistics document for PostgreSQL.

use phantomrows_core::envelope::Envelope;
use phantomrows_core::redact::RedactionReport;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RelationKind {
    Table,
    Index,
    MaterializedView,
    Partitioned,
}

impl RelationKind {
    pub fn from_relkind(c: &str) -> Option<Self> {
        Some(match c {
            "r" => Self::Table,
            "i" => Self::Index,
            "m" => Self::MaterializedView,
            "p" => Self::Partitioned,
            _ => return None,
        })
    }

    pub fn is_index(&self) -> bool {
        matches!(self, Self::Index)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PgStats {
    #[serde(flatten)]
    pub envelope: Envelope,
    pub redaction: RedactionReport,
    pub relations: Vec<Relation>,
}

impl PgStats {
    pub fn tables(&self) -> impl Iterator<Item = &Relation> {
        self.relations.iter().filter(|r| !r.kind.is_index())
    }

    pub fn total_columns(&self) -> usize {
        self.relations.iter().map(|r| r.columns.len()).sum()
    }

    /// Keep only the relations that exist in the target, returning the names
    /// of those left out.
    ///
    /// A pull request that drops an index is the single most important thing
    /// this tool exists to catch, and the statistics exported from production
    /// still describe that index. Refusing to inject would make exactly that
    /// case uncheckable, so the missing relations are skipped and named.
    pub fn restricted_to(
        &self,
        present: &std::collections::BTreeSet<String>,
    ) -> (Self, Vec<String>) {
        let mut kept = Vec::new();
        let mut skipped = Vec::new();
        for rel in &self.relations {
            if present.contains(&rel.qualified()) {
                kept.push(rel.clone());
            } else {
                skipped.push(rel.qualified());
            }
        }
        (
            Self {
                envelope: self.envelope.clone(),
                redaction: self.redaction.clone(),
                relations: kept,
            },
            skipped,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Relation {
    pub schema: String,
    pub name: String,
    pub kind: RelationKind,
    /// `pg_class.reltuples`. Negative means never analyzed and is not
    /// exported.
    pub rows: f64,
    /// `pg_class.relpages`. The number the planner hook puts back.
    pub pages: i64,
    pub all_visible_pages: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_frozen_pages: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<ColumnStats>,
}

impl Relation {
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }
}

/// One row of `pg_stats`, with the type name needed to decide whether its
/// values may leave the database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnStats {
    pub name: String,
    pub data_type: String,
    pub inherited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub null_frac: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_width: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_distinct: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation: Option<f32>,
    /// Array literal exactly as `most_common_vals::text` rendered it, which
    /// is what `pg_restore_attribute_stats` expects back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most_common_vals: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most_common_freqs: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub histogram_bounds: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most_common_elems: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most_common_elem_freqs: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elem_count_histogram: Option<Vec<f32>>,
    /// True when value-bearing statistics were dropped by the redaction
    /// policy. Recorded in the file so a reader can tell "no histogram" from
    /// "histogram removed".
    #[serde(default)]
    pub values_redacted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexStats {
    pub schema: String,
    pub table: String,
    pub name: String,
    pub rows: f64,
    pub pages: i64,
    pub unique: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relkind_mapping() {
        assert_eq!(RelationKind::from_relkind("r"), Some(RelationKind::Table));
        assert_eq!(RelationKind::from_relkind("i"), Some(RelationKind::Index));
        assert_eq!(
            RelationKind::from_relkind("p"),
            Some(RelationKind::Partitioned)
        );
        assert_eq!(RelationKind::from_relkind("v"), None);
        assert!(RelationKind::Index.is_index());
        assert!(!RelationKind::Table.is_index());
    }

    #[test]
    fn qualified_name() {
        let r = Relation {
            schema: "public".into(),
            name: "orders".into(),
            kind: RelationKind::Table,
            rows: 1.0,
            pages: 1,
            all_visible_pages: 0,
            all_frozen_pages: None,
            columns: vec![],
        };
        assert_eq!(r.qualified(), "public.orders");
    }
}
