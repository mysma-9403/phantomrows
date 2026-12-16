# A pull request that gets blocked

Runs the whole flow locally in about a minute, ending with a red gate. Needs
Docker and a built binary (`cargo build --release --bin phantomrows` from the
repository root).

```bash
cd examples/postgres-demo
./run.sh
```

What it does:

1. Starts a "production" PostgreSQL with 500 000 orders, and a shadow with
   none.
2. Exports the statistics (about 17 kB) and injects them.
3. Records the baseline, the way a CI run on `main` would.
4. Applies a migration that drops an index, as a pull request might.
5. Runs the gate, which blocks the merge and prints the plan diff.

Then restores the index and shows the gate going quiet, so you can see both
directions.
