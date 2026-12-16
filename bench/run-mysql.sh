#!/usr/bin/env bash
# Plan-shape comparison for MySQL / MariaDB.  SHADOW_SETUP is the session SQL
# the shadow runs first; it is how the two shadow configurations in RESULTS.md
# are produced.
set -uo pipefail
PROD=${PROD:-pr-prod-mysql}
SHADOW=${SHADOW:-pr-shadow-mysql}
DB=${DB:-shop}
SHADOW_SETUP=${SHADOW_SETUP:-}
# mariadb:11.4 no longer ships a "mysql" binary, only "mariadb".
CLIENT=${CLIENT:-mysql}
PROD_SETUP=${PROD_SETUP:-}
HERE=$(cd "$(dirname "$0")" && pwd)

explain() { # container, setup-sql, query-file
  docker exec -i "$1" "$CLIENT" -uroot -ppr -N -B --raw "$DB" 2>/dev/null <<SQL
$2
EXPLAIN FORMAT=JSON $(cat "$3")
SQL
}

pass=0; total=0
printf '| query | category | prod | shadow | M1 | prod rows | shadow rows | M2 |\n'
printf '|---|---|---|---|:--:|--:|--:|:--:|\n'
for q in "$HERE"/queries/mysql/q*.sql; do
  name=$(basename "$q" .sql); cat=${name#q??-}
  p=$(explain "$PROD"   "$PROD_SETUP"   "$q" | python3 "$HERE/shape.py" mysql)
  s=$(explain "$SHADOW" "$SHADOW_SETUP" "$q" | python3 "$HERE/shape.py" mysql)
  ps=$(jq -r .shape <<<"$p"); ss=$(jq -r .shape <<<"$s")
  pr=$(jq -r .rows <<<"$p"); sr=$(jq -r .rows <<<"$s")
  total=$((total+1))
  # An empty shape means the harness failed to parse a plan.  Never let that
  # count as a match: two empty strings are equal and would score a free PASS.
  if [ -z "$ps" ] || [ -z "$ss" ]; then
    m1='HARNESS-ERROR'
  elif [ "$ps" = "$ss" ]; then m1='PASS'; pass=$((pass+1)); else m1='FAIL'; fi
  m2=$(python3 -c "
import math
a,b=float('$pr'),float('$sr')
print('PASS' if (a==b) or (a>0 and b>0 and abs(math.log10(b/a))<=0.3) else 'FAIL')")
  one() { tr '\n' ';' <<<"$1" | sed 's/;$//; s/|/\\|/g'; }
  printf '| %s | %s | `%s` | `%s` | %s | %s | %s | %s |\n' \
    "$name" "$cat" "$(one "$ps")" "$(one "$ss")" "$m1" "$pr" "$sr" "$m2"
  { echo "### $name"; echo '--- prod'; echo "$ps"; echo '--- shadow'; echo "$ss"; echo; } >> "/tmp/pr-${SHADOW}-shapes.txt"
done
printf '\n**M1 plan shape match: %d/%d**\n' "$pass" "$total"
