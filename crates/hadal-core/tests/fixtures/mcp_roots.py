#!/usr/bin/env python3
"""MCP stdio server that asks the client for roots and records the answer."""
import json
import os
import sys


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


out_path = os.environ.get("ROOTS_OUT", "")

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        req = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = req.get("method")
    rid = req.get("id")
    if method == "initialize":
        send({
            "jsonrpc": "2.0", "id": rid,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "roots-fixture", "version": "1.0.0"},
            },
        })
        send({"jsonrpc": "2.0", "id": 900, "method": "roots/list"})
    elif rid == 900:
        if out_path:
            with open(out_path, "w", encoding="utf-8") as fh:
                json.dump(req.get("result", {}), fh)
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": rid, "result": {"tools": []}})
    elif method == "resources/list":
        send({"jsonrpc": "2.0", "id": rid, "result": {"resources": []}})
    elif method == "prompts/list":
        send({"jsonrpc": "2.0", "id": rid, "result": {"prompts": []}})
    elif rid is not None:
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
