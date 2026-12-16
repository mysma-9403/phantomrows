//! Writing production statistics into an empty database, and checking that
//! the database can actually make use of them.

use crate::model::{ColumnStats, PgStats, Relation};
use crate::{MIN_INJECT_VERSION_NUM, ident, lit};
use anyhow::{Context, Result, bail};
use phantomrows_core::envelope::Engine;
use serde::Serialize;
use tokio_postgres::Client;

#[derive(Debug, Clone)]
pub struct InjectOptions {
    /// Also set `autovacuum_enabled = false` on every table. The shadow image
    /// disables autovacuum cluster-wide; this is the belt to that braces, for
    /// shadows that are not the shadow image.
    pub freeze_autovacuum: bool,
    /// Produce the SQL and print it instead of running it.
    pub dry_run: bool,
}

impl Default for InjectOptions {
    fn default() -> Self {
        Self {
            freeze_autovacuum: true,
            dry_run: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct InjectReport {
    pub relations: usize,
    pub columns: usize,
    pub statements: usize,
    /// Warnings PostgreSQL raised. `pg_restore_attribute_stats` downgrades
    /// most problems to a warning and carries on, so these are the only
    /// evidence that part of a column was rejected.
    pub warnings: Vec<String>,
    /// Relations described by the statistics file that do not exist in the
    /// target, normally because the pull request dropped them.
    pub skipped_relations: Vec<String>,
    pub sql: Option<String>,
}

/// Build the statements that restore a statistics document.
///
/// Separated from execution so the generated SQL can be tested, and shown,
/// without a database.
pub fn build_script(stats: &PgStats, opts: &InjectOptions) -> Vec<String> {
    let mut out = Vec::new();
    let version = stats.envelope.server_version_num.unwrap_or(0);

    for rel in &stats.relations {
        out.push(relation_statement(rel, version));
    }
    for rel in &stats.relations {
        for col in &rel.columns {
            out.push(attribute_statement(rel, col, version));
        }
    }
    if opts.freeze_autovacuum {
        for rel in stats.tables() {
            out.push(format!(
                "ALTER TABLE {}.{} SET (autovacuum_enabled = false)",
                ident(&rel.schema),
                ident(&rel.name)
            ));
        }
    }
    out
}

fn relation_statement(rel: &Relation, version: u32) -> String {
    let mut args = vec![
        format!("'schemaname', {}", lit(&rel.schema)),
        format!("'relname', {}", lit(&rel.name)),
        format!("'relpages', {}::integer", rel.pages),
        format!("'reltuples', {}::real", real(rel.rows)),
        format!("'relallvisible', {}::integer", rel.all_visible_pages),
    ];
    if let Some(frozen) = rel.all_frozen_pages {
        args.push(format!("'relallfrozen', {frozen}::integer"));
    }
    if version > 0 {
        args.push(format!("'version', {version}::integer"));
    }
    format!(
        "SELECT pg_catalog.pg_restore_relation_stats({})",
        args.join(", ")
    )
}

fn attribute_statement(rel: &Relation, col: &ColumnStats, version: u32) -> String {
    let mut args = vec![
        format!("'schemaname', {}", lit(&rel.schema)),
        format!("'relname', {}", lit(&rel.name)),
        format!("'attname', {}", lit(&col.name)),
        format!(
            "'inherited', {}::boolean",
            if col.inherited { "'t'" } else { "'f'" }
        ),
    ];
    if let Some(v) = col.null_frac {
        args.push(format!("'null_frac', {}::real", real32(v)));
    }
    if let Some(v) = col.avg_width {
        args.push(format!("'avg_width', {v}::integer"));
    }
    if let Some(v) = col.n_distinct {
        args.push(format!("'n_distinct', {}::real", real32(v)));
    }
    if let Some(v) = col.correlation {
        args.push(format!("'correlation', {}::real", real32(v)));
    }
    // Array-valued statistics go back as the same text the catalog rendered,
    // which pg_restore_attribute_stats casts to the column's own type.
    if let Some(v) = &col.most_common_vals {
        args.push(format!("'most_common_vals', {}", lit(v)));
    }
    if let Some(v) = &col.most_common_freqs {
        args.push(format!(
            "'most_common_freqs', {}::real[]",
            lit(&float_array(v))
        ));
    }
    if let Some(v) = &col.histogram_bounds {
        args.push(format!("'histogram_bounds', {}", lit(v)));
    }
    if let Some(v) = &col.most_common_elems {
        args.push(format!("'most_common_elems', {}", lit(v)));
    }
    if let Some(v) = &col.most_common_elem_freqs {
        args.push(format!(
            "'most_common_elem_freqs', {}::real[]",
            lit(&float_array(v))
        ));
    }
    if let Some(v) = &col.elem_count_histogram {
        args.push(format!(
            "'elem_count_histogram', {}::real[]",
            lit(&float_array(v))
        ));
    }
    if version > 0 {
        args.push(format!("'version', {version}::integer"));
    }
    format!(
        "SELECT pg_catalog.pg_restore_attribute_stats({})",
        args.join(", ")
    )
}

/// Render a float the way PostgreSQL will read it back, with no exponent
/// surprises and no locale.
fn real(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{:.0}", v)
    } else {
        format!("{v}")
    }
}

/// The same for `real` columns, formatted as `f32`.
///
/// Widening to `f64` first would print the representation error: the catalog's
/// 0.7971333 becomes 0.7971333265304565, and the restored statistic then
/// differs from the one that was exported.
fn real32(v: f32) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{:.0}", v)
    } else {
        format!("{v}")
    }
}

fn float_array(values: &[f32]) -> String {
    let inner: Vec<String> = values.iter().map(|v| real32(*v)).collect();
    format!("{{{}}}", inner.join(","))
}

/// Restore a statistics document into the connected database.
pub async fn inject(
    client: &Client,
    stats: &PgStats,
    opts: &InjectOptions,
) -> Result<InjectReport> {
    stats.envelope.validate(Engine::Postgres)?;

    if opts.dry_run {
        let statements = build_script(stats, opts);
        return Ok(InjectReport {
            relations: stats.relations.len(),
            columns: stats.total_columns(),
            statements: statements.len(),
            sql: Some(statements.join(";\n") + ";"),
            ..Default::default()
        });
    }

    let (_, version_num) = crate::export::server_version(client).await?;
    if version_num < MIN_INJECT_VERSION_NUM {
        bail!(
            "this database is {}, and pg_restore_relation_stats() needs 18 or newer. \
             Statistics can be exported from 14 and up, but only restored into 18+.",
            version_num
        );
    }

    let present = present_relations(client).await?;
    let (restricted, skipped_relations) = stats.restricted_to(&present);
    let statements = build_script(&restricted, opts);
    let report = InjectReport {
        relations: restricted.relations.len(),
        columns: restricted.total_columns(),
        statements: statements.len(),
        skipped_relations,
        ..Default::default()
    };

    // One implicit transaction, so a half-injected shadow is not left behind.
    let script = statements.join(";\n") + ";";
    client
        .batch_execute(&script)
        .await
        .context("restoring statistics failed")?;

    Ok(report)
}

/// Every relation the target actually has.
async fn present_relations(client: &Client) -> Result<std::collections::BTreeSet<String>> {
    let rows = client
        .query(
            "SELECT n.nspname::text || '.' || c.relname::text
               FROM pg_class c
               JOIN pg_namespace n ON n.oid = c.relnamespace
              WHERE c.relkind IN ('r', 'i', 'm', 'p')",
            &[],
        )
        .await
        .context("could not list the relations in the target database")?;
    Ok(rows.iter().map(|r| r.get::<_, String>(0)).collect())
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
    /// False when the check is advisory rather than required.
    pub required: bool,
}

/// Check that a shadow database can do what the tool needs of it.
///
/// The planner hook check is the one that matters. Restoring statistics into
/// a database without it produces plans that look reasonable and are wrong:
/// every one of the twelve benchmark queries came back with a different plan
/// than production, so a green run against a hookless shadow means nothing.
pub async fn doctor(client: &Client) -> Result<Vec<Check>> {
    let mut checks = Vec::new();
    let (version, version_num) = crate::export::server_version(client).await?;

    checks.push(Check {
        name: "server version",
        ok: version_num >= MIN_INJECT_VERSION_NUM,
        detail: if version_num >= MIN_INJECT_VERSION_NUM {
            format!("PostgreSQL {version}")
        } else {
            format!("PostgreSQL {version}; injection needs 18 or newer")
        },
        required: true,
    });

    let hook = client
        .query_one("SELECT current_setting('phantomrows.enabled', true)", &[])
        .await
        .ok()
        .and_then(|r| r.get::<_, Option<String>>(0));
    checks.push(match hook.as_deref() {
        Some("on") => Check {
            name: "planner hook",
            ok: true,
            detail: "phantomrows.enabled = on".to_string(),
            required: true,
        },
        Some(other) => Check {
            name: "planner hook",
            ok: false,
            detail: format!(
                "the module is loaded but phantomrows.enabled = {other}; plans will be \
                 estimated from the empty files on disk"
            ),
            required: true,
        },
        None => Check {
            name: "planner hook",
            ok: false,
            detail: "not loaded: add phantomrows to shared_preload_libraries, or use the \
                     phantomrows shadow image. Without it the planner rescales reltuples by \
                     the relation's real size and an empty database estimates one row."
                .to_string(),
            required: true,
        },
    });

    let autovacuum: String = client
        .query_one("SELECT current_setting('autovacuum')", &[])
        .await
        .map(|r| r.get(0))
        .unwrap_or_else(|_| "unknown".to_string());
    checks.push(Check {
        name: "autovacuum",
        ok: autovacuum == "off",
        detail: if autovacuum == "off" {
            "off, injected statistics will not be analyzed away".to_string()
        } else {
            format!("{autovacuum}: an autoanalyze will overwrite the injected statistics")
        },
        required: false,
    });

    let can_maintain: bool = client
        .query_one(
            "SELECT pg_catalog.has_database_privilege(current_database(), 'CREATE')
                 OR pg_catalog.pg_has_role(current_user, 'pg_maintain', 'USAGE')",
            &[],
        )
        .await
        .map(|r| r.get(0))
        .unwrap_or(false);
    checks.push(Check {
        name: "privileges",
        ok: can_maintain,
        detail: if can_maintain {
            "can restore statistics".to_string()
        } else {
            "pg_restore_relation_stats() needs MAINTAIN on each table, or database ownership"
                .to_string()
        },
        required: false,
    });

    Ok(checks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RelationKind;
    use phantomrows_core::envelope::Envelope;
    use phantomrows_core::redact::{RedactionMode, RedactionReport};

    fn stats() -> PgStats {
        let mut envelope = Envelope::new(Engine::Postgres, "18.1".into(), "shop".into());
        envelope.server_version_num = Some(180_001);
        PgStats {
            envelope,
            redaction: RedactionReport::new(RedactionMode::Safe),
            relations: vec![
                Relation {
                    schema: "public".into(),
                    name: "orders".into(),
                    kind: RelationKind::Table,
                    rows: 4_999_989.0,
                    pages: 47_170,
                    all_visible_pages: 47_170,
                    all_frozen_pages: Some(201),
                    columns: vec![ColumnStats {
                        name: "status".into(),
                        data_type: "text".into(),
                        inherited: false,
                        null_frac: Some(0.0),
                        avg_width: Some(8),
                        n_distinct: Some(5.0),
                        correlation: Some(0.651_270_1),
                        most_common_vals: Some(
                            "{shipped,delivered,pending,cancelled,refunded}".into(),
                        ),
                        most_common_freqs: Some(vec![0.797_133_3, 0.120_566_67]),
                        histogram_bounds: None,
                        most_common_elems: None,
                        most_common_elem_freqs: None,
                        elem_count_histogram: None,
                        values_redacted: false,
                    }],
                },
                Relation {
                    schema: "public".into(),
                    name: "orders_status_idx".into(),
                    kind: RelationKind::Index,
                    rows: 4_999_989.0,
                    pages: 3_966,
                    all_visible_pages: 0,
                    all_frozen_pages: None,
                    columns: vec![],
                },
            ],
        }
    }

    #[test]
    fn relation_statement_matches_the_shape_postgres_accepts() {
        let script = build_script(
            &stats(),
            &InjectOptions {
                freeze_autovacuum: false,
                dry_run: true,
            },
        );
        assert!(script[0].starts_with("SELECT pg_catalog.pg_restore_relation_stats("));
        assert!(script[0].contains("'schemaname', 'public'"));
        assert!(script[0].contains("'relname', 'orders'"));
        assert!(script[0].contains("'relpages', 47170::integer"));
        assert!(script[0].contains("'reltuples', 4999989::real"));
        assert!(script[0].contains("'relallvisible', 47170::integer"));
        assert!(script[0].contains("'relallfrozen', 201::integer"));
        assert!(script[0].contains("'version', 180001::integer"));
    }

    #[test]
    fn indexes_get_their_sizes_restored_too() {
        // An index with zero pages looks free to scan, and the shadow then
        // picks it for everything.
        let script = build_script(
            &stats(),
            &InjectOptions {
                freeze_autovacuum: false,
                dry_run: true,
            },
        );
        assert!(
            script
                .iter()
                .any(|s| s.contains("'relname', 'orders_status_idx'")
                    && s.contains("'relpages', 3966::integer"))
        );
    }

    #[test]
    fn attribute_statement_carries_arrays_as_text() {
        let script = build_script(
            &stats(),
            &InjectOptions {
                freeze_autovacuum: false,
                dry_run: true,
            },
        );
        let attr = script
            .iter()
            .find(|s| s.contains("pg_restore_attribute_stats"))
            .expect("attribute statement");
        assert!(attr.contains("'attname', 'status'"));
        assert!(attr.contains("'inherited', 'f'::boolean"));
        assert!(
            attr.contains("'most_common_vals', '{shipped,delivered,pending,cancelled,refunded}'")
        );
        assert!(attr.contains("'most_common_freqs', '{0.7971333,0.12056667}'::real[]"));
        assert!(
            !attr.contains("histogram_bounds"),
            "absent stats must be omitted, not sent as NULL"
        );
    }

    #[test]
    fn a_quote_in_a_statistics_value_cannot_break_out_of_the_statement() {
        let mut s = stats();
        s.relations[0].columns[0].most_common_vals =
            Some("{o'brien,\"); DROP TABLE orders; --\"}".into());
        let script = build_script(&s, &InjectOptions::default());
        let attr = script
            .iter()
            .find(|x| x.contains("pg_restore_attribute_stats"))
            .unwrap();
        assert!(attr.contains("''brien"), "{attr}");
        // The payload stays inside one quoted literal: the statement ends
        // exactly once, at the closing parenthesis.
        assert!(attr.ends_with(')'));
        assert_eq!(attr.matches("DROP TABLE").count(), 1);
        assert!(!attr.contains("'); DROP"));
    }

    #[test]
    fn autovacuum_is_frozen_for_tables_only() {
        let script = build_script(&stats(), &InjectOptions::default());
        let alters: Vec<&String> = script
            .iter()
            .filter(|s| s.starts_with("ALTER TABLE"))
            .collect();
        assert_eq!(alters.len(), 1);
        assert_eq!(
            alters[0],
            "ALTER TABLE \"public\".\"orders\" SET (autovacuum_enabled = false)"
        );
    }

    #[test]
    fn relations_are_restored_before_their_columns() {
        let script = build_script(&stats(), &InjectOptions::default());
        let first_attr = script
            .iter()
            .position(|s| s.contains("attribute_stats"))
            .unwrap();
        let last_rel = script
            .iter()
            .rposition(|s| s.contains("relation_stats"))
            .unwrap();
        assert!(last_rel < first_attr);
    }

    #[test]
    fn statistics_for_a_dropped_relation_are_skipped_not_fatal() {
        use std::collections::BTreeSet;
        let s = stats();
        let present = BTreeSet::from(["public.orders".to_string()]);
        let (restricted, skipped) = s.restricted_to(&present);
        assert_eq!(restricted.relations.len(), 1);
        assert_eq!(skipped, ["public.orders_status_idx"]);
        let script = build_script(&restricted, &InjectOptions::default());
        assert!(!script.iter().any(|x| x.contains("orders_status_idx")));
        assert!(script.iter().any(|x| x.contains("'relname', 'orders'")));
    }

    #[test]
    fn floats_render_without_surprises() {
        assert_eq!(real(0.0), "0");
        assert_eq!(real(-1.0), "-1");
        assert_eq!(real(4_999_989.0), "4999989");
        assert_eq!(real(0.5), "0.5");
        assert_eq!(real32(0.797_133_3), "0.7971333");
        assert_eq!(float_array(&[0.1, 0.25]), "{0.1,0.25}");
    }
}
