#!/usr/bin/env bash
# Walks the full flow and ends with a blocked merge.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
BIN=${BIN:-$ROOT/target/release/phantomrows}
ORDERS=${ORDERS:-500000}
exec env ORDERS="$ORDERS" BIN="$BIN" "$ROOT/scripts/integration-test.sh" postgres
