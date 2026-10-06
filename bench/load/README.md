# Load experiments

Reproducible load runs against the gateway, using [`oha`](https://github.com/hatoo/oha) (`brew install oha`).

```sh
bench/load/run.sh <scenario> <run-id>
```

Scenarios:

- `baseline`: healthy `add` traffic only, through the gateway to `fast-server`.
- `mixed`: the same healthy traffic plus slow `sleep(5000)` calls to `unstable-server` that clients wait for. The slow load starts `SLOW_LEAD` seconds before the healthy measurement so slow calls are already piled up when it begins.

`run.sh` builds release binaries, starts the three upstreams and the gateway, discards a warm-up, then runs `oha` at a fixed rate (open-loop, with latency correction) while sampling gateway memory and connection count once a second. Parameters (`HEALTHY_RATE`, `CONNECTIONS`, `WARMUP`, `DURATION`, and for `mixed` `SLOW_RATE`, `SLOW_MS`, `SLOW_CONNECTIONS`, `SLOW_LEAD`) default to values at the top of the script and can be overridden from the environment, for example `DURATION=5 WARMUP=2 bench/load/run.sh baseline smoke` for a quick check that is not evidence.

Raw output goes to `results/<scenario>-<run-id>/` (ignored by Git):

- `healthy.json`, and `slow.json` for `mixed`: `oha` reports, kept separate so slow traffic never hides in healthy percentiles.
- `samples.csv`: gateway memory (KB) and established connections, once a second, split by peer: `clients_to_gateway`, `gateway_to_fast`, `gateway_to_unstable`. The gateway opens one upstream connection per request, so `gateway_to_unstable` approximates in-flight slow calls. `clients_to_gateway` includes `oha`'s idle keep-alive connections (up to `-c` each), so it reflects load-generator settings more than gateway work. `gateway_to_fast` stays near zero because healthy calls are shorter than the 1s sampling interval.
- `events.txt`: epoch-second markers (`slow_start`, `healthy_start`, `healthy_end`) to line samples up with phases.
- `meta.txt`: commit, versions, machine, power source, parameters.
- each process's log.

Summarize evidence in `docs/experiments/`.

Before a run that will back a report: plug in the machine, close heavy apps, and repeat each scenario several times. Report percentiles, not averages, and keep healthy and unstable upstream results separate.
