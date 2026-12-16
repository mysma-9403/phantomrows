# Roadmap

## Shipped in 0.1

- PostgreSQL 18 shadow with full plan-shape gating, measured at 12/12 plan
  shapes against a 5 000 000-row production database.
- The `phantomrows` planner hook, without which injected statistics are
  rescaled away and nothing matches.
- MySQL 8.4 and MariaDB 11.4, scoped to table scale and full-scan detection,
  with the limits measured and encoded in the binary.
- Redaction with three modes, and the accuracy cost of the default measured
  rather than guessed.
- GitHub Action with inline annotations and one sticky pull-request comment.

## Next

**Capturing queries instead of listing them.** Today you write the statements
into `.sql` files. Reading them from a test run's `log_statement=all` or
`pg_stat_statements`, normalising and de-duplicating, would remove the step
people are least likely to keep up to date.

**Index suggestions.** With HypoPG on the shadow, a finding that says "reads
all of orders" could say which index would fix it, and verify the suggestion
against the same injected statistics.

**Extended statistics**, once PostgreSQL 19 ships `pg_restore_extended_stats()`.
`CREATE STATISTICS` objects are the largest remaining gap in PostgreSQL
fidelity, and today their definitions survive an export while their contents
do not.

**Partitioned tables at scale.** They work, but the benchmark does not cover
them, so no claim is made.

## Not planned

**Gating MySQL on plan shape.** Not until something changes in InnoDB. The
measurement in `bench/RESULTS.md` is unambiguous and no configuration, no
histogram and no row sample works around it.

**Running the queries.** This tool predicts plan choice. Execution time,
I/O and lock contention need a load test with real data, and pretending
otherwise would be the most harmful thing it could do.
