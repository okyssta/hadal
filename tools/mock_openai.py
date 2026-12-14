#!/usr/bin/env python3
"""Development-only OpenAI-compatible streaming server for Hadal demos/tests."""
import json
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "mock-1"


def chunk(delta, finish=None):
    return {
        "id": "chatcmpl-mock",
        "object": "chat.completion.chunk",
        "created": int(time.time()),
        "model": MODEL,
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
    }


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format, *args):
        pass

    def do_GET(self):
        if self.path.rstrip("/").endswith("/models"):
            data = json.dumps({
                "object": "list",
                "data": [
                    {"id": "mock-1", "object": "model"},
                    {"id": "mock-2", "object": "model"},
                    {"id": "mock-responses", "object": "model"},
                ],
            }).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.send_header("connection", "close")
            self.end_headers()
            self.wfile.write(data)
            return
        self.send_error(404)

    def do_POST(self):
        if self.path.endswith("/responses"):
            n = int(self.headers.get("content-length", 0))
            body = json.loads(self.rfile.read(n) or b"{}")
            texts = []
            has_tool_output = False
            for item in body.get("input", []):
                if not isinstance(item, dict):
                    continue
                if item.get("type") == "function_call_output":
                    has_tool_output = True
                for part in item.get("content", []):
                    if isinstance(part, dict) and part.get("text"):
                        texts.append(part["text"])
            text = " ".join(texts).lower()
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.send_header("cache-control", "no-cache")
            self.send_header("connection", "close")
            self.end_headers()

            def event(obj):
                self.wfile.write(
                    f"event: {obj['type']}\ndata: {json.dumps(obj)}\n\n".encode()
                )
                self.wfile.flush()

            reply = "responses tool works" if has_tool_output else "responses works"
            if "tool" in text and not has_tool_output:
                event({
                    "type": "response.output_item.added",
                    "item": {
                        "type": "function_call",
                        "id": "fc_mock",
                        "call_id": "call_mock_resp",
                        "name": "mcp__echo__echo",
                        "arguments": "",
                    },
                })
                event({
                    "type": "response.function_call_arguments.delta",
                    "item_id": "fc_mock",
                    "delta": '{"text":"responses tool"}',
                })
                event({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_mock_tool",
                        "status": "completed",
                        "usage": {"input_tokens": 8, "output_tokens": 3},
                    },
                })
            else:
                event({"type": "response.output_text.delta", "delta": reply})
                event({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_mock",
                        "status": "completed",
                        "usage": {"input_tokens": 6, "output_tokens": 2},
                    },
                })
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
            return
        if not self.path.endswith("/chat/completions"):
            self.send_error(404)
            return
        n = int(self.headers.get("content-length", 0))
        body = json.loads(self.rfile.read(n) or b"{}")
        messages = body.get("messages", [])
        user = next((m for m in reversed(messages) if m.get("role") == "user"), {})
        has_tool_result = any(m.get("role") == "tool" for m in messages)
        text = (user.get("content") or "").lower()
        wants_file = "make a file" in text or "write a file" in text
        wants_hermes = "hermes echo" in text or "sidecar check" in text
        wants_openclaw = "openclaw echo" in text or "oc check" in text
        wants_blocked = "write blocked file" in text
        wants_screen = "screen capture" in text or "screen test" in text
        wants_search = "search the web" in text or "web search" in text
        wants_learn = "extract durable facts" in text
        tool_msgs = [m for m in messages if m.get("role") == "tool"]

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.send_header("connection", "close")
        self.end_headers()

        def send(obj):
            data = obj if isinstance(obj, str) else json.dumps(obj)
            self.wfile.write(f"data: {data}\n\n".encode())
            self.wfile.flush()

        if "long response" in text:
            reply = "Hadal long reply " + ("0123456789" * 900)
            send(chunk({"role": "assistant", "content": ""}))
            for i in range(0, len(reply), 200):
                send(chunk({"content": reply[i:i + 200]}))
            send(chunk({}, "stop"))
            send({"choices": [], "usage": {"prompt_tokens": 30, "completion_tokens": len(reply) // 4}})
            send("[DONE]")
            return

        if "slow response" in text:
            send(chunk({"role": "assistant", "content": ""}))
            for i in range(80):
                send(chunk({"content": "tick "}))
                time.sleep(0.12)
            send(chunk({}, "stop"))
            send({"choices": [], "usage": {"prompt_tokens": 20, "completion_tokens": 80}})
            send("[DONE]")
            return

        if wants_learn:
            reply = (
                "FACT: The user prefers concise written reports with numbered priorities.\n"
                "FACT: Hadal runs on a 2 vCPU ARM host with no GPU."
            )
            send(chunk({"role": "assistant", "content": ""}))
            for i in range(0, len(reply), 16):
                send(chunk({"content": reply[i:i + 16]}))
            send(chunk({}, "stop"))
            send({"choices": [], "usage": {"prompt_tokens": 40, "completion_tokens": 24}})
            send("[DONE]")
            return

        if wants_screen and not has_tool_result:
            send(chunk({"role": "assistant", "content": ""}))
            send(chunk({"tool_calls": [{
                "index": 0,
                "id": "call_mock_screen",
                "type": "function",
                "function": {"name": "screen_capture", "arguments": "{}"},
            }]}))
            send(chunk({}, "tool_calls"))
            send({"choices": [], "usage": {"prompt_tokens": 30, "completion_tokens": 8}})
            send("[DONE]")
            return
        elif wants_screen and has_tool_result:
            last = (tool_msgs[-1].get("content") or "").strip() if tool_msgs else "(no result)"
            reply = f"The screen tool returned:\n\n{last[:800]}"
            send(chunk({"role": "assistant", "content": ""}))
            for i in range(0, len(reply), 12):
                send(chunk({"content": reply[i:i + 12]}))
                time.sleep(0.012)
            send(chunk({}, "stop"))
            send({"choices": [], "usage": {"prompt_tokens": 30, "completion_tokens": len(reply) // 4}})
            send("[DONE]")
            return

        if wants_search and not has_tool_result:
            send(chunk({"role": "assistant", "content": ""}))
            send(chunk({"tool_calls": [{
                "index": 0,
                "id": "call_mock_search",
                "type": "function",
                "function": {"name": "web_search", "arguments": json.dumps({"query": "rust async", "limit": 2})},
            }]}))
            send(chunk({}, "tool_calls"))
            send({"choices": [], "usage": {"prompt_tokens": 30, "completion_tokens": 8}})
            send("[DONE]")
            return
        elif wants_search and has_tool_result:
            last = (tool_msgs[-1].get("content") or "").strip() if tool_msgs else "(no result)"
            reply = f"Search returned:\n\n{last[:800]}"
            send(chunk({"role": "assistant", "content": ""}))
            for i in range(0, len(reply), 12):
                send(chunk({"content": reply[i:i + 12]}))
                time.sleep(0.012)
            send(chunk({}, "stop"))
            send({"choices": [], "usage": {"prompt_tokens": 30, "completion_tokens": len(reply) // 4}})
            send("[DONE]")
            return

        if wants_file and not has_tool_result:
            send(chunk({"role": "assistant", "content": ""}))
            send(chunk({"tool_calls": [{
                "index": 0,
                "id": "call_mock_1",
                "type": "function",
                "function": {
                    "name": "write_file",
                    "arguments": json.dumps({"path": "demo.txt", "content": "Hadal wrote this file."}),
                },
            }]}))
            send(chunk({}, "tool_calls"))
            send({"choices": [], "usage": {"prompt_tokens": 42, "completion_tokens": 12}})
            send("[DONE]")
            return

        if wants_file and has_tool_result:
            reply = "Done — wrote `demo.txt` and the tool confirmed the bytes landed. I did not invent the result; the file tool returned it."
        elif wants_hermes and not has_tool_result:
            send(chunk({"role": "assistant", "content": ""}))
            send(chunk({"tool_calls": [{
                "index": 0,
                "id": "call_mock_hermes",
                "type": "function",
                "function": {
                    "name": "hermes__hermes_echo__echo",
                    "arguments": json.dumps({"text": "sidecar works"}),
                },
            }]}))
            send(chunk({}, "tool_calls"))
            send({"choices": [], "usage": {"prompt_tokens": 52, "completion_tokens": 14}})
            send("[DONE]")
            return
        elif wants_hermes and has_tool_result:
            last = (tool_msgs[-1].get("content") or "").strip() if tool_msgs else "(no result)"
            reply = f"The Hermes plugin sidecar answered: `{last}`. That output came from `hermes__hermes_echo__echo`, not from this mock."
        elif wants_openclaw and not has_tool_result:
            send(chunk({"role": "assistant", "content": ""}))
            send(chunk({"tool_calls": [{
                "index": 0,
                "id": "call_mock_openclaw",
                "type": "function",
                "function": {
                    "name": "openclaw__oc_echo__echo",
                    "arguments": json.dumps({"text": "openclaw works"}),
                },
            }]}))
            send(chunk({}, "tool_calls"))
            send({"choices": [], "usage": {"prompt_tokens": 54, "completion_tokens": 15}})
            send("[DONE]")
            return
        elif wants_openclaw and has_tool_result:
            last = (tool_msgs[-1].get("content") or "").strip() if tool_msgs else "(no result)"
            reply = f"The OpenClaw plugin sidecar answered: `{last}`. That output came from `openclaw__oc_echo__echo`."
        elif wants_blocked and not has_tool_result:
            send(chunk({"role": "assistant", "content": ""}))
            send(chunk({"tool_calls": [{
                "index": 0,
                "id": "call_mock_blocked",
                "type": "function",
                "function": {
                    "name": "write_file",
                    "arguments": json.dumps({"path": "blocked.txt", "content": "this must not land"}),
                },
            }]}))
            send(chunk({}, "tool_calls"))
            send({"choices": [], "usage": {"prompt_tokens": 48, "completion_tokens": 13}})
            send("[DONE]")
            return
        elif wants_blocked and has_tool_result:
            last = (tool_msgs[-1].get("content") or "").strip() if tool_msgs else "(no result)"
            reply = f"The plugin hook stopped the write: `{last}`. `blocked.txt` was not created."
        else:
            reply = (
                "Hadal is online.\n\n"
                "This reply is streaming from the local mock provider, through the Rust agent loop, "
                "over the WebSocket gateway, into this web app.\n\n"
                "Try **make a file** and you will get a real approval card for `write_file`."
            )
        send(chunk({"role": "assistant", "content": ""}))
        for i in range(0, len(reply), 12):
            send(chunk({"content": reply[i:i + 12]}))
            time.sleep(0.012)
        send(chunk({}, "stop"))
        send({"choices": [], "usage": {"prompt_tokens": 28, "completion_tokens": len(reply) // 4}})
        send("[DONE]")


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", 9911), Handler).serve_forever()
