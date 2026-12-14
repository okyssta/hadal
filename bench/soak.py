#!/usr/bin/env python3
"""Soak test: repeated turns while sampling RSS, fd count and turn latency.

Usage: soak.py <base_url> <pid> [turns] [sessions]
Creates sessions, sends a prompt, waits for the assistant message count to grow,
and reports latency plus memory slope. Requires the mock provider.
"""
import json
import os
import statistics
import sys
import time
import urllib.request

base = sys.argv[1]
pid = int(sys.argv[2])
turns = int(sys.argv[3]) if len(sys.argv) > 3 else 200
sessions = int(sys.argv[4]) if len(sys.argv) > 4 else 10
per_session = max(1, turns // sessions)


def req(path, method="GET", body=None):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(base + path, data=data, method=method,
                               headers={"content-type": "application/json"})
    with urllib.request.urlopen(r, timeout=30) as resp:
        return json.loads(resp.read() or b"{}")


def rss_mb():
    with open(f"/proc/{pid}/status") as f:
        for line in f:
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) / 1024
    return 0


def fds():
    try:
        return len(os.listdir(f"/proc/{pid}/fd"))
    except OSError:
        return -1


lat = []
rss = []
done = 0
t0 = time.perf_counter()
for s in range(sessions):
    sess = req("/api/sessions", "POST", {"title": f"soak-{s}"})
    sid = sess["id"]
    for i in range(per_session):
        before = len(req(f"/api/sessions/{sid}")["messages"])
        t = time.perf_counter()
        req(f"/api/sessions/{sid}/prompt", "POST", {"text": f"hello {s}-{i}"})
        while True:
            msgs = req(f"/api/sessions/{sid}")["messages"]
            if len(msgs) > before and msgs[-1]["role"] == "assistant":
                break
            if time.perf_counter() - t > 20:
                raise RuntimeError("turn timeout")
            time.sleep(0.01)
        lat.append((time.perf_counter() - t) * 1000)
        done += 1
        if done % 20 == 0:
            rss.append((done, rss_mb(), fds()))

elapsed = time.perf_counter() - t0
lat.sort()


def pct(p):
    return lat[min(len(lat) - 1, int(len(lat) * p))]


# Linear slope over the last 60% of samples: startup allocations excluded.
tail = rss[int(len(rss) * 0.4):] or rss
if len(tail) >= 2:
    xs = [x[0] for x in tail]
    ys = [x[1] for x in tail]
    mx, my = sum(xs) / len(xs), sum(ys) / len(ys)
    slope = sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / sum((x - mx) ** 2 for x in xs)
else:
    slope = 0.0

print(json.dumps({
    "turns": done,
    "sessions": sessions,
    "seconds": round(elapsed, 2),
    "turns_per_sec": round(done / elapsed, 2),
    "p50_ms": round(statistics.median(lat), 1),
    "p95_ms": round(pct(0.95), 1),
    "p99_ms": round(pct(0.99), 1),
    "rss_start_mb": round(rss[0][1], 1) if rss else None,
    "rss_end_mb": round(rss[-1][1], 1) if rss else None,
    "rss_slope_mb_per_turn_tail": round(slope, 5),
    "fds_start": rss[0][2] if rss else None,
    "fds_end": rss[-1][2] if rss else None,
    "samples": rss,
}, indent=2))
