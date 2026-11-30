# A ~41 ms stall in gateway responses on Linux

## Observation

Repeating the slow-upstream experiment in a Linux container (see
`slow-upstream.md`), many runs of healthy `add` traffic at 200 requests/s
through the gateway had a large share of requests taking about 41 ms instead of
under 1 ms, even with no slow traffic at all. Within an affected run the share
ranged from 5.8% to 99%; other runs of the same build had none. The macOS runs
never showed it (maximum healthy latency 3.7 to 18.8 ms).

## Hypothesis

A fixed delay of about 40 ms matches the Linux delayed-ACK timer. The gateway
re-streams each upstream response as several small writes. With Nagle's
algorithm on, a second small write waits for the ACK of the first, and a
delayed ACK from the client holds that ACK back, so the second write is held
for about 40 ms. If the gateway's accepted client connections do not set
`TCP_NODELAY`, setting it should remove the stall.

## Change

The gateway sets `TCP_NODELAY` on every connection it accepts (axum
`ListenerExt::tap_io`), commit `f22dc0b`. An intermediate build set it only on
the gateway's upstream connection to test the other socket.

## Experiment

Environment: as in `slow-upstream.md` (Docker Desktop VM, Linux
6.12.76-linuxkit, 10 CPUs visible, Debian bookworm-slim, no cgroup limits; all
processes and `oha` in one container; AC power). Workload: healthy `add` at a
fixed 200 requests/s (`oha -q 200 --latency-correction`, 10 connections, 30 s
measured after a 5 s warm-up) through the gateway, baseline load only, unless
stated. A run counts as affected when more than 1% of requests are over 20 ms.

Batches, in the order run:

1. Unmodified gateway (`43f35da`): baseline 5, 200/s slow load 5, 400/s slow
   load 3, interleaved.
2. Alternating images, 5 pairs: unmodified vs `TCP_NODELAY` on the upstream
   socket only.
3. `oha` straight to `fast-server` inside the container, no gateway, 8 runs.
4. Alternating images, 8 pairs: unmodified vs `TCP_NODELAY` on accepted client
   connections.
5. A `tcpdump` capture on the container's loopback (port 8080) during baseline
   runs: up to 10 unmodified runs, then 3 fixed runs. A small reader (not in the
   repository) groups packets into request/response exchanges.
6. The fixed bench of `slow-upstream.md` (15 runs, commit `79c2331`).

`oha`'s histogram labels each bucket with its upper edge; share-over-20-ms
figures here use that convention and are accurate to within one bucket width
(about 4 ms for the affected runs).

## Result

| Gateway | Runs | Affected |
|---|---|---|
| unmodified (batches 1, 2, 4: 13 + 5 + 8) | 26 | 9 (7 of 13, 0 of 5, 2 of 8) |
| `TCP_NODELAY` on upstream socket only (batch 2) | 5 | 2 |
| `oha` directly to `fast-server` (batch 3) | 8 | 0 |
| `TCP_NODELAY` on accepted client connections (batches 4, 6: 8 + 15) | 23 | 0 |

The two builds without client-side `TCP_NODELAY` together account for 31 runs,
11 of them affected. The affected shares per run, across both, ranged from 5.8%
to 99% (for example 5.8%, 21%, 50%, 62%, 78%, 86%, 89%, 99%); in affected runs
the median was either normal (0.8 to 1.4 ms) with the ~41 ms mode showing at
p90 or p99, or itself at ~41 ms.

Packet capture (loopback, port 8080), for every exchange in each captured run
(7000 per run):

- The gateway writes each response as two data packets: 294 bytes (headers and
  body) then 5 bytes (the HTTP chunk terminator), 65 to 71 µs apart at the
  median.
- Unmodified gateway: in 7000 of 7000 exchanges the client's ACK of the first
  packet arrived before the second packet left.
- Fixed gateway (3 captured runs): the second packet left before any ACK in 208,
  514 and 422 of 7000 exchanges (3% to 7%).
- The stall itself occurred in none of the 10 captured unmodified runs, against
  roughly 28% to 39% of uncaptured unmodified runs.

## Interpretation

`TCP_NODELAY` on the gateway's accepted client connections removed the stall in
23 of 23 runs, against 11 of 31 for the two builds without it. Setting it only on the
upstream socket did not (2 of 5 still affected), and `oha` straight to
`fast-server` did not stall in 8 runs, so the stall is on the gateway's
client-facing socket.

The capture confirms the first half of the proposed mechanism: each response is
two small writes, and with Nagle on the second never leaves before the client's
ACK. It does not show the second half, a delayed ACK holding that ACK for about
40 ms, because no captured run stalled. 0 of 10 captured runs is unlikely if
capture had no effect (about 1% to 4% at the observed uncaptured rate), so the
capture likely disturbed the timing; that is a guess and untested. The delayed
ACK in the stalled runs is therefore inferred from the delay's size, the write
structure and the A/B results, not observed in packets.

What is not established: why the stall was intermittent (per-run, and within a
run affecting a share of connections), why it was absent on macOS, and whether
other sockets in the system (upstream servers' response writes, `oha`'s) have
the same exposure that this fix does not touch.

Limits: one host and VM, all processes in one container, 5 to 8 runs per
batch, intermittent behaviour (a clean batch is weak evidence of absence: one
batch of 5 unmodified runs had none), the capture perturbing the effect.

Why it matters for the thesis: the protocol does not specify socket behaviour,
so a gateway owns it. A multi-write response with Nagle on turned
sub-millisecond requests into 41 ms ones on a common production platform, and
was invisible on the development platform.

Next question: observe the delayed ACK. Capturing in a way that does not
suppress the stall (for example a capture started from a separate container
sharing the network namespace, or lighter capture settings) and counting more
unmodified runs would turn the inference into an observation.
