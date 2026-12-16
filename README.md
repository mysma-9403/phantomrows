# phantomrows

Production query plans in CI, with zero production rows.

Your test database has fifty rows, so the planner picks an index and the suite
is green in 200 ms. Production has fifty million, picks a sequential scan, and
falls over. You cannot put a production dump in CI: it is hundreds of
gigabytes and it is full of personal data.

phantomrows exports the planner's *statistics* from production - a few tens of
kilobytes of row counts, cardinalities and histograms, no rows - injects them
into an empty database in CI, and compares the plans that come out.

```console
$ phantomrows check --url "$SHADOW" --queries sql/ --baseline .phantomrows/baseline.json
postgres: full plan-shape gating
error q03-orders-by-status [index-lost] orders no longer uses orders_status_idx
      the baseline reached orders through orders_status_idx; this plan reaches it without any index
      baseline: Aggregate > Gather > Aggregate > Index Only Scan rel=orders index=orders_status_idx
      this PR:  Aggregate > Gather > Aggregate > Seq Scan rel=orders
error q03-orders-by-status [full-scan-large] now reads all 4 999 989 rows of orders

12 checked, 2 error(s), 0 warning(s)
$ echo $?
1
```

## Does it actually work? Measured, not asserted.

Against a 5 000 000-row production database and a shadow holding **0 rows**:

| engine | plan shapes matching production |
|---|--:|
| PostgreSQL 18.7, with the `phantomrows` planner hook | **12 / 12** |
| PostgreSQL 18.7, same injected statistics, hook off | **0 / 12** |
| MySQL 8.4.13 | 10 / 12, 2 not comparable |
| MariaDB 11.4.14 | 8 / 12 |

The second row is the point. Restoring statistics is *not enough on its own*,
and a shadow without the hook produces plausible plans that match production
on nothing at all. Every number, the method, and the pass criteria written
before the first run are in [`bench/RESULTS.md`](bench/RESULTS.md), and CI
re-measures all three engines against real servers on every commit.

**See it block a merge:**
[pull request #7](https://github.com/mysma-9403/phantomrows/pull/7) is left
open on purpose. It makes a status filter case-insensitive, which reads
correctly, passes on a small database, and on production turns an index seek
into a read of every row. The comment on it is posted by this repository's own
`Plan guard` workflow, which runs phantomrows against phantomrows.

## What it reproduces, and what it does not

This is the part most of this project's documentation is about, because the
honest answer differs sharply by engine.

**PostgreSQL 18:** everything. Plan shape, join order, index choice, row
estimates, cost. Gate on all of it.

One thing worth knowing about the rules: "reads all of a relation" counts an
index scan with no index condition, not just a sequential scan.
`WHERE lower(status) = 'x'` can still be answered from an index on `status`,
by reading every entry and filtering, and it is sized by the relation's row
count rather than by the handful of rows the filter lets through. That is the
regression that hides behind "it still uses the index".

**MySQL and MariaDB:** table scale, and the selectivity of predicates that
have no usable index. Not indexed range selectivity, not per-value skew on an
indexed column, and not unique-key lookups. The cause is
`handler::records_in_range()`: InnoDB answers it by diving into real B-tree
pages, and an empty table has none, so every indexed range comes back as one
row. No configuration changes it, MariaDB's engine-independent histograms do
not reach that path, and adding a row sample makes it worse rather than
better. All three were measured.

The error is one-sided - the shadow always underestimates, so it always
prefers an index - which is what makes the remainder usable. A shadow that
reports a full table scan *anyway* is telling the truth. A shadow that reports
cheap index access is saying nothing. So on these engines phantomrows gates
only on scan detection, says so in every report, and marks the queries it
cannot evaluate instead of passing them.

## Quickstart, PostgreSQL

```bash
# 1. on production, or a read replica. Reads catalogs only; no SELECT is ever
#    issued against a table.
phantomrows export --url "$PROD_URL" --out stats.json

# 2. in CI: an empty database with your current schema, plus the planner hook
docker run -d -e POSTGRES_PASSWORD=x -p 5432:5432 ghcr.io/mysma-9403/phantomrows-shadow-postgres:18
psql "$SHADOW_URL" -f schema.sql

# 3. check it can do what is needed
phantomrows doctor --url "$SHADOW_URL"

# 4. record the baseline once, on your main branch, and commit it
phantomrows baseline --url "$SHADOW_URL" --queries sql/ --out .phantomrows/baseline.json

# 5. in every pull request
phantomrows check --url "$SHADOW_URL" --stats stats.json --queries sql/ \
    --baseline .phantomrows/baseline.json --format github
```

Step 2 needs the shadow image, or `phantomrows` added to
`shared_preload_libraries` on any PostgreSQL 18. `doctor` fails loudly if the
hook is absent, because a green run without it means nothing.

## Quickstart, MySQL and MariaDB

```bash
phantomrows export --url "mysql://user:pw@prod/shop" --out stats.json
docker run -d -e MYSQL_ROOT_PASSWORD=x -p 3306:3306 mysql:8.4 \
    --innodb-stats-auto-recalc=OFF
mysql "$SHADOW" < schema.sql
phantomrows check --url "mysql://root:x@127.0.0.1/shop" --stats stats.json \
    --queries sql/ --baseline .phantomrows/baseline.json
```

No extension and no custom image: the MySQL family reads its statistics from
ordinary tables. `phantomrows` sets `eq_range_index_dive_limit = 1` per
session, without which every indexed equality estimates one row.

## GitHub Action

```yaml
- uses: mysma-9403/phantomrows@v0
  with:
    url: postgres://postgres:postgres@localhost:5432/shop
    stats: db/production-stats.json
    queries: db/queries
    baseline: .phantomrows/baseline.json
    comment: true
```

It downloads the pinned binary, runs `check --format github` so failures
become inline annotations, and keeps a single pull-request comment updated
rather than posting a new one each push.

## What leaves your production database

Statistics are not rows, but they are not free of your data either. A
PostgreSQL histogram holds up to a hundred real boundary values per column,
`most_common_vals` holds the most frequent ones verbatim, and a MySQL
histogram holds string buckets base64-encoded, which is an encoding and not a
redaction.

`--redact safe`, the default, keeps concrete values only for types where a
value is a measurement - numbers, dates, booleans - and drops them for text,
binary, JSON, UUID and anything unrecognised. `--redact strict` keeps no
values at all. `--redact raw` keeps everything and has to be asked for.

Tokenising text values was considered and rejected: replacing histogram bounds
with invented tokens keeps the file loadable while making the planner compare
real query literals against fiction, which fabricates a selectivity. Dropping
the statistic is less accurate and far more honest, because the planner then
falls back to a documented default.

The default costs accuracy and the amount is measured: dropping the
most-common values of one `status` column takes PostgreSQL from 12/12 plan
shapes to 10/12. `--keep-values public.orders.status` puts it back. Every
export names the columns it redacted.

One claim this project does **not** make: that the collector needs no access
to your rows. On PostgreSQL, `pg_stats` is filtered by column privilege and
`pg_read_all_stats` returns nothing, so reading column statistics requires a
role that is permitted to read the data, even though this tool never does.
Relation sizes need no privileges, which is what `--relations-only` exports.
The measurements are in [`bench/RESULTS.md`](bench/RESULTS.md).

## Why a PostgreSQL extension is needed

`pg_restore_relation_stats()` writes `reltuples` into `pg_class`, and the
planner does not believe it. `estimate_rel_size()` asks the storage manager
how many pages the relation really occupies and rescales `reltuples` by the
ratio. An empty table is zero pages, so it is zero rows, whatever the catalog
says.

```
SELECT count(*) FROM orders, on a shadow with production statistics:
  hook on   4 999 989 rows   parallel Index Only Scan   cost 67 906
  hook off          1 row    Seq Scan                   cost 0.01
```

The extension is about a hundred lines of C that install
`get_relation_info_hook` and put the catalog numbers back, for the relation
and for each of its indexes. It chains to any previously installed hook, so it
coexists with HypoPG. Source in [`ext/phantomrows`](ext/phantomrows), licensed
under the PostgreSQL licence.

## Compared with the alternatives

| | engines | needs an extension | redaction | ships as |
|---|---|---|---|---|
| **phantomrows** | PostgreSQL, MySQL, MariaDB | PostgreSQL only | built in, three modes | single binary + Action |
| [regresql](https://github.com/boringsql/regresql) | PostgreSQL | yes (`pg_regresql`) | none | Go binary |
| [planTwin](https://github.com/raunaksahahere/planTwin) | PostgreSQL 18 | yes | signed bundle | Go binary + Action |
| [pgshape](https://github.com/shbhro/pgshape) | PostgreSQL 16-18 | patched HypoPG | tiered | Node.js |
| [VIDEX](https://github.com/bytedance/videx) | MySQL, MariaDB | virtual storage engine | none | plugin + HTTP service |

regresql is the mature one and does PostgreSQL well; if PostgreSQL is all you
have, look at it too. phantomrows is the only one that does anything for
MySQL in CI, and the only one that publishes what its shadow cannot do.

## Install

```bash
cargo install phantomrows            # or: cargo binstall phantomrows
brew install mysma-9403/tap/phantomrows
```

Pre-built binaries for Linux, macOS and Windows are attached to each
[release](../../releases).

## Limitations

- Extended statistics from `CREATE STATISTICS` are not transferred.
  PostgreSQL 18 has no function to restore them; `pg_restore_extended_stats()`
  is expected in 19.
- Injection needs PostgreSQL 18. Export works against 14 and up, so
  production does not have to be upgraded first.
- Row estimates on a parallel plan are per worker, because that is what
  `EXPLAIN` reports. Thresholds are applied to that number.
- This predicts plan *choice*, not runtime. It cannot tell you about I/O,
  lock contention, connection pools or anything concurrent. It is not a
  replacement for a load test.
- MySQL and MariaDB: see the scope section above, and read
  [`bench/RESULTS.md`](bench/RESULTS.md) before you trust a green run.

## License

Apache-2.0, except the PostgreSQL extension in `ext/`, which is under the
PostgreSQL licence so it can be redistributed with the server.
