# What each engine can reproduce

Read this before trusting a green run. The honest answer differs sharply
between PostgreSQL and the MySQL family, and the difference is not a matter of
polish: it is a property of how each optimizer estimates selectivity.

Every number here is measured, with the method and the raw output in
[`../bench/RESULTS.md`](../bench/RESULTS.md).

## PostgreSQL 18

| | |
|---|---|
| Plan shape | reproduced, 12/12 |
| Row estimates | reproduced, 12/12 |
| Cost | comparable |
| Needs | the `phantomrows` planner hook, and PostgreSQL 18 to inject |

Gate on everything. `--fail-on index-lost,full-scan-large,plan-shape-changed,cost-ratio`
is reasonable here.

`full-scan-large` means "reads all of a relation", which includes an index
scan with no index condition and not only a sequential scan. A predicate like
`lower(status) = 'refunded'` keeps using the index on `status` and reads every
entry of it, so `index-lost` stays quiet and this rule is the one that fires.
It is sized by the relation's row count from the catalog, because a scan
node's own estimate is what its filter emits, which for a selective predicate
on a huge table is almost nothing.

The one thing to get right is the hook. `pg_restore_relation_stats()` writes
`reltuples` into `pg_class`, and the planner then calls `estimate_rel_size()`,
which reads the relation's real page count from the storage manager and
rescales `reltuples` by the ratio. An empty table is zero pages, so it is zero
rows. Measured against the same injected statistics:

| | plan shapes matching production |
|---|--:|
| hook on | 12/12 |
| hook off | 0/12 |

Not one. `phantomrows doctor` fails if the hook is absent, because a green run
without it means nothing. Use the shadow image, or add `phantomrows` to
`shared_preload_libraries`.

Export works against PostgreSQL 14 and up, so production does not have to be
upgraded before the shadow can be.

## MySQL 8.0.31+ and MariaDB 10.4+

| | |
|---|---|
| Table cardinality | reproduced exactly |
| Selectivity of a predicate with **no usable index** | reproduced exactly, with a histogram |
| Indexed equality, uniform column | reproduced, as an average per distinct key |
| Indexed equality, skewed column | **not reproduced** |
| Indexed range | **not reproduced**: always estimates one row |
| Unique-key lookup | **no plan at all**: "Impossible WHERE" |
| Plan shape | 10/12 on MySQL, 8/12 on MariaDB |
| Needs | nothing: statistics live in ordinary tables |

Gate on `full-scan-large` and `index-lost` only, which is the default. Do not
add `plan-shape-changed` or `cost-ratio`; the tool reports them as information
on these engines and ignoring that is how a gate becomes noise.

### Why ranges cannot work

The optimizer does not take range selectivity from a statistics table. It
calls `handler::records_in_range()`, and InnoDB answers by descending into the
real B-tree pages between the two endpoints. A table with no rows has no pages
to descend into, so the answer is the floor of one row. Measured:

| query | production | zero-row shadow |
|---|--:|--:|
| `created_at` over one week | 66 104 | **1** |
| `created_at` over two years | 2 964 910 | **1** |

Three workarounds were tried and all three failed:

1. `eq_range_index_dive_limit = 1` fixes *equality* by using the injected
   index statistics instead of dives. It does not apply to true ranges.
   phantomrows sets it anyway, because the equality half is worth having.
2. MariaDB's engine-independent histograms, at
   `optimizer_use_condition_selectivity = 4` and at 5, still give one row.
   MariaDB consults histograms for conditions it cannot resolve through an
   index and takes indexed ranges from `records_in_range()` exactly as MySQL
   does.
3. A 1/500 row sample in the shadow produces estimates at *sample* scale
   while `n_rows` stays at production scale, which is worse than either: the
   optimizer then compares a sample-scale index cost against a
   production-scale scan cost.

This is why ByteDance built VIDEX as an entire virtual storage engine rather
than writing rows into the statistics tables.

### Why the remainder is still worth gating on

Every miss points the same way. The shadow underestimates, so it prefers an
index, so it under-reports cost. A one-sided error has a sound use:

- A shadow that reports **a full table scan** is telling the truth. The bias
  works against inventing a scan, so it cannot have invented this one.
- A shadow that reports **cheap index access** is saying nothing. It says
  that about every query.

phantomrows therefore fails a MySQL run only on the first kind of verdict, and
marks queries it cannot evaluate rather than passing them. That catches the
most common production failure by a wide margin: a query with no usable index
against a table that has grown large.

### MariaDB before 11.0 writes binary histograms

`histogram_type` defaults to `DOUBLE_PREC_HB` on MariaDB 10.x and to `JSON_HB`
from 11.0. The first is packed binary, and phantomrows carries it byte for
byte rather than as text. Nothing is required of you, but if you want the
statistics file to be readable, set `histogram_type = JSON_HB` before running
`ANALYZE`.

Engine-independent statistics are also **not collected by default**. `ANALYZE
TABLE ... PERSISTENT FOR ALL` is what fills `mysql.table_stats` and
`mysql.column_stats`; without it `use_stat_tables` has nothing to use, and a
predicate on a non-indexed column falls back to the same hardcoded guess on
both sides, which looks like agreement and is not. `phantomrows export` tells
you how many histograms it found.

### Histograms are not optional

Without a histogram, a predicate on a non-indexed column falls back to a
hardcoded guess of one third on both sides, which looks like agreement and is
not. With a production histogram injected through
`ANALYZE TABLE ... UPDATE HISTOGRAM ... USING DATA`:

| | `total_cents > 250000`, filtered |
|---|--:|
| production, no histogram | 33.33% |
| production, with histogram | 49.98% |
| shadow, histogram not injected | 33.33% |
| shadow, histogram injected | **49.98%** |

MySQL 8.0.31 is the first release that can load one from JSON. `doctor` says
so when the server is older.

Note that a MySQL histogram on a string column carries the real values,
base64-encoded, which is why the default redaction drops them.

## Anything else

SQLite, SQL Server, Oracle and the rest are not supported, and support would
be decided by one question: does that planner honour written statistics on a
table with no rows? For MySQL's indexed ranges the answer is no, and it took a
benchmark to find out rather than reading the documentation.
