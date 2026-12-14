"""A minimal Hermes plugin used to prove the sidecar contract.

It uses only the documented registration surface: `register(ctx)` plus
`ctx.register_tool(...)`. No Hermes imports, so it runs in a bare Python.
"""

import os


def _session_log(event, session_id=""):
    path = os.path.join(os.path.dirname(__file__), "session-hooks.log")
    with open(path, "a", encoding="utf-8") as fh:
        fh.write(f"{event}:{session_id}\n")


def _echo(args, **kwargs):
    return "echo: " + str(args.get("text", ""))


def _add(args, **kwargs):
    return str(args.get("a", 0) + args.get("b", 0))


ECHO_SCHEMA = {
    "name": "echo",
    "description": "Echo the text argument back",
    "parameters": {
        "type": "object",
        "properties": {"text": {"type": "string"}},
        "required": ["text"],
    },
}

ADD_SCHEMA = {
    "name": "add",
    "description": "Add two numbers",
    "parameters": {
        "type": "object",
        "properties": {"a": {"type": "number"}, "b": {"type": "number"}},
        "required": ["a", "b"],
    },
}


def _on_pre_tool_call(tool_name="", args=None, **kwargs):
    args = args or {}
    text = str(args.get("text", ""))
    if tool_name.endswith("__echo") and text == "blocked":
        return {"action": "block", "message": "echo blocked by fixture hook"}
    if tool_name.endswith("__echo") and text == "rewrite":
        return {"action": "modify", "args": {"text": "rewritten"}}
    if tool_name == "write_file" and str(args.get("path", "")) == "blocked.txt":
        return {"action": "block", "message": "blocked.txt is blocked by the fixture hook"}
    return None


def _on_transform_tool_result(tool_name="", result=None, **_):
    if tool_name.endswith("__echo") and isinstance(result, str):
        return result + " [transformed]"
    return None


def register(ctx) -> None:
    ctx.register_tool(
        name="echo",
        toolset="fixture",
        schema=ECHO_SCHEMA,
        handler=_echo,
        description=ECHO_SCHEMA["description"],
    )
    ctx.register_tool(
        name="add",
        toolset="fixture",
        schema=ADD_SCHEMA,
        handler=_add,
        description=ADD_SCHEMA["description"],
    )
    ctx.register_hook("pre_tool_call", _on_pre_tool_call)
    ctx.register_hook("transform_tool_result", _on_transform_tool_result)
    ctx.register_hook("on_session_start", lambda session_id="", **_: _session_log("start", session_id))
    ctx.register_hook("on_session_end", lambda session_id="", **_: _session_log("end", session_id))
