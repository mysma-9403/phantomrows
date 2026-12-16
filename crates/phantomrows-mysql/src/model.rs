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

/// A statistics value that may or may not be text.
///
/// MariaDB stores a histogram in `mysql.column_stats` in whichever format
/// `histogram_type` named when `ANALYZE` ran. `JSON_HB`, the default from
/// 11.0, is JSON text. `DOUBLE_PREC_HB` and `SINGLE_PREC_HB`, the default
/// before that and still what 10.11 produces, are packed binary full of NUL
/// bytes. `min_value` and `max_value` can be binary for the same reason.
///
/// Treating all of it as text is how the exporter first crashed against a
/// real MariaDB 10.11 schema, so the bytes are carried either way and
/// restored byte for byte.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Blob {
    Text(String),
    Binary { hex: String },
}

impl Blob {
    /// Classify raw bytes. A NUL rules out text even though it is valid
    /// UTF-8, because no statistics value legitimately contains one and
    /// MySQL would truncate the literal there.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        match String::from_utf8(bytes) {
            Ok(s) if !s.contains('\0') => Self::Text(s),
            Ok(s) => Self::Binary {
                hex: hex_encode(s.as_bytes()),
            },
            Err(e) => Self::Binary {
                hex: hex_encode(e.as_bytes()),
            },
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            Self::Binary { .. } => None,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Text(s) => s.len(),
            Self::Binary { hex } => hex.len() / 2,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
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
    pub histogram: Option<Blob>,
    #[serde(default)]
    pub values_redacted: bool,
    // MariaDB engine-independent column statistics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_value: Option<Blob>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_value: Option<Blob>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_histograms_stay_text() {
        let b = Blob::from_bytes(br#"{"buckets": [[1, 2]]}"#.to_vec());
        assert_eq!(b.as_text(), Some(r#"{"buckets": [[1, 2]]}"#));
    }

    #[test]
    fn binary_histograms_are_carried_as_hex() {
        // What MariaDB 10.11 actually returns for DOUBLE_PREC_HB.
        let b = Blob::from_bytes(vec![0x00, 0x00, 0x0a, 0xff]);
        assert!(b.as_text().is_none());
        match &b {
            Blob::Binary { hex } => assert_eq!(hex, "00000aff"),
            Blob::Text(_) => panic!("NUL bytes are not text"),
        }
        assert_eq!(b.len(), 4);
    }

    #[test]
    fn invalid_utf8_is_carried_too() {
        let b = Blob::from_bytes(vec![0xff, 0xfe]);
        assert!(matches!(b, Blob::Binary { .. }));
    }

    #[test]
    fn blobs_round_trip_through_json() {
        for original in [
            Blob::Text("abc".into()),
            Blob::Binary { hex: "00ff".into() },
        ] {
            let json = serde_json::to_string(&original).unwrap();
            let back: Blob = serde_json::from_str(&json).unwrap();
            assert_eq!(format!("{back:?}"), format!("{original:?}"));
        }
        // Text serialises as a bare string, which keeps the file readable.
        assert_eq!(
            serde_json::to_string(&Blob::Text("x".into())).unwrap(),
            "\"x\""
        );
    }
}
