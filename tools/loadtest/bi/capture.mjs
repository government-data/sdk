// capture.mjs JAR OUTDIR [DASHBOARD_IDS...]: headless Chrome signed in with the core's session
// cookies of JAR opens each Superset dashboard in the core's frame, clicks every tab, and keeps
// every POST /bi/api/v1/chart/data body it sends (OUTDIR/queries.json) with the time each
// dashboard took until its chart requests were all answered (OUTDIR/loads.json).
import { spawn } from "child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync, mkdirSync } from "fs";
import { tmpdir } from "os";
import { join } from "path";

const [jar, out, ...ids] = process.argv.slice(2);
const BASE = process.env.BASE; if (!BASE) throw new Error("set BASE=https://<domain>");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
mkdirSync(out, { recursive: true });

const port = 9333 + Math.floor(Math.random() * 500);
const dir = mkdtempSync(join(tmpdir(), "cdp-"));
const chrome = spawn("google-chrome-stable", ["--headless=new", `--remote-debugging-port=${port}`,
  `--user-data-dir=${dir}`, "--window-size=1600,1000", "--no-first-run", "--disable-gpu", "about:blank"], { stdio: "ignore" });
let ws;
for (let i = 0; i < 80 && !ws; i++) {
  try { const l = await (await fetch(`http://127.0.0.1:${port}/json`)).json(); const p = l.find((t) => t.type === "page"); if (p) ws = p.webSocketDebuggerUrl; } catch {}
  if (!ws) await sleep(250);
}
const sock = new WebSocket(ws);
await new Promise((r, j) => { sock.onopen = r; sock.onerror = j; });
let id = 0; const waiting = new Map(); const listeners = [];
sock.onmessage = (m) => {
  const msg = JSON.parse(m.data);
  if (msg.id && waiting.has(msg.id)) { const { r, j } = waiting.get(msg.id); waiting.delete(msg.id); msg.error ? j(new Error(msg.error.message)) : r(msg.result); }
  else if (msg.method) for (const f of listeners) f(msg);
};
const send = (method, params = {}) => new Promise((r, j) => { const n = ++id; waiting.set(n, { r, j }); sock.send(JSON.stringify({ id: n, method, params })); });
await send("Target.setAutoAttach", { autoAttach: true, waitForDebuggerOnStart: false, flatten: true });
await send("Page.enable"); await send("Network.enable"); await send("Runtime.enable");
for (const line of readFileSync(jar, "utf8").split("\n")) {
  const f = line.replace(/^#HttpOnly_/, "").split("\t");
  if (f.length < 7 || line.startsWith("# ")) continue;
  await send("Network.setCookie", { domain: f[0].replace(/^\./, ""), path: f[2], secure: f[3] === "TRUE", name: f[5], value: f[6].trim(), httpOnly: line.startsWith("#HttpOnly_") });
}
const pending = new Map(); const queries = []; let current = null; let lastDone = 0; const statuses = {};
listeners.push((msg) => {
  if (msg.method === "Network.requestWillBeSent") {
    const r = msg.params.request;
    if (r.method === "POST" && r.url.includes("/api/v1/chart/data")) {
      pending.set(msg.params.requestId, Date.now());
      if (r.postData) queries.push({ dashboard: current, url: r.url.replace(BASE, ""), body: JSON.parse(r.postData) });
    }
  } else if (msg.method === "Network.responseReceived" && pending.has(msg.params.requestId)) {
    statuses[msg.params.response.status] = (statuses[msg.params.response.status] || 0) + 1;
  } else if ((msg.method === "Network.loadingFinished" || msg.method === "Network.loadingFailed") && pending.has(msg.params.requestId)) {
    pending.delete(msg.params.requestId); lastDone = Date.now();
  }
});
// The Superset session: its sign-in through the core.
await send("Page.navigate", { url: `${BASE}/bi/login/` }); await sleep(6000);
const loads = [];
const evalIn = async (expr) => (await send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true })).result.value;
for (const d of ids) {
  current = d; const before = queries.length; const t0 = Date.now(); lastDone = t0;
  await send("Page.navigate", { url: `${BASE}/bi/superset/dashboard/${d}/?standalone=1` });
  // until no chart request is open for 4 s (at most 180 s)
  while (Date.now() - t0 < 180000) { await sleep(500); if (pending.size === 0 && queries.length > before && Date.now() - lastDone > 4000) break; }
  const first = { dashboard: d, tab: 0, ms: lastDone - t0, charts: queries.length - before };
  loads.push(first);
  // every other tab, clicked in turn (Superset's tabs are [role=tab])
  const tabs = await evalIn(`((d)=>{const f=[...d.querySelectorAll('iframe')].map(i=>{try{return i.contentDocument}catch{return null}}).filter(Boolean);for(const x of [d,...f]){const t=x.querySelectorAll('.ant-tabs-tab');if(t.length)return t}return []})(document).length`) || 0;
  console.log("tabs", tabs);
  for (let t = 1; t < tabs; t++) {
    const b = queries.length; const s = Date.now(); lastDone = s;
    await evalIn(`(((d)=>{const f=[...d.querySelectorAll('iframe')].map(i=>{try{return i.contentDocument}catch{return null}}).filter(Boolean);for(const x of [d,...f]){const t=x.querySelectorAll('.ant-tabs-tab');if(t.length)return t}return []})(document)[${t}]||{click(){}}).click(), true`);
    while (Date.now() - s < 120000) { await sleep(500); if (pending.size === 0 && Date.now() - lastDone > 4000) break; }
    loads.push({ dashboard: d, tab: t, ms: Math.max(0, lastDone - s), charts: queries.length - b });
  }
  console.log(JSON.stringify(loads.filter((l) => l.dashboard === d)));
}
writeFileSync(join(out, "queries.json"), JSON.stringify(queries));
writeFileSync(join(out, "loads.json"), JSON.stringify({ loads, statuses }));
console.log(`queries ${queries.length}, statuses ${JSON.stringify(statuses)}`);
sock.close(); chrome.kill(); await sleep(300); rmSync(dir, { recursive: true, force: true });
