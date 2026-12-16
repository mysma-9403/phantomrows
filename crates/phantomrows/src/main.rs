//! phantomrows: production query plans in CI, with zero production rows.

mod queries;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use phantomrows_core::capabilities::Capabilities;
use phantomrows_core::envelope::Engine;
use phantomrows_core::plan::QueryPlan;
use phantomrows_core::redact::{Policy, RedactionMode};
use phantomrows_core::report::{Format, Report};
use phantomrows_core::rules::{Finding, RuleId, Thresholds, evaluate};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Exit code when the gate finds something that should block a merge.
const EXIT_FINDINGS: i32 = 1;

#[derive(Parser, Debug)]
#[command(
    name = "phantomrows",
    version,
    about = "Production query plans in CI, with zero production rows",
    long_about = "Exports planner statistics from production, injects them into an empty \
                  database, and compares the plans that come out.\n\n\
                  PostgreSQL 18 reproduces production plan shapes exactly, provided the shadow \
                  loads the phantomrows planner hook. MySQL and MariaDB reproduce table scale \
                  and full-scan detection, and cannot reproduce indexed range selectivity at \
                  all; `phantomrows doctor` and every report say so. The measurements behind \
                  those claims are in bench/RESULTS.md."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Print what is happening.
    #[arg(long, short, global = true)]
    verbose: bool,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Read planner statistics out of a production database.
    Export(ExportArgs),
    /// Write statistics into an empty shadow database.
    Inject(InjectArgs),
    /// Capture plans from a database.
    Explain(ExplainArgs),
    /// Compare two captured plan files.
    Diff(DiffArgs),
    /// Record the plans of the current branch as the baseline.
    Baseline(ExplainArgs),
    /// Inject, explain, compare against a baseline, and set the exit code.
    Check(CheckArgs),
    /// Report whether a database can do what phantomrows needs of it.
    Doctor(ConnArgs),
}

#[derive(Args, Debug, Clone)]
struct ConnArgs {
    /// postgres://, mysql:// or mariadb:// connection URL.
    #[arg(long, env = "PHANTOMROWS_URL")]
    url: String,
}

#[derive(Args, Debug)]
struct ExportArgs {
    #[command(flatten)]
    conn: ConnArgs,
    /// Where to write the statistics document.
    #[arg(long, short, default_value = "phantomrows-stats.json")]
    out: PathBuf,
    /// Schemas to export. PostgreSQL only; MySQL exports the connected
    /// database.
    #[arg(long = "schema", default_values_t = [String::from("public")])]
    schemas: Vec<String>,
    /// How much of the data inside statistics may travel.
    #[arg(long, default_value = "safe", value_parser = parse_redaction)]
    redact: RedactionMode,
    /// Keep concrete values for these columns whatever their type, as
    /// `schema.table.column`. For status and type columns.
    #[arg(long = "keep-values")]
    keep_values: Vec<String>,
    /// Export relation sizes only, which needs no privileges beyond CONNECT.
    #[arg(long)]
    relations_only: bool,
}

#[derive(Args, Debug)]
struct InjectArgs {
    #[command(flatten)]
    conn: ConnArgs,
    /// The statistics document to restore.
    #[arg(long, short)]
    stats: PathBuf,
    /// Print the SQL instead of running it.
    #[arg(long)]
    dry_run: bool,
    /// Do not disable autovacuum / auto-recalculation on the shadow tables.
    #[arg(long)]
    no_freeze: bool,
}

#[derive(Args, Debug)]
struct ExplainArgs {
    #[command(flatten)]
    conn: ConnArgs,
    /// A .sql file, or a directory of them.
    #[arg(long, short)]
    queries: PathBuf,
    /// Where to write the captured plans.
    #[arg(long, short, default_value = "phantomrows-plans.json")]
    out: PathBuf,
    /// Leave MySQL's eq_range_index_dive_limit alone. By default it is set to
    /// 1 on the shadow, without which every indexed equality estimates one
    /// row.
    #[arg(long)]
    no_dive_limit: bool,
}

#[derive(Args, Debug)]
struct DiffArgs {
    /// Plans recorded from the base branch.
    #[arg(long, short)]
    base: PathBuf,
    /// Plans recorded from the pull request.
    #[arg(long = "head", short = 'H')]
    head: PathBuf,
    #[command(flatten)]
    gate: GateArgs,
}

#[derive(Args, Debug)]
struct CheckArgs {
    #[command(flatten)]
    conn: ConnArgs,
    #[arg(long, short)]
    queries: PathBuf,
    /// Inject this statistics document before explaining.
    #[arg(long, short)]
    stats: Option<PathBuf>,
    /// Plans recorded from the base branch.
    #[arg(long, short)]
    baseline: Option<PathBuf>,
    /// Also write the captured plans here.
    #[arg(long)]
    save_plans: Option<PathBuf>,
    #[arg(long)]
    no_dive_limit: bool,
    #[command(flatten)]
    gate: GateArgs,
}

#[derive(Args, Debug, Clone)]
struct GateArgs {
    /// terminal, markdown, json or github.
    #[arg(long, short, default_value = "terminal", value_parser = parse_format)]
    format: Format,
    /// Which rules fail the run. Comma separated.
    #[arg(long, value_delimiter = ',')]
    fail_on: Option<Vec<String>>,
    /// Allowed growth in estimated cost before `cost-ratio` fires.
    #[arg(long, default_value_t = 2.0)]
    max_cost_ratio: f64,
    /// Allowed growth in the top-level row estimate.
    #[arg(long, default_value_t = 10.0)]
    max_rows_ratio: f64,
    /// Row count at which a relation counts as large.
    #[arg(long, default_value_t = 100_000.0)]
    large_table_rows: f64,
    /// Report findings but always exit 0.
    #[arg(long)]
    warn_only: bool,
}

impl GateArgs {
    fn thresholds(&self) -> Result<Thresholds> {
        let fail_on = match &self.fail_on {
            None => RuleId::default_failing(),
            Some(names) => {
                let mut set = BTreeSet::new();
                for name in names {
                    if name.trim().is_empty() {
                        continue;
                    }
                    if name.trim() == "none" {
                        return Ok(Thresholds {
                            fail_on: BTreeSet::new(),
                            ..self.base_thresholds()
                        });
                    }
                    let rule = RuleId::parse(name).with_context(|| {
                        format!(
                            "unknown rule {name:?}; known rules are {}",
                            RuleId::all()
                                .iter()
                                .map(|r| r.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?;
                    set.insert(rule);
                }
                set
            }
        };
        Ok(Thresholds {
            fail_on,
            ..self.base_thresholds()
        })
    }

    fn base_thresholds(&self) -> Thresholds {
        Thresholds {
            max_cost_ratio: self.max_cost_ratio,
            max_rows_ratio: self.max_rows_ratio,
            large_table_rows: self.large_table_rows,
            fail_on: RuleId::default_failing(),
        }
    }
}

fn parse_redaction(s: &str) -> Result<RedactionMode, String> {
    match s.to_ascii_lowercase().as_str() {
        "safe" => Ok(RedactionMode::Safe),
        "strict" => Ok(RedactionMode::Strict),
        "raw" => Ok(RedactionMode::Raw),
        other => Err(format!("expected safe, strict or raw, got {other:?}")),
    }
}

fn parse_format(s: &str) -> Result<Format, String> {
    Format::parse(s)
        .ok_or_else(|| format!("expected terminal, markdown, json or github, got {s:?}"))
}

fn main() {
    let cli = Cli::parse();
    if cli.verbose {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "phantomrows=debug".into()),
            )
            .with_writer(std::io::stderr)
            .init();
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: could not start the async runtime: {e}");
            std::process::exit(2);
        }
    };
    match runtime.block_on(run(cli.command)) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(2);
        }
    }
}

async fn run(command: Command) -> Result<i32> {
    match command {
        Command::Export(args) => cmd_export(args).await,
        Command::Inject(args) => cmd_inject(args).await,
        Command::Explain(args) => cmd_explain(args, "plans").await,
        Command::Baseline(args) => cmd_explain(args, "baseline").await,
        Command::Diff(args) => cmd_diff(args),
        Command::Check(args) => cmd_check(args).await,
        Command::Doctor(args) => cmd_doctor(args).await,
    }
}

fn engine_of(url: &str) -> Result<Engine> {
    Engine::from_url(url).with_context(|| {
        format!("could not tell which engine {url:?} is; use postgres://, mysql:// or mariadb://")
    })
}

/// mysql_async only accepts the `mysql` scheme.
///
/// Rewrites the scheme and nothing else: a password or path that happens to
/// contain the text `mariadb://` must survive untouched.
fn mysql_url(url: &str) -> String {
    match url.strip_prefix("mariadb://") {
        Some(rest) => format!("mysql://{rest}"),
        None => url.to_string(),
    }
}

async fn pg_client(url: &str) -> Result<tokio_postgres::Client> {
    let (client, connection) = tokio_postgres::connect(url, tokio_postgres::NoTls)
        .await
        .with_context(|| "could not connect to PostgreSQL")?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            tracing::error!("postgres connection: {e}");
        }
    });
    Ok(client)
}

async fn my_conn(url: &str) -> Result<mysql_async::Conn> {
    mysql_async::Conn::from_url(mysql_url(url))
        .await
        .with_context(|| "could not connect to MySQL/MariaDB")
}

fn policy_from(mode: RedactionMode, keep: &[String]) -> Policy {
    Policy::new(mode).with_keep_values(keep.iter().cloned())
}

async fn cmd_export(args: ExportArgs) -> Result<i32> {
    let engine = engine_of(&args.conn.url)?;
    let policy = policy_from(args.redact, &args.keep_values);
    let (json, summary) = match engine {
        Engine::Postgres => {
            let client = pg_client(&args.conn.url).await?;
            let opts = phantomrows_pg::ExportOptions {
                schemas: args.schemas.clone(),
                relations_only: args.relations_only,
            };
            let stats = phantomrows_pg::export(&client, &opts, &policy).await?;
            if stats.relations.is_empty() {
                bail!(
                    "no relations with statistics found in {:?}. Has ANALYZE run? Note that \
                     pg_stats is filtered by column privilege: a role without SELECT on the \
                     tables sees nothing, and pg_read_all_stats does not help.",
                    args.schemas
                );
            }
            let summary = format!(
                "{} relations, {} columns, {} redacted",
                stats.relations.len(),
                stats.total_columns(),
                stats.redaction.redacted_columns.len()
            );
            (serde_json::to_string_pretty(&stats)?, summary)
        }
        Engine::Mysql | Engine::Mariadb => {
            let mut conn = my_conn(&args.conn.url).await?;
            let opts = phantomrows_mysql::ExportOptions::default();
            let stats = phantomrows_mysql::export(&mut conn, &opts, &policy).await?;
            if stats.tables.is_empty() {
                bail!("no tables with InnoDB statistics found; has ANALYZE TABLE run?");
            }
            let summary = format!(
                "{} tables, {} index statistics, {} histograms, {} redacted",
                stats.tables.len(),
                stats.index_stats.len(),
                stats.total_histograms(),
                stats.redaction.redacted_columns.len()
            );
            (serde_json::to_string_pretty(&stats)?, summary)
        }
    };

    std::fs::write(&args.out, json.as_bytes())
        .with_context(|| format!("could not write {}", args.out.display()))?;
    println!(
        "wrote {} ({} bytes): {summary}",
        args.out.display(),
        json.len()
    );
    if args.redact == RedactionMode::Raw {
        eprintln!(
            "warning: --redact raw keeps real column values, including text histogram bounds \
             and most-common values, in {}",
            args.out.display()
        );
    }
    Ok(0)
}

async fn cmd_inject(args: InjectArgs) -> Result<i32> {
    let engine = engine_of(&args.conn.url)?;
    let raw = std::fs::read_to_string(&args.stats)
        .with_context(|| format!("could not read {}", args.stats.display()))?;
    match engine {
        Engine::Postgres => {
            let stats: phantomrows_pg::PgStats = serde_json::from_str(&raw)
                .context("the statistics file is not a PostgreSQL phantomrows document")?;
            let opts = phantomrows_pg::InjectOptions {
                freeze_autovacuum: !args.no_freeze,
                dry_run: args.dry_run,
            };
            let client = pg_client(&args.conn.url).await?;
            let report = phantomrows_pg::inject(&client, &stats, &opts).await?;
            if let Some(sql) = report.sql {
                println!("{sql}");
            } else {
                println!(
                    "injected {} relations and {} columns in {} statements",
                    report.relations, report.columns, report.statements
                );
                if !report.skipped_relations.is_empty() {
                    println!(
                        "skipped {} relation(s) the shadow does not have: {}",
                        report.skipped_relations.len(),
                        report.skipped_relations.join(", ")
                    );
                }
            }
        }
        Engine::Mysql | Engine::Mariadb => {
            let stats: phantomrows_mysql::MysqlStats = serde_json::from_str(&raw)
                .context("the statistics file is not a MySQL phantomrows document")?;
            let opts = phantomrows_mysql::InjectOptions {
                freeze_auto_recalc: !args.no_freeze,
                dry_run: args.dry_run,
            };
            let mut conn = my_conn(&args.conn.url).await?;
            let report = phantomrows_mysql::inject(&mut conn, &stats, &opts).await?;
            if let Some(sql) = report.sql {
                println!("{sql}");
            } else {
                println!(
                    "injected {} tables, {} index statistics and {} histograms in {} statements",
                    report.tables, report.index_stats, report.histograms, report.statements
                );
                if !report.skipped_tables.is_empty() {
                    println!(
                        "skipped {} table(s) the shadow does not have: {}",
                        report.skipped_tables.len(),
                        report.skipped_tables.join(", ")
                    );
                }
                if !report.skipped_histograms.is_empty() {
                    eprintln!(
                        "warning: skipped {} histogram(s); this server cannot load one from \
                         JSON (needs MySQL 8.0.31)",
                        report.skipped_histograms.len()
                    );
                }
            }
        }
    }
    Ok(0)
}

/// Session statements the shadow needs before a plan is meaningful.
fn session_setup(engine: Engine, no_dive_limit: bool) -> Vec<String> {
    match engine {
        Engine::Postgres => Vec::new(),
        Engine::Mysql | Engine::Mariadb => {
            if no_dive_limit {
                Vec::new()
            } else {
                // Without this, InnoDB answers an indexed equality by diving
                // into B-tree pages that an empty shadow does not have, and
                // every such query estimates one row.
                vec!["SET SESSION eq_range_index_dive_limit = 1".to_string()]
            }
        }
    }
}

async fn capture(
    url: &str,
    queries_path: &Path,
    no_dive_limit: bool,
) -> Result<(Engine, Vec<QueryPlan>, BTreeSet<String>)> {
    let engine = engine_of(url)?;
    let queries = queries::load(queries_path)?;
    let pairs: Vec<(String, String)> = queries.into_iter().map(|q| (q.name, q.sql)).collect();
    let setup = session_setup(engine, no_dive_limit);

    let (plans, indexes) = match engine {
        Engine::Postgres => {
            let client = pg_client(url).await?;
            let plans = phantomrows_pg::explain_many(&client, &pairs, &setup).await?;
            let indexes = phantomrows_pg::explain::available_indexes(&client)
                .await
                .unwrap_or_default();
            (plans, indexes)
        }
        Engine::Mysql | Engine::Mariadb => {
            let mut conn = my_conn(url).await?;
            let plans = phantomrows_mysql::explain_many(&mut conn, &pairs, &setup).await?;
            let indexes = phantomrows_mysql::explain::available_indexes(&mut conn)
                .await
                .unwrap_or_default();
            (plans, indexes)
        }
    };
    Ok((engine, plans, indexes))
}

async fn cmd_explain(args: ExplainArgs, label: &str) -> Result<i32> {
    let (_, plans, _) = capture(&args.conn.url, &args.queries, args.no_dive_limit).await?;
    let json = serde_json::to_string_pretty(&plans)?;
    std::fs::write(&args.out, json.as_bytes())
        .with_context(|| format!("could not write {}", args.out.display()))?;
    println!(
        "wrote {} {label} for {} queries",
        args.out.display(),
        plans.len()
    );
    Ok(0)
}

fn load_plans(path: &Path) -> Result<Vec<QueryPlan>> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("could not read {}", path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("{} is not a plan file", path.display()))
}

fn gate(
    engine: Engine,
    head: &[QueryPlan],
    base: &[QueryPlan],
    gate: &GateArgs,
    available_indexes: Option<&BTreeSet<String>>,
) -> Result<(Report, i32)> {
    let caps = Capabilities::for_engine(engine);
    let thresholds = gate.thresholds()?;
    let mut findings: Vec<Finding> = Vec::new();
    for plan in head {
        let baseline = base.iter().find(|b| b.name == plan.name);
        findings.extend(evaluate(
            plan,
            baseline,
            &caps,
            &thresholds,
            available_indexes,
        ));
    }
    // A query that vanished from the pull request is not a regression, but it
    // is worth saying so rather than quietly dropping it.
    for b in base {
        if !head.iter().any(|h| h.name == b.name) {
            findings.push(Finding {
                rule: RuleId::NotEvaluable,
                severity: phantomrows_core::rules::Severity::Info,
                query: b.name.clone(),
                message: "in the baseline but not in this run".to_string(),
                detail: None,
                base_shape: Some(b.shape()),
                head_shape: None,
            });
        }
    }
    let report = Report::new(&caps, head.len(), findings);
    let code = if report.failed() && !gate.warn_only {
        EXIT_FINDINGS
    } else {
        0
    };
    Ok((report, code))
}

fn emit(report: &Report, format: Format) {
    let rendered = report.render(format);
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(rendered.as_bytes());
    let _ = out.flush();
}

fn cmd_diff(args: DiffArgs) -> Result<i32> {
    let base = load_plans(&args.base)?;
    let head = load_plans(&args.head)?;
    // Both files come from the same engine; the base file decides.
    let engine = guess_engine(&base)
        .or_else(|| guess_engine(&head))
        .unwrap_or(Engine::Postgres);
    // Plan files do not record the schema they were taken against, so a
    // dropped index cannot be distinguished here; `check` can.
    let (report, code) = gate(engine, &head, &base, &args.gate, None)?;
    emit(&report, args.gate.format);
    Ok(code)
}

/// Plan files do not record their engine, so infer it from the operators.
/// PostgreSQL node types are capitalised words; MySQL access types are not.
fn guess_engine(plans: &[QueryPlan]) -> Option<Engine> {
    let op = plans.first().map(|p| p.root.operator.as_str())?;
    Some(
        if op.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            Engine::Postgres
        } else {
            Engine::Mysql
        },
    )
}

async fn cmd_check(args: CheckArgs) -> Result<i32> {
    if let Some(stats_path) = &args.stats {
        cmd_inject(InjectArgs {
            conn: args.conn.clone(),
            stats: stats_path.clone(),
            dry_run: false,
            no_freeze: false,
        })
        .await?;
    }
    let (engine, plans, indexes) =
        capture(&args.conn.url, &args.queries, args.no_dive_limit).await?;
    if let Some(path) = &args.save_plans {
        std::fs::write(path, serde_json::to_string_pretty(&plans)?.as_bytes())
            .with_context(|| format!("could not write {}", path.display()))?;
    }
    let baseline = match &args.baseline {
        Some(p) if p.exists() => load_plans(p)?,
        Some(p) => {
            eprintln!(
                "note: {} does not exist yet, so every query is reported as new",
                p.display()
            );
            Vec::new()
        }
        None => Vec::new(),
    };
    let (report, code) = gate(engine, &plans, &baseline, &args.gate, Some(&indexes))?;
    emit(&report, args.gate.format);
    Ok(code)
}

async fn cmd_doctor(args: ConnArgs) -> Result<i32> {
    let engine = engine_of(&args.url)?;
    let caps = Capabilities::for_engine(engine);
    println!("{}", caps.summary());
    let mut required_failed = false;

    let rows: Vec<(String, bool, String, bool)> = match engine {
        Engine::Postgres => {
            let client = pg_client(&args.url).await?;
            phantomrows_pg::inject::doctor(&client)
                .await?
                .into_iter()
                .map(|c| (c.name.to_string(), c.ok, c.detail, c.required))
                .collect()
        }
        Engine::Mysql | Engine::Mariadb => {
            let mut conn = my_conn(&args.url).await?;
            phantomrows_mysql::doctor(&mut conn)
                .await?
                .into_iter()
                .map(|c| (c.name.to_string(), c.ok, c.detail, c.required))
                .collect()
        }
    };

    for (name, ok, detail, required) in rows {
        let mark = if ok {
            "ok  "
        } else if required {
            "FAIL"
        } else {
            "warn"
        };
        println!("{mark} {name:<24} {detail}");
        if !ok && required {
            required_failed = true;
        }
    }
    for note in caps.notes {
        println!("note {:<24} {note}", "limitation");
    }
    Ok(if required_failed { EXIT_FINDINGS } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use phantomrows_core::plan::PlanNode;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn mariadb_urls_are_rewritten_for_the_driver() {
        assert_eq!(mysql_url("mariadb://u:p@h/db"), "mysql://u:p@h/db");
        assert_eq!(mysql_url("mysql://u:p@h/db"), "mysql://u:p@h/db");
        assert_eq!(
            mysql_url("postgres://h/mariadb://x"),
            "postgres://h/mariadb://x",
            "only the scheme is rewritten"
        );
    }

    #[test]
    fn engines_come_from_the_url_scheme() {
        assert_eq!(engine_of("postgres://h/d").unwrap(), Engine::Postgres);
        assert_eq!(engine_of("mariadb://h/d").unwrap(), Engine::Mariadb);
        assert!(engine_of("sqlite:///tmp/x").is_err());
    }

    #[test]
    fn the_mysql_shadow_gets_its_dive_limit_by_default() {
        assert_eq!(
            session_setup(Engine::Mysql, false),
            ["SET SESSION eq_range_index_dive_limit = 1"]
        );
        assert!(session_setup(Engine::Mysql, true).is_empty());
        assert!(session_setup(Engine::Postgres, false).is_empty());
    }

    fn gate_args() -> GateArgs {
        GateArgs {
            format: Format::Json,
            fail_on: None,
            max_cost_ratio: 2.0,
            max_rows_ratio: 10.0,
            large_table_rows: 100_000.0,
            warn_only: false,
        }
    }

    #[test]
    fn default_failing_rules_are_the_two_sound_ones() {
        let th = gate_args().thresholds().unwrap();
        assert!(th.fail_on.contains(&RuleId::IndexLost));
        assert!(th.fail_on.contains(&RuleId::FullScanLarge));
        assert!(!th.fail_on.contains(&RuleId::PlanShapeChanged));
    }

    #[test]
    fn fail_on_none_disables_the_gate_without_hiding_findings() {
        let mut a = gate_args();
        a.fail_on = Some(vec!["none".into()]);
        assert!(a.thresholds().unwrap().fail_on.is_empty());
    }

    #[test]
    fn an_unknown_rule_name_is_rejected_with_the_list() {
        let mut a = gate_args();
        a.fail_on = Some(vec!["typo".into()]);
        let err = a.thresholds().unwrap_err().to_string();
        assert!(err.contains("unknown rule"), "{err}");
        assert!(err.contains("index-lost"), "{err}");
    }

    fn scan_plan(name: &str, rows: f64) -> QueryPlan {
        let mut n = PlanNode::new("Seq Scan");
        n.relation = Some("orders".into());
        n.est_rows = Some(rows);
        n.full_scan = true;
        QueryPlan {
            name: name.into(),
            sql: "select 1".into(),
            root: n,
            unavailable: None,
        }
    }

    fn index_plan(name: &str) -> QueryPlan {
        let mut n = PlanNode::new("Index Scan");
        n.relation = Some("orders".into());
        n.index = Some("orders_status_idx".into());
        n.est_rows = Some(50.0);
        QueryPlan {
            name: name.into(),
            sql: "select 1".into(),
            root: n,
            unavailable: None,
        }
    }

    #[test]
    fn a_lost_index_fails_the_run() {
        let (report, code) = gate(
            Engine::Postgres,
            &[scan_plan("q1", 5_000_000.0)],
            &[index_plan("q1")],
            &gate_args(),
            None,
        )
        .unwrap();
        assert_eq!(code, EXIT_FINDINGS);
        assert!(report.failed());
    }

    #[test]
    fn warn_only_reports_the_same_findings_and_exits_zero() {
        let mut a = gate_args();
        a.warn_only = true;
        let (report, code) = gate(
            Engine::Postgres,
            &[scan_plan("q1", 5_000_000.0)],
            &[index_plan("q1")],
            &a,
            None,
        )
        .unwrap();
        assert_eq!(code, 0);
        assert!(report.failed(), "the findings are still reported");
    }

    #[test]
    fn a_query_dropped_from_the_pull_request_is_noted_not_failed() {
        let (report, code) = gate(
            Engine::Postgres,
            &[],
            &[index_plan("gone")],
            &gate_args(),
            None,
        )
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(report.findings.len(), 1);
        assert!(report.findings[0].message.contains("not in this run"));
    }

    #[test]
    fn engine_is_inferred_from_plan_operators() {
        assert_eq!(guess_engine(&[index_plan("q")]), Some(Engine::Postgres));
        let mut my = index_plan("q");
        my.root.operator = "ref".into();
        assert_eq!(guess_engine(&[my]), Some(Engine::Mysql));
        assert_eq!(guess_engine(&[]), None);
    }

    #[test]
    fn redaction_and_format_parsers() {
        assert_eq!(parse_redaction("STRICT").unwrap(), RedactionMode::Strict);
        assert!(parse_redaction("sloppy").is_err());
        assert_eq!(parse_format("github").unwrap(), Format::GithubActions);
        assert!(parse_format("yaml").is_err());
    }
}
