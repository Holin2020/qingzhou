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
  btoa: (str) => Buffer.from(String(str), "binary").toString("base64"),
  atob: (str) => Buffer.from(String(str), "base64").toString("binary"),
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
  assert(byId.conn.className.includes("on"), "v32 code plugin UI harness booted against live core");
  const api = (path, opts) => ev("api", path, opts);
  const extState = async () => api("/api/extensions");
  const cards = () => byId.extCodePluginList._find(".ext-card");
  const findBtn = (card, text) => card._find(".btn").filter((b) => b.textContent === text)[0];

  // Build a stored ZIP for a local code plugin.
  const crcTable = (() => { const t = new Uint32Array(256); for (let n = 0; n < 256; n++) { let c = n; for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1); t[n] = c >>> 0; } return t; })();
  const crc32 = (buf) => { let c = 0xffffffff; for (let i = 0; i < buf.length; i++) c = crcTable[(c ^ buf[i]) & 0xff] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
  const storedZip = (files) => {
    const locals = [], centrals = []; let offset = 0;
    for (const [name, data] of files) {
      const nb = Buffer.from(name, "utf8"), db = Buffer.from(data, "utf8"), crc = crc32(db);
      const lh = Buffer.alloc(30); lh.writeUInt32LE(0x04034b50, 0); lh.writeUInt16LE(20, 4); lh.writeUInt16LE(0x800, 6); lh.writeUInt32LE(crc, 14); lh.writeUInt32LE(db.length, 18); lh.writeUInt32LE(db.length, 22); lh.writeUInt16LE(nb.length, 26);
      locals.push(lh, nb, db);
      const ch = Buffer.alloc(46); ch.writeUInt32LE(0x02014b50, 0); ch.writeUInt16LE(20, 4); ch.writeUInt16LE(20, 6); ch.writeUInt16LE(0x800, 8); ch.writeUInt32LE(crc, 16); ch.writeUInt32LE(db.length, 20); ch.writeUInt32LE(db.length, 24); ch.writeUInt16LE(nb.length, 28); ch.writeUInt32LE(offset, 42);
      centrals.push(ch, nb);
      offset += 30 + nb.length + db.length;
    }
    const centralBuf = Buffer.concat(centrals);
    const eocd = Buffer.alloc(22); eocd.writeUInt32LE(0x06054b50, 0); eocd.writeUInt16LE(files.length, 8); eocd.writeUInt16LE(files.length, 10); eocd.writeUInt32LE(centralBuf.length, 12); eocd.writeUInt32LE(offset, 16);
    return Buffer.concat([...locals, centralBuf, eocd]);
  };
  const manifest = { format: "qingzhou-code-plugin", schema: 1, id: "v32ui", name: "UI 代码插件", version: "1.0.0", description: "UI 测试代码插件", author: "ui", min_app_version: "0.20.0", entry: "main.js", timeout_ms: 1000, permissions: { network: ["api.example.com"], workspace: { read: true, write: true } }, tools: [
    { name: "read", description: "读取工作区文件", input_schema: { type: "object" }, effect: "read" },
    { name: "write", description: "写入工作区文件", input_schema: { type: "object" }, effect: "write" },
    { name: "net", description: "联网探测", input_schema: { type: "object" }, effect: "network" }
  ] };
  const js = "function handle(args, host) { return 'ok'; }";
  const zip = storedZip([["plugin.json", JSON.stringify(manifest)], ["main.js", js]]);
  const fakeInput = { value: "", files: [{ name: "v32ui.zip", size: zip.length, arrayBuffer: async () => zip.buffer.slice(zip.byteOffset, zip.byteOffset + zip.byteLength) }] };

  // static contract / initial state
  ["groupCodePlugins", "btnInstallCodeZip", "extCodeFile", "extCodePluginList"].forEach((id) => assert(!!byId[id], "v32 UI element present: " + id));
  assert(/\.ext-tag\.code\{/.test(html) && html.includes("代码插件") && html.includes("QuickJS 沙箱") && html.includes("每次工具调用全新 Runtime/Context") && html.includes("本地 ZIP 导入一律标「本地/未验证」") && html.includes("安装/启用前必须确认权限清单"), "v32 code plugin pane copy/badge CSS present");
  await ctx.window.loadExtensions();
  await sleep(250);
  assert(byId.extCodePluginList.textContent.includes("还没有代码插件"), "v32 code plugin list starts empty with guidance");
  assert((await extState()).code_plugins.length === 0, "v32 no code plugins installed initially");

  // local install: cancel permission dialog -> nothing installed
  let p = ctx.window.installLocalCodePluginExt(fakeInput);
  await waitDialog();
  assert(byId.uiDialogTitle.textContent.includes("安装本地代码插件") && byId.uiDialogMsg.textContent.includes("UI 代码插件") && byId.uiDialogMsg.textContent.includes("本地/未验证") && byId.uiDialogMsg.textContent.includes("工作区读取+写入") && byId.uiDialogMsg.textContent.includes("api.example.com") && byId.uiDialogMsg.textContent.includes("写工作区（需审批）") && byId.uiDialogMsg.textContent.includes("纯只读（免审批）") && byId.uiDialogConfirm.className.includes("danger"), "v32 local code plugin permission dialog lists trust/permissions/tools/effects with danger confirm");
  await clickEl(byId.uiDialogCancel); await p; await sleep(200);
  assert((await extState()).code_plugins.length === 0 && cards().length === 0, "v32 cancelling permission dialog installs nothing");

  // local install: confirm -> installed local/unverified, card with badges/permissions/tools
  p = ctx.window.installLocalCodePluginExt(fakeInput);
  await waitDialog();
  await clickEl(byId.uiDialogConfirm); await p;
  const st = await extState();
  const rec = (st.code_plugins || []).find((x) => x.id === "v32ui");
  assert(!!rec && rec.enabled === true && rec.source === "local" && rec.signature_status === "local_unverified" && rec.permissions.workspace.write === true && rec.permissions.network.includes("api.example.com") && rec.tools.length === 3, "v32 confirming local install stores local/unverified code plugin with permissions/tools");
  await sleep(250);
  const cs = cards();
  assert(cs.length === 1 && cs[0].textContent.includes("UI 代码插件") && cs[0].textContent.includes("代码插件") && cs[0].textContent.includes("本地/未验证") && cs[0].textContent.includes("已启用") && cs[0].textContent.includes("工作区读写") && cs[0].textContent.includes("网络 1 域名") && cs[0].textContent.includes("工具 3") && cs[0].textContent.includes("code__v32ui__read") && cs[0].textContent.includes("code__v32ui__write") && cs[0].textContent.includes("code__v32ui__net") && cs[0].textContent.includes("写工作区（需审批）") && cs[0].textContent.includes("联网（需审批）") && cs[0].textContent.includes("纯只读（免审批）"), "v32 code plugin card shows badge/source/permissions/tool effects");
  assert(html.includes("id=\"extCodePluginList\"") && html.includes("codePermissionDialogMessage") && html.includes("redactHistoryArgs"), "v32 UI keeps code plugin list/dialog helpers and history redaction");

  // disable (no dialog) -> card disabled; enable requires permission dialog cancel/confirm
  let card = cards()[0];
  await findBtn(card, "停用").onclick(); await sleep(250);
  card = cards()[0];
  assert((await extState()).code_plugins[0].enabled === false && card.className.includes("disabled") && card.textContent.includes("已停用") && card.textContent.includes("启用前需要再次确认权限清单"), "v32 disabling code plugin hides tools and marks card disabled");
  p = findBtn(card, "启用").onclick();
  await waitDialog();
  assert(byId.uiDialogTitle.textContent.includes("启用代码插件") && byId.uiDialogMsg.textContent.includes("UI 代码插件") && byId.uiDialogMsg.textContent.includes("api.example.com") && byId.uiDialogMsg.textContent.includes("请确认你了解上面的权限清单"), "v32 enabling code plugin asks for permission confirmation again");
  await clickEl(byId.uiDialogCancel); await p; await sleep(200);
  assert((await extState()).code_plugins[0].enabled === false, "v32 cancelling enable permission dialog keeps code plugin disabled");
  card = cards()[0];
  p = findBtn(card, "启用").onclick();
  await waitDialog();
  await clickEl(byId.uiDialogConfirm); await p; await sleep(250);
  assert((await extState()).code_plugins[0].enabled === true && cards()[0].textContent.includes("已启用"), "v32 confirming enable permission dialog re-enables code plugin");

  // delete cancel then confirm
  card = cards()[0];
  let delP = findBtn(card, "删除").onclick();
  await waitDialog();
  assert(byId.uiDialogTitle.textContent.includes("删除代码插件") && byId.uiDialogMsg.textContent.includes("UI 代码插件") && byId.uiDialogMsg.textContent.includes("v32ui") && byId.uiDialogConfirm.className.includes("danger"), "v32 delete asks for danger confirmation");
  await clickEl(byId.uiDialogCancel); await delP; await sleep(150);
  assert((await extState()).code_plugins.length === 1 && cards().length === 1, "v32 cancelling delete keeps code plugin");
  card = cards()[0];
  delP = findBtn(card, "删除").onclick();
  await waitDialog();
  await clickEl(byId.uiDialogConfirm); await delP; await sleep(250);
  assert((await extState()).code_plugins.length === 0 && byId.extCodePluginList.textContent.includes("还没有代码插件"), "v32 confirming delete removes code plugin and card");

  // narrow static contract: form/buttons wrap; code section uses ext-card min-width:0
  assert(/\.ext-card\{[^}]*min-width:0/.test(html) && /#spaneExtensions \.btn-row\{display:flex;flex-wrap:wrap/.test(html), "v32 code plugin UI CSS wraps/constrains narrow viewport");
  // v32 review: code__ history redaction (old/unredacted args + malformed fallback) and renderHistory display.
  const histRaw = JSON.stringify({ op: "read", path: "v32/note.txt", token: "HIST-TOKEN-LEAK", api_key: "HIST-KEY-LEAK", password: "HIST-PASS-LEAK", authorization: "Bearer HIST-AUTH-LEAK", nested: { secret: "HIST-NESTED-LEAK" }, msg: "visible-arg" });
  const histRed = ctx.redactHistoryArgs("code__v32ui__read", histRaw);
  let histParsed = null; try { histParsed = JSON.parse(histRed); } catch (e) {}
  assert(!!histParsed && histParsed && typeof histParsed === "object" && !histRed.includes("HIST-TOKEN-LEAK") && !histRed.includes("HIST-KEY-LEAK") && !histRed.includes("HIST-PASS-LEAK") && !histRed.includes("HIST-AUTH-LEAK") && !histRed.includes("HIST-NESTED-LEAK") && histRed.includes("[已隐藏]") && histRed.includes("visible-arg"), "v32 UI redactHistoryArgs redacts code__ sensitive keys and returns parseable JSON");
  const histBad = ctx.redactHistoryArgs("code__v32ui__read", "not json HIST-MALFORMED-LEAK");
  assert(histBad.includes("[参数已隐藏]") && !histBad.includes("HIST-MALFORMED-LEAK"), "v32 UI redactHistoryArgs has safe fallback for malformed old code__ args");
  byId.chat.textContent = "";
  ctx.renderHistory([
    { role: "assistant", content: "", tool_calls: [{ id: "hist1", type: "function", function: { name: "code__v32ui__read", arguments: histRaw } }] },
    { role: "tool", tool_call_id: "hist1", name: "code__v32ui__read", content: "工具执行失败：示例" }
  ]);
  const chatHistTxt = byId.chat.textContent;
  assert(chatHistTxt.includes("[已隐藏]") && chatHistTxt.includes("code__v32ui__read") && !chatHistTxt.includes("HIST-TOKEN-LEAK") && !chatHistTxt.includes("HIST-KEY-LEAK") && !chatHistTxt.includes("HIST-PASS-LEAK") && !chatHistTxt.includes("HIST-AUTH-LEAK") && !chatHistTxt.includes("HIST-NESTED-LEAK"), "v32 mock renderHistory displays redacted code__ tool args (no plaintext, shows [已隐藏])");

  // v32 review: registry code_plugin missing/incomplete permissions must display reject text (never "无权限") and disable install.
  const missingSummary = ctx.window.__codeUi.permissionSummary({ type: "code_plugin", permissions: null });
  assert(missingSummary.includes("注册表未声明权限清单，拒绝安装") && !missingSummary.includes("无权限") && !missingSummary.includes("无工作区权限") && !missingSummary.includes("无网络权限"), "v32 registry code plugin missing permissions summary says reject and not 无权限");
  const partialInfo = ctx.window.__codeUi.registryPermissionsInfo({ type: "code_plugin", permissions: { domains: ["api.example.com"], tools: ["read"] } });
  const missingWsKeyInfo = ctx.window.__codeUi.registryPermissionsInfo({ type: "code_plugin", permissions: { domains: [], workspace: { read: false }, tools: ["ping"] } });
  const zeroInfo = ctx.window.__codeUi.registryPermissionsInfo({ type: "code_plugin", permissions: { domains: [], workspace: { read: false, write: false }, tools: ["ping"] } });
  assert(partialInfo.ok === false && missingWsKeyInfo.ok === false && zeroInfo.ok === true, "v32 UI registry permissions completeness check requires network/domains + workspace read/write + tools");
  ctx.window.__codeUi.setRegistryAndRender([{ id: "missing-perms", name: "缺权限代码插件", type: "code_plugin", version: "1.0.0", author: "x", official: false, trust_label: "第三方/未验证", installed: false, installed_version: null, installed_enabled: null, update_available: false, compatible: true, sha256: "a".repeat(64), size: 100, permissions: null }]);
  const regTxt = byId.extRegistryList.textContent;
  const regBtn = byId.extRegistryList._find(".btn")[0];
  assert(regTxt.includes("注册表未声明权限清单，拒绝安装") && !regTxt.includes("无权限") && !regTxt.includes("无工作区权限") && !regTxt.includes("无网络权限") && !!regBtn && regBtn.disabled === true, "v32 registry card without permissions shows reject message and disables install button");
  console.log("V32 CODE PLUGIN UI HARNESS DONE");
  process.exit(0);
})().catch((e) => { console.log("HARNESS ERROR: " + (e && e.stack || e)); process.exit(1); });
