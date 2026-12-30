// Run the UI's inline script against a minimal DOM stub, against the live core.
// This is not a pixel render; it proves the script parses, boots, talks to the core
// and builds the expected DOM (bubbles, tool cards, approval cards).
import fs from "node:fs";
import vm from "node:vm";
import http from "node:http";

const html = fs.readFileSync(process.argv[2], "utf8");
const URL_ = process.argv[3];
const m = html.match(/<script>([\s\S]*?)<\/script>/);
if (!m) throw new Error("no inline script");
const code = m[1];

// ---- minimal DOM ----
class El {
  constructor(tag, id) {
    this.tagName = (tag || "div").toUpperCase();
    this.id = id || "";
    this.children = [];
    this.attrs = {};
    this.style = {};
    this.dataset = {};
    this._text = "";
    this.hidden = false;
    this.open = false;
    this.disabled = false;
    this.checked = false;
    this.value = "";
    this.className = "";
    this.classList = {
      _set: new Set(),
      add: (c) => {
        this.classList._set.add(c);
        if (!this.className.split(/\s+/).includes(c)) this.className = (this.className + " " + c).trim();
      },
      remove: (c) => {
        this.classList._set.delete(c);
        this.className = this.className.split(/\s+/).filter((x) => x && x !== c).join(" ");
      },
      contains: (c) => this.classList._set.has(c) || this.className.split(/\s+/).includes(c),
    };
    this.onclick = null;
    this.onchange = null;
  }
  get textContent() {
    if (this.children.length === 0) return this._text;
    return this._text + this.children.map((c) => c.textContent).join("");
  }
  set textContent(v) {
    this._text = String(v);
    this.children = [];
  }
  get innerText() { return this.textContent; }
  append(...nodes) {
    for (const n of nodes) {
      if (typeof n === "string") this._text += n;
      else { n.parent = this; this.children.push(n); }
    }
  }
  appendChild(n) { n.parent = this; this.children.push(n); return n; }
  insertBefore(n, before) {
    const i = this.children.indexOf(before);
    n.parent = this;
    if (i < 0) this.children.push(n); else this.children.splice(i, 0, n);
    return n;
  }
  remove() {
    this.removed = true;
    const kill = (n) => {
      n.children = n.children.filter((c) => {
        if (c === this) return false;
        kill(c);
        return true;
      });
    };
    kill(root);
  }
  setAttribute(k, v) { this.attrs[k] = v; }
  getAttribute(k) { return this.attrs[k]; }
  addEventListener(type, fn) { (this._listeners = this._listeners || {})[type] = fn; }
  querySelector(sel) { return this._find(sel)[0] || null; }
  querySelectorAll(sel) { return this._find(sel); }
  _find(sel) {
    const out = [];
    const isClass = sel.includes(".");
    const isTag = /^[a-z]+$/i.test(sel);
    const classes = sel.startsWith(".") ? sel.slice(1).split(".").filter(Boolean) : [];
    const tagAndClass = !sel.startsWith(".") && sel.includes(".") ? sel.split(".") : null;
    const walk = (n) => {
      for (const c of n.children) {
        const cls = c.className.split(/\s+/).filter(Boolean);
        let match;
        if (tagAndClass) {
          match = c.tagName === tagAndClass[0].toUpperCase() && tagAndClass.slice(1).every((x) => cls.includes(x));
        } else if (sel.startsWith(".")) {
          match = classes.every((x) => cls.includes(x) || c.classList.contains(x));
        } else if (isTag) {
          match = c.tagName === sel.toUpperCase();
        } else {
          match = c.id === sel.replace(/^#/, "");
        }
        if (match) out.push(c);
        walk(c);
      }
    };
    walk(this);
    return out;
  }
  get scrollHeight() { return this._scrollHeight !== undefined ? this._scrollHeight : 100; }
  get clientHeight() { return this._clientHeight !== undefined ? this._clientHeight : 100; }
  get scrollTop() { return this._scrollTop || 0; }
  set scrollTop(v) { const max = Math.max(0, this.scrollHeight - this.clientHeight); this._scrollTop = Math.max(0, Math.min(Number(v) || 0, max)); }
}

const byId = {};
// Build one stub element per id, carrying the tag and class from the real markup,
// so class-based queries (drawers, cards, approve) behave like the browser.
for (const tag of html.matchAll(/<([a-zA-Z0-9]+)([^>]*)>/g)) {
  const attrs = tag[2];
  const idm = attrs.match(/\sid="([^"]+)"/);
  if (!idm) continue;
  const id = idm[1];
  const el = new El(tag[1], id);
  const cm = attrs.match(/\sclass="([^"]+)"/);
  if (cm) el.className = cm[1];
  if (/\shidden(?:\s|$)/.test(attrs)) el.hidden = true;
  byId[id] = el;
}
// Containers whose children are buttons without ids: parse them so the segmented
// controls and the settings button behave like the real markup.
function fillButtons(id) {
  const box = byId[id];
  if (!box) return;
  const start = html.indexOf('id="' + id + '"');
  if (start < 0) return;
  // take the markup up to the closing tag of this element
  const tail = html.slice(start);
  const end = id === "btnSettings" ? tail.indexOf("</button>") : tail.indexOf("</div>");
  const inner = tail.slice(0, end < 0 ? tail.length : end);
  if (id === "btnSettings") {
    const label = (inner.match(/<span>([^<]*)<\/span>/) || [])[1] || "";
    const span = new El("span");
    span.textContent = label;
    box.appendChild(span);
    return;
  }
  for (const b of inner.matchAll(/<button[^>]*data-v="([^"]*)"[^>]*>([^<]*)<\/button>/g)) {
    const el = new El("button");
    el.setAttribute("data-v", b[1]);
    el.textContent = b[2];
    box.appendChild(el);
  }
}
for (const id of ["effortSeg", "composerEffortSeg", "themeSeg", "btnSettings"]) fillButtons(id);
for (const id of ["tabModel", "tabTalk", "tabPrompts", "tabData", "tabExtensions"]) {
  const m = html.match(new RegExp('<button[^>]*id="' + id + '"[^>]*>([^<]+)</button>'));
  if (m && byId[id]) byId[id].textContent = m[1].trim();
}

const root = new El("body");
for (const id of Object.keys(byId)) root.appendChild(byId[id]);
byId.chat = new El("main", "chat");
byId.input = new El("textarea", "input");
root.appendChild(byId.chat);
root.appendChild(byId.input);

const documentStub = {
  documentElement: new El("html"),
  title: "轻舟",
  getElementById: (id) => {
    if (byId[id]) return byId[id];
    const found = root._find("#" + id)[0];
    return found || (byId[id] = new El("div", id));
  },
  createElement: (tag) => new El(tag),
  querySelectorAll: (sel) => root._find(sel),
  querySelector: (sel) => root._find(sel)[0] || null,
  execCommand: () => true,
  addEventListener: () => {},
};

// v27 test extensions: descendant selector for permission buttons + real buttons in stub
const _origQSA = documentStub.querySelectorAll;
documentStub.querySelectorAll = function(sel){
  const mm = String(sel).match(/^#([\w-]+)\s+\.([\w-]+)$/);
  if (mm){ const box = byId[mm[1]]; return box ? box.children.filter((c) => c.classList && c.classList.contains(mm[2])) : []; }
  return _origQSA(sel);
};
[byId.permModeSeg, byId.composerPermSeg].forEach(function(box){ if (!box) return; [['cautious','谨慎'],['auto','工作区自动'],['full','完全权限']].forEach(function(x){ const b = new El('button'); b.className = 'pbtn' + (x[0] === 'full' ? ' danger' : ''); b.setAttribute('data-mode', x[0]); b.textContent = x[1]; box.appendChild(b); }); });
const localStorage = { getItem: () => null, setItem: () => {} };
const location = { search: "?" + URL_.split("?")[1] };
const u = new URL(URL_);
const origin = u.protocol + "//" + u.host;

let fetchCalls = 0;
const realFetch = globalThis.fetch;
const ctx = {
  document: documentStub,
  localStorage,
  location,
  URLSearchParams,
  console,
  setTimeout,
  clearTimeout,
  confirm: () => { throw new Error("native confirm() must not be called"); },
  alert: () => { throw new Error("native alert() must not be called"); },
  TextDecoder,
  FileReader: class {
    readAsDataURL(file){
      const b64 = Buffer.from(file._bytes || "").toString("base64");
      setTimeout(() => { this.result = "data:" + (file.type || "text/plain") + ";base64," + b64; if (this.onload) this.onload(); }, 0);
    }
  },
  File: class {
    constructor(parts, name, opts){
      this._bytes = parts[0];
      this.name = name;
      this.type = (opts && opts.type) || "";
      this.size = (parts[0] || "").length;
    }
  },
  prompt: () => { throw new Error("native prompt() must not be called"); },
  navigator: { clipboard: { writeText: async (t) => { globalThis.__clip = t; } } },
  document_execCommand: () => true,
  fetch: (p, opts) => {
    fetchCalls++;
    const full = p.startsWith("http") ? p : origin + p;
    return realFetch(full, opts);
  },
};
ctx.addEventListener = () => {};
ctx.innerHeight = 844;
ctx.visualViewport = { height: 844, offsetTop: 0, addEventListener: () => {} };
ctx.window = ctx;
ctx.globalThis = ctx;
let rafSeq = 0;
const rafTimers = new Map();
ctx.requestAnimationFrame = (fn) => { const id = ++rafSeq; const t = setTimeout(() => { rafTimers.delete(id); fn(Date.now()); }, 16); rafTimers.set(id, t); return id; };
ctx.cancelAnimationFrame = (id) => { const t = rafTimers.get(id); if (t) { clearTimeout(t); rafTimers.delete(id); } };

vm.createContext(ctx);
vm.runInContext(code, ctx, { filename: "ui.js" });
// let-declared script variables are not context properties, so expose them explicitly.
vm.runInContext("globalThis.__api = {api: api, send: send, openSession: openSession, newSession: newSession, fetchModels: fetchModels, addFiles: addFiles, pendingCount: pendingCount, sessionId: function(){ return sessionId; }, streaming: function(){ return streaming; }, uiConfirm: uiConfirm, uiPrompt: uiPrompt, uiDialog: uiDialog, loadScheduler: loadScheduler, loadTodos: loadTodos, loadConfig: loadConfig, loadMemory: loadMemory, loadWorkspace: loadWorkspace, handleEvent: handleEvent, createAssistantTurn: createAssistantTurn, ensureTraceForTurn: ensureTraceForTurn, appendOfficeResultLink: appendOfficeResultLink, renderPermMode: renderPermMode, appendUserMedia: appendUserMedia, downloadWorkspaceFile: downloadWorkspaceFile, applyApprovalMode: applyApprovalMode, openFullPermDialog: openFullPermDialog};", ctx);
const ev = (fn, ...args) => ctx.__api[fn](...args);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const dummyEvent = { stopPropagation() {}, preventDefault() {} };
const click = async (el) => {
  if (!el) return;
  if (el.tagName === "SUMMARY" && el.parent && el.parent.tagName === "DETAILS") el.parent.open = !el.parent.open;
  if (el.onclick) await el.onclick(dummyEvent);
};
const openClick = (el) => (el && el.onclick ? el.onclick(dummyEvent) : null);
const dialogVisible = () => !byId.uiDialogBack.hidden;
const waitDialog = async () => {
  for (let i = 0; i < 100; i++) { if (dialogVisible()) return; await sleep(20); }
  fail("uiDialog did not open");
};
const dialogSummary = () => JSON.stringify({ title: byId.uiDialogTitle.textContent, msg: byId.uiDialogMsg.textContent, confirm: byId.uiDialogConfirm.textContent, cancel: byId.uiDialogCancel.textContent, confirmClass: byId.uiDialogConfirm.className });
const fail = (msg) => { console.log("FAIL: " + msg); process.exit(1); };
function rowsIn(box){ return box.children.filter((c) => c.className.split(/\s+/).includes("item")); }
function rowTitle(r){ const t = r.children.find((c) => c.className === "t"); return t ? t.textContent : ""; }
function rowMore(r){ return r.children.find((c) => c.className === "more"); }
function menuButtons(r){
  const m = r.children.find((c) => c.className.split(/\s+/).includes("menu"));
  return m ? m.children.filter((c) => c.tagName === "BUTTON") : [];
}


setTimeout(() => { console.log("HARNESS TIMEOUT"); process.exit(2); }, 120000);
(async () => {
  const assert = (cond, msg) => { if (!cond) { console.log("FAIL: " + msg); process.exit(1); } console.log("PASS: " + msg); };
  const clickEl = async (el) => { if (el && el.onclick) await el.onclick({ stopPropagation() {}, preventDefault() {} }); };
  await sleep(1800);
  assert(byId.conn.className.includes("on"), "v31 MCP UI harness booted against live core");

  // Local HTTP MCP mock server (plain http on 127.0.0.1, explicitly opted-in by the test server config).
  const mcpReqs = [];
  const mcpSrv = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => { raw += c; });
    req.on("end", () => {
      let body = {};
      try { body = JSON.parse(raw || "{}"); } catch (e) {}
      const method = body.method || "";
      mcpReqs.push({ method, auth: req.headers["authorization"] || "", session: req.headers["mcp-session-id"] || "", proto: req.headers["mcp-protocol-version"] || "" });
      if (method === "initialize") {
        res.writeHead(200, { "content-type": "application/json", "mcp-session-id": "ui-session-1" });
        return res.end(JSON.stringify({ jsonrpc: "2.0", id: body.id, result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "UI Mock MCP", version: "1.0" } } }));
      }
      if (method.startsWith("notifications/")) { res.writeHead(202, { "mcp-session-id": "ui-session-1" }); return res.end(); }
      if (method === "tools/list") {
        res.writeHead(200, { "content-type": "application/json", "mcp-session-id": "ui-session-1" });
        return res.end(JSON.stringify({ jsonrpc: "2.0", id: body.id, result: { tools: [
          { name: "echo", description: "UI echo", inputSchema: { type: "object", properties: { msg: { type: "string" } } } },
          { name: "reply", description: "UI reply", inputSchema: { type: "object" } }
        ] } }));
      }
      if (method === "tools/call") {
        const name = (body.params && body.params.name) || "";
        const args = (body.params && body.params.arguments) || {};
        res.writeHead(200, { "content-type": "application/json", "mcp-session-id": "ui-session-1" });
        return res.end(JSON.stringify({ jsonrpc: "2.0", id: body.id, result: { content: [{ type: "text", text: "UI-MCP:" + name + ":" + (args.msg || "") }], isError: false } }));
      }
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ jsonrpc: "2.0", id: body.id, error: { code: -32601, message: "unknown method" } }));
    });
  });
  await new Promise((resolve) => mcpSrv.listen(0, "127.0.0.1", resolve));
  const mcpPort = mcpSrv.address().port;
  const mcpUrl = "http://127.0.0.1:" + mcpPort + "/mcp";
  const secret = "UI-SECRET-TOKEN-31-NEVER-ECHO";
  const api = (path, opts) => ev("api", path, opts);
  const mcpState = async () => api("/api/mcp/servers");
  const cards = () => byId.mcpServerList._find(".ext-card");
  const findBtn = (card, text) => card._find(".btn").filter((b) => b.textContent === text)[0];
  const formReset = () => { ctx.window.__mcp.reset(); };
  const waitCard = async (pred, ms) => { const end = Date.now() + (ms || 6000); while (Date.now() < end) { const cs = cards(); if (pred(cs)) return cs; await sleep(100); } return cards(); };

  // Static contract: form, labels, warning, narrow-width CSS, no native dialogs.
  ["mcpForm", "mcpName", "mcpUrl", "mcpAuthType", "mcpHeaderName", "mcpSecret", "mcpEnabled", "mcpInsecure", "mcpInsecureWarn", "mcpServerList", "btnMcpSave", "mcpServersHint"].forEach((id) => assert(!!byId[id], "v31 MCP UI element present: " + id));
  assert(/\.mcp-form\{[^}]*min-width:0/.test(html) && /\.mcp-check\{[^}]*overflow-wrap:anywhere/.test(html) && /\.mcp-warn\{[^}]*overflow-wrap:anywhere/.test(html) && /\.mcp-form input\[type=url\][^{]*\{[^}]*max-width:100%/.test(html), "v31 MCP UI CSS constrains width/wraps at narrow viewport");
  assert(html.includes("MCP 服务器") && html.includes("默认只允许 https") && html.includes("允许不安全 HTTP") && html.includes("令牌/自定义请求头值只保存在本机 App 配置") && html.includes("无人值守定时任务禁止所有 mcp__* 工具"), "v31 MCP pane copy documents https/token/approval rules");
  assert(html.indexOf("id=\"groupMcp\"") > html.indexOf("id=\"spaneExtensions\"") && html.indexOf("id=\"groupMcp\"") < html.indexOf("id=\"extSourcesBox\""), "v31 MCP section is inside settings→extensions");

  await ctx.window.loadExtensions();
  await sleep(250);
  assert(byId.mcpServerList.textContent.includes("还没有 MCP 服务器"), "v31 MCP list starts empty with guidance");
  assert(byId.mcpInsecureWarn.hidden && !byId.mcpInsecure.checked && !byId.btnMcpSave.disabled || byId.mcpInsecureWarn.hidden, "v31 insecure HTTP warning default hidden/off");
  assert(byId.mcpServersHint.textContent.includes("已配置 0/20") && byId.mcpServersHint.textContent.includes("最多 100") && byId.mcpServersHint.textContent.includes("2025-06-18"), "v31 MCP hint shows server/tool limits and protocol version");

  // http without explicit insecure_http is rejected by UI (and API):
  formReset();
  byId.mcpName.value = "UI MCP";
  byId.mcpUrl.value = mcpUrl;
  byId.mcpAuthType.value = "bearer";
  byId.mcpAuthType._listeners.change();
  byId.mcpSecret.value = secret;
  byId.mcpEnabled.checked = true;
  byId.mcpInsecure.checked = false;
  byId.mcpInsecure._listeners.change();
  await byId.btnMcpSave.onclick();
  await sleep(150);
  assert((await mcpState()).servers.length === 0 && byId.mcpMsg.textContent.includes("默认只允许 https"), "v31 UI rejects plain http MCP URL unless insecure HTTP explicitly enabled");
  assert(!byId.mcpServerList.textContent.includes(secret) && !byId.mcpMsg.textContent.includes(secret), "v31 token is not echoed by UI on validation failure");

  // explicit insecure_http warning + save bearer secret
  byId.mcpInsecure.checked = true;
  byId.mcpInsecure._listeners.change();
  assert(!byId.mcpInsecureWarn.hidden && html.includes("请求与令牌/自定义请求头会以明文发送") && html.includes("仅在你信任的局域网/本机 MCP 服务器上使用"), "v31 enabling insecure HTTP shows explicit plaintext warning");
  assert(byId.mcpHeaderNameField.hidden, "v31 header-name field hidden for bearer auth");
  await byId.btnMcpSave.onclick();
  await sleep(250);
  let st = await mcpState();
  assert(st.servers.length === 1 && st.servers[0].name === "UI MCP" && st.servers[0].enabled === true && st.servers[0].has_secret === true && st.servers[0].insecure_http === true && !("secret" in st.servers[0]), "v31 UI saves MCP server with has_secret flag and no secret in API");
  const stText = JSON.stringify(st);
  assert(!stText.includes(secret), "v31 GET /api/mcp/servers never returns token");
  assert(byId.mcpName.value === "" && byId.mcpSecret.value === "" && byId.mcpMsg.textContent.includes("已添加"), "v31 UI resets form after save and shows status (no token echo)");
  let cs = await waitCard((x) => x.length === 1);
  let card = cs[0];
  assert(card.textContent.includes("UI MCP") && card.textContent.includes(mcpUrl) && card.textContent.includes("尚未测试") && card.textContent.includes("Bearer 令牌已保存") && card.textContent.includes("不安全 HTTP") && card.textContent.includes("工具 0") && card.textContent.includes("尚未刷新"), "v31 server card shows status/auth/insecure/tool-count summary before test");
  assert(!card.textContent.includes(secret) && !byId.mcpServerList.textContent.includes(secret), "v31 UI never displays stored token");

  // test connection
  const beforeReqs = mcpReqs.length;
  await findBtn(card, "测试连接").onclick();
  await waitCard((x) => x[0] && x[0].textContent.includes("已连接"));
  card = cards()[0];
  assert(mcpReqs.length > beforeReqs && mcpReqs[mcpReqs.length - 1].auth === "Bearer " + secret && card.textContent.includes("已连接") && card.textContent.includes("UI Mock MCP"), "v31 test connection calls mock MCP with Bearer header and updates UI status");
  assert(mcpReqs.some((r) => r.method === "initialize") && mcpReqs.some((r) => r.method === "notifications/initialized"), "v31 mock saw initialize + notifications/initialized from Refresh/Test");
  assert(!card.textContent.includes(secret) && !JSON.stringify(await mcpState()).includes(secret), "v31 token absent after test connection");

  // refresh tools
  await findBtn(card, "刷新工具").onclick();
  await waitCard((x) => x[0] && x[0].textContent.includes("工具 2"));
  card = cards()[0];
  st = await mcpState();
  assert(card.textContent.includes("工具 2") && card.textContent.includes("echo") && card.textContent.includes("reply") && card.textContent.includes("UI Mock MCP"), "v31 refresh tools updates card with tool count and names");
  assert(st.exposed_tool_count === 2 && st.servers[0].tool_count === 2 && st.servers[0].protocol_version === "2025-06-18", "v31 refresh exposes 2 MCP tools and protocol version");
  assert(mcpReqs.every((r) => r.method === "initialize" || r.auth === "Bearer " + secret), "v31 every MCP HTTP request carried configured Bearer header");

  // edit: secret blank keeps existing token; renaming preserves cached tools
  findBtn(card, "编辑").onclick();
  assert(byId.mcpFormMode.textContent.includes("编辑 MCP 服务器") && byId.mcpSecret.value === "" && byId.mcpName.value === "UI MCP" && byId.mcpUrl.value === mcpUrl && byId.mcpInsecure.checked && byId.mcpAuthType.value === "bearer", "v31 edit fills non-secret fields and leaves token blank");
  assert(byId.mcpSecretState.textContent.includes("已保存令牌") && !byId.mcpClearSecretField.hidden && byId.mcpInsecureWarn && !byId.mcpInsecureWarn.hidden, "v31 edit shows saved-token state, clear checkbox, and insecure warning");
  byId.mcpName.value = "UI MCP Edited";
  byId.mcpSecret.value = "";
  await byId.btnMcpSave.onclick();
  await sleep(250);
  st = await mcpState();
  assert(st.servers[0].name === "UI MCP Edited" && st.servers[0].has_secret === true && st.servers[0].tool_count === 2 && !JSON.stringify(st).includes(secret), "v31 blank secret on edit keeps token and cached tools; name updated");
  assert(byId.mcpMsg.textContent.includes("已添加") === false && !byId.mcpMsg.textContent.includes(secret), "v31 edit status does not echo token");
  cs = await waitCard((x) => x.length === 1 && x[0].textContent.includes("UI MCP Edited"));
  card = cs[0];

  // disable / enable
  await findBtn(card, "停用").onclick();
  await sleep(300);
  card = cards()[0];
  st = await mcpState();
  assert(st.servers[0].enabled === false && st.exposed_tool_count === 0 && card.className.includes("disabled") && card.textContent.includes("已停用") && card.textContent.includes("其工具不会暴露也不会执行"), "v31 disabling server hides its tools from exposure and UI shows disabled state");
  await findBtn(card, "启用").onclick();
  await sleep(300);
  card = cards()[0];
  st = await mcpState();
  assert(st.servers[0].enabled === true && st.exposed_tool_count === 2 && !card.className.includes("disabled") && card.textContent.includes("已启用"), "v31 re-enabling server re-exposes cached tools");

  // clear token via edit
  findBtn(card, "编辑").onclick();
  byId.mcpClearSecret.checked = true;
  await byId.btnMcpSave.onclick();
  await sleep(250);
  st = await mcpState();
  assert(st.servers[0].has_secret === false && !JSON.stringify(st).includes(secret), "v31 clear-secret edit removes stored token from API/public state");
  card = cards()[0];
  assert(card.textContent.includes("令牌未保存") && !card.textContent.includes(secret), "v31 card reflects cleared token without echo");

  // delete: cancel keeps server, confirm removes it
  let delP = findBtn(card, "删除").onclick();
  await waitDialog();
  assert(byId.uiDialogTitle.textContent.includes("删除 MCP 服务器") && byId.uiDialogMsg.textContent.includes("UI MCP Edited") && byId.uiDialogMsg.textContent.includes("令牌") && !byId.uiDialogMsg.textContent.includes(secret) && byId.uiDialogConfirm.className.includes("danger"), "v31 delete asks for danger confirmation and never shows token");
  await clickEl(byId.uiDialogCancel); await delP; await sleep(150);
  assert((await mcpState()).servers.length === 1, "v31 cancelling delete keeps MCP server");
  card = cards()[0];
  delP = findBtn(card, "删除").onclick();
  await waitDialog();
  await clickEl(byId.uiDialogConfirm); await delP; await sleep(250);
  st = await mcpState();
  assert(st.servers.length === 0 && byId.mcpServerList.textContent.includes("还没有 MCP 服务器") && st.exposed_tool_count === 0, "v31 confirming delete removes MCP server and tools");

  // approval/trace redaction: MCP tool start SSE shows redacted args summary, not raw secret arg
  const tr = ev("ensureTraceForTurn", ev("createAssistantTurn", ""));
  ctx.__api.handleEvent("event: tool\ndata: " + JSON.stringify({ name: "mcp__ui__echo", phase: "start", args: JSON.stringify({ token: "MCP-ARG-SECRET-31", msg: "hello" }) }) + "\n\n", null, () => tr);
  assert(tr.steps.textContent.includes("mcp__ui__echo") && !tr.steps.textContent.includes("MCP-ARG-SECRET-31") && (tr.steps.textContent.includes("[已隐藏]") || tr.steps.textContent.includes("已隐藏")), "v31 trace redacts sensitive MCP tool arguments");
  assert(html.includes("function redactArgsForDisplay") || html.includes("redactHistoryArgs"), "v31 UI keeps redaction helpers for history/trace");

  mcpSrv.close();
  console.log("V31 MCP UI HARNESS DONE");
  process.exit(0);
})().catch((e) => { console.log("HARNESS ERROR: " + (e && e.stack || e)); process.exit(1); });
