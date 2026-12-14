#!/usr/bin/env python3
"""Gateway overhead benchmark using only the standard library.

Usage: gateway_load.py <base_url> [requests] [threads]
"""
import json
import statistics
import sys
import threading
import time
from http.client import HTTPConnection
from urllib.parse import urlparse

base = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8788"
total = int(sys.argv[2]) if len(sys.argv) > 2 else 5000
threads = int(sys.argv[3]) if len(sys.argv) > 3 else 50
u = urlparse(base)
host = u.hostname or "127.0.0.1"
port = u.port or 80

lat = []
lock = threading.Lock()
per = total // threads


def worker(n):
    conn = HTTPConnection(host, port, timeout=10)
    local = []
    for _ in range(n):
        t0 = time.perf_counter()
        conn.request("GET", "/api/health")
        r = conn.getresponse()
        r.read()
        local.append((time.perf_counter() - t0) * 1000)
    with lock:
        lat.extend(local)
    conn.close()


t0 = time.perf_counter()
ts = [threading.Thread(target=worker, args=(per,)) for _ in range(threads)]
for t in ts:
    t.start()
for t in ts:
    t.join()
elapsed = time.perf_counter() - t0
lat.sort()


def pct(p):
    return lat[min(len(lat) - 1, int(len(lat) * p))]


print(json.dumps({
    "requests": len(lat),
    "threads": threads,
    "seconds": round(elapsed, 3),
    "rps": round(len(lat) / elapsed, 1),
    "p50_ms": round(statistics.median(lat), 3),
    "p95_ms": round(pct(0.95), 3),
    "p99_ms": round(pct(0.99), 3),
    "max_ms": round(lat[-1], 3),
}, indent=2))
