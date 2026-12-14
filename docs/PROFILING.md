# Profiling

Hadal exposes a process and usage profile at `GET /api/stats`; the web Settings
modal renders the same values under **Runtime profile**.

```json
{
  "version": "0.1.0",
  "uptime_secs": 61,
  "rss_bytes": 10756096,
  "sessions": 13,
  "messages": 56,
  "memories": 0,
  "devices": 0,
  "input_tokens": 580,
  "output_tokens": 540,
  "providers": 2,
  "bots": 3
}
```

- `rss_bytes` is read from `/proc/self/status` (`VmRSS`) on Linux; it is `0` on
  platforms without procfs. It measures the whole gateway process, including
  SQLite pages and plugin child bookkeeping.
- Token totals are the persisted per-session sums, not a live provider meter.
- The route requires the normal device token unless loopback is trusted.
- It is a point-in-time snapshot; call it from a monitor, do not treat it as a
  time series.

## Post-audit soak (current build)

Two consecutive 400-turn runs, 20 sessions each, against the local mock provider
after the audit and export additions:

| Run | Turns | RSS start → end | Tail slope | FDs |
| --- | --- | --- | --- | --- |
| 1 | 400 | 13.9 → 16.2 MB | 0.00441 MB/turn | 27 → 25 |
| 2 | 400 | 16.2 → 16.3 MB | 0.00045 MB/turn | 26 → 25 |

The first run includes the response cache filling to its 256-entry cap; the
second run, starting warm, is flat. Turn latency was 244–245 ms p50 and
264–268 ms p95 (the mock provider injects ~200 ms of streaming delay). Raw
samples: `bench/results/soak_after_audit.json` and `soak_after_audit2.json`.
This is an 800-turn check, not the 24-hour soak in the plan.

## Post-feature soak (current build)

Two consecutive 800-turn runs against the same gateway after attachments, search,
automations, cancellation, web search and OAuth refresh, on a benchhome database
that already held previous soak data:

| Run | Turns | RSS start → end | Tail slope | FDs |
| --- | --- | --- | --- | --- |
| 1 | 800 | 13.5 → 16.3 MB | 0.00237 MB/turn | 17 → 17 |
| 2 | 800 | 16.4 → 16.4 MB | 0.00006 MB/turn | 17 → 17 |

The first run includes SQLite page-cache warming on an existing database; the
second is flat (0.48 MB total over 800 turns is within sample noise). Turn
latency was 244 ms p50 and 259 ms p95, matching earlier runs. Raw samples:
`bench/results/soak_current1.json` and `soak_current2.json`.

## Tool profile

`GET /api/profiling` aggregates the newest 5,000 `tool_audit` rows by tool:

```json
{"window": 42, "sessions": 7, "messages": 190,
 "tools": [{"tool": "write_file", "calls": 3, "errors": 0, "denied": 0,
            "avg_ms": 4, "p95_ms": 7, "max_ms": 7, "last_at": "…"}]}
```

Percentiles use `ceil(0.95 * n)`. This is a rollup of decisions and durations,
not a per-turn trace, and the window is bounded by row count rather than time.
The web **Profile** panel refreshes the same data.

## What this is not

There is no per-tool latency histogram, per-turn trace export or OpenTelemetry
yet. `TurnFinished` already carries `duration_ms` and `steps`, and tool results
carry `duration_ms`; persisting those into a queryable trace table is M8 work.
The soak benchmark (`bench/soak.py`) remains the memory-leak check: it tracks RSS
over thousands of turns and reports a tail slope.
