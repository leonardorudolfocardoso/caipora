#!/usr/bin/env bash
# One load scenario run. Usage: bench/load/run.sh <scenario> <run-id>
# Scenarios: baseline (healthy traffic only).
# Raw output goes to bench/load/results/<scenario>-<run-id>/ (ignored by Git).
set -euo pipefail

SCENARIO=${1:?usage: run.sh <scenario> <run-id>}
RUN_ID=${2:?usage: run.sh <scenario> <run-id>}

# Parameters. Override from the environment for a quick check, e.g.
# DURATION=5 WARMUP=2 bench/load/run.sh baseline smoke
HEALTHY_RATE=${HEALTHY_RATE:-200}   # requests/s of `add`
CONNECTIONS=${CONNECTIONS:-10}
WARMUP=${WARMUP:-5}                 # seconds, discarded
DURATION=${DURATION:-30}            # seconds, measured

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
OUT="$ROOT/bench/load/results/$SCENARIO-$RUN_ID"
GATEWAY=http://127.0.0.1:8080/mcp

case "$SCENARIO" in
  baseline) ;;
  *) echo "unknown scenario: $SCENARIO" >&2; exit 1 ;;
esac

for port in 8000 8001 8002 8080; do
  if lsof -nP -iTCP:$port -sTCP:LISTEN >/dev/null 2>&1; then
    echo "port $port is already in use; stop whatever is listening first" >&2
    exit 1
  fi
done

cd "$ROOT"
cargo build --release --offline --examples
cargo build --release --offline

mkdir -p "$OUT"

PIDS=()
cleanup() {
  for pid in "${PIDS[@]:-}"; do
    [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  done
  wait 2>/dev/null || true
}
trap cleanup EXIT

{
  echo "scenario: $SCENARIO"
  echo "run: $RUN_ID"
  echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "commit: $(git rev-parse HEAD)"
  echo "dirty: $(git status --porcelain | wc -l | tr -d ' ') changed files"
  echo "rustc: $(rustc --version)"
  echo "oha: $(oha --version)"
  echo "machine: $(sysctl -n machdep.cpu.brand_string), $(sysctl -n hw.ncpu) cores, $(( $(sysctl -n hw.memsize) / 1073741824 )) GB"
  echo "power: $(pmset -g batt | head -1)"
  echo "healthy_rate: $HEALTHY_RATE/s"
  echo "connections: $CONNECTIONS"
  echo "warmup: ${WARMUP}s"
  echo "duration: ${DURATION}s"
} > "$OUT/meta.txt"

for server in wire-capture-server fast-server unstable-server; do
  target/release/examples/$server > "$OUT/$server.log" 2>&1 &
  PIDS+=($!)
done
target/release/caipora > "$OUT/gateway.log" 2>&1 &
GATEWAY_PID=$!
PIDS+=($GATEWAY_PID)

for _ in $(seq 1 50); do
  up=0
  for port in 8000 8001 8002 8080; do
    lsof -nP -iTCP:$port -sTCP:LISTEN >/dev/null 2>&1 && up=$((up + 1))
  done
  [ "$up" -eq 4 ] && break
  sleep 0.1
done
[ "$up" -eq 4 ] || { echo "servers did not start" >&2; exit 1; }

# The request each healthy client sends: `add` routed to fast-server.
ADD_BODY='{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"add","arguments":{"a":5,"b":7},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"oha","version":"0.1.0"}}}}'

healthy_oha() { # $1 = duration in seconds, remaining args passed to oha
  local secs=$1; shift
  oha --no-tui -q "$HEALTHY_RATE" -z "${secs}s" -c "$CONNECTIONS" -w --latency-correction \
    -m POST -T application/json \
    -H 'Accept: application/json, text/event-stream' \
    -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: add' \
    -d "$ADD_BODY" "$@" "$GATEWAY"
}

echo "warm-up (${WARMUP}s, discarded)"
healthy_oha "$WARMUP" --output-format quiet 2>/dev/null

# Once a second: gateway resident memory (KB) and established connections.
echo "epoch_s,gateway_rss_kb,gateway_established_conns" > "$OUT/samples.csv"
(
  while true; do
    rss=$(ps -o rss= -p "$GATEWAY_PID" | tr -d ' ')
    conns=$(lsof -nP -p "$GATEWAY_PID" -a -iTCP -sTCP:ESTABLISHED 2>/dev/null | tail -n +2 | wc -l | tr -d ' ')
    echo "$(date +%s),$rss,$conns" >> "$OUT/samples.csv"
    sleep 1
  done
) &
SAMPLER_PID=$!
PIDS+=($SAMPLER_PID)

echo "measuring (${DURATION}s)"
healthy_oha "$DURATION" --output-format json -o "$OUT/healthy.json" 2>/dev/null

kill "$SAMPLER_PID" 2>/dev/null || true
echo "done: $OUT"
