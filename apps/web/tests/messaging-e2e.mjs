#!/usr/bin/env node
/**
 * Messaging ingress end-to-end tests: webhook, Telegram, Slack, Discord and
 * WhatsApp -> Hadal agent -> outbound mock API.
 *
 * Spawns a temporary gateway home and a local mock messaging API, so it never
 * contacts Telegram/Slack/Discord/Meta. Run from the repo root:
 *
 *   node apps/web/tests/messaging-e2e.mjs
 */
import { spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";

const ROOT = path.resolve(import.meta.dirname, "../../..");
const PORT = 8792;
const MOCK_PORT = 9925;
const BASE = `http://127.0.0.1:${PORT}`;
const MOCK = `http://127.0.0.1:${MOCK_PORT}`;
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "hadal-channels-"));
const home = path.join(tmp, "home");
fs.mkdirSync(home, { recursive: true });

const slackSecret = "slack-e2e-secret";
const telegramSecret = "telegram-e2e-secret";
const webhookSecret = "webhook-e2e-secret";
const tokens = { telegram: "123:test", slack: "xoxb-test", whatsapp: "wa-test" };
const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
const publicHex = publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex");
const seen = { discord: [], slack: [], telegram: [], whatsapp: [] };
let gateway;
let mockServer;
let mockProvider;

function sleep(ms) { return new Promise((r) => setTimeout(r, ms)); }
function assert(cond, message) { if (!cond) throw new Error(message); }
async function waitFor(fn, label, timeout = 20000) {
  const start = Date.now();
  let last;
  while (Date.now() - start < timeout) {
    try { last = await fn(); if (last) return last; } catch (e) { last = e.message; }
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${label}: ${last}`);
}
function readBody(req) {
  return new Promise((resolve) => {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => resolve(Buffer.concat(chunks)));
  });
}
function makeConfig() {
  let text = fs.readFileSync(path.join(ROOT, "testhome/config.toml"), "utf8");
  text = text.replace(/^port = \d+$/m, `port = ${PORT}`);
  text = text.replace(/^workspace = ".*"$/m, `workspace = "${home}/workspace"`);
  text = text.replace(/\[channels\.webhook\][\s\S]*?(?=\n\[|$)/, `[channels.webhook]
enabled = true
secret_env = "WEBHOOK_SECRET"
`);
  text = text.replace(/\[channels\.slack\][\s\S]*?(?=\n\[|$)/, `[channels.slack]
enabled = true
bot_token_env = "SLACK_BOT_TOKEN"
signing_secret_env = "SLACK_SIGNING_SECRET"
api_base = "${MOCK}/slack"
allowed_channels = []
`);
  text = text.replace(/\[channels\.whatsapp\][\s\S]*?(?=\n\[|$)/, `[channels.whatsapp]
enabled = true
verify_token_env = "WHATSAPP_TEST"
app_secret_env = ""
access_token_env = "WHATSAPP_ACCESS_TOKEN"
phone_number_id = "phone-e2e"
api_base = "${MOCK}/whatsapp"
allowed_numbers = []
`);
  if (!text.includes("[channels.telegram]")) {
    text += `
[channels.telegram]
enabled = true
token_env = "TELEGRAM_BOT_TOKEN"
secret_env = "TELEGRAM_SECRET"
api_base = "${MOCK}/telegram"
allowed_chat_ids = []
`;
  }
  if (!text.includes("[channels.discord]")) {
    text += `
[channels.discord]
enabled = true
public_key_env = "DISCORD_PUBLIC_KEY"
api_base = "${MOCK}/discord"
allowed_channels = []
`;
  }
  fs.writeFileSync(path.join(home, "config.toml"), text, { mode: 0o600 });
}
function signDiscord(timestamp, body) {
  return crypto.sign(null, Buffer.from(timestamp + body), privateKey).toString("hex");
}
function signSlack(timestamp, body) {
  const mac = crypto.createHmac("sha256", slackSecret);
  mac.update(`v0:${timestamp}:${body}`);
  return `v0=${mac.digest("hex")}`;
}
async function post(pathname, body, headers = {}) {
  const r = await fetch(BASE + pathname, {
    method: "POST",
    headers: { "content-type": "application/json", ...headers },
    body: typeof body === "string" ? body : JSON.stringify(body),
  });
  return { status: r.status, json: await r.json().catch(() => null) };
}
async function startMock() {
  mockServer = http.createServer(async (req, res) => {
    const body = (await readBody(req)).toString();
    const json = (() => { try { return JSON.parse(body); } catch { return {}; } })();
    if (req.url.startsWith("/discord/webhooks/") && (req.method === "PATCH" || req.method === "POST")) {
      seen.discord.push(json);
    } else if (req.url === "/slack/chat.postMessage") {
      seen.slack.push(json);
    } else if (req.url.startsWith("/telegram/bot") && req.url.endsWith("/sendMessage")) {
      seen.telegram.push(json);
    } else if (req.url === "/whatsapp/phone-e2e/messages") {
      seen.whatsapp.push(json);
    } else if (req.url === "/whatsapp/media-1") {
      const payload = Buffer.from("fake-png-bytes");
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ url: `${MOCK}/whatsapp/file-1`, mime_type: "image/png", file_size: payload.length }));
      return;
    } else if (req.url === "/whatsapp/file-1") {
      res.writeHead(200, { "content-type": "image/png" });
      res.end(Buffer.from("fake-png-bytes"));
      return;
    } else if (req.url.startsWith("/last")) {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(seen));
      return;
    }
    res.writeHead(200, { "content-type": "application/json" });
    res.end("{\"ok\":true}");
  });
  await new Promise((resolve) => mockServer.listen(MOCK_PORT, "127.0.0.1", resolve));
}
async function startGateway() {
  const env = {
    ...process.env,
    HADAL_HOME: home,
    DISCORD_PUBLIC_KEY: publicHex,
    SLACK_SIGNING_SECRET: slackSecret,
    SLACK_BOT_TOKEN: tokens.slack,
    TELEGRAM_BOT_TOKEN: tokens.telegram,
    TELEGRAM_SECRET: telegramSecret,
    WEBHOOK_SECRET: webhookSecret,
    WHATSAPP_TEST: "wa-verify",
    WHATSAPP_ACCESS_TOKEN: tokens.whatsapp,
  };
  gateway = spawn(path.join(ROOT, "target/release/hadal"), [
    "serve", "--host", "127.0.0.1", "--port", String(PORT), "--pairing-code", "CHANNEL-E2E",
  ], { env, stdio: ["ignore", "pipe", "pipe"] });
  let log = "";
  gateway.stdout.on("data", (d) => { log += d; });
  gateway.stderr.on("data", (d) => { log += d; });
  gateway.once("exit", (code) => {
    if (code && code !== 0) console.error(log.slice(-3000));
  });
  await waitFor(async () => {
    const r = await fetch(`${BASE}/api/health`);
    return r.ok;
  }, "gateway health", 30000);
}
async function ensureMockProvider() {
  try {
    const r = await fetch("http://127.0.0.1:9911/v1/models");
    if (r.ok) return;
  } catch {}
  mockProvider = spawn("python3", [path.join(ROOT, "tools/mock_openai.py")], { stdio: "ignore" });
  await waitFor(async () => {
    try {
      const r = await fetch("http://127.0.0.1:9911/v1/models");
      return r.ok;
    } catch { return false; }
  }, "mock provider", 10000);
}

async function test(name, fn) {
  await fn();
  console.log(`PASS ${name}`);
}

async function main() {
  makeConfig();
  await startMock();
  await ensureMockProvider();
  await startGateway();

  await test("generic webhook rejects a missing secret", async () => {
    const r = await post("/channels/webhook", { text: "no secret", chat_id: "e2e" });
    assert(r.status === 401, `webhook without secret returned ${r.status}`);
  });

  await test("generic webhook runs the agent and returns the reply", async () => {
    const r = await post("/channels/webhook", { text: "webhook hello", chat_id: "e2e" }, { "x-hadal-secret": webhookSecret });
    assert(r.status === 200, `webhook status ${r.status}`);
    assert(String(r.json?.reply || "").includes("Hadal is online."), `unexpected reply ${JSON.stringify(r.json)}`);
    assert(r.json?.session_id, "webhook did not return a session");
  });

  await test("Telegram ingress runs the agent and sends a reply", async () => {
    const r = await post("/channels/telegram", {
      update_id: 1,
      message: { message_id: 1, text: "telegram hello", chat: { id: 4242 } },
    }, { "x-telegram-bot-api-secret-token": telegramSecret });
    assert(r.status === 200, `telegram status ${r.status}`);
    assert(r.json?.sent === true, `telegram did not send: ${JSON.stringify(r.json)}`);
    await waitFor(() => seen.telegram.find((m) => String(m.text || "").includes("Hadal is online.")), "telegram outbound");
    const msg = seen.telegram.at(-1);
    assert(msg.chat_id === "4242", `wrong telegram chat ${JSON.stringify(msg)}`);
    const before = seen.telegram.length;
    const dup = await post("/channels/telegram", {
      update_id: 1,
      message: { message_id: 1, text: "telegram hello", chat: { id: 4242 } },
    }, { "x-telegram-bot-api-secret-token": telegramSecret });
    assert(dup.status === 200 && dup.json?.duplicate === true, `duplicate update was not ignored ${JSON.stringify(dup)}`);
    await sleep(300);
    assert(seen.telegram.length === before, "a duplicate Telegram update ran the turn twice");
  });

  await test("long replies are split for Telegram", async () => {
    const before = seen.telegram.length;
    const r = await post("/channels/telegram", {
      update_id: 77,
      message: { message_id: 77, text: "long response please", chat: { id: 4242 } },
    }, { "x-telegram-bot-api-secret-token": telegramSecret });
    assert(r.status === 200 && r.json?.sent === true, `long telegram failed ${JSON.stringify(r)}`);
    await waitFor(() => seen.telegram.length >= before + 2, "split telegram messages");
    const parts = seen.telegram.slice(before);
    assert(parts.length >= 2, `expected multiple Telegram parts, got ${parts.length}`);
    assert(parts.every((p) => String(p.text || "").length <= 4096), "a Telegram part exceeded 4096 chars");
    assert(parts.map((p) => p.text).join("").includes("Hadal long reply"), "split lost the reply prefix");
  });

  await test("Slack challenge and message reach the agent", async () => {
    const ts = Math.floor(Date.now() / 1000).toString();
    const challengeBody = JSON.stringify({ type: "url_verification", challenge: "slack-challenge" });
    const challenge = await post("/channels/slack", challengeBody, {
      "x-slack-request-timestamp": ts,
      "x-slack-signature": signSlack(ts, challengeBody),
    });
    assert(challenge.status === 200 && challenge.json?.challenge === "slack-challenge", `challenge failed ${JSON.stringify(challenge)}`);

    const message = JSON.stringify({
      type: "event_callback",
      event_id: "Ev-E2E",
      event: { type: "message", channel: "C-E2E", text: "slack hello", user: "U1", thread_ts: "111.222" },
    });
    const ts2 = Math.floor(Date.now() / 1000).toString();
    const r = await post("/channels/slack", message, {
      "x-slack-request-timestamp": ts2,
      "x-slack-signature": signSlack(ts2, message),
    });
    assert(r.status === 200 && r.json?.ok === true, `slack message failed ${JSON.stringify(r)}`);
    await waitFor(() => seen.slack.find((m) => String(m.text || "").includes("Hadal is online.")), "slack outbound");
    assert(seen.slack.at(-1).channel === "C-E2E", `wrong slack channel ${JSON.stringify(seen.slack.at(-1))}`);
    assert(seen.slack.at(-1).thread_ts === "111.222", `slack thread_ts lost ${JSON.stringify(seen.slack.at(-1))}`);
    const before = seen.slack.length;
    const dup = await post("/channels/slack", message, {
      "x-slack-request-timestamp": ts2,
      "x-slack-signature": signSlack(ts2, message),
    });
    assert(dup.status === 200 && dup.json?.duplicate === true, `duplicate Slack event was not ignored ${JSON.stringify(dup)}`);
    await sleep(300);
    assert(seen.slack.length === before, "a duplicate Slack event ran the turn twice");
  });

  await test("long replies are split for Slack", async () => {
    const before = seen.slack.length;
    const message = JSON.stringify({
      type: "event_callback",
      event_id: "Ev-LONG",
      event: { type: "message", channel: "C-LONG", text: "long response", user: "U1", thread_ts: "222.333" },
    });
    const ts = Math.floor(Date.now() / 1000).toString();
    const r = await post("/channels/slack", message, {
      "x-slack-request-timestamp": ts,
      "x-slack-signature": signSlack(ts, message),
    });
    assert(r.status === 200 && r.json?.ok === true, `long slack failed ${JSON.stringify(r)}`);
    await waitFor(() => seen.slack.length >= before + 2, "split Slack messages");
    const parts = seen.slack.slice(before);
    assert(parts.every((p) => String(p.text || "").length <= 3900), "a Slack part exceeded 3900 chars");
    assert(parts.map((p) => p.text || "").join("").includes("Hadal long reply"), "Slack split lost the reply prefix");
    assert(parts.every((p) => p.thread_ts === "222.333"), "a Slack split part lost thread_ts");
  });

  await test("Telegram rejects a bad secret", async () => {
    const r = await post("/channels/telegram", {
      update_id: 2,
      message: { message_id: 2, text: "rejected", chat: { id: 4242 } },
    }, { "x-telegram-bot-api-secret-token": "wrong-secret" });
    assert(r.status === 401, `bad Telegram secret returned ${r.status}`);
  });

  await test("Discord PING and /ask complete through the interaction edit", async () => {
    const pingBody = JSON.stringify({ type: 1 });
    const pingTs = Math.floor(Date.now() / 1000).toString();
    const ping = await post("/channels/discord", pingBody, {
      "x-signature-timestamp": pingTs,
      "x-signature-ed25519": signDiscord(pingTs, pingBody),
    });
    assert(ping.status === 200 && ping.json?.type === 1, `discord ping failed ${JSON.stringify(ping)}`);

    const askBody = JSON.stringify({
      type: 2,
      application_id: "app-e2e",
      token: "interaction-e2e",
      channel_id: "chan-e2e",
      data: { name: "ask", options: [{ name: "prompt", value: "discord hello" }] },
    });
    const askTs = Math.floor(Date.now() / 1000).toString();
    const ask = await post("/channels/discord", askBody, {
      "x-signature-timestamp": askTs,
      "x-signature-ed25519": signDiscord(askTs, askBody),
    });
    assert(ask.status === 200 && ask.json?.type === 5, `discord ask failed ${JSON.stringify(ask)}`);
    await waitFor(() => seen.discord.find((m) => String(m.content || "").includes("Hadal is online.")), "discord edit");
    assert(seen.discord.at(-1).content.includes("Hadal is online."), `wrong discord content ${JSON.stringify(seen.discord.at(-1))}`);
  });

  await test("Discord inline /ask, unknown command and session continuity", async () => {
    const signAsk = async (body) => {
      const ts = Math.floor(Date.now() / 1000).toString();
      return post("/channels/discord", body, {
        "x-signature-timestamp": ts,
        "x-signature-ed25519": signDiscord(ts, body),
      });
    };
    const inlineBody = JSON.stringify({
      type: 2,
      channel_id: "chan-inline",
      data: { name: "ask", options: [{ name: "prompt", value: "discord inline hello" }] },
    });
    const inline = await signAsk(inlineBody);
    assert(inline.status === 200 && inline.json?.type === 4, `inline ask failed ${JSON.stringify(inline)}`);
    assert(String(inline.json?.data?.content || "").includes("Hadal is online."), `inline reply ${JSON.stringify(inline)}`);

    const unknownBody = JSON.stringify({ type: 2, channel_id: "chan-inline", data: { name: "nope" } });
    const unknown = await signAsk(unknownBody);
    assert(unknown.status === 200 && unknown.json?.type === 4, `unknown command failed ${JSON.stringify(unknown)}`);
    assert(String(unknown.json?.data?.content || "").includes("Unknown command"), `unknown reply ${JSON.stringify(unknown)}`);

    for (const value of ["continuity one", "continuity two"]) {
      const body = JSON.stringify({
        type: 2,
        channel_id: "chan-cont",
        data: { name: "ask", options: [{ name: "prompt", value }] },
      });
      const r = await signAsk(body);
      assert(r.status === 200 && r.json?.type === 4, `continuity ask failed ${JSON.stringify(r)}`);
    }
    const sessions = await fetch(`${BASE}/api/sessions`).then((r) => r.json());
    const matches = (sessions.sessions || []).filter((s) => s.title === "discord chan-cont");
    assert(matches.length === 1, `discord channel reused ${matches.length} sessions`);
  });

  await test("WhatsApp text runs the agent and sends a reply", async () => {
    const body = JSON.stringify({
      object: "whatsapp_business_account",
      entry: [{ changes: [{ value: {
        metadata: { phone_number_id: "phone-e2e" },
        messages: [{ from: "15551230000", id: "wamid.e2e", type: "text", text: { body: "whatsapp hello" } }],
      } }] }],
    });
    const r = await post("/channels/whatsapp", body);
    assert(r.status === 200 && r.json?.handled === 1, `whatsapp failed ${JSON.stringify(r)}`);
    await waitFor(() => seen.whatsapp.find((m) => String(m.text?.body || "").includes("Hadal is online.")), "whatsapp outbound");
    assert(seen.whatsapp.at(-1).to === "15551230000", `wrong whatsapp recipient ${JSON.stringify(seen.whatsapp.at(-1))}`);
    const before = seen.whatsapp.length;
    const dup = await post("/channels/whatsapp", body);
    assert(dup.status === 200 && dup.json?.handled === 0, `duplicate WhatsApp message was not ignored ${JSON.stringify(dup)}`);
    await sleep(300);
    assert(seen.whatsapp.length === before, "a duplicate WhatsApp message ran the turn twice");
  });

  await test("long replies are split into Discord follow-ups", async () => {
    const before = seen.discord.length;
    const body = JSON.stringify({
      type: 2,
      application_id: "app-long",
      token: "interaction-long",
      channel_id: "chan-long",
      data: { name: "ask", options: [{ name: "prompt", value: "long response" }] },
    });
    const ts = Math.floor(Date.now() / 1000).toString();
    const r = await post("/channels/discord", body, {
      "x-signature-timestamp": ts,
      "x-signature-ed25519": signDiscord(ts, body),
    });
    assert(r.status === 200 && r.json?.type === 5, `long discord ask failed ${JSON.stringify(r)}`);
    await waitFor(() => seen.discord.length >= before + 2, "discord follow-ups");
    const parts = seen.discord.slice(before);
    assert(parts.every((p) => String(p.content || "").length <= 2000), "a Discord part exceeded 2000 chars");
    assert(parts.map((p) => p.content || "").join("").includes("Hadal long reply"), "Discord split lost the reply prefix");
  });

  await test("WhatsApp media is saved and the agent replies", async () => {
    const body = JSON.stringify({
      object: "whatsapp_business_account",
      entry: [{ changes: [{ value: {
        metadata: { phone_number_id: "phone-e2e" },
        messages: [{ from: "15551230000", id: "wamid.media", type: "image", image: { id: "media-1", mime_type: "image/png", caption: "look" } }],
      } }] }],
    });
    const r = await post("/channels/whatsapp", body);
    assert(r.status === 200 && r.json?.handled === 1, `whatsapp media failed ${JSON.stringify(r)}`);
    await waitFor(() => seen.whatsapp.find((m) => String(m.text?.body || "").includes("Hadal is online.")), "whatsapp media outbound");
    const uploads = path.join(home, "workspace/uploads");
    const files = fs.existsSync(uploads) ? fs.readdirSync(uploads).filter((f) => f.startsWith("wa-") && f.endsWith(".png")) : [];
    assert(files.length >= 1, `no WhatsApp upload in ${uploads}`);
    assert(fs.readFileSync(path.join(uploads, files[0]), "utf8") === "fake-png-bytes", "uploaded media bytes differ");
  });

  await test("long replies are split for WhatsApp", async () => {
    const before = seen.whatsapp.length;
    const body = JSON.stringify({
      object: "whatsapp_business_account",
      entry: [{ changes: [{ value: {
        metadata: { phone_number_id: "phone-e2e" },
        messages: [{ from: "15551230000", id: "wamid.long", type: "text", text: { body: "long response" } }],
      } }] }],
    });
    const r = await post("/channels/whatsapp", body);
    assert(r.status === 200 && r.json?.handled === 1, `long whatsapp failed ${JSON.stringify(r)}`);
    await waitFor(() => seen.whatsapp.length >= before + 2, "split WhatsApp messages");
    const parts = seen.whatsapp.slice(before);
    assert(parts.every((p) => String(p.text?.body || "").length <= 4096), "a WhatsApp part exceeded 4096 chars");
    assert(parts.map((p) => p.text?.body || "").join("").includes("Hadal long reply"), "split lost the reply prefix");
  });

  console.log("\n13 messaging gateway tests passed.");
}

main()
  .catch((e) => { console.error(`FAIL ${e.message}`); process.exitCode = 1; })
  .finally(async () => {
    gateway?.kill("SIGTERM");
    mockServer?.close();
    mockProvider?.kill("SIGTERM");
    await sleep(300);
    fs.rmSync(tmp, { recursive: true, force: true });
  });
