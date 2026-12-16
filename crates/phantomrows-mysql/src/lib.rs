//! MySQL and MariaDB support, scoped to what a zero-row shadow can actually
//! reproduce.
//!
//! `bench/RESULTS.md` measures this engine family carefully, because the
//! result is not the one the project expected. Injecting statistics works
//! perfectly well - table cardinality, index cardinality and histograms all
//! load and read back - and the optimizer still cannot use most of it:
//!
//! * **Table cardinality**: reproduced exactly from
//!   `mysql.innodb_table_stats.n_rows`.
//! * **Predicates with no usable index**: reproduced exactly, including
//!   selectivity, once the histogram is injected. Without the histogram both
//!   sides fall back to the same hardcoded 1/3 guess, which looks like a
//!   match and is not one; with a real production histogram the shadow
//!   reaches production's 49.98% filtered instead of 33.33%.
//! * **Indexed equality**: reproduced for uniform columns, as an average over
//!   distinct keys, and only with `eq_range_index_dive_limit = 1`. Skewed
//!   columns return that same average for every value.
//! * **Indexed ranges**: not reproduced at all. `records_in_range()` dives
//!   into real B-tree pages and an empty table has none, so every range comes
//!   back as one row. No setting changes this, a row sample makes it worse,
//!   and MariaDB's engine-independent histograms do not reach this path
//!   either.
//!
//! The error is one-sided: the shadow always underestimates and therefore
//! always prefers an index. So a shadow that nevertheless reports a full
//! table scan is telling the truth, and that is the only verdict this engine
//! family is gated on.

pub mod explain;
pub mod export;
pub mod inject;
pub mod model;

pub use explain::{explain, explain_many, parse_plan};
pub use export::{ExportOptions, export};
pub use inject::{InjectOptions, InjectReport, build_script, doctor, inject};
pub use model::{ColumnHistogram, IndexStat, MysqlStats, TableStats};

/// First MySQL release that can load a histogram from JSON, via
/// `ANALYZE TABLE ... UPDATE HISTOGRAM ... USING DATA`.
pub const MIN_HISTOGRAM_INJECT_MYSQL: (u32, u32, u32) = (8, 0, 31);

/// Quote a MySQL string literal.
///
/// Unlike PostgreSQL, MySQL treats the backslash as an escape character
/// unless `NO_BACKSLASH_ESCAPES` is set, so both it and the quote have to be
/// escaped. Histogram payloads are JSON and routinely contain both.
pub fn lit(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for c in value.chars() {
        match c {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\0' => out.push_str("\\0"),
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Quote a MySQL identifier.
pub fn ident(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('`');
    for c in value.chars() {
        if c == '`' {
            out.push('`');
        }
        out.push(c);
    }
    out.push('`');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A literal is safe when every quote inside it is escaped, so the
    /// statement cannot end early. Checking for "no quote at all" would be
    /// wrong: an escaped quote is exactly what a correct literal contains.
    fn has_unescaped_quote(quoted: &str) -> bool {
        let inner = &quoted[1..quoted.len() - 1];
        let mut escaped = false;
        for c in inner.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            match c {
                '\\' => escaped = true,
                '\'' => return true,
                _ => {}
            }
        }
        false
    }

    #[test]
    fn literals_escape_quotes_and_backslashes() {
        assert_eq!(lit("orders"), "'orders'");
        assert_eq!(lit("o'brien"), r"'o\'brien'");
        assert_eq!(lit(r"a\b"), r"'a\\b'");
    }

    #[test]
    fn a_histogram_payload_survives_quoting() {
        let json =
            r#"{"buckets": [["base64:type254:Y2FuY2VsbGVk", 0.0199]], "data-type": "string"}"#;
        let quoted = lit(json);
        assert!(quoted.starts_with('\'') && quoted.ends_with('\''));
        assert!(
            quoted.contains(r#""buckets""#),
            "JSON double quotes need no escaping"
        );
        assert!(!has_unescaped_quote(&quoted));
    }

    #[test]
    fn an_injection_attempt_in_a_value_stays_inside_the_literal() {
        let hostile = "'); DROP TABLE orders; -- ";
        let quoted = lit(hostile);
        assert_eq!(quoted, r"'\'); DROP TABLE orders; -- '");
        assert!(!has_unescaped_quote(&quoted));
    }

    #[test]
    fn identifiers_double_backticks() {
        assert_eq!(ident("orders"), "`orders`");
        assert_eq!(ident("we`ird"), "`we``ird`");
    }
}
