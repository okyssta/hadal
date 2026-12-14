#!/usr/bin/env node
/**
 * Dependency-free web app end-to-end tests over the Chrome DevTools Protocol.
 *
 * Prerequisite: a running Hadal gateway with loopback trust (the normal
 * `HADAL_HOME=testhome ./target/release/hadal serve` setup), a local provider
 * that answers, and the Chromium binary below.
 *
 * Run: node apps/web/tests/web-e2e.mjs http://127.0.0.1:8788
 */
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const BASE = (process.argv[2] || process.env.HADAL_URL || "http://127.0.0.1:8788").replace(/\/$/, "");
const CHROME = process.env.CHROME_BIN ||
  "/root/.cache/ms-playwright/chromium-1248/chrome-linux-arm64/chrome";
const PORT = Number(process.env.CDP_PORT || 9333);
const PAIR_CODE = process.env.PAIR_CODE || "";
const profile = fs.mkdtempSync(path.join(os.tmpdir(), "hadal-web-e2e-"));
let chrome;
let ws;
let seq = 0;
const pending = new Map();
const exceptions = [];
const pass = [];
let targetId = null;
let dialogPrompt = null;

function sleep(ms) { return new Promise((r) => setTimeout(r, ms)); }
function assert(cond, message) {
  if (!cond) throw new Error(message);
}
function cdp(method, params = {}) {
  const id = ++seq;
  ws.send(JSON.stringify({ id, method, params }));
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject, method });
    setTimeout(() => {
      if (pending.has(id)) {
        pending.delete(id);
        reject(new Error(`CDP ${method} timed out`));
      }
    }, 30000);
  });
}
async function evaluate(expression) {
  const out = await cdp("Runtime.evaluate", {
    expression: `(async () => { ${expression} })()`,
    awaitPromise: true,
    returnByValue: true,
    userGesture: true,
  });
  if (out.exceptionDetails) {
    throw new Error(out.exceptionDetails.text || "Runtime.evaluate failed");
  }
  return out.result?.value;
}
async function waitFor(expression, label, timeout = 15000) {
  const start = Date.now();
  let last;
  while (Date.now() - start < timeout) {
    try {
      last = await evaluate(`return !!(${expression});`);
      if (last) return;
    } catch (e) {
      last = e.message;
    }
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${label}`);
}
async function click(selector) {
  const ok = await evaluate(`
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return false;
    el.click();
    return true;
  `);
  assert(ok, `missing element ${selector}`);
}
async function fill(selector, value) {
  const ok = await evaluate(`
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return false;
    el.value = ${JSON.stringify(value)};
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.focus();
    return true;
  `);
  assert(ok, `missing input ${selector}`);
}
async function text(selector) {
  return evaluate(`
    const el = document.querySelector(${JSON.stringify(selector)});
    return el ? el.innerText : '';
  `);
}
async function navigate(url) {
  await cdp("Page.navigate", { url });
  await waitFor(`document.readyState === 'complete'`, "document ready");
  await sleep(500);
  await evaluate(`
    window.__af = (url, opts = {}) => {
      const t = localStorage.getItem('hadal_token');
      opts.headers = Object.assign({}, opts.headers, t ? { authorization: 'Bearer ' + t } : {});
      return fetch(url, opts);
    };
  `);
}
async function startChat(prompt) {
  // General UI tests use the chat-completions mock, not the Responses route
  // left behind by the provider-switch test.
  await evaluate(`
    const s = document.querySelector('#modelPick');
    const o = s && [...s.options].find((x) => x.value === 'mock/mock-1');
    if (o) { s.value = o.value; s.dispatchEvent(new Event('change', { bubbles: true })); }
  `);
  await sleep(200);
  await click("#newBtn");
  await waitFor(`document.querySelector('#heroInput')`, "home composer");
  await fill("#heroInput", prompt);
  await click("#heroSend");
  await waitFor(`document.querySelectorAll('#thread .msg.user').length >= 1`, "user message", 8000);
}
async function waitIdle() {
  await waitFor(`!document.querySelector('#chatSend')?.classList.contains('stop')`, "turn idle", 30000);
}
async function test(name, fn) {
  await fn();
  pass.push(name);
  console.log(`PASS ${name}`);
}

async function main() {
  assert(fs.existsSync(CHROME), `Chromium not found at ${CHROME}`);
  chrome = spawn(CHROME, [
    "--headless=new",
    "--no-sandbox",
    "--disable-gpu",
    "--disable-dev-shm-usage",
    `--remote-debugging-port=${PORT}`,
    `--user-data-dir=${profile}`,
    "--window-size=1280,900",
    "about:blank",
  ], { stdio: "ignore" });

  let info;
  for (let i = 0; i < 100; i++) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`);
      if (r.ok) { info = await r.json(); break; }
    } catch {}
    await sleep(100);
  }
  assert(info, "Chrome DevTools endpoint did not start");

  const target = await fetch(`http://127.0.0.1:${PORT}/json/new?${encodeURIComponent("about:blank")}`, { method: "PUT" }).then((r) => r.json());
  targetId = target.id;
  ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.onopen = resolve;
    ws.onerror = reject;
  });
  ws.onmessage = (event) => {
    const msg = JSON.parse(event.data);
    if (msg.id && pending.has(msg.id)) {
      const p = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) p.reject(new Error(`${p.method}: ${msg.error.message}`));
      else p.resolve(msg.result);
    } else if (msg.method === "Runtime.exceptionThrown") {
      const d = msg.params?.exceptionDetails;
      exceptions.push(d?.exception?.description || d?.text || "unknown exception");
    } else if (msg.method === "Page.javascriptDialogOpening") {
      const params = { accept: true };
      if (dialogPrompt != null) params.promptText = dialogPrompt;
      dialogPrompt = null;
      cdp("Page.handleJavaScriptDialog", params).catch(() => {});
    }
  };
  await cdp("Page.enable");
  await cdp("Runtime.enable");
  const downloads = path.join(profile, "downloads");
  fs.mkdirSync(downloads, { recursive: true });
  try {
    await cdp("Browser.setDownloadBehavior", { behavior: "allow", downloadPath: downloads, eventsEnabled: true });
  } catch {}
  await evaluate(`
    window.__af = (url, opts = {}) => {
      const t = localStorage.getItem('hadal_token');
      opts.headers = Object.assign({}, opts.headers, t ? { authorization: 'Bearer ' + t } : {});
      return fetch(url, opts);
    };
  `);

  if (PAIR_CODE) {
    await test("pairing gate rejects a bad code and accepts the printed one", async () => {
      await navigate(BASE + "/");
      await waitFor(`!document.querySelector('#gate').hidden`, "pairing gate");
      await fill("#code", "NOPE-00000");
      await click("#pairBtn");
      await waitFor(`document.querySelector('#pairErr').innerText.trim().length > 0`, "pairing error", 12000);
      const stillGated = await evaluate(`return !document.querySelector('#gate').hidden`);
      assert(stillGated, "gate disappeared after a bad pairing code");
      await fill("#code", PAIR_CODE);
      await click("#pairBtn");
      await waitFor(`document.querySelector('#app') && getComputedStyle(document.querySelector('#app')).display === 'grid'`, "app after pairing", 20000);
      const token = await evaluate(`return localStorage.getItem('hadal_token') || '';`);
      assert(token.length > 20, "pairing did not persist a device token");
      const unauth = await evaluate(`return (await fetch('/api/sessions')).status;`);
      assert(unauth === 401, `unauthenticated sessions returned ${unauth}`);
      const authed = await evaluate(`return (await fetch('/api/sessions', { headers: { authorization: 'Bearer ' + localStorage.getItem('hadal_token') } })).status;`);
      assert(authed === 200, `authenticated sessions returned ${authed}`);
    });
  }

  await test("app boots and loads providers", async () => {
    await navigate(BASE + "/");
    await waitFor(`document.querySelector('#app') && getComputedStyle(document.querySelector('#app')).display === 'grid'`, "app shell");
    await waitFor(`document.querySelector('#sessions .s-row') || document.querySelector('#sessions .s-empty')`, "session list");
    const options = await evaluate(`return document.querySelectorAll('#modelPick option').length;`);
    assert(options > 0, "model picker has no options");
  });

  await test("new chat streams a complete answer", async () => {
    await startChat("web e2e hello");
    await waitFor(`document.querySelector('#thread').innerText.includes('Hadal is online.')`, "streamed answer");
    await waitIdle();
    const users = await evaluate(`return document.querySelectorAll('#thread .msg.user').length;`);
    const assistants = await evaluate(`return document.querySelectorAll('#thread .msg.assistant').length;`);
    assert(users === 1, `expected one user message, got ${users}`);
    assert(assistants === 1, `expected one assistant message, got ${assistants}`);
  });

  await test("tool approval allows a real write", async () => {
    await startChat("make a file");
    await waitFor(`document.querySelector('.approval [data-allow]')`, "approval card", 20000);
    await click(".approval [data-allow]");
    await waitFor(`document.querySelector('#thread').innerText.includes('Done — wrote')`, "tool result answer", 30000);
    await waitIdle();
    const exists = await evaluate(`
      const r = await window.__af('/api/artifacts/file?path=demo.txt');
      return r.ok;
    `);
    assert(exists, "demo.txt was not readable through the artifacts API");
  });

  await test("regenerate keeps one user turn and one answer", async () => {
    await startChat("regenerate web test");
    await waitFor(`document.querySelector('#thread').innerText.includes('Hadal is online.')`, "first answer");
    await waitIdle();
    await click("#regenBtn");
    await waitFor(`!document.querySelector('#regenBtn').disabled`, "regenerate accepted");
    await waitFor(`document.querySelector('#thread').innerText.includes('Hadal is online.')`, "replacement answer", 20000);
    await waitIdle();
    const users = await evaluate(`return document.querySelectorAll('#thread .msg.user').length;`);
    const assistants = await evaluate(`return document.querySelectorAll('#thread .msg.assistant').length;`);
    assert(users === 1, `regenerate duplicated the prompt: ${users} user messages`);
    assert(assistants === 1, `regenerate duplicated the answer: ${assistants} assistant messages`);
  });

  await test("branch opens a fresh transcript", async () => {
    await click("#forkBtn");
    await waitFor(`document.querySelector('#tbTitle').innerText.endsWith('(branch)')`, "branched title", 20000);
    await waitFor(`!document.querySelector('#forkBtn').disabled`, "branch complete");
    const title = await text("#tbTitle");
    assert(title.includes("(branch)"), `unexpected branch title ${title}`);
    const rows = await evaluate(`return document.querySelectorAll('#thread .msg.user').length;`);
    assert(rows === 1, `branch should copy one visible user turn, got ${rows}`);
  });

  await test("model picker switches provider for a new chat", async () => {
    await click("#newBtn");
    await waitFor(`document.querySelector('#heroInput')`, "home");
    const changed = await evaluate(`
      const s = document.querySelector('#modelPick');
      const opt = [...s.options].find((o) => o.value.startsWith('mockresponses/'));
      if (!opt) return false;
      s.value = opt.value;
      s.dispatchEvent(new Event('change', { bubbles: true }));
      return true;
    `);
    assert(changed, "mockresponses option is missing");
    await sleep(200);
    await fill("#heroInput", "responses from web");
    await click("#heroSend");
    await waitFor(`document.querySelector('#thread').innerText.includes('responses works')`, "responses answer", 20000);
    await waitIdle();
    const chosen = await evaluate(`return document.querySelector('#modelPick').value;`);
    assert(chosen.startsWith("mockresponses/"), `route did not stick: ${chosen}`);
  });

  await test("sidebar panels render", async () => {
    for (const [view, heading] of [["tools", "Tools"], ["workflows", "Workflows"], ["artifacts", "Artifacts"], ["knowledge", "Knowledge"], ["audit", "Audit"], ["profile", "Profile"], ["screen", "Screen"]]) {
      await click(`[data-view="${view}"]`);
      await waitFor(`document.querySelector('#panelView').innerText.startsWith(${JSON.stringify(heading)})`, `${view} panel`, 12000);
    }
    await waitFor(`document.querySelector('#screenShot') && document.querySelector('#screenShot').naturalWidth > 0`, "screen image", 15000);
  });

  await test("session search finds a message", async () => {
    await startChat("unique search marker 31415");
    await waitFor(`document.querySelector('#thread').innerText.includes('Hadal is online.')`, "search seed answer");
    await waitIdle();
    await click("#sessionSearchBtn");
    await waitFor(`document.querySelector('#sessSearchQ')`, "session search modal");
    await fill("#sessSearchQ", "31415");
    await click("#sessSearchGo");
    await waitFor(`document.querySelector('#sessSearchResults').innerText.includes('unique search marker 31415')`, "search hit", 12000);
    await click(".modal [data-close]");
    await sleep(300);
  });

  await test("artifact preview shows the written file", async () => {
    await click(`[data-view="artifacts"]`);
    await waitFor(`document.querySelector('[data-file="demo.txt"]')`, "artifact row", 12000);
    await click('[data-file="demo.txt"]');
    await waitFor(`document.querySelector('#modalBody').innerText.includes('Hadal wrote this file.')`, "artifact preview", 12000);
    await click("#modalBody [data-close]");
    await sleep(300);
  });

  await test("settings lists live provider models", async () => {
    await click("#settingsBtn");
    await waitFor(`document.querySelector('[data-provider-models="mock"]')`, "provider models button", 12000);
    await click('[data-provider-models="mock"]');
    await waitFor(`document.querySelector('#modalBody').innerText.includes('mock-1')`, "live model list", 12000);
    await click("#modalBody [data-close]");
    await sleep(300);
  });

  await test("denying a tool leaves an audited denial", async () => {
    await startChat("make a file deny e2e");
    await waitFor(`document.querySelector('.approval [data-deny]')`, "deny approval card", 20000);
    await click(".approval [data-deny]");
    await waitFor(`document.querySelector('.tool.err')`, "denied tool card", 20000);
    await waitIdle();
    const denied = await evaluate(`
      const r = await window.__af('/api/audit?limit=100');
      const j = await r.json();
      return (j.entries || []).some((e) => e.tool === 'write_file' && e.decision === 'denied');
    `);
    assert(denied, "no denied write_file entry in the audit ledger");
  });

  await test("memory can be added and searched from Knowledge", async () => {
    await click(`[data-view="knowledge"]`);
    await waitFor(`document.querySelector('#memNew')`, "knowledge panel", 12000);
    await fill("#memNew", "web e2e memory 98765");
    await click("#memAdd");
    await waitFor(`document.querySelector('#memList').innerText.includes('web e2e memory 98765')`, "saved memory", 12000);
    await fill("#memQ", "98765");
    await click("#memSearch");
    await waitFor(`document.querySelector('#memList').innerText.includes('web e2e memory 98765')`, "memory search hit", 12000);
  });

  await test("a bot can be created from the sidebar", async () => {
    await click("#botAddBtn");
    await waitFor(`document.querySelector('#bot_id')`, "bot modal", 12000);
    await fill("#bot_id", "web-e2e-bot");
    await fill("#bot_name", "Web E2E Bot");
    await fill("#bot_emoji", "🧪");
    await fill("#bot_description", "Created by the browser test");
    await fill("#bot_system_extra", "Answer in one sentence.");
    await click("#botSave");
    await waitFor(`document.querySelector('[data-bot="web-e2e-bot"]')`, "created bot row", 12000);
    await evaluate(`await window.__af('/api/bots/web-e2e-bot', { method: 'DELETE' });`);
  });

  await test("session can be renamed and deleted", async () => {
    await startChat("rename and delete e2e");
    await waitFor(`document.querySelector('#thread').innerText.includes('Hadal is online.')`, "rename seed answer");
    await waitIdle();
    dialogPrompt = "Renamed by Web E2E";
    await click(".s-row.on [data-ren]");
    await waitFor(`document.querySelector('#tbTitle').innerText === 'Renamed by Web E2E'`, "renamed title", 12000);
    dialogPrompt = null;
    await click(".s-row.on [data-del]");
    await waitFor(`!document.querySelector('#sessions').innerText.includes('Renamed by Web E2E')`, "deleted session", 12000);
    await waitFor(`document.querySelector('#toast').innerText.includes('Session deleted')`, "delete confirmation", 12000);
  });

  await test("stop cancels a slow turn", async () => {
    await startChat("slow response please");
    await waitFor(`document.querySelector('#chatSend').classList.contains('stop')`, "streaming state", 10000);
    await click("#chatSend");
    await waitFor(`document.querySelector('#toast').innerText.includes('Stopped')`, "stopped toast", 15000);
    await waitIdle();
    const stopped = await evaluate(`return document.querySelector('#thread').innerText.toLowerCase().includes('cancelled') || document.querySelector('#toast').innerText.includes('Stopped');`);
    assert(stopped, "cancellation was not reported");
  });

  await test("session survives a page reload", async () => {
    await startChat("reload persistence 24680");
    await waitFor(`document.querySelector('#thread').innerText.includes('Hadal is online.')`, "reload seed answer");
    await waitIdle();
    await navigate(BASE + "/");
    await waitFor(`document.querySelector('#app') && getComputedStyle(document.querySelector('#app')).display === 'grid'`, "app after reload");
    const opened = await evaluate(`
      const row = [...document.querySelectorAll('#sessions .s-row')].find((x) => x.innerText.includes('reload persistence 24680'));
      if (!row) return false;
      row.click();
      return true;
    `);
    assert(opened, "session row missing after reload");
    await waitFor(`document.querySelector('#thread').innerText.includes('reload persistence 24680')`, "restored prompt", 12000);
    await waitFor(`document.querySelector('#thread').innerText.includes('Hadal is online.')`, "restored answer", 12000);
  });

  await test("transcript exports as Markdown", async () => {
    await startChat("export transcript 13579");
    await waitFor(`document.querySelector('#thread').innerText.includes('Hadal is online.')`, "export seed answer");
    await waitIdle();
    // A reload can replace the browser context's download target; re-arm it.
    try {
      await cdp("Browser.setDownloadBehavior", { behavior: "allow", downloadPath: downloads, eventsEnabled: true });
    } catch {}
    await click("#exportBtn");
    let file = null;
    for (let i = 0; i < 100 && !file; i++) {
      const names = fs.existsSync(downloads) ? fs.readdirSync(downloads).filter((f) => f.endsWith(".md")) : [];
      if (names.length) file = path.join(downloads, names[0]);
      else await sleep(100);
    }
    assert(file, "export did not download a Markdown file");
    const body = fs.readFileSync(file, "utf8");
    assert(body.includes("export transcript 13579"), "export lost the user prompt");
    assert(body.includes("Hadal is online."), "export lost the assistant answer");
  });

  await test("mobile drawer opens and closes", async () => {
    await cdp("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
    await navigate(BASE + "/");
    await waitFor(`document.querySelector('#app') && getComputedStyle(document.querySelector('#app')).display === 'grid'`, "mobile app", 10000);
    await click("#menuBtn");
    await sleep(300);
    const open = await evaluate(`return document.querySelector('#app').classList.contains('drawer');`);
    assert(open, "mobile drawer did not open");
    await click("#scrim");
    await sleep(300);
    const closed = await evaluate(`return !document.querySelector('#app').classList.contains('drawer');`);
    assert(closed, "mobile drawer did not close");
    await cdp("Emulation.clearDeviceMetricsOverride");
  });

  if (PAIR_CODE) {
    await test("revoking the device invalidates its token", async () => {
      await navigate(BASE + "/");
      await waitFor(`document.querySelector('#app') && getComputedStyle(document.querySelector('#app')).display === 'grid'`, "app before revoke");
      await click("#settingsBtn");
      await waitFor(`document.querySelector('[data-revoke]')`, "device row", 12000);
      const oldToken = await evaluate(`return localStorage.getItem('hadal_token') || '';`);
      assert(oldToken.length > 20, "no device token before revoke");
      await click("[data-revoke]");
      await waitFor(`document.querySelector('#toast').innerText.includes('Device revoked')`, "revoked toast", 12000);
      const status = await evaluate(`return (await fetch('/api/sessions', { headers: { authorization: 'Bearer ' + ${JSON.stringify(oldToken)} } })).status;`);
      assert(status === 401, `revoked token still returned ${status}`);
      await navigate(BASE + "/");
      await waitFor(`!document.querySelector('#gate').hidden`, "gate after revoke", 12000);
      const cleared = await evaluate(`return localStorage.getItem('hadal_token') === null || localStorage.getItem('hadal_token') === '';`);
      assert(cleared, "revoked token was not cleared from localStorage");
    });
  }

  assert(exceptions.length === 0, `uncaught browser exceptions: ${exceptions.join(" | ")}`);
  console.log(`\n${pass.length} web tests passed.`);
}

main()
  .catch((error) => {
    console.error(`FAIL ${error.message}`);
    process.exitCode = 1;
  })
  .finally(async () => {
    try { await fetch(`http://127.0.0.1:${PORT}/json/close/${targetId}`); } catch {}
    try { ws?.close(); } catch {}
    chrome?.kill("SIGTERM");
    await sleep(700);
    try {
      fs.rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    } catch {}
  });
