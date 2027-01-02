// Run the UI's inline script against a minimal DOM stub, against the live core.
// This is not a pixel render; it proves the script parses, boots, talks to the core
// and builds the expected DOM (bubbles, tool cards, approval cards).
import fs from "node:fs";
import vm from "node:vm";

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
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const clickEl = async (el) => { if (el && el.onclick) await el.onclick({ stopPropagation() {}, preventDefault() {} }); };
  const waitDialog = async () => { for (let i = 0; i < 100; i++) { if (!byId.uiDialogBack.hidden) return; await sleep(20); } };
  console.log("script parsed, booting v27 UI harness");
  await sleep(1600);
  assert(byId.conn.className.includes("on"), "UI booted and connected to v27 core");
  documentStub.body = root;
  El.prototype.click = function(){ ctx.__lastAnchor = this; };

  // Static contract
  assert(byId.permModeSeg.children.length === 3 && byId.permModeSeg.children.map((b) => b.getAttribute("data-mode")).join(",") === "cautious,auto,full" && byId.composerPermSeg.children.length === 3 && byId.composerEffortSeg.children.length === 5, "settings and composer bubble expose permission and effort controls");
  assert(byId.permCurBadge.textContent.includes("谨慎") && byId.composerPermNow.textContent.includes("谨慎") && byId.permModeSeg.children[0].classList.contains("on") && byId.composerPermSeg.children[0].classList.contains("on") && !byId.permPill, "default permission mode is cautious in card + composer bubble and old pill removed");
  assert(/\.perm-card\{/.test(html) && /\.perm-danger\{/.test(html) && /\.filecard\{/.test(html) && /\.office-result\{/.test(html), "v27 permission card / red warning / Office download CSS present");
  // v29 composer bubble: upload + quick effort + permission, no pill above composer
  await clickEl(byId.btnAttach);
  assert(!byId.composerPop.hidden && byId.btnAttach.getAttribute("aria-expanded") === "true" && byId.btnAttach.className.includes("open"), "composer button opens input options bubble above input");
  let fileClicks = 0; byId.fileInput.click = function(){ fileClicks += 1; };
  await clickEl(byId.popUpload);
  assert(fileClicks === 1 && byId.composerPop.hidden && byId.btnAttach.getAttribute("aria-expanded") === "false", "upload row closes bubble and opens file picker");
  await clickEl(byId.btnAttach);
  await clickEl(byId.composerEffortSeg.children.find((b) => b.getAttribute("data-v") === "low"));
  await sleep(240);
  let cQuick = await ctx.__api.api("/api/config");
  assert(cQuick.reasoning_effort === "low" && byId.composerPop.hidden && byId.composerEffortNow.textContent === "低" && byId.effortSeg.children.some((b) => b.className === "on" && b.getAttribute("data-v") === "low") && byId.composerEffortSeg.children.some((b) => b.className === "on" && b.getAttribute("data-v") === "low"), "quick effort choice persists and syncs settings + bubble");
  await clickEl(byId.btnAttach);
  await clickEl(byId.composerEffortSeg.children.find((b) => b.getAttribute("data-v") === ""));
  await sleep(200);
  cQuick = await ctx.__api.api("/api/config");
  assert(cQuick.reasoning_effort !== "low" && byId.composerEffortNow.textContent === "默认", "quick effort can reset to default");

  // auto switch: ordinary custom dialog confirm
  let pAuto = clickEl(byId.permModeSeg.children[1]);
  await waitDialog();
  assert(byId.uiDialogTitle.textContent.includes("工作区自动") && byId.uiDialogMsg.textContent.includes("仍逐次询问") && byId.uiDialogMsg.textContent.includes("audit.jsonl"), "switching to auto uses custom dialog explaining auto-allowed and still-asked tools");
  await clickEl(byId.uiDialogConfirm); await pAuto; await sleep(180);
  let c = await ctx.__api.api("/api/config");
  assert(c.approval_mode === "auto" && byId.permCurBadge.textContent.includes("工作区自动") && byId.composerPermNow.textContent.includes("工作区自动") && byId.composerPermSeg.children[1].classList.contains("on"), "auto mode persisted and card/bubble updated");

  // full cancel path
  let pFull = clickEl(byId.permModeSeg.children[2]); await sleep(40);
  assert(!byId.permFullBack.hidden && byId.permFullConfirm.disabled && html.includes("开启「完全权限」模式") && html.includes("perm-danger"), "full mode opens dedicated red warning dialog with confirm disabled until acknowledgement");
  byId.permFullAck.checked = true; byId.permFullAck.onchange();
  assert(!byId.permFullConfirm.disabled, "full mode confirm enabled only after acknowledgement checkbox");
  await clickEl(byId.permFullCancel); await pFull; await sleep(80);
  c = await ctx.__api.api("/api/config");
  assert(c.approval_mode === "auto" && byId.permFullBack.hidden && byId.permCurBadge.textContent.includes("工作区自动"), "cancelling full warning keeps previous auto mode");
  assert(byId.permList.children.length === 3 && byId.permList.textContent.includes("仍逐次确认") && !byId.permList.textContent.includes("删除记忆自动"), "auto mode explains what is still asked");

  // full confirm path
  pFull = clickEl(byId.permModeSeg.children[2]); await sleep(40);
  byId.permFullAck.checked = true; byId.permFullAck.onchange(); await clickEl(byId.permFullConfirm); await pFull; await sleep(180);
  c = await ctx.__api.api("/api/config");
  assert(c.approval_mode === "full" && byId.permCurBadge.textContent.includes("完全权限") && byId.composerPermNow.textContent.includes("完全权限"), "full mode persisted after ack + confirm, bubble marked full");
  assert(byId.permList.textContent.includes("Android 系统权限") && byId.permList.textContent.includes("定时任务仍只读"), "full mode list states limits (system permissions / APK / unattended read-only)");
  // back to cautious
  await clickEl(byId.permModeSeg.children[0]); await sleep(150);
  c = await ctx.__api.api("/api/config");
  assert(c.approval_mode === "cautious" && byId.permCurBadge.textContent.includes("谨慎"), "can switch back to cautious from UI");
  assert(byId.permList.textContent.includes("逐次弹窗"), "cautious mode lists ask-every-time policy");
  // permission can be changed from the composer bubble too
  await clickEl(byId.btnAttach);
  const pPopAuto = clickEl(byId.composerPermSeg.children[1]);
  await waitDialog();
  assert(byId.composerPop.hidden && byId.composerPermNow.textContent.includes("谨慎"), "choosing permission in bubble closes bubble before confirmation dialog");
  await clickEl(byId.uiDialogConfirm); await pPopAuto; await sleep(180);
  c = await ctx.__api.api("/api/config");
  assert(c.approval_mode === "auto" && byId.composerPermNow.textContent.includes("工作区自动") && byId.composerPermSeg.children[1].classList.contains("on"), "permission bubble switches to workspace auto and syncs card + bubble");
  await clickEl(byId.permModeSeg.children[0]); await sleep(150);

  // v30: phone control settings UI (master switch confirm, danger sub-switch, stop banner)
  {
    const uiToken30 = new URL(URL_).searchParams.get("token");
    const apiPost30 = async (p, body) => {
      const r = await realFetch(origin + p + "?token=" + uiToken30, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
      const t = await r.text();
      if (!r.ok) throw new Error(t || ("HTTP " + r.status));
      return t ? JSON.parse(t) : null;
    };
    assert(!!byId.cfgPhoneControl && !byId.cfgPhoneControl.checked && !!byId.cfgPhoneAuto && byId.cfgPhoneAuto.disabled && byId.phoneBanner.hidden && html.includes("手机操控（Android）") && html.includes("模型将能看到手机屏幕内容并模拟操作；屏幕内容会发给当前云端模型 Provider") && html.includes("允许自动操作屏幕（高风险）") && !html.includes("Shizuku") && html.includes("悬浮小窗 / 悬浮球"), "v30 phone settings section exists with master default off, danger sub-switch disabled and banner hidden");
    let qzPhoneCalls = [];
    ctx.QzFiles = {
      openAccessibilitySettings: function(){ qzPhoneCalls.push("accessibility"); },
      openAppDetailsSettings: function(){ qzPhoneCalls.push("appDetails"); },
      requestScreenCapture: function(){ qzPhoneCalls.push("captureStart"); },
      stopScreenCapture: function(){ qzPhoneCalls.push("captureStop"); },
    };
    await clickEl(byId.btnPhoneAccessibility); await clickEl(byId.btnPhoneAppDetails); await clickEl(byId.btnPhoneScreenStart); await clickEl(byId.btnPhoneScreenStop);
    assert(qzPhoneCalls.join(",") === "accessibility,appDetails,captureStart,captureStop", "v30 phone settings buttons call narrow QzFiles helpers only");
    const redHist30 = ctx.redactHistoryArgs("phone_input", JSON.stringify({ ref: "r3-2", text: "SECRET-HIST-INPUT", clear: true }));
    assert(redHist30.includes("[已隐藏") && !redHist30.includes("SECRET-HIST-INPUT") && redHist30.includes("r3-2") && redHist30.includes("clear") && ctx.redactHistoryArgs("phone_tap", "{\"x\":1}") === "{\"x\":1}", "v30 UI history redaction hides phone_input text for old/unredacted sessions");
    // master switch cancel path
    byId.cfgPhoneControl.checked = true;
    let pPhone30 = byId.cfgPhoneControl.onchange();
    await waitDialog();
    assert(byId.uiDialogTitle.textContent.includes("开启手机操控") && byId.uiDialogMsg.textContent.includes("模型将能看到手机屏幕内容并模拟操作；屏幕内容会发给当前云端模型 Provider") && byId.uiDialogConfirm.className.includes("danger"), "v30 enabling phone control shows explicit screen-content/cloud-provider danger confirmation");
    await clickEl(byId.uiDialogCancel); await pPhone30; await sleep(160);
    let cPhone30 = await ctx.__api.api("/api/config");
    assert(cPhone30.phone_control_enabled === false && !byId.cfgPhoneControl.checked && byId.phoneBanner.hidden, "v30 cancelling phone master confirmation keeps control off");
    // master switch confirm path
    byId.cfgPhoneControl.checked = true;
    pPhone30 = byId.cfgPhoneControl.onchange();
    await waitDialog();
    await clickEl(byId.uiDialogConfirm); await pPhone30; await sleep(350);
    cPhone30 = await ctx.__api.api("/api/config");
    assert(cPhone30.phone_control_enabled === true && byId.cfgPhoneControl.checked && byId.phoneBanner.hidden && byId.phoneBadge.textContent.includes("已开启"), "v41 confirming enables phone control in settings/status without persistent red chat banner");
    assert(html.includes("轻舟正在操控手机") && html.includes("停止操控") && !!byId.btnPhoneStopBanner && byId.phoneBanner.hidden && html.includes("phone-banner{display:none") && html.includes("v41: never keep a red persistent bar"), "v41 old phone banner element stays hidden (no red bar over normal chat); status lives in settings/overlay");
    assert(byId.phoneAccessibilityStatus.textContent.length > 0 && byId.phoneBridgeStatus.textContent.length > 0 && !/shizuku/i.test(html), "v30 phone status rows render accessibility/bridge states (Shizuku removed in v39)");
    // danger sub-switch is enabled only in full mode and off by default
    assert(byId.cfgPhoneAuto.disabled && !byId.cfgPhoneAuto.checked, "v30 dangerous auto-operate sub-switch stays disabled outside full mode");
    await apiPost30("/api/config", { approval_mode: "full", confirm_full: true });
    await ev("loadConfig"); await sleep(250);
    assert(!byId.cfgPhoneAuto.disabled && !byId.cfgPhoneAuto.checked, "v30 full mode enables danger sub-switch but leaves it off by default");
    byId.cfgPhoneAuto.checked = true;
    let pAutoPhone30 = byId.cfgPhoneAuto.onchange();
    await waitDialog();
    assert(byId.uiDialogTitle.textContent.includes("允许自动操作屏幕（高风险）") && byId.uiDialogMsg.textContent.includes("不再逐次询问") && byId.uiDialogConfirm.className.includes("danger"), "v30 danger sub-switch asks for a red high-risk confirmation");
    await clickEl(byId.uiDialogCancel); await sleep(160);
    cPhone30 = await ctx.__api.api("/api/config");
    assert(cPhone30.phone_auto_operate === false && !byId.cfgPhoneAuto.checked, "v30 cancelling danger confirmation keeps auto-operate off");
    byId.cfgPhoneAuto.checked = true;
    pAutoPhone30 = byId.cfgPhoneAuto.onchange();
    await waitDialog();
    await clickEl(byId.uiDialogConfirm); await pAutoPhone30; await sleep(300);
    cPhone30 = await ctx.__api.api("/api/config");
    assert(cPhone30.phone_auto_operate === true && byId.cfgPhoneAuto.checked, "v30 confirming enables dangerous auto-operate in full mode");
    // leaving full mode turns off and disables the danger sub-switch
    await ev("applyApprovalMode", "cautious"); await sleep(350);
    cPhone30 = await ctx.__api.api("/api/config");
    assert(cPhone30.approval_mode === "cautious" && cPhone30.phone_auto_operate === false && byId.cfgPhoneAuto.disabled && !byId.cfgPhoneAuto.checked, "v30 leaving full mode disables and clears the danger auto-operate sub-switch");
    // v41: hidden legacy banner button is not the user path; settings/config stop disables master switch
    await vm.runInContext("savePhoneControl(false)", ctx); await sleep(350);
    cPhone30 = await ctx.__api.api("/api/config");
    assert(cPhone30.phone_control_enabled === false && cPhone30.phone_auto_operate === false && !byId.cfgPhoneControl.checked && byId.phoneBanner.hidden && byId.phoneBadge.textContent.includes("默认关闭"), "v41 stopping phone control disables master switch, clears auto switch and keeps banner hidden");
    ctx.QzFiles = undefined; ctx.__lastAnchor = null;
  }

  // Stub File constructor ignores instance properties; use plain object with expected fields.
  // Upload office fixtures through UI addFiles (stub File(array, name, opts))
  for (const fn of ["sample.docx", "sample.xlsx", "sample.pptx"]) {
    const buf = fs.readFileSync(new URL("./fixtures/v27/" + fn, import.meta.url));
    const fake = new ctx.File([buf], "ui-" + fn, { type: "" });
    fake._bytes = buf; fake.size = buf.length;
    await ev("addFiles", [fake]);
  }
  await sleep(500);
  const chips = byId.chips._find(".chip");
  assert(chips.length === 3 && chips.some((c) => c.textContent.includes("W ui-sample.docx")) && chips.some((c) => c.textContent.includes("X ui-sample.xlsx")) && chips.some((c) => c.textContent.includes("P ui-sample.pptx")), "office files can be staged from picker alongside text (chips show W/X/P icons)");
  // Office macro rejection via UI
  const fakeMacro = new ctx.File([Buffer.from("x")], "evil.docm", { type: "" }); fakeMacro._bytes = Buffer.from("x"); fakeMacro.size = 1;
  await ev("addFiles", [fakeMacro]); await sleep(120);
  assert(byId.toast.textContent.includes("不支持带宏"), "macro Office file rejected in UI with clear message");
  // clear chips
  for (let i = 0; i < 6; i++) { const x = byId.chips._find(".x")[0]; if (!x) break; await x.onclick({}); }
  assert(ev("pendingCount") === 0, "staged office attachments can be removed");

  // Workspace files list + download click via native bridge
  await ev("loadWorkspace"); await sleep(200);
  const rows = byId.wsList._find(".wfile-row");
  assert(rows.length >= 3 && rows.some((r) => r.dataset.kind === "office" && r.textContent.includes("ui-sample.docx")), "workspace file list renders Office documents with download buttons");
  let nativeCalls = [];
  ctx.QzFiles = { openWorkspaceFile: (rel, ws, name) => nativeCalls.push([rel, ws, name]) };
  const officeRow = rows.find((r) => r.textContent.includes("ui-sample.docx"));
  await clickEl(officeRow._find(".wfile-dl")[0]);
  assert(nativeCalls.length === 1 && nativeCalls[0][0] === "ui-sample.docx" && nativeCalls[0][1] === "default" && nativeCalls[0][2] === "ui-sample.docx", "workspace download button calls narrow QzFiles bridge with path/workspace/name");
  // user bubble card + fallback browser download
  const bubble = new El("div");
  ev("appendUserMedia", bubble, [{ kind: "office", name: "ui-sample.xlsx", size: 12345 }, { kind: "text", name: "note.txt" }], "default");
  const card = bubble._find(".filecard")[0];
  assert(!!card && card.className.includes("excel") && card.textContent.includes("Excel 工作簿") && card.textContent.includes("12 KB") && bubble._find(".filechip").length === 1, "office user attachment renders as Excel file card, text stays compact chip");
  nativeCalls = []; await clickEl(card);
  assert(nativeCalls.length === 1 && nativeCalls[0][0] === "ui-sample.xlsx", "office attachment card click opens/downloads via native bridge");
  ctx.QzFiles = undefined; ctx.__lastAnchor = null;
  await clickEl(card);
  assert(ctx.__lastAnchor && String(ctx.__lastAnchor.href).includes("/api/workspace/download?") && String(ctx.__lastAnchor.href).includes("path=ui-sample.xlsx") && String(ctx.__lastAnchor.href).includes("workspace_id=default") && ctx.__lastAnchor.download === "ui-sample.xlsx", "without native bridge office card falls back to browser download URL");

  // Tool result office link appended in live trace & history
  const tr = ev("ensureTraceForTurn", ev("createAssistantTurn", ""));
  ctx.__api.handleEvent("event: auto_approved\ndata: " + JSON.stringify({ id: "call_v27", name: "workspace_write", mode: "auto", label: "自动允许（模式：工作区自动）" }) + "\n\n", null, () => tr);
  let ap = tr.steps._find(".step.approve")[0];
  assert(!!ap && ap.className.includes("approve") && ap._find(".step-label")[0].textContent === "自动允许" && ap._find(".step-tag")[0].textContent === "自动" && ap._find(".step-peek")[0].textContent.includes("workspace_write"), "auto_approved SSE event becomes a trace row marked 自动允许/自动 (distinct from human approval)");
  const tr2 = ev("ensureTraceForTurn", ev("createAssistantTurn", ""));
  const officeOut = JSON.stringify({ ok: true, path: "v27/agent.docx", format: "docx" });
  ctx.__api.handleEvent("event: tool\ndata: " + JSON.stringify({ name: "office_create", phase: "result", ok: true, output: officeOut }) + "\n\n", null, () => tr2);
  const dlBtn = tr2.steps._find(".office-result")[0] && tr2.steps._find(".office-result")[0]._find(".btn")[0];
  assert(!!dlBtn && dlBtn.textContent.includes("agent.docx") && dlBtn.title.includes("v27/agent.docx"), "office_create tool result adds a download/open button");
  nativeCalls = []; ctx.QzFiles = { openWorkspaceFile: (rel, ws, name) => nativeCalls.push([rel, ws, name]) };
  await clickEl(dlBtn);
  assert(nativeCalls.length === 1 && nativeCalls[0][0] === "v27/agent.docx" && nativeCalls[0][2] === "agent.docx", "office result download button opens generated document through native bridge");
  ctx.QzFiles = undefined;

  // audit viewer
  byId.btnAuditLoad.onclick && await byId.btnAuditLoad.onclick({});
  await sleep(200);
  assert(!byId.auditView.hidden && byId.auditView.textContent.includes("审计") || byId.auditView.textContent.includes("还没有"), "audit viewer button loads local audit records or empty note");
  console.log("V27 UI HARNESS DONE");
  process.exit(0);
})().catch((e) => { console.log("HARNESS ERROR: " + (e && e.stack || e)); process.exit(1); });
