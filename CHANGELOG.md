# Changelog

All notable changes to this project are documented here, following
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and semantic
versioning.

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

[0.1.0]: https://github.com/mysma-9403/phantomrows/releases/tag/v0.1.0
