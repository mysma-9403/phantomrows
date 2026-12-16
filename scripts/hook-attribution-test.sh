#!/usr/bin/env bash
#
# The planner hook has to change plans, not merely load. pgshape documented a
# hook-ordering failure that was silent, so "the module is present" is not
# evidence. This compares the same injected statistics with the hook on and
# off and fails if they agree.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/.." && pwd)
. "$HERE/lib.sh"

C=pr-hook-test
trap 'docker rm -f $C >/dev/null 2>&1' EXIT
docker rm -f $C >/dev/null 2>&1
docker run -d --name $C -e POSTGRES_PASSWORD=pr -e POSTGRES_DB=shop \
  phantomrows/shadow-postgres:18 >/dev/null
wait_for "shadow postgres" 60 docker exec $C pg_isready -U postgres -d shop

say "the module must expose its GUC"
loaded=$(docker exec $C psql -U postgres -d shop -At -c "SELECT current_setting('phantomrows.enabled', true);")
[ "$loaded" = "on" ] || fail "phantomrows.enabled is '$loaded'; the module did not load"
pass "phantomrows.enabled = on"

say "autovacuum must be off, or an autoanalyze erases the injected statistics"
av=$(docker exec $C psql -U postgres -d shop -At -c "SHOW autovacuum;")
[ "$av" = "off" ] || fail "autovacuum is $av"
pass "autovacuum = off"

say "inject a production-sized relation into an empty table"
docker exec $C psql -U postgres -d shop -q -c "
  CREATE TABLE orders (id bigint, status text);
  CREATE INDEX orders_status_idx ON orders (status);
  SELECT pg_catalog.pg_restore_relation_stats(
    'schemaname','public','relname','orders',
    'relpages', 47170::integer, 'reltuples', 4999989::real,
    'relallvisible', 47170::integer);
  SELECT pg_catalog.pg_restore_relation_stats(
    'schemaname','public','relname','orders_status_idx',
    'relpages', 3966::integer, 'reltuples', 4999989::real,
    'relallvisible', 0::integer);"

# PGOPTIONS sets the GUC at connection time, so psql prints the plan and
# nothing else; a SET statement would put "SET" in front of the JSON.
read_rows() { # pgoptions
  docker exec -e PGOPTIONS="$1" $C psql -U postgres -d shop -At \
    -c "EXPLAIN (FORMAT JSON) SELECT count(*) FROM orders;" | python3 -c "
import json, sys
plan = json.load(sys.stdin)[0]['Plan']
def leaf(n):
    return leaf(n['Plans'][0]) if n.get('Plans') else n
print(int(leaf(plan)['Plan Rows']))
"
}

on=$(read_rows "-c phantomrows.enabled=on")
off=$(read_rows "-c phantomrows.enabled=off")
echo "  hook on:  $on estimated rows"
echo "  hook off: $off estimated rows"

[ "$on" -gt 1000000 ] || fail "with the hook on the planner estimated $on rows, not millions"
[ "$off" -le 1 ]      || fail "with the hook off the planner estimated $off rows; expected the empty-file estimate"
[ "$on" != "$off" ]   || fail "the hook made no difference, so it is not firing"
pass "the hook is what makes the planner believe the catalog"
