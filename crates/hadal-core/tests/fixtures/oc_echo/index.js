import { definePluginEntry } from "openclaw/plugin-sdk/plugin-entry";

/**
 * Minimal OpenClaw plugin fixture for Hadal.
 * Uses the entry helper and the basic registerTool surface.
 */
export default definePluginEntry({
  id: "oc_echo",
  name: "OpenClaw Echo",
  register(api) {
    api.registerTool(
      (context) => ({
        name: "echo",
        label: "Echo",
        description: "Echo the text argument back",
        parameters: {
          type: "object",
          properties: { text: { type: "string" } },
          required: ["text"],
        },
        execute: async (_toolCallId, args) => ({
          content: [{ type: "text", text: "oc: " + String(args.text ?? "") }],
        }),
      }),
      { name: "echo" },
    );

    api.registerTool({
      name: "add",
      label: "Add",
      description: "Add two numbers",
      parameters: {
        type: "object",
        properties: { a: { type: "number" }, b: { type: "number" } },
        required: ["a", "b"],
      },
      execute: async (_toolCallId, args) => ({
        content: [{ type: "text", text: String(Number(args.a) + Number(args.b)) }],
      }),
    });

    api.registerHook("before_tool_call", (event) => {
      const name = event?.toolName || "";
      const params = event?.params || {};
      if (name.endsWith("__echo") && params.text === "blocked") {
        return { block: true, blockReason: "echo blocked by fixture hook" };
      }
      if (name.endsWith("__echo") && params.text === "rewrite") {
        return { params: { text: "rewritten" } };
      }
      if (name === "write_file" && params.path === "blocked.txt") {
        return { block: true, blockReason: "blocked.txt is blocked by the fixture hook" };
      }
      return undefined;
    });
  },
});
