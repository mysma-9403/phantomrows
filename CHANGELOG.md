# Changelog

All notable changes to this project are documented here, following
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and semantic
versioning.

## [0.1.1] - 2026-12-16

### Fixed

Three defects found by running 0.1.0 against a real 371-table MariaDB 10.11
schema. None of them could surface on the synthetic benchmark.

- **A binary histogram crashed the export.** MariaDB writes
  `DOUBLE_PREC_HB` by default before 11.0, which is packed binary rather than
  the JSON the exporter assumed, and the type conversion panicked. Statistics
  values are now carried as bytes either way and restored as hex literals, so
  a histogram is not truncated at its first NUL byte.
- **`ALTER TABLE ... STATS_AUTO_RECALC=0` erased the statistics it was meant
  to protect.** It ran after the injection, and MariaDB rebuilds the table on
  `ALTER`, which makes InnoDB rewrite its statistics as zeros on an empty
  table. It now runs first. On MariaDB this was masked by the
  engine-independent statistics; on MySQL it would have been a silent no-op.
- **`index-lost` missed an index the schema had dropped.** It asked only
  whether the relation still used *some* index, so replacing a four-column
  covering index with a one-column index passed silently while the sort it
  used to avoid started happening for real. The rule now compares against the
  indexes the database actually has, keyed by table, because index names
  repeat across tables and a real schema carries backup copies that repeat
  them. MySQL reports the alias rather than the table in a plan, so aliases
  are resolved from the statement.

### Added

- `PlanNode::base_table`, filled in by resolving `FROM t a` and `JOIN t AS a`,
  so schema questions are asked about the table rather than the alias.

## [0.1.0] - 2026-12-16

First release.

### Added

- `export`, `inject`, `explain`, `baseline`, `diff`, `check` and `doctor` for
  PostgreSQL, MySQL and MariaDB, as one static binary.
- PostgreSQL extension installing `get_relation_info_hook`, so the planner
  uses `pg_class` sizes instead of the relation's real size on disk.
- `ghcr.io/mysma-9403/phantomrows-shadow-postgres:18`: PostgreSQL 18 with the
  hook preloaded and autovacuum off.
- Redaction policy with `safe`, `strict` and `raw` modes, a per-column
  allow-list, and a report of what was dropped.
- Gate rules `index-lost`, `full-scan-large`, `cost-ratio`, `rows-ratio`,
  `plan-shape-changed`, `new-query` and `not-evaluable`, filtered by what the
  engine can actually reproduce.
- GitHub Action producing inline annotations and one sticky pull-request
  comment.
- `bench/`: the plan-fidelity benchmark, its pass criteria, and the results.

### Known limitations

- Extended statistics from `CREATE STATISTICS` are not transferred;
  PostgreSQL 18 provides no function to restore them.
- MySQL and MariaDB cannot reproduce indexed range selectivity on a zero-row
  shadow, so those engines are gated on full-scan detection only.
- A unique-key lookup against an empty MySQL shadow answers
  "Impossible WHERE" and is reported as not evaluable.

[0.1.1]: https://github.com/mysma-9403/phantomrows/releases/tag/v0.1.1
[0.1.0]: https://github.com/mysma-9403/phantomrows/releases/tag/v0.1.0
