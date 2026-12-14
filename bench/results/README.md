# Benchmark results

Reference host: Oracle Cloud VM, 2 vCPU aarch64 (Neoverse-N1), 11.9 GB RAM, no GPU, Linux 6.17. Client and server share the same 2 vCPU, so throughput numbers are a lower bound.

Release binary: `cargo build --release -p hadal-cli` (15 MB).
Provider: local mock OpenAI-compatible server (`tools/mock_openai.py`), so timings measure Hadal overhead, not model latency.

| File | What it is |
|---|---|
| `startup.json` | 5 runs, spawn → `/api/health` 200, port 8790 |
| `load.json` | 5,000 keep-alive `/api/health` requests, 50 threads |
| `soak.json` | 200 turns / 10 sessions, pre-leak-fix (RSS 11.8 → 15.4 MB) |
| `soak_800.json` | 800 turns / 40 sessions, pre-leak-fix (RSS 15.8 → 30.5 MB, 0.0186 MB/turn) |
| `soak_fixed.json` | 800 turns / 40 sessions after the event-bus sweep (11.2 → 12.7 MB) |
| `soak_fixed2.json` | second 800-turn run (12.8 → 13.5 MB, tail slope 0.00024 MB/turn, last 100 turns flat) |
| `../docs/Hadal-Phase0.pdf` | Read-and-check report with the summary |

Reproduce:

```bash
python3 tools/mock_openai.py &
HADAL_HOME=benchhome ./target/release/hadal serve --pairing-code BENCH-CODE1 &
python3 bench/startup.py ./target/release/hadal ./benchhome 5 8790
python3 bench/gateway_load.py http://127.0.0.1:8790 5000 50
python3 bench/soak.py http://127.0.0.1:8790 <pid> 800 40
```

The pre-fix runs are kept on purpose: they document the leak that the soak found (per-session broadcast ring buffers retained for abandoned sessions). The fix is `EventBus::sweep` plus a 512-slot ring, covered by `event_bus_drops_abandoned_sessions`.
