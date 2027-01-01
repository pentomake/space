set -uo pipefail
ROOT="${SPACE_ROOT:-$(cd "$(dirname "$0")/../.." && pwd)}"
BINARY="$1"
OUT="$2"
ATTEMPTS="${FIXTURE_ATTEMPTS:-3}"
ATTEMPT_TIMEOUT="${FIXTURE_ATTEMPT_TIMEOUT:-70}"

run_with_timeout() {
  local secs=$1; shift
  "$@" &
  local pid=$!
  ( sleep "$secs"; kill -TERM "$pid" 2>/dev/null; sleep 3; kill -KILL "$pid" 2>/dev/null ) &
  local watchdog=$!
  wait "$pid"; local rc=$?
  kill "$watchdog" 2>/dev/null; wait "$watchdog" 2>/dev/null
  return $rc
}

for attempt in $(seq 1 "$ATTEMPTS"); do
  rm -rf "$OUT"; mkdir -p "$OUT"
  echo "=== $(basename "$BINARY") attempt $attempt/$ATTEMPTS ==="
  if run_with_timeout "$ATTEMPT_TIMEOUT" bash "$ROOT/scripts/run-macos-browser-fixture.sh" "$BINARY" "$OUT" && test -f "$OUT/result.txt"; then
    echo "$(basename "$BINARY") passed on attempt $attempt"
    [ "$attempt" -gt 1 ] && echo "::warning::$(basename "$BINARY") needed $attempt attempts (flaky on this runner)"
    exit 0
  fi
  echo "::warning::$(basename "$BINARY") attempt $attempt failed"

  lsof -nP -iTCP:7331 -sTCP:LISTEN || true
  mkdir -p "$OUT.failed-$attempt"
  cp -R "$OUT"/. "$OUT.failed-$attempt"/ 2>/dev/null || true
  pkill -f 'vite/bin/vite.js' 2>/dev/null || true
  pkill -f 'node api.js' 2>/dev/null || true
  pkill -f 'Fixture.app/Contents/MacOS/fixture' 2>/dev/null || true
  sleep 2
done
echo "$(basename "$BINARY") failed after $ATTEMPTS attempts"
exit 1
