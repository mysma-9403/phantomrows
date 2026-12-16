#!/usr/bin/env bash
#
# End-to-end check of the claim this project makes: a shadow database holding
# zero rows, carrying production's statistics, produces production's plans.
#
#   ./scripts/integration-test.sh postgres|mysql|mariadb
#
# ORDERS controls the dataset size. The default is small enough for CI and
# still large enough that the planner makes different choices at scale: a
# predicate matching 80% of rows wants a scan, one matching 1% wants the index.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/.." && pwd)
# shellcheck source=lib.sh
. "$HERE/lib.sh"

ENGINE=${1:?usage: integration-test.sh postgres|mysql|mariadb}
ORDERS=${ORDERS:-500000}
CUSTOMERS=${CUSTOMERS:-20000}
BIN=${BIN:-$ROOT/target/release/phantomrows}
WORK=$(mktemp -d)

[ -x "$BIN" ] || fail "$BIN not found; run: cargo build --release --bin phantomrows"

case "$ENGINE" in
  postgres)
    PROD_IMAGE=postgres:18; SHADOW_IMAGE=phantomrows/shadow-postgres:18
    CLIENT=psql; PROD_PORT=55532; SHADOW_PORT=55533 ;;
  mysql)
    PROD_IMAGE=mysql:8.4; SHADOW_IMAGE=mysql:8.4
    CLIENT=mysql; PROD_PORT=53506; SHADOW_PORT=53507 ;;
  mariadb)
    PROD_IMAGE=mariadb:11.4; SHADOW_IMAGE=mariadb:11.4
    CLIENT=mariadb; PROD_PORT=53516; SHADOW_PORT=53517 ;;
  *) fail "unknown engine $ENGINE" ;;
esac

PROD=pr-it-prod-$ENGINE
SHADOW=pr-it-shadow-$ENGINE
rm_containers() { docker rm -f "$PROD" "$SHADOW" >/dev/null 2>&1; }
trap 'rm_containers; rm -rf "$WORK"' EXIT
rm_containers

say "$ENGINE: starting a production database with $ORDERS orders and an empty shadow"
if [ "$ENGINE" = postgres ]; then
  docker run -d --name "$PROD"   -e POSTGRES_PASSWORD=pr -e POSTGRES_DB=shop -p "$PROD_PORT":5432   "$PROD_IMAGE" >/dev/null
  docker run -d --name "$SHADOW" -e POSTGRES_PASSWORD=pr -e POSTGRES_DB=shop -p "$SHADOW_PORT":5432 "$SHADOW_IMAGE" >/dev/null
  wait_for "$PROD"   60 docker exec "$PROD"   pg_isready -U postgres -d shop
  wait_for "$SHADOW" 60 docker exec "$SHADOW" pg_isready -U postgres -d shop
  PROD_URL="postgres://postgres:pr@127.0.0.1:$PROD_PORT/shop"
  SHADOW_URL="postgres://postgres:pr@127.0.0.1:$SHADOW_PORT/shop"
  QUERIES="$ROOT/bench/queries/pg"

  docker exec -i "$PROD" psql -U postgres -d shop -q < "$ROOT/bench/schema/pg-schema.sql"
  render "$ROOT/bench/schema/pg-seed.sql.tpl" "$ORDERS" "$CUSTOMERS" \
    | docker exec -i "$PROD" psql -U postgres -d shop -q
  docker exec "$PROD" psql -U postgres -d shop -q -c "VACUUM (ANALYZE) orders, customers;"
  docker exec -i "$SHADOW" psql -U postgres -d shop -q < "$ROOT/bench/schema/pg-schema.sql"
  rows=$(docker exec "$SHADOW" psql -U postgres -d shop -At -c "SELECT count(*) FROM orders;")
else
  PWVAR=MYSQL_ROOT_PASSWORD; [ "$ENGINE" = mariadb ] && PWVAR=MARIADB_ROOT_PASSWORD
  DBVAR=MYSQL_DATABASE;      [ "$ENGINE" = mariadb ] && DBVAR=MARIADB_DATABASE
  docker run -d --name "$PROD"   -e $PWVAR=pr -e $DBVAR=shop -p "$PROD_PORT":3306   "$PROD_IMAGE" \
    --innodb-flush-log-at-trx-commit=2 >/dev/null
  docker run -d --name "$SHADOW" -e $PWVAR=pr -e $DBVAR=shop -p "$SHADOW_PORT":3306 "$SHADOW_IMAGE" \
    --innodb-stats-auto-recalc=OFF >/dev/null
  wait_for "$PROD"   90 docker exec "$PROD"   "$CLIENT" -uroot -ppr -e 'SELECT 1'
  wait_for "$SHADOW" 90 docker exec "$SHADOW" "$CLIENT" -uroot -ppr -e 'SELECT 1'
  PROD_URL="mysql://root:pr@127.0.0.1:$PROD_PORT/shop"
  SHADOW_URL="mysql://root:pr@127.0.0.1:$SHADOW_PORT/shop"
  [ "$ENGINE" = mariadb ] && { PROD_URL=${PROD_URL/mysql:/mariadb:}; SHADOW_URL=${SHADOW_URL/mysql:/mariadb:}; }
  QUERIES="$ROOT/bench/queries/mysql"

  for c in "$PROD" "$SHADOW"; do
    docker exec -i "$c" "$CLIENT" -uroot -ppr shop < "$ROOT/bench/schema/mysql-schema.sql" 2>/dev/null
  done
  render "$ROOT/bench/schema/mysql-seed.sql.tpl" "$ORDERS" "$CUSTOMERS" \
    | docker exec -i "$PROD" "$CLIENT" -uroot -ppr shop 2>/dev/null
  chunks=$(( (ORDERS + 999999) / 1000000 )); [ "$chunks" -lt 1 ] && chunks=1
  per=$(( ORDERS / chunks ))
  for i in $(seq 0 $(( chunks - 1 ))); do
    render "$ROOT/bench/schema/mysql-seed-orders.sql.tpl" "$ORDERS" "$CUSTOMERS" \
      | sed -e "s/__OFF__/$(( i * per ))/" -e "s/a.n <= 200)/a.n <= $(( (per + 999) / 1000 )))/" \
      | sed -e "s/FROM seq a, seq b)/FROM seq a, seq b WHERE a.n <= $(( (per + 999) / 1000 )))/" \
      | docker exec -i "$PROD" "$CLIENT" -uroot -ppr shop 2>/dev/null
  done
  # A tuned production has histograms; without them the shadow and production
  # agree only because both fall back to the same 1/3 guess.
  docker exec "$PROD" "$CLIENT" -uroot -ppr shop \
    -e "ANALYZE TABLE orders, customers; ANALYZE TABLE orders UPDATE HISTOGRAM ON total_cents WITH 254 BUCKETS;" >/dev/null 2>&1
  [ "$ENGINE" = mariadb ] && docker exec "$PROD" "$CLIENT" -uroot -ppr shop \
    -e "ANALYZE TABLE orders, customers PERSISTENT FOR ALL;" >/dev/null 2>&1
  docker exec "$SHADOW" "$CLIENT" -uroot -ppr shop -e "DROP TABLE IF EXISTS seq;" >/dev/null 2>&1
  rows=$(docker exec "$SHADOW" "$CLIENT" -uroot -ppr -N -B -e "SELECT count(*) FROM shop.orders;" 2>/dev/null)
fi

[ "$rows" = "0" ] || fail "the shadow is meant to hold zero rows, it holds $rows"
pass "shadow holds 0 rows"

say "doctor"
"$BIN" doctor --url "$SHADOW_URL" || fail "doctor reported a required check as failing"
pass "doctor"

say "export from production"
"$BIN" export --url "$PROD_URL" --out "$WORK/stats.json" \
  --keep-values "$([ "$ENGINE" = postgres ] && echo public.orders.status || echo shop.orders.status)" \
  || fail "export"
bytes=$(wc -c < "$WORK/stats.json")
pass "exported $bytes bytes of statistics"
grep -q '"format": "phantomrows/v1"' "$WORK/stats.json" || fail "the export is not a v1 document"

say "inject into the empty shadow"
"$BIN" inject --url "$SHADOW_URL" --stats "$WORK/stats.json" || fail "inject"

say "do the shadow's plans match production's?"
"$BIN" baseline --url "$PROD_URL" --queries "$QUERIES" --out "$WORK/prod.json" || fail "baseline"
"$BIN" check --url "$SHADOW_URL" --queries "$QUERIES" --baseline "$WORK/prod.json" \
  --fail-on none --format json > "$WORK/fidelity.json" || fail "check"

python3 - "$WORK/fidelity.json" "$ENGINE" <<'PY'
import json, sys
report = json.load(open(sys.argv[1]))
engine = sys.argv[2]
total = report["queries_checked"]
mismatch = [f["query"] for f in report["findings"] if f["rule"] == "plan-shape-changed"]
skipped = [f["query"] for f in report["findings"] if f["rule"] == "not-evaluable"]
comparable = total - len(skipped)
matched = comparable - len(mismatch)
print(f"  {matched}/{comparable} comparable plan shapes match production "
      f"({len(skipped)} not evaluable on this engine)")
for q in mismatch:
    print(f"    mismatch: {q}")
# The thresholds are the ones in bench/README.md, written before the first
# measurement. PostgreSQL carries the project; the MySQL family is scoped.
floor = {"postgres": 10, "mysql": 7, "mariadb": 6}[engine]
if matched < floor:
    sys.exit(f"FAIL only {matched} of {comparable} shapes matched, the floor is {floor}")
PY
[ $? -eq 0 ] || fail "plan fidelity below the documented floor"
pass "plan fidelity"

say "does the gate catch a regression?"
"$BIN" baseline --url "$SHADOW_URL" --queries "$QUERIES" --out "$WORK/main.json" >/dev/null || fail "baseline"
if [ "$ENGINE" = postgres ]; then
  docker exec "$PROD"   psql -U postgres -d shop -q -c "DROP INDEX orders_status_idx;"
  docker exec "$SHADOW" psql -U postgres -d shop -q -c "DROP INDEX orders_status_idx;"
else
  docker exec "$PROD"   "$CLIENT" -uroot -ppr shop -e "DROP INDEX orders_status_idx ON orders;" 2>/dev/null
  docker exec "$SHADOW" "$CLIENT" -uroot -ppr shop -e "DROP INDEX orders_status_idx ON orders;" 2>/dev/null
fi
# Statistics still describe the dropped index; injecting must skip it, not abort.
"$BIN" inject --url "$SHADOW_URL" --stats "$WORK/stats.json" | tee "$WORK/inject.log"
grep -q "skipped 1" "$WORK/inject.log" || fail "injection should skip the relation the PR dropped"
"$BIN" check --url "$SHADOW_URL" --queries "$QUERIES" --baseline "$WORK/main.json" --format json \
  > "$WORK/regression.json"
code=$?
[ "$code" -eq 1 ] || fail "the gate exited $code after an index was dropped; expected 1"
python3 -c "
import json,sys
r=json.load(open('$WORK/regression.json'))
errs=[f for f in r['findings'] if f['severity']=='error']
rules={f['rule'] for f in errs}
print('  blocking findings:', len(errs), sorted(rules))
assert errs, 'dropping an index produced no blocking finding'
" || fail "the dropped index was not reported"
pass "the gate blocks a dropped index"

say "and stays quiet once it is restored"
if [ "$ENGINE" = postgres ]; then
  docker exec "$SHADOW" psql -U postgres -d shop -q -c "CREATE INDEX orders_status_idx ON orders (status);"
else
  docker exec "$SHADOW" "$CLIENT" -uroot -ppr shop -e "CREATE INDEX orders_status_idx ON orders (status);" 2>/dev/null
fi
"$BIN" inject --url "$SHADOW_URL" --stats "$WORK/stats.json" >/dev/null
"$BIN" check --url "$SHADOW_URL" --queries "$QUERIES" --baseline "$WORK/main.json" >/dev/null
[ $? -eq 0 ] || fail "the gate still fails after the index was restored"
pass "clean run exits 0"

printf '\n\033[32m%s integration test passed\033[0m\n' "$ENGINE"
