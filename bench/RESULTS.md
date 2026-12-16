# Plan-fidelity benchmark results

Measured 2026-12-16 against the criteria in `README.md`, which were written
before the first run. Dataset: 200 000 `customers`, 5 000 000 `orders`,
identical distributions on every engine. Shadow databases hold **zero rows**.

| Engine | Prod | Shadow | M1 plan shape | M2 row estimate | Verdict |
|---|---|---|--:|--:|---|
| PostgreSQL 18.7 | postgres:18 | postgres:18 + `phantomrows` hook | **12/12** | **12/12** | **Go** |
| MySQL 8.4.13 | mysql:8.4 | mysql:8.4, zero rows | 10/12 | 5/12 | Go, reduced scope |
| MariaDB 11.4.14 | mariadb:11.4 | mariadb:11.4, zero rows | 8/12 | 3/12 | Go, reduced scope |

## M3 — hook attribution (PostgreSQL)

Against the **same injected statistics**, with the hook turned off by
`SET phantomrows.enabled = off`:

| | plan shape matches production |
|---|--:|
| `phantomrows.enabled = on` | 12/12 |
| `phantomrows.enabled = off` | **0/12** |

Not one of the twelve plans survives without the hook. Restoring statistics
with `pg_restore_relation_stats()` alone is not enough, because
`estimate_rel_size()` rescales `reltuples` by the relation's real file size
and an empty file means zero rows. Concretely, `SELECT count(*) FROM orders`:

| | estimate | plan |
|---|--:|---|
| production | 4 999 989 | parallel Index Only Scan, cost 67 906 |
| shadow, hook on | 4 999 989 | parallel Index Only Scan, cost 67 906 |
| shadow, hook off | 1 | Seq Scan, cost 0.01 |

Statistics payload for the whole schema: **18 382 bytes**, 20 catalog
statements, read from `pg_class` and `pg_stats` only.

## MySQL 8.4 — what reproduces and what does not

`information_schema.tables.table_rows` reads back as 5 929 820 after
injection, so table scale transfers. Per-query behaviour splits cleanly:

| Works | Measurement |
|---|---|
| table cardinality | `ORDER BY ... LIMIT`, `GROUP BY` estimates exact (5 929 820 both sides) |
| no usable index at all | q11: `ALL` with the same scanned row count on both sides |
| selectivity of a non-indexed predicate | exact, **once the histogram is injected**; see below |
| index cardinality for equality | q02: 25 rows on both sides, exact, with `eq_range_index_dive_limit=1` |

An important caveat on the word "exact": InnoDB's `n_rows` reads 5 929 820 for
5 000 000 real rows, because it samples. Reproducing the *statistic* is the
goal and is what these rows measure. Reproducing reality is not possible from
statistics, and production's own planner is working from the same 5 929 820.

| Does not work | Measurement |
|---|---|
| range selectivity | q05: prod 66 104 rows, shadow **1**. q06: prod 2 964 910, shadow **1** |
| per-value skew on equality | q03/q04: prod 2 964 910 and 99 446 for two values of the same column, shadow **6 342 for both** |
| const / unique-key lookup | q01, q10: shadow answers `no matching row in const table` and has no plan to compare |

The cause is `handler::records_in_range()`. InnoDB answers it by diving into
real B-tree pages, so on a zero-row table a range has nothing to walk and
returns the floor of 1. Index statistics are an average over distinct keys,
which is why a skewed column returns one number for every value.
`eq_range_index_dive_limit=1` makes equality ranges use those statistics
instead of dives; it has no effect on true ranges, which is why q05 and q06
stay at 1.

### Histograms are not optional, and they are the reason q11 passes

The first run of this benchmark had no histogram anywhere, and q11 matched at
1 976 408 rows on both sides. That was not fidelity. It is 5 929 820 x 33.33%,
the hardcoded guess MySQL uses for a range on a column it knows nothing about,
arrived at independently on both sides.

Running `ANALYZE TABLE orders UPDATE HISTOGRAM ON total_cents, status WITH 254
BUCKETS` on production, as a tuned production would have, separates them:

| | `total_cents > 250000`, `filtered` |
|---|--:|
| production, no histogram | 33.33% |
| production, with histogram | **49.98%** |
| shadow, no histogram injected | 33.33% |
| shadow, after `ANALYZE TABLE ... UPDATE HISTOGRAM ... USING DATA` | **49.98%** |

So histogram injection through `USING DATA` works exactly, and without it the
shadow silently disagrees with any production that has histograms. MySQL
8.0.31 or newer is required to load one from JSON.

It does nothing for indexed access, because a predicate consumed by an index
reports `filtered = 100` and the histogram is never consulted: `status =
'shipped'` still estimates 6 342 against production's 2 964 910.

Worth knowing before enabling it: a MySQL histogram on a string column holds
the real values, base64-encoded.
`"base64:type254:c2hpcHBlZA=="` is the literal `shipped`. That is an encoding,
not a redaction, which is why the default policy drops histograms for text
columns.

### Experiment: does a row sample rescue range estimates? No.

10 000 rows (1/500 of production, same distribution) inserted into the shadow,
then production statistics re-injected on top:

| query | production | shadow + 1/500 sample |
|---|--:|--:|
| narrow range on `created_at` | 66 104 | 63 |
| wide range on `created_at` | 2 964 910 | 11 336 |
| equality on `status` | 2 964 910 | 21 944 |

InnoDB clamps the dive estimate to `stat_n_rows` but never scales up to it.
A sample therefore produces a database whose table cardinality is at
production scale while every range estimate is at sample scale: worse than
either, because the two are then compared against each other. This is the
reason ByteDance built VIDEX as a whole virtual storage engine rather than
writing rows into the statistics tables.

## MariaDB 11.4 — engine-independent statistics do not close the gap

MariaDB defaults to `use_stat_tables=PREFERABLY_FOR_QUERIES` and
`optimizer_use_condition_selectivity=4`, and `ANALYZE TABLE ... PERSISTENT FOR
ALL` produced real JSON_HB histograms on production: 254 buckets and 24 310
bytes for `created_at`, 5 buckets for `status`. All of it injects cleanly into
`mysql.table_stats`, `mysql.column_stats` and `mysql.index_stats`
(24 statements, 163 340 bytes) and reads back intact.

It does not help. With histograms loaded and condition selectivity at its
most aggressive setting, the narrow range still estimates **1 row** against
production's 70 050. MariaDB consults histograms for conditions it cannot
resolve through an index, and takes indexed ranges from `records_in_range()`
exactly as MySQL does.

MariaDB scores lower than MySQL (8/12 vs 10/12) for a reason worth stating:
its production planner is the *more* honest of the two. Where MySQL kept
choosing covering-index access at 80% selectivity, MariaDB switched to `ALL`,
so the shadow's index bias has more chances to disagree.

`optimizer_use_condition_selectivity=5`, the most aggressive setting, was
tried on the shadow as well. The narrow range still estimates 1 row.

MariaDB's two extra failures are the ones that matter most to a merge gate:

| query | production | shadow |
|---|---|---|
| q06 wide range | `index` (full index scan), 5 000 000 rows | `range`, 1 row |
| q12 80%-selective predicate + row lookup | `ALL`, 5 000 000 rows | `ref` on `orders_status_idx`, 1 row |

In both, production scans and the shadow reports a cheap index. A gate that
trusted the shadow would report "no regression" on a query that scans five
million rows in production.

## The asymmetry, and what it means for the gate

Every MySQL and MariaDB miss points the same way: the shadow **under**
estimates, so it prefers indexes, so it under-reports cost. That bias is
one-sided, and a one-sided bias has a sound use:

- When the shadow says **full table scan on a large table**, production will
  scan too. The bias cannot invent a scan it is predisposed against.
- When the shadow says **cheap index access**, that is worth nothing. It says
  so about every query.

So MySQL and MariaDB support is sound for exactly one class of gate —
"this query has no usable index and the table is large" — and unsound for
anything selectivity-based. Shipping it as plan-shape parity with PostgreSQL
would be a lie that the numbers in this file disprove.

## Go / no-go

- **PostgreSQL 18: go, full scope.** 12/12 on both metrics, far past the
  `>= 8/10` bar, with the hook attribution to prove the mechanism rather than
  a coincidence. Plan-shape gating is sound.
- **MySQL 8.4 and MariaDB 11.4: go, reduced scope.** Both clear the `>= 7/12`
  bar on plan shape but fail the estimate metric in a way no configuration
  fixes. They ship as scan detection, not plan-shape parity, with the failing
  categories named in the README and this file linked from it.
- The plan's repositioning ("the empty niche is MySQL") survives, but its
  premise ("the mechanism is simpler there than in PostgreSQL") is **wrong**.
  MySQL is easier to *inject* into and fundamentally weaker at *planning*
  from injected statistics. The README must say so.

## Reproducing

```bash
./bench/run-pg.sh                                     # needs pr-prod-pg, pr-shadow-pg
CLIENT=mysql   ./bench/run-mysql.sh                   # needs pr-prod-mysql, pr-shadow-mysql
CLIENT=mariadb PROD=pr-prod-maria SHADOW=pr-shadow-maria ./bench/run-mysql.sh
```

Container setup, seeding and injection are in `bench/schema/` and the
`*-export-stats.sql` files; every step is plain SQL so the mechanism can be
checked without the binary.


## What the exporting role has to be allowed to do

Measured on PostgreSQL 18.7 against the benchmark schema. The tool reads only
catalogs and never issues a `SELECT` against a user table, which is checkable
in a server log. That is not the same as needing no access:

| role | `pg_stats` rows | `pg_class` rows | can read table data |
|---|--:|--:|---|
| superuser | 11 | 11 | yes |
| `CONNECT` + `USAGE` only | 0 | 11 | no |
| plus `pg_read_all_stats` | **0** | 11 | no |
| plus `pg_read_all_data` | 11 | 11 | yes |

`pg_stats` filters on `has_column_privilege`, so a role with no `SELECT` on a
table sees no statistics for it at all. `pg_read_all_stats` does not help: it
covers the cumulative statistics views, not the planner statistics. Column
statistics therefore require a role that is *permitted* to read the data.
Relation sizes need no privileges at all, which is what `--relations-only`
exports.

Any claim that this tool runs as "a role with no access to your rows" would be
false on PostgreSQL, so it is not made.

## The cost of the default redaction, measured

`--redact safe` keeps values for numeric and temporal types and drops them for
text, which includes the most-common-value list of a low-cardinality `status`
column. That list is what lets the planner tell a value covering 80% of the
table from one covering 1%.

Measured end to end with the released binary, production plans as the
reference:

| export | plan shapes matching production |
|---|--:|
| `--redact safe` (default) | 10/12 |
| `--redact safe --keep-values public.orders.status` | **12/12** |

The two queries that drift are exactly the two whose plan depends on which
value of `status` is being asked for. The export names every column it
redacted, so the trade is visible rather than silent.

## End-to-end verification with the released binary

Everything above was first measured with plain SQL, then repeated through the
compiled tool, which is what the numbers in the README refer to.

| step | result |
|---|---|
| `export` from PostgreSQL production | 17 136 bytes, 9 relations, 11 columns, 3 redacted |
| `inject` into the zero-row shadow | 9 relations, 11 columns, 22 statements |
| plan shapes vs production | 12/12 with `--keep-values`, 10/12 at the default |
| `check` after a migration drops `orders_status_idx` | 3 errors on the 2 affected queries, exit 1 |
| `check` with the index restored | 0 errors, exit 0 |
| `export` from MySQL production | 18 734 bytes, 3 tables, 28 index statistics, 2 histograms, 1 redacted |
| `inject` into the zero-row MySQL shadow | 2 tables, 25 index statistics, 32 statements, 1 absent table skipped |
| MySQL plan shapes vs production | 10/10 comparable, 2 reported as not evaluable |

Two behaviours were corrected because of this run rather than before it, and
both are now covered by unit tests:

* Injection used to abort when the statistics file described a relation the
  shadow no longer had. That made the most important case - a migration that
  drops an index - impossible to check. Missing relations are now skipped and
  named.
* `full-scan-large` used to fire on every large scan, so three queries nobody
  had touched blocked the merge. A scan the baseline already performed is now
  reported as information; only a new one blocks.
* `full-scan-large` also used to size a scan by the scan node's own row
  estimate, which in PostgreSQL is what the node emits *after* its filter. A
  pull request wrapping an indexed column in `lower()` therefore slipped
  through: the plan still used `orders_status_idx`, so `index-lost` stayed
  quiet, and the node emitted 2 500 rows while reading five million index
  entries to produce them. Scans are now sized by the relation's row count
  from the catalog, and an index scan with no index condition counts as
  reading everything. The demo pull request that exposed this is kept open.
