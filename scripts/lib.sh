#!/usr/bin/env bash
# Shared helpers for the integration scripts.
set -uo pipefail

# Three years of orders, whatever the row count, so the date literals in
# bench/queries stay valid at every scale.
SPAN_SECONDS=95000000

say() { printf '\n\033[1m== %s\033[0m\n' "$*"; }
fail() { printf '\033[31mFAIL\033[0m %s\n' "$*" >&2; exit 1; }
pass() { printf '\033[32mok\033[0m   %s\n' "$*"; }

wait_for() { # description, attempts, command...
  local what=$1 tries=$2; shift 2
  for _ in $(seq 1 "$tries"); do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 2
  done
  fail "$what did not become ready"
}

# Substitute the dataset parameters into a template.
render() { # template, orders, customers
  local tpl=$1 orders=$2 customers=$3
  local seconds=$(( SPAN_SECONDS / orders ))
  [ "$seconds" -lt 1 ] && seconds=1
  local customer_seconds=$(( SPAN_SECONDS / customers ))
  sed -e "s/__ORDERS__/$orders/g" \
      -e "s/__CUSTOMERS__/$customers/g" \
      -e "s/__SECONDS__/$seconds/g" \
      -e "s/__CUSTOMER_SECONDS__/$customer_seconds/g" \
      -e "s/__CUSTOMER_BLOCKS__/$(( (customers + 999) / 1000 ))/g" \
      "$tpl"
}
