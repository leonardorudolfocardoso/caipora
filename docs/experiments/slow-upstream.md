# Slow upstream: healthy routes beside waiting slow calls

## Observation

`cancellation.md` showed that the gateway frees its own side of an abandoned
call at once but that `unstable-server` keeps running it. That left milestone 4
open: when one upstream is slow, what do its in-flight calls cost the gateway,
and do they degrade routes to a healthy upstream that shares the gateway? Until
now the gateway had only been exercised with single requests.

An earlier run of this experiment on macOS (Apple M5, loopback, a gateway
without `TCP_NODELAY`, 5 runs per level) is not carried forward as a report,
because the gateway is meant to run on Linux and that run turned out to be
platform-specific. It found: healthy p99 0.87 ms at baseline and 1.83 ms at
about 1000 slow calls in flight; gateway memory 3.8 MiB at baseline, 81 MiB at
about 1000 in flight and 145 MiB at about 2000; and at 400 slow requests/s
(about 2000 in flight) about a third of all requests failing with `502`, every
one a connect failure `Can't assign requested address (os error 49)` from the
16,384-port ephemeral range. Linux differed on each point that follows: no port
exhaustion at much higher connection rates, a different p99 shape, and (separate
finding, `tcp-nodelay.md`) a ~41 ms stall that macOS never showed. The lesson
for the benchmark itself is that these results are not portable across
environments.

## Hypothesis

1. Waiting slow calls pile up in the gateway as open connections and in-flight
   tasks, so gateway memory and connection counts grow with the number in
   flight, and at some load healthy-route latency rises. I did not know at what
   load.
2. The macOS port ceiling comes from the platform (a 16,384-port range and a
   long hold on closed ports), not from the gateway's connection-per-request
   design alone, so it should not appear on Linux at comparable rates (28,232
   ports, `tcp_tw_reuse=2`).

## Change

No gateway mechanism changed for the measurements themselves. The variable was
the workload: the number of slow `sleep` calls in flight beside a fixed healthy
load. Supporting changes, all committed:

- `f22dc0b` sets `TCP_NODELAY` on accepted client connections, the fix for the
  stall in `tcp-nodelay.md`. It is in every run reported below.
- `79c2331` adds a Dockerfile (`bench/container/`) and makes `bench/load/run.sh`
  run on Linux; `c51df82` adds CPU sampling.
- `8331b00` adds a multi-service layout (`compose.yaml`, `run-compose.sh`);
  `d6d4332` records scripts commit, dirty state and gateway thread count in each
  run's metadata.

## Experiment

Environment: Docker Desktop 29.4.3 on macOS, Apple M5 host, AC power for every
run reported. The Docker VM runs Linux 6.12.76-linuxkit (aarch64) with 10 CPUs
and 7.75 GiB visible; images are Debian bookworm-slim (glibc 2.36), `rustc`
1.93.0, `oha` 1.16.0. Container settings recorded per run:
`ip_local_port_range 32768 60999`, `tcp_tw_reuse 2`, `tcp_fin_timeout 60`.

Workload: healthy `add` to `fast-server` at a fixed 200 requests/s through the
gateway (`oha -q 200 --latency-correction`, 10 connections, 30 s measured after
a 5 s discarded warm-up); in `mixed` runs, `sleep(5000)` calls to
`unstable-server` at a fixed rate, started 5 s before the healthy measurement,
clients waiting for their replies. In-flight slow calls are about rate × 5 s
(800/s is about 4k in flight, 3200/s about 16k).

Two layouts:

- **Single container:** gateway, three servers and `oha` in one container,
  sharing one cgroup. Used for the first sweeps (images labelled `79c2331` and
  `c51df82`).
- **Compose:** each service in its own container, sharing the gateway's network
  namespace (the servers bind and route to `127.0.0.1`); `oha` and the sampler
  run in a `runner` container that also shares the gateway's process namespace.
  This layout gives per-service memory and CPU accounting and per-service caps.
  It is the primary result; image label `8331b00`, scripts at `8331b00` or
  `d6d4332`, dirty 0.

Runs:

| Set | Layout | Levels | Runs |
|---|---|---|---|
| curve | compose | baseline, ~4k, 8k, 12k, 14k, 16k | 15 sets: 10 forward, 5 reversed order |
| finer levels | compose | ~14k, 15k, 16k | 12 sets, every level order twice |
| gateway CPU caps | compose | baseline, ~4k, 8k, 12k, 16k × gateway `--cpus` none, 4, 2, 1 | 5 sets, shuffled order |
| first sweeps | single container | baseline, ~1k, 2k; ~4k to 32k; 12k and 16k repeats | 5 each; 1 each; 1 and 3 |

Notes on `oha` output: its response-time histogram labels each bucket with its
upper edge, not its lower edge; its success rate counts any HTTP response,
including `502`, as success, so every result was checked against the status-code
distribution. Memory figures are MiB: `memory.peak` of each service's cgroup
(which includes kernel socket buffers, about 15% above resident memory) in the
compose layout, resident set size in the single-container layout.

## Result

All 90 curve runs, 36 finer-level runs and 100 cap runs were present; every
healthy and slow response was `200`, with no `oha` errors and zero gateway
failure lines. `oha` sometimes issued 1 to 14 fewer requests than nominal at
the end of a run (rate rounding); `unstable-server` start and finish counts
always matched.

### Compose curve: healthy `add`, median across 15 sets, ms

| Level | p10 | p50 | p90 | p95 | p99 | p99 per run | p99.9 | max |
|---|---|---|---|---|---|---|---|---|
| baseline | 0.44 | 0.72 | 0.82 | 0.86 | **0.99** | 0.94 to 1.18 | 1.55 | 2.9 |
| ~4k in flight | 0.35 | 0.78 | 1.19 | 1.29 | **1.51** | 1.43 to 1.65 | 4.6 | 17.5 |
| ~8k | 0.33 | 0.65 | 1.29 | 1.48 | **2.40** | 2.03 to 3.90 | 14.0 | 20.9 |
| ~12k | 0.30 | 0.58 | 1.32 | 1.70 | **3.30** | 2.89 to 5.27 | 14.1 | 16.4 |
| ~14k | 0.27 | 0.53 | 1.30 | 1.81 | **5.04** | 4.12 to 46.5 | 24.0 | 32.0 |
| ~16k | 0.27 | 0.52 | 1.54 | 2.39 | **188.7** | 41.4 to 412 | 354 | 392 |

Forward against reversed sets: the p99 ratio (reversed over forward) is 0.98,
1.01, 1.04, 1.10 and 1.04 at baseline, 4k, 8k, 12k and 14k, and 1.40 at 16k
(where the ranges overlap heavily); the p50 ratio is 1.00 to 1.05 at every
level.

Transition zone, 12 runs per level (finer levels):

| Level | p99 median (ms) | p99 range | Runs with p99 over 20 ms | Over 100 ms |
|---|---|---|---|---|
| ~14k | 5.3 | 4.0 to 44.1 | 1 of 12 | 0 |
| ~15k | 35 | 4.5 to 128 | 8 of 12 | 1 |
| ~16k | 257 | 90 to 746 | 12 of 12 | 10 |

Resources, medians over the 15 curve runs:

| Level | Gateway CPU, median / per-run max | memory.peak MiB: gateway / `unstable` / `runner` (`oha`) |
|---|---|---|
| baseline | 6% / 8% | 6 / 4 / 60 |
| ~4k | 35% / 38% | 311 / 511 / 285 |
| ~8k | 52% / 60% | 547 / 855 / 437 |
| ~12k | 68% / 93% | 751 / 1,176 / 596 |
| ~14k | 74% / 215% | 855 / 1,334 / 672 |
| ~16k | 99% / 403% | 954 / 1,485 / 749 |

(Gateway CPU is percent of one core, so 403% is about four cores; the VM has 10.)
At ~16k in flight that is about 30 KiB per connection for the gateway, about
93 KiB per in-flight call for `unstable-server`, and about 46 KiB per client
connection for `oha`. No run in the curve hit a port or connection limit
(16,500 client and up to 16,500 upstream connections; up to about 3,400 new
upstream connections per second). In the first sweeps the load generator hit its
own limit of 28,232 client connections (the ephemeral port range) at 6400 slow
requests/s, with the gateway at 19,719 upstream connections and no failures.

### Gateway CPU caps

`--cpus=N` on the gateway service alone; p99 median of 5 runs, ms. The gateway's
thread count under each cap is in brackets (Tokio sizes its worker pool from the
cgroup quota: N workers plus the main thread).

| Level | none [11] | 4 CPUs [5] | 2 CPUs [3] | 1 CPU [2] |
|---|---|---|---|---|
| baseline | 1.06 | 0.99 | 0.99 | 1.02 |
| ~4k | 1.56 | 1.47 | 1.49 | 1.94 |
| ~8k | 2.32 | 2.05 | 2.69 | 3.37 |
| ~12k | 3.33 | 4.29 | **10.9** | **48.0** |
| ~16k | 313 | 275 | **1,157** | **2,489** |

At 16k with 1 CPU, p50 was 18.5 ms and p90 1.6 s (most requests slow); with 2
CPUs p90 was 186 ms. CFS throttling was absent at 12k and below (0 throttled
periods of about 2,285 per arm, including 1 CPU) and small at 16k (2, 27 and 52
throttled periods for 4, 2 and 1 CPUs, with throttled time of a few
milliseconds per run). The capped gateways used less CPU than the uncapped one
(at 12k a median of 61%, 52% and 38% of a core for 4, 2 and 1 CPUs, against
67%). In the individual 16k runs I inspected, the gateway's CPU time was mostly
kernel time (for example 20.6 s system against 3.8 s user with 1 CPU).

### First sweeps, single container (secondary)

Healthy p99 median, ms (5 runs unless stated): baseline 1.11 (1.06 to 1.22);
~1000 in flight 1.34; ~2000 1.62; ~4k 2.10, ~8k 2.87, ~12k 2.14 (one run each);
~16k 218 to 376 (4 runs). Unlike the compose curve, the single-container layout
showed p99 at 12k below 8k in 5 of 5 pairs and 14k at about 2.4 ms. A reversed
order test (3 sets) gave the same level medians within about 10%, so the dip was
not a position effect. I do not know why the layouts differ.

## Interpretation

Hypothesis 1 held, in two regimes. Up to about 14,000 slow calls in flight,
healthy p99 grows steadily with in-flight calls (0.99, 1.5, 2.4, 3.3, 5.0 ms,
each step larger than the roughly 16% difference that 15 runs per level can
detect), with the median unchanged or falling and the low end getting faster.
Between about 14,000 and 16,000 in flight the behaviour changes sharply: the
transition is probabilistic (1 of 12 runs affected at 14k, 8 of 12 at 15k, all
12 at 16k) and at 16k about 2% of healthy requests take 55 to 1,050 ms. Gateway
memory grows linearly with open connections at about 30 KiB each, and the
upstream server costs about three times as much memory per in-flight call as the
gateway does.

Hypothesis 2 held: the 400/s port ceiling did not appear on Linux. No port
failure occurred up to about 3,400 new upstream connections per second, against
roughly 400 to 550 on macOS, so that ceiling was a property of macOS, not of the
connection-per-request design alone. I did not find the Linux gateway's own
port ceiling, because the load generator's 28,232-connection limit came first.

The gateway-only CPU caps show the cliff moving to lower in-flight counts:
indistinguishable from uncapped at 4 CPUs, clearly worse from 12k at 2 CPUs
(3.3 times), and from 8k at 1 CPU (+45%), reaching 14 times at 12k. It is not
CFS throttling, which was absent below 16k, and the gateway stayed under about
70% of a core at 12k with 1 CPU. The operative change is the smaller worker pool,
so bursts of work queue behind fewer threads even when average CPU is low. This
is an inference: `--cpus` changes the quota and the thread count together, and I
did not separate them (a thread-count-only arm would). The sampler averages over
one second, which would hide sub-second saturation.

What is not established: the cause of the cliff itself (candidates: per-connection
costs in the gateway, runtime or kernel crossing a threshold; the gateway's CPU
time is mostly kernel time, consistent with the cost of opening a connection per
request, but untested); the exact position of the cliff (15k is a mixture);
anything at 4 CPUs below about 30% (borderline at 12k, +29%); the single-container
12k dip. Limits: one Docker VM; `oha` shares the gateway's network namespace and
the VM's CPUs; one gateway instance; 5 to 15 runs per level, so only differences
of roughly 16% (15 runs) to 30% (5 runs) are detectable; `p99.9` and `max` rest
on 6 requests and 1 request per run; healthy rate fixed at 200 requests/s (about
3% of capacity); only waiting slow clients (no abandonment, errors or large
responses); upstreams isolated by process; `design.md`'s task-count metric not
measured.

## What this means for the thesis

Stateless MCP removes session state *between* requests, not in-flight state
*during* a request. Even with no session table and no affinity, every waiting
call still occupies two open connections, kernel socket buffers, and runtime
tasks inside the gateway (about 30 KiB per open connection). Because healthy
and slow upstreams still share the gateway's memory, kernel network stack, and
Tokio worker pool, stateless routing does not isolate them: once enough slow
calls accumulate, unrelated healthy routes fall off a latency cliff.

Statelessness also pushes complexity down into transport and runtime layers
that the protocol never specifies. Closing the upstream connection on client
disconnect is how stateless Streamable HTTP signals cancellation
(`cancellation.md`), and the connection-per-request design that made it work
paid for that choice in ephemeral ports on macOS and mostly kernel-space CPU
time on Linux. Meanwhile, two details outside MCP entirely — socket options
(`TCP_NODELAY`, `tcp-nodelay.md`) and Tokio's worker-pool sizing under
container CPU caps — shifted healthy tail latency by orders of magnitude,
meaning the gateway's capacity is not a fixed property of its protocol or code
alone.

In short, dropping sessions simplifies routing, but failure isolation and
predictable capacity do not come with it for free; the gateway still has to
enforce them explicitly.

## Next questions

1. Bounded concurrency (`bounded-concurrency.md`, milestone 5): does a
   per-upstream limit keep healthy routes at their baseline when the slow
   upstream is overloaded? This report is its unprotected baseline.
2. Abandoning clients, errors and large responses: the other ways an upstream
   can be "unstable".
3. What changes between 14,000 and 16,000 in flight, and how much of the cap
   effect is the thread pool and how much the quota. Parked unless milestone 5
   needs it.
