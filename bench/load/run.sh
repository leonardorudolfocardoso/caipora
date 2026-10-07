#!/usr/bin/env bash
# One load scenario run. Usage: bench/load/run.sh <scenario> <run-id>
# Scenarios:
#   baseline  healthy traffic only
#   mixed     healthy traffic plus slow `sleep` calls that clients wait for
# Raw output goes to bench/load/results/<scenario>-<run-id>/ (ignored by Git).
# Runs on macOS (from a checkout) and on Linux inside the bench container; set
# NO_BUILD=1 BIN_DIR=/usr/local/bin RESULTS_DIR=<dir> GIT_REV=<rev> there.
# With EXTERNAL=1 the gateway and servers are already running as separate
# services (bench/container/compose.yaml, via run-compose.sh): this script then
# only finds the gateway process, waits for the ports and drives the load.
set -euo pipefail

SCENARIO=${1:?usage: run.sh <scenario> <run-id>}
RUN_ID=${2:?usage: run.sh <scenario> <run-id>}

# Parameters. Override from the environment for a quick check, e.g.
# DURATION=5 WARMUP=2 bench/load/run.sh baseline smoke
HEALTHY_RATE=${HEALTHY_RATE:-200}   # requests/s of `add`
CONNECTIONS=${CONNECTIONS:-10}
WARMUP=${WARMUP:-5}                 # seconds, discarded
DURATION=${DURATION:-30}            # seconds, measured

# Mixed scenario only. The slow load starts SLOW_LEAD seconds before the
# healthy measurement so slow calls are already piled up when it begins.
SLOW_RATE=${SLOW_RATE:-10}                 # requests/s of `sleep`
SLOW_MS=${SLOW_MS:-5000}                   # sleep duration per call
SLOW_CONNECTIONS=${SLOW_CONNECTIONS:-100}  # must exceed SLOW_RATE * SLOW_MS / 1000
SLOW_LEAD=${SLOW_LEAD:-5}                  # seconds

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
RESULTS_DIR=${RESULTS_DIR:-$ROOT/bench/load/results}
OUT="$RESULTS_DIR/$SCENARIO-$RUN_ID"
GATEWAY=http://127.0.0.1:8080/mcp
LINUX=0; [ "$(uname)" = Linux ] && LINUX=1
NO_BUILD=${NO_BUILD:-0}
EXTERNAL=${EXTERNAL:-0}
BIN_DIR=${BIN_DIR:-$ROOT/target/release}      # gateway binary
EXAMPLES_DIR=${EXAMPLES_DIR:-$BIN_DIR/examples}  # upstream server binaries


listening() { # is anything listening on port $1?
  if [ "$LINUX" -eq 1 ]; then
    ss -Hltn "sport = :$1" | grep -q .
  else
    lsof -nP -iTCP:"$1" -sTCP:LISTEN >/dev/null 2>&1
  fi
}

case "$SCENARIO" in
  baseline) MIXED=0 ;;
  mixed) MIXED=1 ;;
  *) echo "unknown scenario: $SCENARIO" >&2; exit 1 ;;
esac

if [ "$EXTERNAL" != 1 ]; then
  for port in 8000 8001 8002 8080; do
    if listening "$port"; then
      echo "port $port is already in use; stop whatever is listening first" >&2
      exit 1
    fi
  done
fi

cd "$ROOT"
if [ "$NO_BUILD" != 1 ] && [ "$EXTERNAL" != 1 ]; then
  cargo build --release --offline --examples
  cargo build --release --offline
fi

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
  if [ -n "${GIT_REV:-}" ]; then
    echo "commit: $GIT_REV"
  else
    echo "commit: $(git rev-parse HEAD)"
    echo "dirty: $(git status --porcelain | wc -l | tr -d ' ') changed files"
  fi
  command -v rustc >/dev/null && echo "rustc: $(rustc --version)"
  echo "oha: $(oha --version)"
  if [ "$LINUX" -eq 1 ]; then
    echo "machine: $(uname -sr), $(nproc) cpus visible, $(( $(awk '/MemTotal/{print $2}' /proc/meminfo) / 1048576 )) GB visible"
    label="cgroup"; [ "$EXTERNAL" -eq 1 ] && label="runner cgroup"
    echo "$label cpu.max: $(cat /sys/fs/cgroup/cpu.max 2>/dev/null || echo n/a)"
    echo "$label memory.max: $(cat /sys/fs/cgroup/memory.max 2>/dev/null || echo n/a)"
    echo "ip_local_port_range: $(cat /proc/sys/net/ipv4/ip_local_port_range)"
    echo "tcp_tw_reuse: $(cat /proc/sys/net/ipv4/tcp_tw_reuse)"
    echo "tcp_fin_timeout: $(cat /proc/sys/net/ipv4/tcp_fin_timeout)"
    echo "nofile: $(ulimit -n)"
  else
    echo "machine: $(sysctl -n machdep.cpu.brand_string), $(sysctl -n hw.ncpu) cores, $(( $(sysctl -n hw.memsize) / 1073741824 )) GB"
    echo "power: $(pmset -g batt | head -1)"
  fi
  echo "healthy_rate: $HEALTHY_RATE/s"
  echo "connections: $CONNECTIONS"
  echo "warmup: ${WARMUP}s"
  echo "duration: ${DURATION}s"
  if [ "$MIXED" -eq 1 ]; then
    echo "slow_rate: $SLOW_RATE/s"
    echo "slow_ms: $SLOW_MS"
    echo "slow_connections: $SLOW_CONNECTIONS"
    echo "slow_lead: ${SLOW_LEAD}s"
  fi
} > "$OUT/meta.txt"

if [ "$EXTERNAL" -eq 1 ]; then
  # Shared process namespace: the gateway is visible under /proc.
  GATEWAY_PID=
  for _ in $(seq 1 50); do
    for d in /proc/[0-9]*; do
      if [ "$(cat "$d/comm" 2>/dev/null)" = caipora ]; then GATEWAY_PID=${d#/proc/}; break; fi
    done
    [ -n "$GATEWAY_PID" ] && break
    sleep 0.1
  done
  [ -n "$GATEWAY_PID" ] || { echo "gateway process not visible; is the runner in its process namespace?" >&2; exit 1; }
else
  for server in wire-capture-server fast-server unstable-server; do
    "$EXAMPLES_DIR/$server" > "$OUT/$server.log" 2>&1 &
    PIDS+=($!)
  done
  "$BIN_DIR/caipora" > "$OUT/gateway.log" 2>&1 &
  GATEWAY_PID=$!
  PIDS+=($GATEWAY_PID)
fi

for _ in $(seq 1 50); do
  up=0
  for port in 8000 8001 8002 8080; do
    listening "$port" && up=$((up + 1))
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

# Slow clients: `sleep` routed to unstable-server, each waiting for its reply.
SLOW_BODY='{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"sleep","arguments":{"ms":'"$SLOW_MS"'},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/clientInfo":{"name":"oha","version":"0.1.0"}}}}'

slow_oha() { # $1 = duration in seconds, remaining args passed to oha
  local secs=$1; shift
  oha --no-tui -q "$SLOW_RATE" -z "${secs}s" -c "$SLOW_CONNECTIONS" -w --latency-correction \
    -m POST -T application/json \
    -H 'Accept: application/json, text/event-stream' \
    -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: sleep' \
    -d "$SLOW_BODY" "$@" "$GATEWAY"
}

echo "warm-up (${WARMUP}s, discarded)"
healthy_oha "$WARMUP" --output-format quiet 2>/dev/null

# Established gateway connections involving a port. The gateway opens one
# upstream connection per request, so gateway_to_* approximates in-flight
# requests to that upstream; clients_to_gateway also counts the load
# generator's idle keep-alive connections.
# On Linux every connection is on loopback inside one namespace, so count the
# gateway's own end: server-side sockets (sport 8080) for clients, client-side
# sockets (dport) for upstreams.
conns_on_port() {
  if [ "$LINUX" -eq 1 ]; then
    if [ "$1" = 8080 ]; then q="sport = :8080"; else q="dport = :$1"; fi
    ss -Htn state established "( $q )" | wc -l | tr -d ' '
  else
    lsof -nP -p "$GATEWAY_PID" -a -iTCP:"$1" -sTCP:ESTABLISHED 2>/dev/null | tail -n +2 | wc -l | tr -d ' '
  fi
}

gateway_rss_kb() {
  if [ "$LINUX" -eq 1 ]; then
    awk '/VmRSS/{print $2}' "/proc/$GATEWAY_PID/status"
  else
    ps -o rss= -p "$GATEWAY_PID" | tr -d ' '
  fi
}

# CPU (Linux only): gateway and oha as % of one core (can exceed 100), and the
# whole machine as % of all CPUs, from /proc deltas between samples.
HZ=$(getconf CLK_TCK 2>/dev/null || echo 100)
proc_ticks() { # utime+stime of pid $1, in clock ticks
  awk '{sub(/^.*\) /, ""); print $12 + $13}' "/proc/$1/stat" 2>/dev/null || echo 0
}
oha_ticks() { # summed over every oha process
  local t=0 d
  for d in /proc/[0-9]*; do
    if [ "$(cat "$d/comm" 2>/dev/null)" = oha ]; then t=$((t + $(proc_ticks "${d#/proc/}"))); fi
  done
  echo "$t"
}
sys_ticks() { # "busy total" in clock ticks across all CPUs
  awk '/^cpu /{b=$2+$3+$4+$7+$8+$9; print b, b+$5+$6}' /proc/stat
}

# Once a second: gateway resident memory (KB) and connections by peer.
if [ "$LINUX" -eq 1 ]; then
  echo "epoch_s,gateway_rss_kb,clients_to_gateway,gateway_to_fast,gateway_to_unstable,gateway_cpu_pct,oha_cpu_pct,system_cpu_pct" > "$OUT/samples.csv"
else
  echo "epoch_s,gateway_rss_kb,clients_to_gateway,gateway_to_fast,gateway_to_unstable" > "$OUT/samples.csv"
fi
(
  if [ "$LINUX" -eq 1 ]; then
    pg=$(proc_ticks "$GATEWAY_PID"); po=$(oha_ticks); read -r pb pt <<< "$(sys_ticks)"; pn=$EPOCHREALTIME
  fi
  while true; do
    rss=$(gateway_rss_kb)
    row="$(date +%s),$rss,$(conns_on_port 8080),$(conns_on_port 8001),$(conns_on_port 8002)"
    if [ "$LINUX" -eq 1 ]; then
      g=$(proc_ticks "$GATEWAY_PID"); o=$(oha_ticks); read -r b t <<< "$(sys_ticks)"; now=$EPOCHREALTIME
      row="$row$(awk -v dg=$((g - pg)) -v dop=$((o - po)) -v db=$((b - pb)) -v dtt=$((t - pt)) \
        -v dt="$(awk -v a="$now" -v b="$pn" 'BEGIN{print a - b}')" -v hz="$HZ" \
        'BEGIN{ if (dt < 0.2 || dtt == 0) printf ",,,"; else printf ",%.0f,%.0f,%.0f", dg/hz/dt*100, dop/hz/dt*100, db/dtt*100 }')"
      pg=$g; po=$o; pb=$b; pt=$t; pn=$now
    fi
    echo "$row" >> "$OUT/samples.csv"
    sleep 1
  done
) &
SAMPLER_PID=$!
disown "$SAMPLER_PID"  # keeps bash from printing "Terminated" when we kill it
PIDS+=($SAMPLER_PID)

# Epoch-second markers, to line samples.csv up with the phases of the run.
event() { echo "$1 $(date +%s)" >> "$OUT/events.txt"; }

if [ "$MIXED" -eq 1 ]; then
  echo "slow load starts; ${SLOW_LEAD}s lead before measuring"
  event slow_start
  # -w makes oha wait for in-flight calls at the end, so the slow run outlives
  # the healthy one by up to SLOW_MS; we wait for it below.
  slow_oha "$((SLOW_LEAD + DURATION))" --output-format json -o "$OUT/slow.json" 2>/dev/null &
  SLOW_PID=$!
  PIDS+=($SLOW_PID)
  sleep "$SLOW_LEAD"
fi

echo "measuring (${DURATION}s)"
event healthy_start
healthy_oha "$DURATION" --output-format json -o "$OUT/healthy.json" 2>/dev/null
event healthy_end

kill "$SAMPLER_PID" 2>/dev/null || true
if [ "$MIXED" -eq 1 ]; then
  echo "waiting for in-flight slow calls to finish"
  wait "$SLOW_PID"
fi
echo "done: $OUT"
