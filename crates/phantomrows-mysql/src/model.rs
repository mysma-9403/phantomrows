//! The portable statistics document for the MySQL family.

use phantomrows_core::envelope::Envelope;
use phantomrows_core::redact::RedactionReport;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MysqlStats {
    #[serde(flatten)]
    pub envelope: Envelope,
    pub redaction: RedactionReport,
    pub tables: Vec<TableStats>,
    /// `mysql.innodb_index_stats`, one row per (index, statistic) pair.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub index_stats: Vec<IndexStat>,
    /// MySQL histograms from `information_schema.COLUMN_STATISTICS`, or
    /// MariaDB's from `mysql.column_stats`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub histograms: Vec<ColumnHistogram>,
    /// MariaDB engine-independent table cardinality, which is exact where
    /// InnoDB's `n_rows` is sampled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub eits_tables: Vec<EitsTable>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub eits_indexes: Vec<EitsIndex>,
}

impl MysqlStats {
    pub fn total_histograms(&self) -> usize {
        self.histograms.len()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableStats {
    pub database: String,
    pub name: String,
    /// InnoDB's sampled estimate, not a true count. The benchmark measured
    /// 5 929 820 for 5 000 000 real rows; reproducing the statistic is the
    /// goal, and reproducing reality is not possible from statistics alone.
    pub n_rows: u64,
    pub clustered_index_size: u64,
    pub sum_of_other_index_sizes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexStat {
    pub database: String,
    pub table: String,
    pub index: String,
    /// `n_diff_pfx01`, `n_leaf_pages`, `size`, ...
    pub stat_name: String,
    pub stat_value: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_size: Option<i64>,
    #[serde(default)]
    pub stat_description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnHistogram {
    pub database: String,
    pub table: String,
    pub column: String,
    pub data_type: String,
    /// The histogram as JSON text, exactly as the server rendered it.
    ///
    /// MySQL base64-encodes string buckets, which is an encoding and not a
    /// redaction: `base64:type254:c2hpcHBlZA==` is the literal value
    /// `shipped`. The redaction policy decides whether it travels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub histogram: Option<String>,
    #[serde(default)]
    pub values_redacted: bool,
    // MariaDB engine-independent column statistics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nulls_ratio: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_frequency: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hist_size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hist_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EitsTable {
    pub database: String,
    pub name: String,
    pub cardinality: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EitsIndex {
    pub database: String,
    pub table: String,
    pub index: String,
    pub prefix_arity: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_frequency: Option<f64>,
}
