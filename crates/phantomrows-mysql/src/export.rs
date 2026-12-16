//! Reading statistics out of a MySQL or MariaDB catalog.

use crate::model::{
    Blob, ColumnHistogram, EitsIndex, EitsTable, IndexStat, MysqlStats, TableStats,
};
use anyhow::{Context, Result};
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Row, Value, params};
use phantomrows_core::envelope::{Engine, Envelope};
use phantomrows_core::redact::{Policy, RedactionReport};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    /// Restrict to these tables; empty means every table in the database.
    pub tables: Vec<String>,
}

const TABLE_STATS_SQL: &str = "
    SELECT database_name, table_name, n_rows, clustered_index_size, sum_of_other_index_sizes
      FROM mysql.innodb_table_stats
     WHERE database_name = :db
     ORDER BY table_name";

const INDEX_STATS_SQL: &str = "
    SELECT database_name, table_name, index_name, stat_name, stat_value,
           sample_size, stat_description
      FROM mysql.innodb_index_stats
     WHERE database_name = :db
     ORDER BY table_name, index_name, stat_name";

const COLUMN_TYPES_SQL: &str = "
    SELECT TABLE_NAME, COLUMN_NAME, DATA_TYPE
      FROM information_schema.COLUMNS
     WHERE TABLE_SCHEMA = :db";

/// MySQL only. MariaDB has no `information_schema.COLUMN_STATISTICS`.
const MYSQL_HISTOGRAM_SQL: &str = "
    SELECT TABLE_NAME, COLUMN_NAME, CAST(HISTOGRAM AS CHAR) AS histogram
      FROM information_schema.COLUMN_STATISTICS
     WHERE SCHEMA_NAME = :db";

/// MariaDB engine-independent statistics.
const EITS_TABLES_SQL: &str = "
    SELECT db_name, table_name, cardinality
      FROM mysql.table_stats WHERE db_name = :db";

const EITS_COLUMNS_SQL: &str = "
    SELECT db_name, table_name, column_name, min_value, max_value, nulls_ratio,
           avg_length, avg_frequency, hist_size, hist_type, histogram
      FROM mysql.column_stats WHERE db_name = :db";

/// `mysql.column_stats` is read column by column rather than into a tuple.
///
/// A tuple conversion panics on the first value that does not fit its
/// declared type, which is how a MariaDB 10.11 binary histogram took the
/// whole export down. These readers return `None` instead.
fn raw_at(row: &Row, idx: usize) -> Option<Value> {
    match row.as_ref(idx) {
        Some(Value::NULL) | None => None,
        Some(v) => Some(v.clone()),
    }
}

fn text_at(row: &Row, idx: usize) -> Option<String> {
    match raw_at(row, idx)? {
        Value::Bytes(b) => String::from_utf8(b).ok(),
        other => Some(format!("{other:?}")),
    }
}

fn blob_at(row: &Row, idx: usize) -> Option<Blob> {
    match raw_at(row, idx)? {
        Value::Bytes(b) => Some(Blob::from_bytes(b)),
        other => Some(Blob::Text(format!("{other:?}"))),
    }
}

fn float_at(row: &Row, idx: usize) -> Option<f64> {
    match raw_at(row, idx)? {
        Value::Bytes(b) => String::from_utf8(b).ok()?.trim().parse().ok(),
        Value::Double(d) => Some(d),
        Value::Float(f) => Some(f as f64),
        Value::Int(i) => Some(i as f64),
        Value::UInt(u) => Some(u as f64),
        _ => None,
    }
}

fn int_at(row: &Row, idx: usize) -> Option<i64> {
    match raw_at(row, idx)? {
        Value::Bytes(b) => String::from_utf8(b).ok()?.trim().parse().ok(),
        Value::Int(i) => Some(i),
        Value::UInt(u) => Some(u as i64),
        Value::Double(d) => Some(d as i64),
        _ => None,
    }
}

const EITS_INDEXES_SQL: &str = "
    SELECT db_name, table_name, index_name, prefix_arity, avg_frequency
      FROM mysql.index_stats WHERE db_name = :db";

pub async fn export(conn: &mut Conn, opts: &ExportOptions, policy: &Policy) -> Result<MysqlStats> {
    let version: String = conn
        .query_first("SELECT VERSION()")
        .await?
        .unwrap_or_else(|| "unknown".to_string());
    let engine = if version.to_lowercase().contains("mariadb") {
        Engine::Mariadb
    } else {
        Engine::Mysql
    };
    let database: String = conn
        .query_first("SELECT DATABASE()")
        .await?
        .context("no database selected; put it in the connection URL")?;

    let envelope = Envelope::new(engine, version, database.clone());
    let keep = |name: &str| opts.tables.is_empty() || opts.tables.iter().any(|t| t == name);

    let tables: Vec<TableStats> = conn
        .exec_map(
            TABLE_STATS_SQL,
            params! { "db" => &database },
            |row: Row| {
                let (database, name, n_rows, clustered, other): (String, String, u64, u64, u64) =
                    mysql_async::from_row(row);
                TableStats {
                    database,
                    name,
                    n_rows,
                    clustered_index_size: clustered,
                    sum_of_other_index_sizes: other,
                }
            },
        )
        .await
        .context("could not read mysql.innodb_table_stats")?
        .into_iter()
        .filter(|t| keep(&t.name))
        .collect();

    let index_stats: Vec<IndexStat> = conn
        .exec_map(INDEX_STATS_SQL, params! { "db" => &database }, |row: Row| {
            let (database, table, index, stat_name, stat_value, sample_size, stat_description): (
                String,
                String,
                String,
                String,
                i64,
                Option<i64>,
                Option<String>,
            ) = mysql_async::from_row(row);
            IndexStat {
                database,
                table,
                index,
                stat_name,
                stat_value,
                sample_size,
                stat_description: stat_description.unwrap_or_default(),
            }
        })
        .await
        .context("could not read mysql.innodb_index_stats")?
        .into_iter()
        .filter(|s| keep(&s.table))
        .collect();

    let types: BTreeMap<(String, String), String> = conn
        .exec_map(
            COLUMN_TYPES_SQL,
            params! { "db" => &database },
            |row: Row| {
                let (table, column, data_type): (String, String, String) =
                    mysql_async::from_row(row);
                ((table, column), data_type)
            },
        )
        .await
        .context("could not read column types")?
        .into_iter()
        .collect();

    let mut redaction = RedactionReport::new(policy.mode);
    let mut histograms = Vec::new();
    let (mut eits_tables, mut eits_indexes) = (Vec::new(), Vec::new());

    match engine {
        Engine::Mysql => {
            let rows: Vec<(String, String, Option<String>)> = conn
                .exec(MYSQL_HISTOGRAM_SQL, params! { "db" => &database })
                .await
                .context("could not read information_schema.COLUMN_STATISTICS")?;
            for (table, column, histogram) in rows {
                if !keep(&table) {
                    continue;
                }
                let data_type = types
                    .get(&(table.clone(), column.clone()))
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_string());
                let qualified = format!("{database}.{table}.{column}");
                let allowed = policy.allows_values(&qualified, &data_type);
                let allow_listed =
                    allowed && policy.keep_values.contains(&qualified.to_lowercase());
                redaction.record(&qualified, allowed, allow_listed);
                histograms.push(ColumnHistogram {
                    database: database.clone(),
                    table,
                    column,
                    data_type,
                    histogram: allowed.then_some(histogram).flatten().map(Blob::Text),
                    values_redacted: !allowed,
                    min_value: None,
                    max_value: None,
                    nulls_ratio: None,
                    avg_length: None,
                    avg_frequency: None,
                    hist_size: None,
                    hist_type: None,
                });
            }
        }
        Engine::Mariadb => {
            eits_tables = conn
                .exec_map(
                    EITS_TABLES_SQL,
                    params! { "db" => &database },
                    |row: Row| {
                        let (database, name, cardinality): (String, String, Option<i64>) =
                            mysql_async::from_row(row);
                        EitsTable {
                            database,
                            name,
                            cardinality: cardinality.unwrap_or(-1),
                        }
                    },
                )
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|t| keep(&t.name))
                .collect();
            eits_indexes = conn
                .exec_map(
                    EITS_INDEXES_SQL,
                    params! { "db" => &database },
                    |row: Row| {
                        let (database, table, index, prefix_arity, avg_frequency): (
                            String,
                            String,
                            String,
                            i64,
                            Option<f64>,
                        ) = mysql_async::from_row(row);
                        EitsIndex {
                            database,
                            table,
                            index,
                            prefix_arity,
                            avg_frequency,
                        }
                    },
                )
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|s| keep(&s.table))
                .collect();

            let rows: Vec<Row> = conn
                .exec(EITS_COLUMNS_SQL, params! { "db" => &database })
                .await
                .unwrap_or_default();
            for row in rows {
                let db = text_at(&row, 0).unwrap_or_else(|| database.clone());
                let Some(table) = text_at(&row, 1) else {
                    continue;
                };
                let Some(column) = text_at(&row, 2) else {
                    continue;
                };
                if !keep(&table) {
                    continue;
                }
                let data_type = types
                    .get(&(table.clone(), column.clone()))
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_string());
                let qualified = format!("{db}.{table}.{column}");
                let allowed = policy.allows_values(&qualified, &data_type);
                let allow_listed =
                    allowed && policy.keep_values.contains(&qualified.to_lowercase());
                redaction.record(&qualified, allowed, allow_listed);
                histograms.push(ColumnHistogram {
                    database: db,
                    table,
                    column,
                    data_type,
                    histogram: allowed.then(|| blob_at(&row, 10)).flatten(),
                    values_redacted: !allowed,
                    min_value: allowed.then(|| blob_at(&row, 3)).flatten(),
                    max_value: allowed.then(|| blob_at(&row, 4)).flatten(),
                    nulls_ratio: float_at(&row, 5),
                    avg_length: float_at(&row, 6),
                    avg_frequency: float_at(&row, 7),
                    hist_size: int_at(&row, 8),
                    hist_type: text_at(&row, 9),
                });
            }
        }
        Engine::Postgres => unreachable!("the MySQL exporter is never handed a PostgreSQL URL"),
    }

    Ok(MysqlStats {
        envelope,
        redaction,
        tables,
        index_stats,
        histograms,
        eits_tables,
        eits_indexes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_query_reads_a_catalog_only() {
        for sql in [
            TABLE_STATS_SQL,
            INDEX_STATS_SQL,
            COLUMN_TYPES_SQL,
            MYSQL_HISTOGRAM_SQL,
            EITS_TABLES_SQL,
            EITS_COLUMNS_SQL,
            EITS_INDEXES_SQL,
        ] {
            let lowered = sql.to_lowercase();
            let from = lowered
                .split("from")
                .nth(1)
                .expect("a FROM clause")
                .split_whitespace()
                .next()
                .expect("a relation");
            assert!(
                from.starts_with("mysql.") || from.starts_with("information_schema."),
                "exporter reads non-catalog relation {from:?}"
            );
        }
    }

    #[test]
    fn queries_are_parameterised_rather_than_interpolated() {
        for sql in [TABLE_STATS_SQL, INDEX_STATS_SQL, MYSQL_HISTOGRAM_SQL] {
            assert!(sql.contains(":db"), "{sql}");
        }
    }
}
