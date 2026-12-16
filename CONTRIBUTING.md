# Contributing

## The one rule that matters here

This project makes claims about what a zero-row database can reproduce, and
those claims are measurements, not opinions. If a change alters what the tool
reports as checkable, it has to come with the measurement that justifies it,
added to `bench/`.

Concretely: do not widen the MySQL or MariaDB scope without a benchmark run
showing the plans now match. `crates/phantomrows-core/src/capabilities.rs`
encodes those limits deliberately, and the tests there exist to stop them
being relaxed by accident.

## Getting set up

```bash
cargo test --workspace            # 100+ unit tests, no database needed
cargo clippy --all-targets        # must be clean, CI runs with -D warnings
cargo fmt --all
```

The unit tests use plans captured verbatim from real servers as fixtures, so
most behaviour can be changed and checked without Docker.

## Running against real databases

```bash
cargo build --release --bin phantomrows
docker build -f docker/Dockerfile.shadow-postgres -t phantomrows/shadow-postgres:18 .
./scripts/hook-attribution-test.sh        # the planner hook must change plans
./scripts/integration-test.sh postgres    # export, inject, compare, gate
./scripts/integration-test.sh mysql
./scripts/integration-test.sh mariadb
```

Each integration run creates its own containers and removes them afterwards.
`ORDERS=5000000 ./scripts/integration-test.sh postgres` reproduces the
benchmark's scale.

## Adding a benchmark query

Put it in `bench/queries/pg/` and `bench/queries/mysql/` with the same
`qNN-category` name, so the two engines are measured on the same workload.
Pick something where the planner's choice *changes* with scale; a query that
scans at every size proves nothing.

## Pull requests

- Sign off your commits (`git commit -s`). There is no CLA.
- Keep the commit message about why, not what.
- New behaviour needs a test. Fixed behaviour needs a test that fails without
  the fix.
- Comments should say why the code is shaped the way it is, especially where
  it works around an engine's behaviour. Future readers cannot re-derive that
  from the code.
