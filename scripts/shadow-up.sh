#!/usr/bin/env bash
#
# Bring up a production database and an empty shadow carrying its statistics,
# and leave them running. Used by the self-guarding workflow; the integration
# test manages its own containers.
#
# Prints the shadow URL on the last line.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/.." && pwd)
. "$HERE/lib.sh"

ORDERS=${ORDERS:-500000}
CUSTOMERS=${CUSTOMERS:-20000}
BIN=${BIN:-$ROOT/target/release/phantomrows}
STATS=${STATS:-/tmp/phantomrows-stats.json}

docker rm -f pr-guard-prod pr-guard-shadow >/dev/null 2>&1 || true
docker run -d --name pr-guard-prod   -e POSTGRES_PASSWORD=pr -e POSTGRES_DB=shop -p 55632:5432 postgres:18 >/dev/null
docker run -d --name pr-guard-shadow -e POSTGRES_PASSWORD=pr -e POSTGRES_DB=shop -p 55633:5432 phantomrows/shadow-postgres:18 >/dev/null
wait_for "production"   60 docker exec pr-guard-prod   pg_isready -U postgres -d shop
wait_for "shadow"       60 docker exec pr-guard-shadow pg_isready -U postgres -d shop

docker exec -i pr-guard-prod psql -U postgres -d shop -q < "$ROOT/bench/schema/pg-schema.sql"
render "$ROOT/bench/schema/pg-seed.sql.tpl" "$ORDERS" "$CUSTOMERS" \
  | docker exec -i pr-guard-prod psql -U postgres -d shop -q
docker exec pr-guard-prod psql -U postgres -d shop -q -c "VACUUM (ANALYZE) orders, customers;"
docker exec -i pr-guard-shadow psql -U postgres -d shop -q < "$ROOT/bench/schema/pg-schema.sql"

"$BIN" export --url "postgres://postgres:pr@127.0.0.1:55632/shop" --out "$STATS" \
  --keep-values public.orders.status >&2
"$BIN" inject --url "postgres://postgres:pr@127.0.0.1:55633/shop" --stats "$STATS" >&2

echo "postgres://postgres:pr@127.0.0.1:55633/shop"
