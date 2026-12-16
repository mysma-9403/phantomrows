#!/usr/bin/env bash
# Compare plan shapes between a production database and a zero-row shadow
# that has production's statistics injected.  See README.md for the criteria.
set -uo pipefail
PROD=${PROD:-pr-prod-pg}
SHADOW=${SHADOW:-pr-shadow-pg}
DB=${DB:-shop}
HERE=$(cd "$(dirname "$0")" && pwd)

explain() { # container, extra-sql, query-file
  docker exec -i "$1" psql -U postgres -d "$DB" -Atq <<SQL
$2
EXPLAIN (FORMAT JSON) $(cat "$3")
SQL
}

pass=0; total=0
printf '| query | category | prod | shadow (hook on) | M1 shape | M2 rows | shadow (hook off) |\n'
printf '|---|---|---|---|:--:|:--:|---|\n'
for q in "$HERE"/queries/pg/q*.sql; do
  name=$(basename "$q" .sql); cat=${name#q??-}
  p=$(explain "$PROD"  ''                             "$q" | python3 "$HERE/shape.py" pg)
  s=$(explain "$SHADOW" ''                            "$q" | python3 "$HERE/shape.py" pg)
  o=$(explain "$SHADOW" 'SET phantomrows.enabled=off;' "$q" | python3 "$HERE/shape.py" pg)
  ps=$(jq -r .shape <<<"$p"); ss=$(jq -r .shape <<<"$s"); os=$(jq -r .shape <<<"$o")
  pr=$(jq -r .rows  <<<"$p"); sr=$(jq -r .rows  <<<"$s")
  total=$((total+1))
  if [ -z "$ps" ] || [ -z "$ss" ]; then
    m1='HARNESS-ERROR'
  elif [ "$ps" = "$ss" ]; then m1='PASS'; pass=$((pass+1)); else m1='FAIL'; fi
  m2=$(python3 -c "
import math,sys
a,b=float('$pr'),float('$sr')
print('PASS' if a>0 and b>0 and abs(math.log10(b/a))<=0.3 else ('PASS' if a==b else 'FAIL'))")
  one() { head -1 <<<"$1" | sed 's/|/\\|/g'; }
  printf '| %s | %s | `%s` | `%s` | %s | %s | `%s` |\n' \
    "$name" "$cat" "$(one "$ps")" "$(one "$ss")" "$m1" "$m2" "$(one "$os")"
  { echo "### $name"; echo '--- prod'; echo "$ps"; echo '--- shadow hook=on'; echo "$ss"; echo '--- shadow hook=off'; echo "$os"; echo; } >> /tmp/pr-pg-shapes.txt
done
printf '\n**M1 plan shape match: %d/%d**\n' "$pass" "$total"
