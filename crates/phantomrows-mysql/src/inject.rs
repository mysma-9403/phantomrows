//! Writing statistics into an empty MySQL or MariaDB database.
//!
//! The order matters. Statistics rows are replaced first, then `FLUSH TABLE`
//! makes the server reload them (without it the server keeps serving the
//! values it cached when the table was created), and histograms go last
//! because `ANALYZE TABLE ... UPDATE HISTOGRAM` is its own statement.

use crate::model::{Blob, MysqlStats};
use crate::{MIN_HISTOGRAM_INJECT_MYSQL, ident, lit};
use anyhow::{Context, Result};
use mysql_async::Conn;
use mysql_async::prelude::Queryable;
use phantomrows_core::envelope::Engine;
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct InjectOptions {
    /// Also set `STATS_AUTO_RECALC=0` on every table, so a stray write cannot
    /// trigger a recalculation that overwrites the injected numbers.
    pub freeze_auto_recalc: bool,
    pub dry_run: bool,
}

impl Default for InjectOptions {
    fn default() -> Self {
        Self {
            freeze_auto_recalc: true,
            dry_run: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct InjectReport {
    pub tables: usize,
    pub index_stats: usize,
    pub histograms: usize,
    pub statements: usize,
    pub skipped_histograms: Vec<String>,
    /// Tables in the statistics file that the target does not have, normally
    /// because the pull request dropped them.
    pub skipped_tables: Vec<String>,
    pub sql: Option<String>,
}

/// Build the statements that restore a statistics document.
pub fn build_script(stats: &MysqlStats, opts: &InjectOptions) -> Vec<String> {
    let mut out = Vec::new();

    // This has to come first. On MariaDB, ALTER TABLE rebuilds the table and
    // InnoDB rewrites its statistics as part of that, so running it after the
    // injection zeroes everything that was just written. Found against a real
    // 371-table schema, where it survived only because MariaDB prefers the
    // engine-independent statistics; on MySQL it would have been fatal.
    if opts.freeze_auto_recalc {
        for t in &stats.tables {
            out.push(format!(
                "ALTER TABLE {}.{} STATS_AUTO_RECALC=0",
                ident(&t.database),
                ident(&t.name)
            ));
        }
    }

    for t in &stats.tables {
        out.push(format!(
            "REPLACE INTO mysql.innodb_table_stats \
             (database_name, table_name, last_update, n_rows, clustered_index_size, \
             sum_of_other_index_sizes) VALUES ({}, {}, NOW(), {}, {}, {})",
            lit(&t.database),
            lit(&t.name),
            t.n_rows,
            t.clustered_index_size,
            t.sum_of_other_index_sizes
        ));
    }

    for s in &stats.index_stats {
        out.push(format!(
            "REPLACE INTO mysql.innodb_index_stats \
             (database_name, table_name, index_name, last_update, stat_name, stat_value, \
             sample_size, stat_description) VALUES ({}, {}, {}, NOW(), {}, {}, {}, {})",
            lit(&s.database),
            lit(&s.table),
            lit(&s.index),
            lit(&s.stat_name),
            s.stat_value,
            s.sample_size
                .map(|v| v.to_string())
                .unwrap_or_else(|| "NULL".to_string()),
            lit(&s.stat_description)
        ));
    }

    // MariaDB engine-independent statistics, which the optimizer prefers
    // when use_stat_tables is at its default.
    for t in &stats.eits_tables {
        out.push(format!(
            "REPLACE INTO mysql.table_stats (db_name, table_name, cardinality) \
             VALUES ({}, {}, {})",
            lit(&t.database),
            lit(&t.name),
            t.cardinality
        ));
    }
    for i in &stats.eits_indexes {
        out.push(format!(
            "REPLACE INTO mysql.index_stats (db_name, table_name, index_name, prefix_arity, \
             avg_frequency) VALUES ({}, {}, {}, {}, {})",
            lit(&i.database),
            lit(&i.table),
            lit(&i.index),
            i.prefix_arity,
            i.avg_frequency
                .map(|v| v.to_string())
                .unwrap_or_else(|| "NULL".to_string())
        ));
    }
    if stats.envelope.engine == Engine::Mariadb {
        for h in &stats.histograms {
            out.push(format!(
                "REPLACE INTO mysql.column_stats (db_name, table_name, column_name, min_value, \
                 max_value, nulls_ratio, avg_length, avg_frequency, hist_size, hist_type, \
                 histogram) VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {})",
                lit(&h.database),
                lit(&h.table),
                lit(&h.column),
                opt_blob(h.min_value.as_ref()),
                opt_blob(h.max_value.as_ref()),
                opt_num(h.nulls_ratio),
                opt_num(h.avg_length),
                opt_num(h.avg_frequency),
                h.hist_size
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "NULL".into()),
                opt_lit(h.hist_type.as_deref()),
                opt_blob(h.histogram.as_ref()),
            ));
        }
    }

    // Reload the statistics cache. Without this the server answers from the
    // values it read when the table was created, which on an empty shadow
    // are zeros.
    let mut flushed = BTreeSet::new();
    for t in &stats.tables {
        if flushed.insert((&t.database, &t.name)) {
            out.push(format!(
                "FLUSH TABLE {}.{}",
                ident(&t.database),
                ident(&t.name)
            ));
        }
    }
    if stats.envelope.engine == Engine::Mariadb && !stats.histograms.is_empty() {
        out.push("FLUSH TABLES".to_string());
    }

    // MySQL histograms are loaded by a statement, not by a table write.
    if stats.envelope.engine == Engine::Mysql {
        for h in &stats.histograms {
            // MySQL's own histograms are always JSON, so a binary value here
            // means the document came from MariaDB and does not belong in an
            // ANALYZE statement.
            if let Some(json) = h.histogram.as_ref().and_then(Blob::as_text) {
                out.push(format!(
                    "ANALYZE TABLE {}.{} UPDATE HISTOGRAM ON {} USING DATA {}",
                    ident(&h.database),
                    ident(&h.table),
                    ident(&h.column),
                    lit(json)
                ));
            }
        }
    }

    out
}

fn opt_lit(v: Option<&str>) -> String {
    v.map(lit).unwrap_or_else(|| "NULL".to_string())
}

/// Write a statistics value back in whichever form it came out.
///
/// A binary histogram goes back as a hex literal, because quoting its bytes
/// as a string would truncate it at the first NUL and MariaDB would then read
/// a corrupt histogram without complaining.
fn opt_blob(v: Option<&Blob>) -> String {
    match v {
        None => "NULL".to_string(),
        Some(Blob::Text(s)) => lit(s),
        Some(Blob::Binary { hex }) => format!("X'{hex}'"),
    }
}

fn opt_num(v: Option<f64>) -> String {
    v.map(|x| x.to_string())
        .unwrap_or_else(|| "NULL".to_string())
}

pub async fn inject(
    conn: &mut Conn,
    stats: &MysqlStats,
    opts: &InjectOptions,
) -> Result<InjectReport> {
    let target = server_engine(conn).await?;
    stats.envelope.validate(target)?;

    if opts.dry_run {
        let statements = build_script(stats, opts);
        return Ok(InjectReport {
            tables: stats.tables.len(),
            index_stats: stats.index_stats.len(),
            histograms: stats.total_histograms(),
            statements: statements.len(),
            sql: Some(statements.join(";\n") + ";"),
            ..Default::default()
        });
    }

    let present = present_tables(conn).await?;
    let (restricted, skipped_tables) = restrict(stats, &present);
    let statements = build_script(&restricted, opts);
    let mut report = InjectReport {
        tables: restricted.tables.len(),
        index_stats: restricted.index_stats.len(),
        histograms: restricted.total_histograms(),
        statements: statements.len(),
        skipped_tables,
        ..Default::default()
    };

    for stmt in &statements {
        if stmt.starts_with("ANALYZE TABLE") && !histograms_supported(conn).await? {
            report.skipped_histograms.push(stmt.clone());
            continue;
        }
        conn.query_drop(stmt)
            .await
            .with_context(|| format!("failed: {}", truncate(stmt, 120)))?;
    }
    Ok(report)
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}...", &s[..n])
    }
}

/// Tables the target actually has.
async fn present_tables(conn: &mut Conn) -> Result<BTreeSet<String>> {
    let rows: Vec<(String, String)> = conn
        .query("SELECT TABLE_SCHEMA, TABLE_NAME FROM information_schema.TABLES")
        .await
        .context("could not list the tables in the target database")?;
    Ok(rows
        .into_iter()
        .map(|(schema, name)| format!("{schema}.{name}"))
        .collect())
}

/// Drop statistics for tables the target does not have, and name them.
///
/// A migration that drops a table or index is exactly what the gate is for,
/// so refusing to inject in that case would make the important half of the
/// tool unusable.
pub fn restrict(stats: &MysqlStats, present: &BTreeSet<String>) -> (MysqlStats, Vec<String>) {
    let here = |db: &str, table: &str| present.contains(&format!("{db}.{table}"));
    let mut skipped: Vec<String> = stats
        .tables
        .iter()
        .filter(|t| !here(&t.database, &t.name))
        .map(|t| format!("{}.{}", t.database, t.name))
        .collect();
    skipped.dedup();
    let restricted = MysqlStats {
        envelope: stats.envelope.clone(),
        redaction: stats.redaction.clone(),
        tables: stats
            .tables
            .iter()
            .filter(|t| here(&t.database, &t.name))
            .cloned()
            .collect(),
        index_stats: stats
            .index_stats
            .iter()
            .filter(|s| here(&s.database, &s.table))
            .cloned()
            .collect(),
        histograms: stats
            .histograms
            .iter()
            .filter(|h| here(&h.database, &h.table))
            .cloned()
            .collect(),
        eits_tables: stats
            .eits_tables
            .iter()
            .filter(|t| here(&t.database, &t.name))
            .cloned()
            .collect(),
        eits_indexes: stats
            .eits_indexes
            .iter()
            .filter(|i| here(&i.database, &i.table))
            .cloned()
            .collect(),
    };
    (restricted, skipped)
}

async fn server_engine(conn: &mut Conn) -> Result<Engine> {
    let version: String = conn
        .query_first("SELECT VERSION()")
        .await?
        .unwrap_or_default();
    Ok(if version.to_lowercase().contains("mariadb") {
        Engine::Mariadb
    } else {
        Engine::Mysql
    })
}

async fn histograms_supported(conn: &mut Conn) -> Result<bool> {
    let version: String = conn
        .query_first("SELECT VERSION()")
        .await?
        .unwrap_or_default();
    Ok(version_at_least(&version, MIN_HISTOGRAM_INJECT_MYSQL))
}

/// Whether a reported server version is at least `(major, minor, patch)`.
pub fn version_at_least(version: &str, min: (u32, u32, u32)) -> bool {
    let numeric: Vec<u32> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(3)
        .filter_map(|s| s.parse().ok())
        .collect();
    match numeric.as_slice() {
        [maj, min_, pat] => (*maj, *min_, *pat) >= min,
        [maj, min_] => (*maj, *min_, 0) >= min,
        [maj] => (*maj, 0, 0) >= min,
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
    pub required: bool,
}

/// Check that a shadow is configured to use what is about to be injected.
pub async fn doctor(conn: &mut Conn) -> Result<Vec<Check>> {
    let mut checks = Vec::new();
    let version: String = conn
        .query_first("SELECT VERSION()")
        .await?
        .unwrap_or_default();
    let maria = version.to_lowercase().contains("mariadb");

    checks.push(Check {
        name: "server version",
        ok: true,
        detail: version.clone(),
        required: false,
    });

    let persistent: Option<String> = conn
        .query_first("SELECT @@innodb_stats_persistent")
        .await
        .unwrap_or(None);
    let on = matches!(persistent.as_deref(), Some("1") | Some("ON"));
    checks.push(Check {
        name: "persistent statistics",
        ok: on,
        detail: if on {
            "innodb_stats_persistent is on, so mysql.innodb_* is what the optimizer reads"
                .to_string()
        } else {
            "innodb_stats_persistent is off; injected statistics will be ignored".to_string()
        },
        required: true,
    });

    let recalc: Option<String> = conn
        .query_first("SELECT @@innodb_stats_auto_recalc")
        .await
        .unwrap_or(None);
    let recalc_off = matches!(recalc.as_deref(), Some("0") | Some("OFF"));
    checks.push(Check {
        name: "auto recalculation",
        ok: recalc_off,
        detail: if recalc_off {
            "innodb_stats_auto_recalc is off".to_string()
        } else {
            "innodb_stats_auto_recalc is on; a write to the shadow can overwrite the injected \
             numbers. Start the shadow with --innodb-stats-auto-recalc=OFF"
                .to_string()
        },
        required: false,
    });

    let dive_limit: Option<i64> = conn
        .query_first("SELECT @@eq_range_index_dive_limit")
        .await
        .unwrap_or(None);
    checks.push(Check {
        name: "index dives",
        ok: dive_limit == Some(1),
        detail: match dive_limit {
            Some(1) => "eq_range_index_dive_limit is 1, so equality uses injected index \
                        statistics instead of diving into pages that do not exist"
                .to_string(),
            Some(other) => format!(
                "the global eq_range_index_dive_limit is {other}; phantomrows sets it to 1 per \
                 session when it explains, without which every indexed equality estimates one \
                 row. Set it globally on the shadow if other tools explain against it too"
            ),
            None => "could not read eq_range_index_dive_limit".to_string(),
        },
        required: false,
    });

    if !maria {
        let hist = version_at_least(&version, MIN_HISTOGRAM_INJECT_MYSQL);
        checks.push(Check {
            name: "histogram injection",
            ok: hist,
            detail: if hist {
                "ANALYZE TABLE ... UPDATE HISTOGRAM ... USING DATA is available".to_string()
            } else {
                format!(
                    "MySQL {version} cannot load a histogram from JSON; that needs 8.0.31. \
                     Table and index statistics still inject."
                )
            },
            required: false,
        });
    }

    checks.push(Check {
        name: "scope",
        ok: true,
        detail: "indexed range selectivity is not reproducible on this engine family; \
                 phantomrows gates on full-scan detection only. See bench/RESULTS.md"
            .to_string(),
        required: false,
    });

    Ok(checks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnHistogram, EitsIndex, EitsTable, IndexStat, TableStats};
    use phantomrows_core::envelope::Envelope;
    use phantomrows_core::redact::{RedactionMode, RedactionReport};

    fn stats(engine: Engine) -> MysqlStats {
        MysqlStats {
            envelope: Envelope::new(engine, "8.4.13".into(), "shop".into()),
            redaction: RedactionReport::new(RedactionMode::Safe),
            tables: vec![TableStats {
                database: "shop".into(),
                name: "orders".into(),
                n_rows: 5_929_820,
                clustered_index_size: 32_512,
                sum_of_other_index_sizes: 44_666,
            }],
            index_stats: vec![IndexStat {
                database: "shop".into(),
                table: "orders".into(),
                index: "orders_customer_id_idx".into(),
                stat_name: "n_diff_pfx01".into(),
                stat_value: 236_186,
                sample_size: Some(20),
                stat_description: "customer_id".into(),
            }],
            histograms: vec![ColumnHistogram {
                database: "shop".into(),
                table: "orders".into(),
                column: "total_cents".into(),
                data_type: "bigint".into(),
                histogram: Some(Blob::Text(
                    r#"{"buckets": [[111, 1840, 0.0039, 1772]]}"#.into(),
                )),
                values_redacted: false,
                min_value: Some(Blob::Text("111".into())),
                max_value: Some(Blob::Text("499999".into())),
                nulls_ratio: Some(0.0),
                avg_length: Some(8.0),
                avg_frequency: Some(10.0),
                hist_size: Some(254),
                hist_type: Some("JSON_HB".into()),
            }],
            eits_tables: vec![EitsTable {
                database: "shop".into(),
                name: "orders".into(),
                cardinality: 5_000_000,
            }],
            eits_indexes: vec![EitsIndex {
                database: "shop".into(),
                table: "orders".into(),
                index: "orders_customer_id_idx".into(),
                prefix_arity: 1,
                avg_frequency: Some(25.0),
            }],
        }
    }

    #[test]
    fn table_statistics_are_replaced_with_production_values() {
        let script = build_script(&stats(Engine::Mysql), &InjectOptions::default());
        let write = script
            .iter()
            .find(|x| x.contains("REPLACE INTO mysql.innodb_table_stats"))
            .expect("a table statistics write");
        assert!(write.contains("'shop', 'orders', NOW(), 5929820, 32512, 44666"));
    }

    #[test]
    fn flush_comes_after_the_writes_and_before_the_histograms() {
        let script = build_script(&stats(Engine::Mysql), &InjectOptions::default());
        let replace = script
            .iter()
            .rposition(|s| s.starts_with("REPLACE"))
            .unwrap();
        let flush = script
            .iter()
            .position(|s| s.starts_with("FLUSH TABLE"))
            .unwrap();
        let analyze = script
            .iter()
            .position(|s| s.starts_with("ANALYZE TABLE"))
            .unwrap();
        assert!(
            replace < flush,
            "statistics must be written before the flush"
        );
        assert!(flush < analyze, "the flush must precede histogram loading");
    }

    #[test]
    fn mysql_loads_histograms_with_using_data() {
        let script = build_script(&stats(Engine::Mysql), &InjectOptions::default());
        let analyze = script
            .iter()
            .find(|s| s.starts_with("ANALYZE TABLE"))
            .unwrap();
        assert_eq!(
            analyze,
            r#"ANALYZE TABLE `shop`.`orders` UPDATE HISTOGRAM ON `total_cents` USING DATA '{"buckets": [[111, 1840, 0.0039, 1772]]}'"#
        );
    }

    #[test]
    fn mariadb_writes_column_stats_instead_of_running_analyze() {
        let script = build_script(&stats(Engine::Mariadb), &InjectOptions::default());
        assert!(
            script
                .iter()
                .any(|s| s.contains("REPLACE INTO mysql.column_stats"))
        );
        assert!(script.iter().any(|s| s.contains("'JSON_HB'")));
        assert!(!script.iter().any(|s| s.starts_with("ANALYZE TABLE")));
        assert!(script.iter().any(|s| s == "FLUSH TABLES"));
    }

    #[test]
    fn mariadb_also_gets_engine_independent_cardinality() {
        let script = build_script(&stats(Engine::Mariadb), &InjectOptions::default());
        assert!(
            script
                .iter()
                .any(|s| s.contains("REPLACE INTO mysql.table_stats") && s.contains("5000000"))
        );
        assert!(
            script
                .iter()
                .any(|s| s.contains("REPLACE INTO mysql.index_stats"))
        );
    }

    #[test]
    fn auto_recalc_is_frozen_and_can_be_turned_off() {
        let on = build_script(&stats(Engine::Mysql), &InjectOptions::default());
        assert!(
            on.iter()
                .any(|s| s == "ALTER TABLE `shop`.`orders` STATS_AUTO_RECALC=0")
        );
        let off = build_script(
            &stats(Engine::Mysql),
            &InjectOptions {
                freeze_auto_recalc: false,
                dry_run: false,
            },
        );
        assert!(!off.iter().any(|s| s.contains("STATS_AUTO_RECALC")));
    }

    #[test]
    fn a_redacted_histogram_is_not_injected() {
        let mut s = stats(Engine::Mysql);
        s.histograms[0].histogram = None;
        s.histograms[0].values_redacted = true;
        let script = build_script(&s, &InjectOptions::default());
        assert!(!script.iter().any(|x| x.starts_with("ANALYZE TABLE")));
    }

    #[test]
    fn nulls_are_written_as_null_not_as_the_string_null() {
        let mut s = stats(Engine::Mariadb);
        s.histograms[0].min_value = None;
        s.histograms[0].nulls_ratio = None;
        let script = build_script(&s, &InjectOptions::default());
        let col = script.iter().find(|x| x.contains("column_stats")).unwrap();
        assert!(col.contains(", NULL,"));
        assert!(!col.contains("'NULL'"));
    }

    #[test]
    fn statistics_for_a_dropped_table_are_skipped_not_fatal() {
        let s = stats(Engine::Mysql);
        let present = BTreeSet::from(["shop.customers".to_string()]);
        let (restricted, skipped) = restrict(&s, &present);
        assert!(restricted.tables.is_empty());
        assert!(restricted.index_stats.is_empty());
        assert!(restricted.histograms.is_empty());
        assert_eq!(skipped, ["shop.orders"]);
    }

    #[test]
    fn a_present_table_keeps_everything() {
        let s = stats(Engine::Mariadb);
        let present = BTreeSet::from(["shop.orders".to_string()]);
        let (restricted, skipped) = restrict(&s, &present);
        assert!(skipped.is_empty());
        assert_eq!(restricted.tables.len(), 1);
        assert_eq!(restricted.histograms.len(), 1);
        assert_eq!(restricted.eits_tables.len(), 1);
    }

    #[test]
    fn a_binary_mariadb_histogram_goes_back_as_a_hex_literal() {
        // MariaDB 10.11 writes DOUBLE_PREC_HB, which is packed binary. Quoting
        // it as a string truncates at the first NUL and MariaDB then reads a
        // corrupt histogram without complaining.
        let mut s = stats(Engine::Mariadb);
        s.histograms[0].histogram = Some(Blob::Binary {
            hex: "00000aff".into(),
        });
        s.histograms[0].hist_type = Some("DOUBLE_PREC_HB".into());
        let script = build_script(&s, &InjectOptions::default());
        let col = script
            .iter()
            .find(|x| x.contains("mysql.column_stats"))
            .expect("column_stats write");
        assert!(col.contains("X'00000aff'"), "{col}");
        assert!(col.contains("'DOUBLE_PREC_HB'"));
    }

    #[test]
    fn a_binary_histogram_is_never_fed_to_analyze() {
        let mut s = stats(Engine::Mysql);
        s.histograms[0].histogram = Some(Blob::Binary { hex: "00ff".into() });
        let script = build_script(&s, &InjectOptions::default());
        assert!(!script.iter().any(|x| x.starts_with("ANALYZE TABLE")));
    }

    #[test]
    fn version_comparison() {
        assert!(version_at_least("8.4.13", (8, 0, 31)));
        assert!(version_at_least("8.0.31", (8, 0, 31)));
        assert!(!version_at_least("8.0.30", (8, 0, 31)));
        assert!(!version_at_least("5.7.44-log", (8, 0, 31)));
        assert!(version_at_least("11.4.14-MariaDB-ubu2404", (8, 0, 31)));
        assert!(!version_at_least("", (8, 0, 31)));
    }

    #[test]
    fn a_hostile_table_name_cannot_escape_the_identifier() {
        let mut s = stats(Engine::Mysql);
        s.tables[0].name = "orders`; DROP TABLE users; --".into();
        let script = build_script(&s, &InjectOptions::default());
        let flush = script
            .iter()
            .find(|x| x.starts_with("FLUSH TABLE"))
            .unwrap();
        assert_eq!(flush, "FLUSH TABLE `shop`.`orders``; DROP TABLE users; --`");
    }
}
