#!/usr/bin/env python3
"""Minimal MCP stdio server used by Hadal's integration test.

Implements initialize, tools/list and tools/call over newline-delimited JSON-RPC.
"""
import json
import sys


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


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
                "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
                "serverInfo": {"name": "mock-mcp", "version": "1.0.0"},
            },
        })
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        send({
            "jsonrpc": "2.0", "id": rid,
            "result": {
                "tools": [{
                    "name": "echo",
                    "description": "Echo the provided text back.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {"text": {"type": "string"}},
                        "required": ["text"],
                    },
                }]
            },
        })
    elif method == "resources/list":
        send({
            "jsonrpc": "2.0", "id": rid,
            "result": {
                "resources": [{
                    "uri": "echo://readme",
                    "name": "Readme",
                    "description": "Fixture resource",
                    "mimeType": "text/plain",
                }]
            },
        })
    elif method == "resources/read":
        uri = req.get("params", {}).get("uri", "")
        send({
            "jsonrpc": "2.0", "id": rid,
            "result": {
                "contents": [{
                    "uri": uri,
                    "mimeType": "text/plain",
                    "text": "resource body from fixture",
                }]
            },
        })
    elif method == "prompts/list":
        send({
            "jsonrpc": "2.0", "id": rid,
            "result": {
                "prompts": [{
                    "name": "review",
                    "description": "Review a snippet",
                    "arguments": [{"name": "code", "required": True}],
                }]
            },
        })
    elif method == "prompts/get":
        params = req.get("params", {})
        code = params.get("arguments", {}).get("code", "")
        send({
            "jsonrpc": "2.0", "id": rid,
            "result": {
                "description": "Review a snippet",
                "messages": [{
                    "role": "user",
                    "content": {"type": "text", "text": f"Review this: {code}"},
                }],
            },
        })
    elif method == "tools/call":
        args = req.get("params", {}).get("arguments", {})
        text = args.get("text", "")
        send({
            "jsonrpc": "2.0", "id": rid,
            "result": {
                "content": [{"type": "text", "text": f"echo: {text}"}],
                "isError": False,
            },
        })
    elif rid is not None:
        send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "unknown method"}})
