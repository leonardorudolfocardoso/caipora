#!/usr/bin/env bash
# One load run against the multi-service layout (compose.yaml): fresh services,
# load driven from the runner container, logs and per-service cgroup counters
# collected, services removed. Usage:
#   bench/container/run-compose.sh <scenario> <run-id>
# Takes the same parameter variables as bench/load/run.sh (HEALTHY_RATE,
# DURATION, SLOW_RATE, ...). Caps for the gateway alone: GATEWAY_CPUS=2
# GATEWAY_MEM=512m. Optional per-upstream concurrency limits:
# CAIPORA_LIMIT_WIRE_CAPTURE, CAIPORA_LIMIT_FAST, CAIPORA_LIMIT_UNSTABLE.
# GIT_REV defaults to the image's revision label.
set -euo pipefail

SCENARIO=${1:?usage: run-compose.sh <scenario> <run-id>}
RUN_ID=${2:?usage: run-compose.sh <scenario> <run-id>}

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
DIR="$ROOT/bench/load/results/$SCENARIO-$RUN_ID"
c() { docker compose -f "$HERE/compose.yaml" "$@"; }

IMAGE=${BENCH_IMAGE:-caipora-bench:fixed}
# Inspect by image ID: `docker image inspect <tag>` fails intermittently here.
IMAGE_ID=$(docker images -q "$IMAGE" | head -1)
GIT_REV=${GIT_REV:-$(docker image inspect "$IMAGE_ID" --format '{{index .Config.Labels "caipora.git-rev"}}' 2>/dev/null || true)}
GIT_REV=${GIT_REV:-unknown}

# Forward only the parameters that are set.
ENV_ARGS=(-e EXTERNAL=1 -e RESULTS_DIR=/bench/results -e "GIT_REV=$GIT_REV")
for v in HEALTHY_RATE CONNECTIONS WARMUP DURATION SLOW_RATE SLOW_MS SLOW_CONNECTIONS SLOW_LEAD; do
  [ -n "${!v:-}" ] && ENV_ARGS+=(-e "$v=${!v}")
done

c down >/dev/null 2>&1 || true
c up -d >/dev/null 2>&1
trap 'c down >/dev/null 2>&1 || true' EXIT

c exec -T "${ENV_ARGS[@]}" runner /bench/run.sh "$SCENARIO" "$RUN_ID" 2>&1 | tail -1

# Each service's own log, under the names run.sh produces in single-container mode.
c logs --no-log-prefix gateway > "$DIR/gateway.log" 2>&1 || true
c logs --no-log-prefix wire-capture > "$DIR/wire-capture-server.log" 2>&1 || true
c logs --no-log-prefix fast > "$DIR/fast-server.log" 2>&1 || true
c logs --no-log-prefix unstable > "$DIR/unstable-server.log" 2>&1 || true

# Per-service cgroup limits and counters (peak memory, throttling, OOM events).
for svc in gateway wire-capture fast unstable runner; do
  {
    for f in cpu.max memory.max memory.peak memory.events cpu.stat; do
      echo "## $f"
      c exec -T "$svc" cat "/sys/fs/cgroup/$f" 2>&1 || echo "(unavailable)"
    done
  } > "$DIR/cgroup-$svc.txt"
done
{
  for svc in gateway wire-capture fast unstable runner; do
    echo "$svc cpu.max: $(c exec -T "$svc" cat /sys/fs/cgroup/cpu.max 2>/dev/null || echo n/a)"
    echo "$svc memory.max: $(c exec -T "$svc" cat /sys/fs/cgroup/memory.max 2>/dev/null || echo n/a)"
  done
  echo "layout: compose (separate services, shared network namespace)"
  echo "image: $IMAGE ($IMAGE_ID)"
  echo "scripts commit: $(git -C "$ROOT" rev-parse HEAD)"
  echo "dirty: $(git -C "$ROOT" status --porcelain -- bench src examples Cargo.toml Cargo.lock | wc -l | tr -d ' ') changed files in code paths"
  echo "gateway threads: $(c exec -T runner awk '/^Threads/{print $2}' /proc/1/status 2>/dev/null || echo n/a)"
} >> "$DIR/meta.txt"
echo "done: $DIR"
