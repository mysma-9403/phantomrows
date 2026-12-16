//! What leaves the production database.
//!
//! Statistics are not rows, but they are not free of data either. A
//! PostgreSQL histogram holds up to a hundred real boundary values per
//! column and `most_common_vals` holds the most frequent ones verbatim. A
//! MySQL histogram holds the same thing with string buckets base64-encoded,
//! which is encoding, not redaction.
//!
//! The policy here is deliberately boring: scalar statistics always travel,
//! value-bearing statistics travel only for types where a value is a
//! measurement rather than a person.
//!
//! Tokenisation was considered and rejected. Replacing text histogram bounds
//! with order-preserving tokens keeps the file loadable but makes the
//! planner compare a real query literal against invented bounds, which
//! silently invents a selectivity. Dropping the histogram is less accurate
//! and far more honest: the planner falls back to a documented default
//! instead of a fabricated number.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RedactionMode {
    /// Keep values for types where a value is a measurement: numbers, dates,
    /// booleans, enums. Drop them for text, binary, json and anything
    /// unrecognised. The default.
    #[default]
    Safe,
    /// Keep no values at all: null fractions, widths, distinct counts and
    /// correlations only.
    Strict,
    /// Keep everything the database holds, including text histogram bounds
    /// and most-common values. Must be asked for explicitly.
    Raw,
}

impl RedactionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Strict => "strict",
            Self::Raw => "raw",
        }
    }
}

/// Type names whose values are measurements rather than identities.
const VALUE_SAFE_PREFIXES: &[&str] = &[
    "bool",
    "int",
    "smallint",
    "bigint",
    "tinyint",
    "mediumint",
    "serial",
    "bigserial",
    "smallserial",
    "float",
    "double",
    "real",
    "numeric",
    "decimal",
    "money",
    "date",
    "timestamp",
    "datetime",
    "time",
    "year",
    "interval",
    "oid",
    "xid",
];

/// Type names that always have their values dropped outside `raw`, because a
/// single value can identify a person or carry a secret.
const NEVER_SAFE_PREFIXES: &[&str] = &[
    "text", "char", "varchar", "citext", "name", "bytea", "blob", "binary", "json", "jsonb", "xml",
    "uuid", "inet", "cidr", "macaddr", "vector", "tsvector", "geometry", "enum", "set",
];

#[derive(Debug, Clone)]
pub struct Policy {
    pub mode: RedactionMode,
    /// Columns written as `schema.table.column` whose values travel whatever
    /// their type. For status and type columns whose names are part of the
    /// schema rather than part of the data.
    pub keep_values: BTreeSet<String>,
}

impl Policy {
    pub fn new(mode: RedactionMode) -> Self {
        Self {
            mode,
            keep_values: BTreeSet::new(),
        }
    }

    pub fn with_keep_values<I, S>(mut self, columns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.keep_values.extend(
            columns
                .into_iter()
                .map(Into::into)
                .map(|c: String| c.to_lowercase()),
        );
        self
    }

    /// Whether the concrete values of this column may leave the database.
    pub fn allows_values(&self, qualified_column: &str, data_type: &str) -> bool {
        match self.mode {
            RedactionMode::Raw => true,
            RedactionMode::Strict => false,
            RedactionMode::Safe => {
                if self.keep_values.contains(&qualified_column.to_lowercase()) {
                    return true;
                }
                let t = data_type.trim().to_lowercase();
                let t = t.strip_prefix('_').unwrap_or(&t);
                if NEVER_SAFE_PREFIXES.iter().any(|p| t.starts_with(p)) {
                    return false;
                }
                VALUE_SAFE_PREFIXES.iter().any(|p| t.starts_with(p))
            }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RedactionReport {
    pub mode: String,
    /// Columns whose values were dropped.
    pub redacted_columns: Vec<String>,
    /// Columns kept only because they were explicitly allow-listed.
    pub allow_listed_columns: Vec<String>,
    pub columns_total: usize,
}

impl RedactionReport {
    pub fn new(mode: RedactionMode) -> Self {
        Self {
            mode: mode.as_str().to_string(),
            ..Default::default()
        }
    }

    pub fn record(&mut self, qualified_column: &str, kept: bool, allow_listed: bool) {
        self.columns_total += 1;
        if !kept {
            self.redacted_columns.push(qualified_column.to_string());
        } else if allow_listed {
            self.allow_listed_columns.push(qualified_column.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_mode_keeps_measurements_and_drops_identities() {
        let p = Policy::new(RedactionMode::Safe);
        assert!(p.allows_values("public.orders.created_at", "timestamp with time zone"));
        assert!(p.allows_values("public.orders.total_cents", "bigint"));
        assert!(p.allows_values("public.orders.paid", "boolean"));
        assert!(!p.allows_values("public.customers.email", "text"));
        assert!(!p.allows_values("public.customers.id", "uuid"));
        assert!(!p.allows_values("public.events.payload", "jsonb"));
        assert!(!p.allows_values("public.customers.country", "character(2)"));
    }

    #[test]
    fn an_unknown_type_is_treated_as_unsafe() {
        let p = Policy::new(RedactionMode::Safe);
        assert!(!p.allows_values("public.t.c", "some_extension_type"));
    }

    #[test]
    fn strict_drops_everything_and_raw_keeps_everything() {
        let strict = Policy::new(RedactionMode::Strict);
        let raw = Policy::new(RedactionMode::Raw);
        assert!(!strict.allows_values("public.orders.total_cents", "bigint"));
        assert!(raw.allows_values("public.customers.email", "text"));
    }

    #[test]
    fn an_allow_listed_text_column_travels_and_is_case_insensitive() {
        let p = Policy::new(RedactionMode::Safe).with_keep_values(["public.orders.status"]);
        assert!(p.allows_values("public.orders.status", "text"));
        assert!(p.allows_values("PUBLIC.Orders.Status", "text"));
        assert!(!p.allows_values("public.orders.notes", "text"));
    }

    #[test]
    fn report_counts_what_happened() {
        let mut r = RedactionReport::new(RedactionMode::Safe);
        r.record("public.orders.created_at", true, false);
        r.record("public.customers.email", false, false);
        r.record("public.orders.status", true, true);
        assert_eq!(r.columns_total, 3);
        assert_eq!(r.redacted_columns, ["public.customers.email"]);
        assert_eq!(r.allow_listed_columns, ["public.orders.status"]);
    }
}
