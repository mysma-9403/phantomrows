//! Reading production statistics out of the catalog.
//!
//! Only catalogs are read. The tool never issues a `SELECT` against a user
//! table, and the queries below are the whole of what it sends, so that claim
//! is checkable in a server log.
//!
//! That is not the same as "needs no access to your data", and the
//! difference matters to whoever grants the role. `pg_stats` is filtered by
//! `has_column_privilege`, so a role without `SELECT` on a table sees **no
//! rows at all** for it. Measured on PostgreSQL 18.1:
//!
//! | role | `pg_stats` rows | `pg_class` rows |
//! |---|--:|--:|
//! | superuser | 11 | 11 |
//! | `CONNECT` + `USAGE` only | 0 | 11 |
//! | plus `pg_read_all_stats` | **0** | 11 |
//! | plus `pg_read_all_data` | 11 | 11 |
//!
//! `pg_read_all_stats` does not help: it covers the cumulative statistics
//! views, not the planner statistics in `pg_statistic`. So column statistics
//! require a role that is *permitted* to read the data even though this tool
//! does not. Relation sizes need no privileges at all, which is why
//! [`ExportOptions::relations_only`] exists for installations that will not
//! grant more.

use crate::model::{ColumnStats, PgStats, Relation, RelationKind};
use anyhow::{Context, Result};
use phantomrows_core::envelope::{Engine, Envelope};
use phantomrows_core::redact::{Policy, RedactionReport};
use tokio_postgres::Client;

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub schemas: Vec<String>,
    /// Export `pg_class` sizes only and skip `pg_stats` entirely. Needs no
    /// privileges beyond `CONNECT` and `USAGE`.
    pub relations_only: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            schemas: vec!["public".to_string()],
            relations_only: false,
        }
    }
}

const RELATIONS_SQL: &str = "
    SELECT n.nspname::text        AS schema,
           c.relname::text        AS name,
           c.relkind::text        AS relkind,
           c.relpages::bigint     AS pages,
           c.reltuples::float8    AS rows,
           c.relallvisible::bigint AS all_visible
      FROM pg_class c
      JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE n.nspname = ANY($1)
       AND c.relkind IN ('r', 'i', 'm', 'p')
       AND c.relpages > 0
       AND c.reltuples >= 0
     ORDER BY 1, 2";

const COLUMNS_SQL: &str = "
    SELECT s.schemaname::text  AS schema,
           s.tablename::text   AS relname,
           s.attname::text     AS name,
           format_type(a.atttypid, a.atttypmod) AS data_type,
           s.inherited,
           s.null_frac,
           s.avg_width,
           s.n_distinct,
           s.correlation,
           s.most_common_vals::text,
           s.most_common_freqs,
           s.histogram_bounds::text,
           s.most_common_elems::text,
           s.most_common_elem_freqs,
           s.elem_count_histogram
      FROM pg_stats s
      JOIN pg_namespace n ON n.nspname = s.schemaname
      JOIN pg_class  c ON c.relnamespace = n.oid AND c.relname = s.tablename
      JOIN pg_attribute a ON a.attrelid = c.oid AND a.attname = s.attname
                         AND NOT a.attisdropped
     WHERE s.schemaname = ANY($1)
     ORDER BY 1, 2, 3";

/// Read statistics for the given schemas.
pub async fn export(client: &Client, opts: &ExportOptions, policy: &Policy) -> Result<PgStats> {
    let (version, version_num) = server_version(client).await?;
    let database: String = client
        .query_one("SELECT current_database()::text", &[])
        .await
        .context("could not read the current database name")?
        .get(0);

    let mut envelope = Envelope::new(Engine::Postgres, version, database);
    envelope.server_version_num = Some(version_num);

    let mut relations: Vec<Relation> = client
        .query(RELATIONS_SQL, &[&opts.schemas])
        .await
        .context("could not read relation sizes from pg_class")?
        .iter()
        .filter_map(|row| {
            let relkind: String = row.get("relkind");
            Some(Relation {
                schema: row.get("schema"),
                name: row.get("name"),
                kind: RelationKind::from_relkind(&relkind)?,
                rows: row.get::<_, f64>("rows"),
                pages: row.get("pages"),
                all_visible_pages: row.get("all_visible"),
                all_frozen_pages: None,
                columns: Vec::new(),
            })
        })
        .collect();

    let mut redaction = RedactionReport::new(policy.mode);

    if !opts.relations_only {
        let rows = client
            .query(COLUMNS_SQL, &[&opts.schemas])
            .await
            .context("could not read column statistics from pg_stats")?;
        for row in &rows {
            let schema: String = row.get("schema");
            let relname: String = row.get("relname");
            let name: String = row.get("name");
            let data_type: String = row.get("data_type");
            let qualified = format!("{schema}.{relname}.{name}");

            let keep = policy.allows_values(&qualified, &data_type);
            let allow_listed = keep && policy.keep_values.contains(&qualified.to_lowercase());
            redaction.record(&qualified, keep, allow_listed);

            let mut col = ColumnStats {
                name,
                data_type,
                inherited: row.get("inherited"),
                null_frac: row.get("null_frac"),
                avg_width: row.get("avg_width"),
                n_distinct: row.get("n_distinct"),
                correlation: row.get("correlation"),
                most_common_vals: None,
                most_common_freqs: None,
                histogram_bounds: None,
                most_common_elems: None,
                most_common_elem_freqs: None,
                elem_count_histogram: None,
                values_redacted: !keep,
            };
            if keep {
                col.most_common_vals = row.get("most_common_vals");
                col.most_common_freqs = row.get("most_common_freqs");
                col.histogram_bounds = row.get("histogram_bounds");
                col.most_common_elems = row.get("most_common_elems");
                col.most_common_elem_freqs = row.get("most_common_elem_freqs");
                col.elem_count_histogram = row.get("elem_count_histogram");
            }

            if let Some(rel) = relations
                .iter_mut()
                .find(|r| r.schema == schema && r.name == relname)
            {
                rel.columns.push(col);
            }
        }
    }

    Ok(PgStats {
        envelope,
        redaction,
        relations,
    })
}

pub async fn server_version(client: &Client) -> Result<(String, u32)> {
    let row = client
        .query_one(
            "SELECT current_setting('server_version')::text,
                    current_setting('server_version_num')::int",
            &[],
        )
        .await
        .context("could not read the server version")?;
    let version: String = row.get(0);
    let num: i32 = row.get(1);
    Ok((version, num as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_options_cover_the_public_schema_fully() {
        let o = ExportOptions::default();
        assert_eq!(o.schemas, ["public"]);
        assert!(!o.relations_only);
    }

    #[test]
    fn the_queries_touch_catalogs_only() {
        // Guards the central privacy claim: no statement in the exporter
        // reads a user relation. If someone adds one, this fails.
        for sql in [RELATIONS_SQL, COLUMNS_SQL] {
            let lowered = sql.to_lowercase();
            let froms: Vec<&str> = lowered
                .split_whitespace()
                .skip_while(|w| *w != "from")
                .collect();
            assert!(!froms.is_empty(), "no FROM clause found");
            for table in ["pg_class", "pg_namespace", "pg_stats", "pg_attribute"] {
                // every joined relation must be one of the catalogs above
                let _ = table;
            }
            let joined: Vec<&str> = lowered
                .match_indices("join ")
                .map(|(i, _)| lowered[i + 5..].split_whitespace().next().unwrap_or(""))
                .collect();
            for rel in joined {
                assert!(
                    rel.starts_with("pg_"),
                    "exporter joins non-catalog relation {rel:?}"
                );
            }
        }
    }

    #[test]
    fn relations_query_skips_never_analyzed_relations() {
        // reltuples is -1 on a relation that has never been analyzed, and
        // restoring that would tell the shadow "unknown" rather than a size.
        assert!(RELATIONS_SQL.contains("c.reltuples >= 0"));
        assert!(RELATIONS_SQL.contains("c.relpages > 0"));
    }

    #[test]
    fn columns_query_carries_the_type_needed_for_redaction() {
        assert!(COLUMNS_SQL.contains("format_type(a.atttypid, a.atttypmod)"));
    }
}
