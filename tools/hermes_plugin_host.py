#!/usr/bin/env python3
"""Hermes plugin host for Hadal.

Loads one Hermes plugin directory in a child process, calls its `register(ctx)`,
and exposes the tools it registers over a newline-delimited JSON protocol.

Protocol
--------
stdout, first line:  {"type":"ready","plugin":..., "tools":[...], "hooks":[...]}
stdout, responses:   {"id":N,"ok":true,"output":"..."} | {"id":N,"ok":false,"error":"..."}
stdin:               {"id":N,"tool":"name","arguments":{...},"session_id":"..."}

This host emulates only the registration surface needed to run tools. It is
not a sandbox: a native Hermes plugin is arbitrary Python and runs with the
gateway user's permissions. Keep untrusted plugins out of this directory until
a sandboxed host exists.
"""
from __future__ import annotations

import asyncio
import importlib
import importlib.util
import inspect
import json
import os
import pathlib
import sys
import traceback


def read_meta(plugin_dir: pathlib.Path) -> dict:
    meta = {"name": plugin_dir.name, "version": "", "description": ""}
    manifest = plugin_dir / "plugin.yaml"
    if not manifest.exists():
        manifest = plugin_dir / "plugin.yml"
    if not manifest.exists():
        return meta
    try:
        for raw in manifest.read_text(encoding="utf-8", errors="replace").splitlines():
            if not raw or raw[0].isspace() or ":" not in raw:
                continue
            key, _, value = raw.partition(":")
            key = key.strip()
            value = value.strip().strip("'\"")
            if key in ("name", "version", "description") and value:
                meta[key] = value
    except OSError:
        pass
    return meta


class Ctx:
    """The subset of Hermes' plugin context that can be honored in-process."""

    def __init__(self, plugin_name: str):
        self.plugin_name = plugin_name
        self.tools: list[dict] = []
        self.hooks: list[dict] = []
        self.warnings: list[str] = []
        self.config: dict = {}
        self.logger = _Logger(plugin_name)

    def register_tool(self, *args, **kwargs):
        name = kwargs.get("name") or (args[0] if args else None)
        toolset = kwargs.get("toolset") or (args[1] if len(args) > 1 else "")
        schema = kwargs.get("schema") or (args[2] if len(args) > 2 else None)
        handler = kwargs.get("handler") or (args[3] if len(args) > 3 else None)
        description = kwargs.get("description") or ""
        check_fn = kwargs.get("check_fn")
        if not name or not callable(handler):
            self.warnings.append(f"register_tool ignored: name={name!r}")
            return
        schema = schema if isinstance(schema, dict) else {}
        params = schema.get("parameters")
        if not isinstance(params, dict):
            params = schema if schema.get("type") == "object" else {"type": "object", "properties": {}}
        desc = description or schema.get("description") or ""
        available = True
        if callable(check_fn):
            try:
                available = bool(check_fn())
            except Exception as exc:  # a check must never take down the host
                available = False
                self.warnings.append(f"{name} check_fn failed: {exc}")
        if not available:
            self.warnings.append(f"{name} unavailable (check_fn returned false)")
            return
        self.tools.append({
            "name": str(name),
            "toolset": str(toolset or ""),
            "description": str(desc or ""),
            "parameters": params,
            "handler": handler,
        })

    def register_hook(self, *args, **kwargs):
        name = kwargs.get("name") or (args[0] if args else None)
        handler = kwargs.get("handler") or (args[1] if len(args) > 1 else None)
        if not name:
            return
        self.hooks.append({
            "name": str(name),
            "handler": handler if callable(handler) else None,
        })

    def register_cli_command(self, *args, **kwargs):
        return None

    def register_command(self, *args, **kwargs):
        return None

    def __getattr__(self, item):
        if item.startswith("register_"):
            return lambda *a, **k: None
        raise AttributeError(item)


class _Logger:
    def __init__(self, name: str):
        self.name = name

    def _log(self, level, *args, **kwargs):
        try:
            print(f"[{self.name}] {level}: " + " ".join(str(a) for a in args), file=sys.stderr, flush=True)
        except Exception:
            pass

    def debug(self, *a, **k): self._log("debug", *a, **k)
    def info(self, *a, **k): self._log("info", *a, **k)
    def warning(self, *a, **k): self._log("warning", *a, **k)
    def error(self, *a, **k): self._log("error", *a, **k)


def load_plugin(plugin_dir: pathlib.Path):
    parent = plugin_dir.parent
    root = parent.parent
    for entry in (str(parent), str(root)):
        if entry not in sys.path:
            sys.path.insert(0, entry)
    # A Hermes checkout has plugins/<name>/; importing it as `plugins.<name>`
    # preserves the absolute imports inside bundled plugins. A standalone
    # plugin directory is imported under its own name.
    package = (
        f"plugins.{plugin_dir.name}"
        if parent.name == "plugins" and (parent / "__init__.py").exists()
        else plugin_dir.name
    )
    try:
        return importlib.import_module(package)
    except Exception:
        if package in sys.modules:
            del sys.modules[package]
        spec = importlib.util.spec_from_file_location(
            plugin_dir.name, plugin_dir / "__init__.py",
            submodule_search_locations=[str(plugin_dir)],
        )
        if spec is None or spec.loader is None:
            raise
        module = importlib.util.module_from_spec(spec)
        sys.modules[plugin_dir.name] = module
        spec.loader.exec_module(module)
        return module


def serialize(value):
    if isinstance(value, str):
        return value
    if value is None:
        return ""
    try:
        return json.dumps(value, ensure_ascii=False, default=str)
    except TypeError:
        return str(value)


def invoke(entry, arguments, extra):
    fn = entry["handler"]
    kwargs = {}
    try:
        sig = inspect.signature(fn)
        if any(p.kind is inspect.Parameter.VAR_KEYWORD for p in sig.parameters.values()):
            kwargs = {k: v for k, v in extra.items() if v}
        else:
            kwargs = {
                k: extra.get(k)
                for k in ("session_id", "task_id", "tool_call_id")
                if k in sig.parameters and extra.get(k)
            }
    except (TypeError, ValueError):
        pass
    try:
        result = fn(arguments, **kwargs)
    except TypeError:
        # Older/third-party handlers sometimes take only the args dict.
        result = fn(arguments)
    if inspect.isawaitable(result):
        result = asyncio.run(result)
    return serializable_result(result)


def serializable_result(result):
    if isinstance(result, dict) and set(result) >= {"output"}:
        return serialize(result.get("output"))
    return serialize(result)


def jsonable(value):
    if value is None or isinstance(value, (str, int, float, bool)):
        return value
    if isinstance(value, dict):
        return {str(k): jsonable(v) for k, v in value.items()}
    if isinstance(value, (list, tuple, set)):
        return [jsonable(v) for v in value]
    return str(value)


def invoke_hook(fn, payload):
    kwargs = {}
    try:
        sig = inspect.signature(fn)
        if any(p.kind is inspect.Parameter.VAR_KEYWORD for p in sig.parameters.values()):
            kwargs = dict(payload)
        else:
            kwargs = {k: v for k, v in payload.items() if k in sig.parameters}
    except (TypeError, ValueError):
        pass
    try:
        result = fn(**kwargs)
    except TypeError:
        result = fn(payload)
    if inspect.isawaitable(result):
        result = asyncio.run(result)
    return jsonable(result)


def main() -> int:
    if len(sys.argv) < 2:
        print(json.dumps({"type": "error", "error": "usage: host <plugin-dir>"}), flush=True)
        return 2
    plugin_dir = pathlib.Path(sys.argv[1]).resolve()
    meta = read_meta(plugin_dir)
    ctx = Ctx(str(meta.get("name") or plugin_dir.name))
    warnings = []

    if not (plugin_dir / "__init__.py").exists():
        warnings.append("no __init__.py; nothing to load")
    else:
        try:
            module = load_plugin(plugin_dir)
            register = getattr(module, "register", None)
            if callable(register):
                register(ctx)
            elif hasattr(module, "register_tools"):
                module.register_tools(ctx)
            else:
                warnings.append("plugin has no register(ctx)")
        except Exception as exc:
            warnings.append(f"load failed: {exc}")
            traceback.print_exc(file=sys.stderr)

    ready = {
        "type": "ready",
        "plugin": ctx.plugin_name,
        "version": meta.get("version", ""),
        "description": meta.get("description", ""),
        "tools": [
            {k: v for k, v in tool.items() if k != "handler"}
            for tool in ctx.tools
        ],
        "hooks": [h["name"] for h in ctx.hooks],
        "warnings": warnings + ctx.warnings,
    }
    print(json.dumps(ready, ensure_ascii=False), flush=True)

    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        req = None
        try:
            req = json.loads(raw)
            req_id = req.get("id")
            if req.get("hook"):
                event = str(req.get("hook"))
                payload = req.get("payload")
                if not isinstance(payload, dict):
                    payload = {}
                results = []
                for item in ctx.hooks:
                    if item["name"] != event or not item["handler"]:
                        continue
                    try:
                        results.append(invoke_hook(item["handler"], payload))
                    except Exception as exc:
                        traceback.print_exc(file=sys.stderr)
                        results.append({"error": f"{type(exc).__name__}: {exc}"})
                print(json.dumps({"id": req_id, "ok": True, "results": results}, ensure_ascii=False), flush=True)
                continue
            tool_name = req.get("tool")
            entry = next((t for t in ctx.tools if t["name"] == tool_name), None)
            if entry is None:
                raise KeyError(f"unknown tool {tool_name!r}")
            arguments = req.get("arguments")
            if not isinstance(arguments, dict):
                arguments = {}
            extra = {
                "session_id": req.get("session_id", ""),
                "task_id": req.get("task_id", ""),
                "tool_call_id": req.get("tool_call_id", ""),
            }
            output = invoke(entry, arguments, extra)
            print(json.dumps({"id": req_id, "ok": True, "output": output}, ensure_ascii=False), flush=True)
        except Exception as exc:
            traceback.print_exc(file=sys.stderr)
            print(json.dumps({
                "id": req.get("id") if isinstance(req, dict) else None,
                "ok": False,
                "error": f"{type(exc).__name__}: {exc}",
            }, ensure_ascii=False), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
