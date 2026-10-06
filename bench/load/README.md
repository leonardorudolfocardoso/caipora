# Load experiments

Reproducible load runs against the gateway, using [`oha`](https://github.com/hatoo/oha) (`brew install oha`).

```sh
bench/load/run.sh <scenario> <run-id>
```

Scenarios:

- `baseline`: healthy `add` traffic only, through the gateway to `fast-server`.

`run.sh` builds release binaries, starts the three upstreams and the gateway, discards a warm-up, then runs `oha` at a fixed rate (open-loop, with latency correction) while sampling gateway memory and connection count once a second. Parameters (`HEALTHY_RATE`, `CONNECTIONS`, `WARMUP`, `DURATION`) default to values at the top of the script and can be overridden from the environment, for example `DURATION=5 WARMUP=2 bench/load/run.sh baseline smoke` for a quick check that is not evidence.

Raw output goes to `results/<scenario>-<run-id>/` (ignored by Git): `healthy.json` (`oha` report), `samples.csv`, `meta.txt` (commit, versions, machine, power source, parameters), and each process's log. Summarize evidence in `docs/experiments/`.

Before a run that will back a report: plug in the machine, close heavy apps, and repeat each scenario several times. Report percentiles, not averages, and keep healthy and unstable upstream results separate.
