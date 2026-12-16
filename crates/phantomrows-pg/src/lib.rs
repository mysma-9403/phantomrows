//! PostgreSQL support: read statistics out of a production catalog, write
//! them into an empty database, and capture plans from it.
//!
//! Three facts shape this module, all established by `bench/RESULTS.md`:
//!
//! 1. Restoring statistics is not enough on its own. `estimate_rel_size()`
//!    rescales `reltuples` by the relation's real size on disk, so an empty
//!    file means zero rows however good the catalog is. The shadow database
//!    must load the `phantomrows` planner hook; [`doctor`] refuses to pretend
//!    otherwise.
//! 2. Writing statistics needs PostgreSQL 18, because
//!    `pg_restore_relation_stats()` was added there. *Reading* them does not:
//!    the export is plain catalog queries and runs against 14 and up.
//! 3. Column statistics cannot be read by a role that cannot read the data.
//!    `pg_stats` filters on `has_column_privilege`, and `pg_read_all_stats`
//!    does not grant it. See [`export`].

pub mod explain;
pub mod export;
pub mod inject;
pub mod model;

pub use explain::{explain, explain_many};
pub use export::{ExportOptions, export};
pub use inject::{InjectOptions, InjectReport, inject};
pub use model::{ColumnStats, IndexStats, PgStats, Relation, RelationKind};

/// Lowest server version that can receive statistics.
pub const MIN_INJECT_VERSION_NUM: u32 = 180_000;
/// Lowest server version whose catalogs this exporter understands.
pub const MIN_EXPORT_VERSION_NUM: u32 = 140_000;

/// Quote a value as a PostgreSQL string literal.
///
/// Statistics values arrive from a JSON document that a person may have
/// edited, and they are interpolated into `pg_restore_attribute_stats()`
/// calls because the function is `VARIADIC "any"` and cannot take bound
/// parameters. So this has to be right. With `standard_conforming_strings`
/// on, which has been the default since 9.1, doubling the single quotes is
/// sufficient and backslashes carry no meaning.
pub fn lit(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for c in value.chars() {
        if c == '\'' {
            out.push('\'');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// Quote an identifier for DDL such as `ALTER TABLE`.
pub fn ident(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        if c == '"' {
            out.push('"');
        }
        out.push(c);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_double_single_quotes() {
        assert_eq!(lit("orders"), "'orders'");
        assert_eq!(lit("o'brien"), "'o''brien'");
        assert_eq!(lit("'; DROP TABLE users; --"), "'''; DROP TABLE users; --'");
    }

    #[test]
    fn literals_pass_backslashes_through_unchanged() {
        // standard_conforming_strings is on, so a backslash is just a byte.
        assert_eq!(lit(r"a\b"), r"'a\b'");
    }

    #[test]
    fn identifiers_double_double_quotes() {
        assert_eq!(ident("orders"), "\"orders\"");
        assert_eq!(ident("weird\"name"), "\"weird\"\"name\"");
    }
}
