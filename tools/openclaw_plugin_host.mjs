#!/usr/bin/env node
/**
 * OpenClaw plugin host for Hadal.
 *
 * Loads one OpenClaw plugin directory in a child Node process, calls its
 * register(api), and exposes the tools it registers over newline JSON.
 *
 * Compatibility is deliberately narrow: the basic `registerTool` contract and
 * the `openclaw/plugin-sdk/plugin-entry` entry helpers. Plugins that import
 * deep runtime modules or native packages report a load warning instead of
 * taking down the gateway. Not a sandbox: a native plugin runs with the
 * gateway user's permissions.
 */
import { registerHooks } from "node:module";
import { fileURLToPath, pathToFileURL } from "node:url";
import path from "node:path";
import fs from "node:fs";
import readline from "node:readline";

const pluginDir = path.resolve(process.argv[2] || "");
if (!pluginDir || !fs.existsSync(pluginDir)) {
  process.stdout.write(JSON.stringify({ type: "error", error: "plugin directory missing" }) + "\n");
  process.exit(2);
}

const ENTRY_SHIM = `
export const emptyPluginConfigSchema = () => ({ type: "object", additionalProperties: false, properties: {} });
export const definePluginEntry = (entry) => entry;
export const defineChannelPluginEntry = (entry) => entry;
export const defineProviderPluginEntry = (entry) => entry;
export default { emptyPluginConfigSchema, definePluginEntry, defineChannelPluginEntry, defineProviderPluginEntry };
`;
const RESULT_SHIM = `
export const textResult = (text, details) => ({ content: [{ type: "text", text: String(text) }], details });
export const jsonResult = (value, details) => ({ content: [{ type: "text", text: JSON.stringify(value) }], details });
export const errorResult = (text) => ({ content: [{ type: "text", text: String(text) }], isError: true });
export default { textResult, jsonResult, errorResult };
`;
const NUMBER_SHIM = `
export const parseStrictNonNegativeInteger = (v) => { const n = Number(v); return Number.isInteger(n) && n >= 0 ? n : undefined; };
export const parseStrictPositiveInteger = (v) => { const n = Number(v); return Number.isInteger(n) && n > 0 ? n : undefined; };
export const readClampedInt = (p) => { const n = Number(p?.input?.[p?.key]); return Number.isFinite(n) ? Math.max(0, Math.min(n, p?.hardMax ?? n)) : (p?.defaultValue ?? 0); };
export default { parseStrictNonNegativeInteger, parseStrictPositiveInteger, readClampedInt };
`;
const shims = new Map([
  ["openclaw/plugin-sdk/plugin-entry", ENTRY_SHIM],
  ["openclaw/plugin-sdk/core", ENTRY_SHIM],
  ["openclaw/plugin-sdk/tool-results", RESULT_SHIM],
  ["openclaw/plugin-sdk/number-runtime", NUMBER_SHIM],
]);

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (shims.has(specifier)) {
      return {
        url: "data:text/javascript," + encodeURIComponent(shims.get(specifier)),
        shortCircuit: true,
      };
    }
    if (specifier.startsWith("openclaw/")) {
      return {
        url: "data:text/javascript," + encodeURIComponent(
          "const deny = (name) => () => { throw new Error('Hadal OpenClaw host: ' + name + ' is not available'); };\nexport default new Proxy({}, { get: (_t, name) => deny(String(name)) });\n"
        ),
        shortCircuit: true,
      };
    }
    // Source TS plugins import "./x.js"; a source checkout only has x.ts.
    if (specifier.startsWith(".") && specifier.endsWith(".js") && context.parentURL?.startsWith("file:")) {
      const target = path.resolve(path.dirname(fileURLToPath(context.parentURL)), specifier);
      const ts = target.slice(0, -3) + ".ts";
      if (!fs.existsSync(target) && fs.existsSync(ts)) {
        return { url: pathToFileURL(ts).href, shortCircuit: true };
      }
    }
    return nextResolve(specifier, context);
  },
});

const warnings = [];
const tools = [];
const hooks = [];
const pendingToolRegistrations = [];

function addHook(events, handler, opts = {}) {
  if (typeof handler !== "function") return;
  for (const name of Array.isArray(events) ? events : [events]) {
    hooks.push({ name: String(name), handler, opts });
  }
}

function jsonable(value) {
  if (value == null || typeof value === "string" || typeof value === "number" || typeof value === "boolean") return value;
  if (Array.isArray(value)) return value.map(jsonable);
  if (typeof value === "object") {
    const out = {};
    for (const [k, v] of Object.entries(value)) out[k] = jsonable(v);
    return out;
  }
  return String(value);
}

function toolList(value) {
  if (!value) return [];
  return Array.isArray(value) ? value.flatMap(toolList) : [value];
}

async function addTool(tool, opts = {}) {
  if (!tool) return;
  if (Array.isArray(tool)) {
    for (const item of tool) await addTool(item, opts);
    return;
  }
  if (typeof tool === "function") {
    try {
      const made = await tool({ sessionKey: "hadal", config: {}, logger: apiLogger });
      for (const t of toolList(made)) await addTool(t, opts);
    } catch (e) {
      warnings.push(`tool factory failed: ${e?.message || e}`);
    }
    return;
  }
  if (typeof tool.create === "function") {
    try {
      const made = await tool.create({ sessionKey: "hadal", config: {}, logger: apiLogger });
      for (const t of toolList(made)) await addTool(t, opts);
    } catch (e) {
      warnings.push(`contextVersion tool failed: ${e?.message || e}`);
    }
    return;
  }
  const name = tool.name || opts.name || (opts.names && opts.names[0]);
  if (!name) {
    warnings.push("registerTool ignored: no name");
    return;
  }
  tools.push({
    name: String(name),
    description: String(tool.description || tool.label || opts.description || ""),
    parameters: tool.parameters || tool.inputSchema || { type: "object", properties: {} },
    execute: tool.execute,
    optional: Boolean(opts.optional),
  });
}

const apiLogger = {
  debug: (...a) => console.error("[openclaw]", ...a),
  info: (...a) => console.error("[openclaw]", ...a),
  warn: (...a) => { warnings.push(a.join(" ")); console.error("[openclaw]", ...a); },
  error: (...a) => console.error("[openclaw]", ...a),
};

const api = {
  id: "hadal-openclaw-host",
  config: {},
  logger: apiLogger,
  runtime: {
    gateway: {
      request: async () => { throw new Error("gateway RPC is not available in the Hadal host"); },
    },
  },
  resolvePath: (p) => path.resolve(pluginDir, p),
  registerTool: (tool, opts) => {
    pendingToolRegistrations.push(addTool(tool, opts));
  },
  registerToolMetadata: () => {},
  registerHook: (events, handler, opts) => addHook(events, handler, opts),
  on: (events, handler, opts) => addHook(events, handler, opts),
  registerChannel: () => warnings.push("registerChannel ignored in this host"),
  registerProvider: () => warnings.push("registerProvider ignored in this host"),
  registerService: () => warnings.push("registerService ignored in this host"),
  registerGatewayMethod: () => warnings.push("registerGatewayMethod ignored in this host"),
  registerHttpRoute: () => warnings.push("registerHttpRoute ignored in this host"),
  registerCli: () => {},
  registerCommand: () => {},
  registerNodeInvokePolicy: () => {},
  registerAgentToolResultMiddleware: () => {},
  registerMcpServerConnectionResolver: () => {},
};

function findEntry(mod) {
  if (mod && typeof mod.register === "function") return mod;
  if (mod?.default && typeof mod.default.register === "function") return mod.default;
  if (mod?.plugin && typeof mod.plugin.register === "function") return mod.plugin;
  return null;
}

let meta = { id: path.basename(pluginDir), name: path.basename(pluginDir), version: "", description: "" };
try {
  const manifest = path.join(pluginDir, "openclaw.plugin.json");
  if (fs.existsSync(manifest)) {
    const m = JSON.parse(fs.readFileSync(manifest, "utf8"));
    meta = {
      id: m.id || meta.id,
      name: m.name || meta.name,
      version: m.version || m.release?.version || "",
      description: m.description || "",
      contracts: m.contracts || {},
      mcpServers: m.mcpServers || {},
      skills: m.skills || [],
    };
  }
} catch (e) {
  warnings.push(`manifest parse failed: ${e?.message || e}`);
}

try {
  const candidates = ["index.ts", "index.mts", "index.js", "index.mjs", "dist/index.js"];
  const entryFile = candidates.map((f) => path.join(pluginDir, f)).find((p) => fs.existsSync(p));
  if (!entryFile) throw new Error("no index.ts/index.js entry");
  const mod = await import(pathToFileURL(entryFile).href);
  const entry = findEntry(mod);
  if (!entry) throw new Error("no register(api) export");
  const result = entry.register(api);
  if (result && typeof result.then === "function") await result;
  await Promise.all(pendingToolRegistrations);
} catch (e) {
  warnings.push(`load failed: ${e?.message || e}`);
  console.error("[openclaw] load failed:", e?.stack || e);
}

const ready = {
  type: "ready",
  plugin: meta.id,
  name: meta.name,
  version: meta.version,
  description: meta.description,
  tools: tools.map(({ execute, ...rest }) => ({
    ...rest,
    mutating: !/^(read|list|get|search|fetch|status)/i.test(rest.name),
  })),
  hooks: hooks.map((h) => h.name),
  warnings,
  contracts: meta.contracts || {},
  mcpServers: meta.mcpServers || {},
};
process.stdout.write(JSON.stringify(ready) + "\n");
function normalize(result) {
  if (result == null) return { ok: true, output: "" };
  if (typeof result === "string") return { ok: true, output: result };
  if (Array.isArray(result?.content)) {
    const text = result.content
      .map((c) => (c && c.type === "text" ? c.text : c?.text || ""))
      .filter(Boolean)
      .join("\n");
    return { ok: !result.isError, output: text || JSON.stringify(result.details ?? result.content) };
  }
  if (typeof result?.output === "string") return { ok: result.ok !== false, output: result.output };
  return { ok: true, output: JSON.stringify(result) };
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
for await (const raw of rl) {
  if (!raw.trim()) continue;
  let req = null;
  try {
    req = JSON.parse(raw);
    if (req.hook) {
      const event = req.event && typeof req.event === "object" ? req.event : {};
      const ctx = req.ctx && typeof req.ctx === "object" ? req.ctx : {};
      const results = [];
      for (const h of hooks) {
        if (h.name !== req.hook) continue;
        try {
          results.push(jsonable(await h.handler(event, ctx)));
        } catch (e) {
          results.push({ error: `${e?.name || "Error"}: ${e?.message || e}` });
        }
      }
      process.stdout.write(JSON.stringify({ id: req.id, ok: true, results }) + "\n");
      continue;
    }
    const tool = tools.find((t) => t.name === req.tool);
    if (!tool) throw new Error(`unknown tool '${req.tool}'`);
    if (typeof tool.execute !== "function") throw new Error(`tool '${req.tool}' has no execute`);
    const result = await tool.execute(String(req.id ?? "hadal"), req.arguments || {}, undefined, () => {});
    const normalized = normalize(result);
    process.stdout.write(JSON.stringify({
      id: req.id,
      ok: normalized.ok,
      output: normalized.output,
      is_error: !normalized.ok,
    }) + "\n");
  } catch (e) {
    process.stdout.write(JSON.stringify({
      id: req?.id ?? null,
      ok: false,
      error: `${e?.name || "Error"}: ${e?.message || e}`,
      is_error: true,
    }) + "\n");
  }
}
