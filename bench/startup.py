#!/usr/bin/env python3
"""Startup latency: time from process spawn to a healthy gateway.

Usage: startup.py <hadal_binary> <hadal_home> [runs] [port]
"""
import json
import os
import signal
import socket
import statistics
import subprocess
import sys
import time
import urllib.request

binary = sys.argv[1]
home = sys.argv[2]
runs = int(sys.argv[3]) if len(sys.argv) > 3 else 5
port = int(sys.argv[4]) if len(sys.argv) > 4 else 8790

samples = []
for i in range(runs):
    env = dict(os.environ, HADAL_HOME=home)
    t0 = time.perf_counter()
    p = subprocess.Popen(
        [binary, "serve", "--port", str(port), "--pairing-code", "BENCH-CODE1"],
        env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    ready = None
    while time.perf_counter() - t0 < 15:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.05):
                pass
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/health", timeout=0.2) as r:
                if r.status == 200:
                    ready = (time.perf_counter() - t0) * 1000
                    break
        except Exception:
            time.sleep(0.005)
    p.send_signal(signal.SIGTERM)
    try:
        p.wait(timeout=5)
    except subprocess.TimeoutExpired:
        p.kill()
    if ready is None:
        print(json.dumps({"error": "gateway did not become ready", "run": i}))
        sys.exit(1)
    samples.append(ready)
    time.sleep(0.2)

print(json.dumps({
    "runs": runs,
    "samples_ms": [round(s, 2) for s in samples],
    "median_ms": round(statistics.median(samples), 2),
    "min_ms": round(min(samples), 2),
    "max_ms": round(max(samples), 2),
}, indent=2))
