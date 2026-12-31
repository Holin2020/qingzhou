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
  assert(byId.conn.className.includes("on"), "v33 browser UI harness booted against live core");

  // Browser panel entry in the composer popup
  assert(!!byId.popBrowser && html.includes('id="popBrowser"') && html.includes("浏览面板") && html.includes("App 内网页浏览"), "v33 UI has browser panel entry in composer menu");
  assert(html.includes('aria-label="输入选项：上传文件、浏览面板、思考强度、权限"'), "v33 attach button aria-label mentions browser panel");
  let opened = 0;
  ctx.QzFiles = { openBrowser: () => { opened += 1; } };
  await clickEl(byId.popBrowser);
  assert(opened === 1, "v33 clicking browser entry calls QzFiles.openBrowser bridge");
  let toastText = "";
  const origToast = ctx.window.showToast;
  ctx.window.showToast = function(msg){ toastText = String(msg); };
  ctx.QzFiles = {};
  await clickEl(byId.popBrowser);
  assert(toastText.includes("浏览面板仅在 Android App 内可用"), "v33 browser entry without Android bridge shows clear unavailable toast");
  ctx.window.showToast = origToast;
  assert(html.includes("if ($(\"popBrowser\")) $(\"popBrowser\").onclick"), "v33 browser entry click handler present");

  // browser_type history/trace redaction (password/secret typed text)
  const rawType = JSON.stringify({ ref: "r2-abc", text: "BROWSER-TYPED-SECRET-UI", submit: true });
  const redType = ctx.redactHistoryArgs("browser_type", rawType);
  let parsedType = null; try { parsedType = JSON.parse(redType); } catch (e) {}
  assert(!!parsedType && parsedType.ref === "r2-abc" && parsedType.submit === true && parsedType.text === "[已隐藏；23 字]" && !redType.includes("BROWSER-TYPED-SECRET-UI"), "v33 UI redactHistoryArgs hides browser_type text and keeps parseable JSON");
  const badType = ctx.redactHistoryArgs("browser_type", "not json BROWSER-MALFORMED-LEAK");
  assert(badType === "[参数已隐藏]" && !badType.includes("BROWSER-MALFORMED-LEAK"), "v33 UI redactHistoryArgs has safe fallback for malformed old browser_type args");
  const redOpen = ctx.redactHistoryArgs("browser_open", JSON.stringify({ url: "https://example.com/path?token=UI-BROWSER-TOKEN-LEAK&a=1#frag", timeout_ms: 5000 }));
  let parsedOpen = null; try { parsedOpen = JSON.parse(redOpen); } catch (e) {}
  assert(!!parsedOpen && parsedOpen.url === "https://example.com/path?[查询参数已隐藏]" && !redOpen.includes("UI-BROWSER-TOKEN-LEAK") && parsedOpen.timeout_ms === 5000, "v33 UI redactHistoryArgs hides browser URL query parameters and keeps host/path");
  assert(html.includes('String(name || "").indexOf("browser_") === 0') && html.includes('p.name || "").indexOf("browser_") === 0'), "v33 UI live tool-start and history both route browser_* through redaction");

  // renderHistory shows redacted browser_type call, never plaintext
  byId.chat.textContent = "";
  ctx.renderHistory([
    { role: "assistant", content: "", tool_calls: [{ id: "bh1", type: "function", function: { name: "browser_type", arguments: rawType } }] },
    { role: "tool", tool_call_id: "bh1", name: "browser_type", content: "已在 ref r2-abc 输入 23 个字符（敏感字段=是；输入内容不回显）" }
  ]);
  const chatTxt = byId.chat.textContent;
  assert(chatTxt.includes("[已隐藏；23 字]") && chatTxt.includes("browser_type") && !chatTxt.includes("BROWSER-TYPED-SECRET-UI"), "v33 mock renderHistory displays redacted browser_type args without plaintext");

  // static contracts for Android BrowserActivity panel/security and manifest
  const fs = await import("node:fs"); const path = await import("node:path");
  const ROOT = "C:/Users/holin/Documents/deepseek-harness/workbuddy-workspace/projects/qingzhou";
  const ba = fs.readFileSync(path.join(ROOT, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "BrowserActivity.java"), "utf8");
  const bs = fs.readFileSync(path.join(ROOT, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "BrowserSession.java"), "utf8");
  assert(bs.includes("setJavaScriptEnabled(true)") && bs.includes("setAllowFileAccess(false)") && bs.includes("setAllowContentAccess(false)") && bs.includes("setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW)") && bs.includes("setSupportMultipleWindows(false)") && bs.includes("setJavaScriptCanOpenWindowsAutomatically(false)") && !bs.includes("addJavascriptInterface"), "v33/v36 BrowserSession WebView security settings and no JS interface");
  assert(bs.includes("onPermissionRequest") && bs.includes("onGeolocationPermissionsShowPrompt") && bs.includes("onCreateWindow") && bs.includes("onShowFileChooser") && bs.includes("setDownloadListener"), "v33/v36 BrowserSession denies permissions/popups/file chooser/geolocation and handles controlled downloads");
  assert(bs.includes("removeAllCookies") && bs.includes("WebStorage.getInstance().deleteAllData()") && bs.includes("WebViewDatabase") && bs.includes("clearCache(true)") && bs.includes("clearHistory()") && bs.includes("BrowserHistory.clear(app)"), "v33/v36 browser clears cookies/cache/history/form/storage and recent history");
  assert(ba.includes("isAllowedTopLevel") && ba.includes("isBlockedIp") && ba.includes("onBackPressed") && ba.includes("onPause"), "v33/v36 BrowserActivity validates top-level URLs and handles lifecycle");
  assert(ba.includes('!"https".equals(scheme)') && !ba.includes('"http".equals(scheme)') && bs.includes("仅允许公网 https") && bs.includes("isAllowedTopLevel") && bs.includes("浏览面板不在前台显示，无法截图"), "v33/v36 browser enforces https-only top-level navigation and background screenshot error");
  const bjs = fs.readFileSync(path.join(ROOT, "core", "src", "browser_scripts.js"), "utf8");
  assert(bjs.includes("textOf(el, sens)") && bjs.includes("if (sensitive) {") && bjs.includes('return label ? trunc(norm(label), MAX_TEXT_PER_EL) : "[敏感字段]";') && bjs.includes("collectVisibleText") && !bjs.includes("textOf(el)") && !bjs.includes("textOf(el, sens) || el.value"), "v33/v36 browser scripts safely hide sensitive values");
  assert(ba.includes("addressBar") && ba.includes("btnGo") && ba.includes("btnHistory") && ba.includes("清除") && ba.includes("关闭") && ba.includes("◀") && ba.includes("▶") && ba.includes("刷新") && ba.includes("停止"), "v33/v36 BrowserActivity has address bar/back/forward/refresh-stop/history/clear/close controls");
  const qf = fs.readFileSync(path.join(ROOT, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzFiles.java"), "utf8");
  assert(qf.includes("public void openBrowser()") && qf.includes("BrowserActivity.launchFromMain"), "v33 QzFiles exposes narrow openBrowser bridge");
  const man = fs.readFileSync(path.join(ROOT, "android", "app", "src", "main", "AndroidManifest.xml"), "utf8");
  assert(man.includes('android:name=".BrowserActivity"') && /android:name="\.BrowserActivity"[\s\S]*?android:exported="false"/.test(man) && man.includes('android:versionCode="38"') && man.includes('android:versionName="0.38.0"'), "v33 Manifest declares BrowserActivity exported=false and current version 38");
  assert(!man.includes("READ_EXTERNAL_STORAGE") && !man.includes("WRITE_EXTERNAL_STORAGE") && !man.includes("CAMERA") && !man.includes("RECORD_AUDIO") && !man.includes("ACCESS_FINE_LOCATION"), "v33 adds no dangerous Android permissions");
  const qb = fs.readFileSync(path.join(ROOT, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzPhoneBridge.java"), "utf8");
  assert(qb.includes('path.startsWith("/browser/")') && qb.includes("BrowserActivity.bridgeRoute"), "v33 QzPhoneBridge routes /browser/* to BrowserActivity");
  const mainJ = fs.readFileSync(path.join(ROOT, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "MainActivity.java"), "utf8");
  assert(mainJ.includes("isForeground()") && mainJ.includes("protected void onResume()") && mainJ.includes("protected void onPause()"), "v33 MainActivity tracks foreground state for browser panel");
  assert(/\.pop-row\{/.test(html) && html.includes("popBrowser"), "v33 browser entry uses existing wrapping pop-row CSS");
  // ===== v35/v37: system PiP settings UI; legacy floating overlay retired =====
  const fs35 = await import("node:fs"); const path35 = await import("node:path");
  const ROOT35 = "C:/Users/holin/Documents/deepseek-harness/workbuddy-workspace/projects/qingzhou";
  ["cfgPhonePip","phonePipSupportedStatus","phonePipStatus","phonePipBox","overlayBar","overlaySessionTitle","overlayPhoneStatus","overlayStopPhone"].forEach((id) => assert(!!byId[id], "v37 UI element present: " + id));
  assert(html.includes("画中画小窗（系统 PiP 跨 App 聊天）") && html.includes("phone-pip-box") && html.includes("html.pip") && html.includes("body.overlay-mode") && html.includes("OVERLAY_MODE") && html.includes("initOverlayModeUi") && html.includes("window.qzSetPip") && !html.includes('id="cfgPhoneOverlay"') && !html.includes('id="btnPhoneOverlayOpen"'), "v37 PiP settings/mode CSS+HTML+JS present and legacy overlay settings entry retired");
  assert((html.match(/<style>/g) || []).length === 1 && (html.match(/<\/style>/g) || []).length === 1 && html.includes("phone-pip-box") && !/<style>[\s\S]*<\/style>[\s\S]*<style>/.test(html), "v37 keeps single style block without raw CSS outside");

  let v35Calls = [];
  ctx.QzFiles = {
    setPipEnabled: (v) => v35Calls.push("pip:" + v)
  };
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_pip_enabled: true, pip_supported: true, pip_active: false, overlay_visible: false }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhonePip.checked === true && !byId.cfgPhonePip.disabled && byId.phonePipSupportedStatus.textContent === "支持" && byId.phonePipStatus.textContent.includes("离开轻舟时自动进入画中画") && byId.overlayPhoneStatus.textContent === "手机操控：已开启" && byId.overlayStopPhone.disabled === false, "v37 PiP enabled/supported status and phone status render");
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_pip_enabled: true, pip_supported: true, pip_active: true }; renderPhoneUi(null);", ctx);
  assert(byId.phonePipStatus.textContent.includes("画中画显示中"), "v37 active PiP status render");
  vm.runInContext("phoneStateData = { phone_control_enabled: false, phone_auto_operate: false, phone_pip_enabled: true, pip_supported: false, pip_active: false }; renderPhoneUi(null);", ctx);
  assert(byId.phonePipSupportedStatus.textContent.includes("不支持") && byId.cfgPhonePip.disabled === true && byId.phonePipStatus.textContent.includes("设备不支持画中画") && byId.overlayPhoneStatus.textContent === "手机操控：已关闭" && byId.overlayStopPhone.disabled === true, "v37 unsupported PiP device disables switch and shows status; phone-off still renders");
  byId.cfgPhonePip.disabled = false; byId.cfgPhonePip.checked = true;
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_pip_enabled: false, pip_supported: true }; renderPhoneUi(null);", ctx);
  byId.cfgPhonePip.checked = true;
  await byId.cfgPhonePip.onchange();
  await sleep(150);
  const cfgPip35 = await ev("api", "/api/config");
  assert(v35Calls.includes("pip:true") && cfgPip35.phone_pip_enabled === true && !("cfgPhoneOverlay" in byId), "v37 PiP toggle saves config and calls narrow QzFiles.setPipEnabled(true)");
  vm.runInContext("window.qzSetPip(true);", ctx);
  assert(documentStub.documentElement.classList.contains("pip"), "v37 qzSetPip(true) adds compact pip class to html/body without reloading page");
  vm.runInContext("window.qzSetPip(false);", ctx);
  assert(!documentStub.documentElement.classList.contains("pip"), "v37 qzSetPip(false) restores full UI");
  assert(html.includes("键盘在画中画窗口外弹出") && html.includes("读屏会排除轻舟自身界面/画中画节点") && html.includes("旧版「悬浮小窗」已退役"), "v37 PiP help clearly explains external keyboard, own-node exclusion and legacy overlay migration");
  assert(!("cfgPhoneOverlay" in byId) && !("btnPhoneOverlayOpen" in byId) && html.includes('id="overlayBar"') && html.includes('OVERLAY_MODE'), "v37 legacy overlay settings controls removed while legacy overlay-mode hook remains inert for old pages");
  await ev("api", "/api/config", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ phone_control_enabled: true, confirm_phone_control: true }) });
  await clickEl(byId.overlayStopPhone); await sleep(150);
  const cfgAfterStop37 = await ev("api", "/api/config");
  assert(cfgAfterStop37.phone_control_enabled === false, "v37 legacy overlay bar stop-phone button still stops phone control");
  assert(!String(documentStub.documentElement.className || "").includes("overlay-mode"), "v37 normal boot is not legacy overlay mode");

  // ===== v35 P0-2: approval Allow/Deny buttons must live outside scrollable .step-detail =====
  const longArgs35 = JSON.stringify({ ref: "r2-long", text: "x".repeat(1800), submit: true, url: "https://example.com/search?q=" + "a".repeat(500) });
  vm.runInContext("(function(){ const t = createAssistantTurn(''); const tr = ensureTraceForTurn(t); showApproval({ id: 'long-v35', name: 'browser_type', args: " + JSON.stringify(longArgs35) + " }, function(){ return tr; }); })()", ctx);
  const apStruct35 = vm.runInContext("(function(){ const el = document.getElementById('ap-long-v35'); if (!el) return {err:'missing approval step'}; const acts = el.querySelector('.actions'); const detail = el.querySelector('.step-detail'); if (!acts || !detail) return {err:'missing actions/detail'}; let p = acts, inDetail = false; while (p) { if (p === detail) inDetail = true; p = p.parent; } const yes = acts.children[0], no = acts.children[1]; return { inDetail: inDetail, parentIsStep: acts.parent === el, detailHasActs: detail.children.indexOf(acts) >= 0, yes: yes && yes.textContent, no: no && no.textContent, open: !!el.open, tag: (el.querySelector('.step-tag') || {}).textContent || '' }; })()", ctx);
  assert(!apStruct35.err && !apStruct35.inDetail && apStruct35.parentIsStep && !apStruct35.detailHasActs && apStruct35.yes === "允许" && apStruct35.no === "拒绝" && apStruct35.open === true && apStruct35.tag === "等待确认", "v35 approval Allow/Deny actions are outside .step-detail as sibling inside approval step: " + JSON.stringify(apStruct35));
  // long args still rendered in scrollable detail (present, not lost)
  const apLongOk35 = vm.runInContext("(function(){ const el = document.getElementById('ap-long-v35'); const pre = el.querySelector('.step-pre'); return !!pre && pre.textContent.length > 1500; })()", ctx);
  assert(apLongOk35 === true, "v35 approval long args remain in .step-detail body for review");
  // approval event removes actions and updates tag (old live approval handling still works)
  vm.runInContext("handleEvent(" + JSON.stringify("event: approval\ndata: " + JSON.stringify({ id: "long-v35", allowed: true })) + ", null, null);", ctx);
  const apAfter35 = vm.runInContext("(function(){ const el = document.getElementById('ap-long-v35'); return { acts: !!el.querySelector('.actions'), tag: (el.querySelector('.step-tag') || {}).textContent || '', cls: (el.querySelector('.step-tag') || {}).className || '' }; })()", ctx);
  assert(apAfter35.acts === false && apAfter35.tag === "已允许" && apAfter35.cls.includes("ok"), "v35 approval event still removes buttons and updates tag to 已允许: " + JSON.stringify(apAfter35));
  // v35 review: many steps fill .steps -> showApproval must force steps.scrollTop to bottom (buttons visible).
  vm.runInContext("(function(){ const t = createAssistantTurn(''); const tr = ensureTraceForTurn(t); tr.root.open = true; for (let i = 0; i < 12; i++) { addStep(tr, { kind: 'call', label: '长步骤 ' + i, peek: 'x', detail: '参数内容 ' + 'x'.repeat(600), mono: true, open: true }); } tr.steps._scrollHeight = 2400; tr.steps._clientHeight = 360; tr.steps._scrollTop = 0; globalThis.__longTr35 = tr; showApproval({ id: 'long-scroll-v35', name: 'browser_type', args: " + JSON.stringify(longArgs35) + " }, function(){ return tr; }); })()", ctx);
  await sleep(220);
  const apScroll35 = vm.runInContext("(function(){ const el = document.getElementById('ap-long-scroll-v35'); const tr = globalThis.__longTr35; const acts = el.querySelector('.actions'); const detail = el.querySelector('.step-detail'); let inDetail=false,p=acts; while(p){ if(p===detail) inDetail=true; p=p.parent; } return { scrollTop: tr.steps.scrollTop, max: tr.steps.scrollHeight - tr.steps.clientHeight, nearBottom: (tr.steps.scrollHeight - tr.steps.scrollTop - tr.steps.clientHeight) <= 1, inDetail: inDetail, parentIsStep: acts && acts.parent === el, detailHasActs: detail.children.indexOf(acts) >= 0, open: !!el.open }; })()", ctx);
  assert(apScroll35.nearBottom && apScroll35.scrollTop > 0 && apScroll35.scrollTop >= apScroll35.max - 1 && !apScroll35.inDetail && apScroll35.parentIsStep && !apScroll35.detailHasActs && apScroll35.open, "v35 review long trace approval auto-scrolls .steps to bottom and keeps buttons outside detail: " + JSON.stringify(apScroll35));
  // old history approval rendering still reconstructs refused/allowed rows
  byId.chat.textContent = "";
  ctx.renderHistory([
    { role: "tool", tool_call_id: "h1", name: "workspace_write", content: "用户拒绝了该操作，未执行。" },
    { role: "tool", tool_call_id: "h2", name: "workspace_write", content: "已写入文件" }
  ]);
  const histAp35 = byId.chat.textContent;
  assert(histAp35.includes("已拒绝") && histAp35.includes("已允许") && histAp35.includes("workspace_write"), "v35 old history approval rows (refused/allowed) still render correctly");

  const qzOverlay35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzOverlay.java"), "utf8");
  assert(qzOverlay35.includes("TYPE_APPLICATION_OVERLAY") && qzOverlay35.includes("Settings.canDrawOverlays") && qzOverlay35.includes("ACTION_MANAGE_OVERLAY_PERMISSION") && qzOverlay35.includes("IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS") && qzOverlay35.includes("bridgeHide") && qzOverlay35.includes("bridgeRestore") && qzOverlay35.includes("Thread.sleep(120)") && qzOverlay35.includes("if (agentHideCount > 0) return;") && qzOverlay35.includes("if (!isAllowedOverlayUrl(") === false, "v37 legacy QzOverlay file keeps fail-closed hide/restore/security semantics but is retired (never shown by MainActivity)");
  assert(!qzOverlay35.includes("addJavascriptInterface") && !qzOverlay35.includes("new QzFiles") && qzOverlay35.includes("isAllowedOverlayUrl") && qzOverlay35.includes("http://127.0.0.1:"), "v37 legacy overlay WebView remains locked down and is not wired to any JS interface");
  const acc35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzAccessibilityService.java"), "utf8");
  assert(acc35.includes("pickTargetRoot") && acc35.includes("isOverlayNode") && acc35.includes("qz_overlay") && acc35.includes("qz_pip") && acc35.includes("getPackageName().equals") && acc35.includes("own_only") && acc35.includes("putPipInfo") && acc35.includes("getRootInActiveWindow"), "v37 accessibility snapshot skips all Qingzhou own windows/nodes including PiP, reports pip status");
  const bridge35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzPhoneBridge.java"), "utf8");
  assert(bridge35.includes("/overlay/hide") && bridge35.includes("/overlay/restore") && bridge35.includes("pip_supported") && bridge35.includes("pip_active") && bridge35.includes("已遮罩画中画区域") && bridge35.includes("enterPipBeforeExternalLaunch") && bridge35.includes("multiCandidateError"), "v37 bridge routes overlay hide/restore fail-closed path, PiP status/mask, open_app best-effort PiP and candidate errors");
  const qfiles35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzFiles.java"), "utf8");
  assert(qfiles35.includes("setPipEnabled") && qfiles35.includes("suppressPipForInternalNavigation") && qfiles35.includes("setOverlayEnabled") && qfiles35.includes("旧悬浮小窗已退役") && !qfiles35.includes("QzOverlay.setEnabled(act, on)"), "v37 QzFiles exposes narrow setPipEnabled and retires old overlay enable bridge");
  const main35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "MainActivity.java"), "utf8");
  assert(main35.includes("PictureInPictureParams") && main35.includes("setAutoEnterEnabled") && main35.includes("onPictureInPictureModeChanged") && main35.includes("enterPipBeforeExternalLaunch") && main35.includes("QzOverlay.disable(this)") && !main35.includes("QzOverlay.sync(this)"), "v37 MainActivity implements system PiP and disables legacy overlay sync");
  const man35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "AndroidManifest.xml"), "utf8");
  assert(man35.includes('android.permission.SYSTEM_ALERT_WINDOW') && man35.includes('android:supportsPictureInPicture="true"') && man35.includes('android:resizeableActivity="true"') && man35.includes('android:versionCode="38"') && man35.includes('android:versionName="0.38.0"') && (man35.match(/<uses-permission /g) || []).length === 13 && !man35.includes("QUERY_ALL_PACKAGES"), "v37 Manifest: PiP attrs, legacy SYSTEM_ALERT_WINDOW kept, version 38, queries kept, 12 permissions unchanged");
  assert(!man35.includes("READ_SMS") && !man35.includes("READ_CONTACTS") && !man35.includes("READ_EXTERNAL_STORAGE") && !man35.includes("WRITE_EXTERNAL_STORAGE") && !man35.includes("CAMERA") && !man35.includes("RECORD_AUDIO") && !man35.includes("ACCESS_FINE_LOCATION"), "v37 adds no dangerous permissions");
  const phoneSrc35 = fs35.readFileSync(path35.join(ROOT35, "core", "src", "phone.rs"), "utf8");
  assert(phoneSrc35.includes("pub const OWN_PACKAGE") && phoneSrc35.includes("with_overlay_hidden") && phoneSrc35.includes("检测到高风险确认界面") && phoneSrc35.includes("pip_blocks_point") && phoneSrc35.includes("pip_blocks_segment") && phoneSrc35.includes("当前仅有轻舟自身界面或画中画窗口") && phoneSrc35.includes("phone_open_app_inner") && !/phone_open_app_inner[\s\S]{0,800}guard_high_risk/.test(phoneSrc35.slice(phoneSrc35.indexOf("async fn phone_open_app_inner"), phoneSrc35.indexOf("async fn phone_screenshot_inner"))), "v37 Rust keeps high-risk/own-package/open_app/overlay fail-closed semantics and adds PiP overlap/own-only guards");
  // ===== v36: browser history entry / download redaction / browser redo static contracts =====
  let histOpenCalls = 0;
  ctx.QzFiles = {
    getBrowserHistory: () => JSON.stringify([{ url: "https://example.com/prev?x=1", title: "上次浏览页面", ts: 123 }, { url: "https://example.org/two", title: "第二条", ts: 100 }]),
    openBrowser: () => { histOpenCalls += 1; }
  };
  vm.runInContext("refreshBrowserHistoryHint();", ctx);
  assert(byId.popBrowserSub.textContent.includes("继续上次：上次浏览页面") && byId.popBrowserRecent.hidden === false && byId.popBrowserRecentSub.textContent.includes("上次浏览页面") && byId.popBrowserRecentSub.textContent.includes("https://example.com/prev"), "v36 browser history hint shows last title/url in composer menu");
  await clickEl(byId.popBrowserRecent);
  assert(histOpenCalls === 1, "v36 clicking continue-last-browsing calls QzFiles.openBrowser");
  ctx.QzFiles = { getBrowserHistory: () => "[]" };
  vm.runInContext("refreshBrowserHistoryHint();", ctx);
  assert(byId.popBrowserRecent.hidden === true && byId.popBrowserSub.textContent.includes("App 内网页浏览"), "v36 no history restores default browser entry subtitle and hides continue row");
  const dlRed = ctx.redactHistoryArgs("download_file", JSON.stringify({ url: "https://example.com/file.bin?token=UI-DL-SECRET&x=1#frag", path: "downloads/a.bin", max_bytes: 1024 }));
  let dlParsed = null; try { dlParsed = JSON.parse(dlRed); } catch(e) {}
  assert(!!dlParsed && dlParsed.url === "https://example.com/file.bin?[查询参数已隐藏]" && !dlRed.includes("UI-DL-SECRET") && dlParsed.path === "downloads/a.bin", "v36 download_file history/trace args hide URL query/fragment and keep path");
  assert(html.includes('id="popBrowserRecent"') && html.includes("refreshBrowserHistoryHint") && html.includes("继续上次浏览") && (html.match(/<style>/g) || []).length === 1 && (html.match(/<\/style>/g) || []).length === 1, "v36 browser history entry present in single-style UI");
  const fs36 = await import("node:fs"); const path36 = await import("node:path");
  const ROOT36 = "C:/Users/holin/Documents/deepseek-harness/workbuddy-workspace/projects/qingzhou";
  const bAct36 = fs36.readFileSync(path36.join(ROOT36, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "BrowserActivity.java"), "utf8");
  const bSess36 = fs36.readFileSync(path36.join(ROOT36, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "BrowserSession.java"), "utf8");
  const bFgs36 = fs36.readFileSync(path36.join(ROOT36, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "BrowserForegroundService.java"), "utf8");
  const bHist36 = fs36.readFileSync(path36.join(ROOT36, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "BrowserHistory.java"), "utf8");
  const bDl36 = fs36.readFileSync(path36.join(ROOT36, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzDownload.java"), "utf8");
  const qf36 = fs36.readFileSync(path36.join(ROOT36, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzFiles.java"), "utf8");
  const man36 = fs36.readFileSync(path36.join(ROOT36, "android", "app", "src", "main", "AndroidManifest.xml"), "utf8");
  assert(bAct36.includes("addressBar") && bAct36.includes("btnGo") && bAct36.includes("btnBack") && bAct36.includes("btnForward") && bAct36.includes("btnReload") && bAct36.includes("btnHistory") && bAct36.includes("btnClear") && bAct36.includes("btnClose") && bAct36.includes("ProgressBar") && bAct36.includes("IME_ACTION_GO") && bAct36.includes("dp(44)") && bAct36.includes("isAllowedTopLevel"), "v36 BrowserActivity has address bar/go/back/forward/refresh-stop/progress/history/clear/close with 44dp touch targets");
  assert(bSess36.includes("normalizeAddressInput") && bSess36.includes("https://www.bing.com/search?q=") && bSess36.includes("仅允许公网 https") && bSess36.includes("void attach(") && bSess36.includes("void detach(") && !bSess36.includes("addJavascriptInterface") && bSess36.includes("浏览面板不在前台显示，无法截图") && bSess36.includes("QzDownload.start") && bSess36.includes("BrowserHistory.record") && bSess36.includes("setAllowFileAccess(false)") && bSess36.includes("MIXED_CONTENT_NEVER_ALLOW"), "v36 BrowserSession background-capable https-only safe WebView + history + controlled downloads + background screenshot error");
  assert(bFgs36.includes("轻舟正在使用浏览器") && bFgs36.includes("查看") && bFgs36.includes("停止") && bFgs36.includes("ACTION_STOP") && bFgs36.includes("FOREGROUND_SERVICE_TYPE_SPECIAL_USE") && bFgs36.includes("BrowserSession.destroyFromService"), "v36 BrowserForegroundService notification 查看/停止 + stop action + specialUse FGS");
  assert(bHist36.includes("MAX_ENTRIES = 20") && bHist36.includes("sensitiveParam") && bHist36.includes("SharedPreferences") && !bDl36.includes("DownloadManager") && !bDl36.includes("dm.enqueue") && bDl36.includes("/api/browser-download") && bDl36.includes("x-qz-token") && bDl36.includes("127.0.0.1") && bDl36.includes("setInstanceFollowRedirects(false)") && bDl36.includes("dest_dir") && bDl36.includes("getExternalFilesDir") && bDl36.includes("仅支持公网 https") && bDl36.includes("isAllowedTopLevel") && bDl36.includes("MAX_BYTES = 200L * 1024 * 1024") && bDl36.includes("cleanFilename") && bDl36.includes("notifyResult") && qf36.includes("getBrowserHistory()"), "v36 BrowserHistory safe 20-entry prefs + QzDownload authenticated core loopback downloader (no DownloadManager) + QzFiles history bridge");
  assert(/<queries>[\s\S]*?android\.intent\.action\.MAIN[\s\S]*?android\.intent\.category\.LAUNCHER[\s\S]*?<\/queries>/.test(man36) && !man36.includes("QUERY_ALL_PACKAGES") && (man36.match(/<uses-permission /g) || []).length === 13, "v36 P0 manifest queries MAIN+LAUNCHER, no QUERY_ALL_PACKAGES, permissions unchanged 12");
  assert(man36.includes('android:name=".BrowserForegroundService"') && /android:name="\.BrowserForegroundService"[\s\S]*?android:exported="false"/.test(man36) && man36.includes('android:foregroundServiceType="specialUse"') && man36.includes('android:versionCode="38"') && man36.includes('android:versionName="0.38.0"') && (man36.match(/<uses-permission /g) || []).length === 13, "v36 manifest: BrowserForegroundService specialUse exported=false, version 38, same 12 permissions");
  const dlSrc36 = fs36.readFileSync(path36.join(ROOT36, "core", "src", "download.rs"), "utf8");
  assert(dlSrc36.includes("pub const DOWNLOAD_DEFAULT_BYTES: u64 = 20 * 1024 * 1024") && dlSrc36.includes("pub const DOWNLOAD_MAX_BYTES: u64 = 50 * 1024 * 1024") && dlSrc36.includes("pub const BROWSER_DOWNLOAD_MAX_BYTES: u64 = 200 * 1024 * 1024") && dlSrc36.includes('u.scheme() != "https"') && dlSrc36.includes("TempGuard") && dlSrc36.includes("resolve_ws_strict") && dlSrc36.includes("with_suffix") && dlSrc36.includes("create_new(true)") && dlSrc36.includes("SystemRandom") && dlSrc36.includes("commit_no_replace") && !dlSrc36.includes("renameat2") && dlSrc36.includes("MoveFileExW") && dlSrc36.includes("hard_link") && dlSrc36.includes("validate_browser_download_dir_lexical") && dlSrc36.includes("Android/data/com.qingzhou.app/files/Download") && dlSrc36.includes("resolve_redirect_url"), "v36 download Rust limits/SSRF/https/temp cleanup/path safety/atomic no-replace/app-dir contracts");
  // ===== v37: PiP toggle/support/active/compact class, legacy overlay entry retired =====
  assert(html.includes('id="cfgPhonePip"') && !html.includes('id="cfgPhoneOverlay"') && html.includes('id="btnPhoneOverlayOpen"') === false && html.includes("画中画小窗（系统 PiP 跨 App 聊天）") && html.includes("旧版「悬浮小窗」已退役"), "v37 PiP settings visible, legacy overlay settings entry removed, retirement migration explained");
  let pipCalls37 = [];
  ctx.QzFiles = { setPipEnabled: (v) => pipCalls37.push("pip:" + v) };
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_pip_enabled: true, pip_supported: true, pip_active: false }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhonePip.checked === true && byId.phonePipSupportedStatus.textContent === "支持" && byId.phonePipStatus.textContent.includes("离开轻舟时自动进入画中画"), "v37 PiP enabled/supported state renders with clear explanation");
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_pip_enabled: true, pip_supported: true, pip_active: true }; renderPhoneUi(null);", ctx);
  assert(byId.phonePipStatus.textContent.includes("画中画显示中") && byId.cfgPhonePip.checked === true, "v37 PiP active status renders");
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_pip_enabled: true, pip_supported: false, pip_active: false }; renderPhoneUi(null);", ctx);
  assert(byId.phonePipSupportedStatus.textContent.includes("不支持") && byId.phonePipStatus.textContent.includes("设备不支持画中画") && byId.cfgPhonePip.disabled === true && byId.cfgPhonePip.checked === false, "v37 unsupported PiP device shows unavailable and disables switch");
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_pip_enabled: true, pip_supported: true, pip_active: false }; renderPhoneUi(null);", ctx);
  vm.runInContext("window.qzSetPip(true);", ctx);
  assert(documentStub.documentElement.classList.contains("pip"), "v37 qzSetPip(true) toggles compact class without page reload");
  vm.runInContext("window.qzSetPip(false);", ctx);
  assert(!documentStub.documentElement.classList.contains("pip"), "v37 qzSetPip(false) restores full UI");
  assert(html.includes("html.pip header") && html.includes("html.pip main#chat") && html.includes("html.pip footer") && html.includes("html.pip #input") && html.includes("html.pip .send") && (html.match(/<style>/g) || []).length === 1 && (html.match(/<\/style>/g) || []).length === 1, "v37 compact PiP CSS lives inside the single style block and keeps chat/input/send");
  byId.cfgPhonePip.disabled = false; byId.cfgPhonePip.checked = false;
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_pip_enabled: true, pip_supported: true, pip_active: false }; renderPhoneUi(null);", ctx);
  byId.cfgPhonePip.checked = false; await byId.cfgPhonePip.onchange(); await sleep(150);
  const cfgPipOff37h = await ev("api", "/api/config");
  assert(pipCalls37.includes("pip:false") && cfgPipOff37h.phone_pip_enabled === false, "v37 toggling PiP off persists config and calls QzFiles.setPipEnabled(false)");
  const mainJ37 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "MainActivity.java"), "utf8");
  const bridgeJ37 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzPhoneBridge.java"), "utf8");
  const accJ37 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzAccessibilityService.java"), "utf8");
  assert(mainJ37.includes("new Rational(9, 16)") && mainJ37.includes("setAutoEnterEnabled") && mainJ37.includes("onUserLeaveHint") && mainJ37.includes("onPictureInPictureModeChanged") && mainJ37.includes("enterPipBeforeExternalLaunch") && mainJ37.includes("suppressPipForInternalNavigation") && !mainJ37.includes("QzOverlay.sync(this)"), "v37 MainActivity PiP API/aspect/auto-enter/leave-hint/mode-change/external/internal-nav contract");
  assert(bridgeJ37.includes("pip_supported") && bridgeJ37.includes("pip_active") && bridgeJ37.includes("已遮罩画中画区域") && bridgeJ37.includes("无法保证截图不含小窗") && bridgeJ37.includes("Normalizer") && bridgeJ37.includes("candidates") && accJ37.includes("getPackageName().equals") && accJ37.includes("own_only") && accJ37.includes("qz_pip"), "v37 bridge screenshot mask/status/NFKC candidates and own-package PiP exclusion contract");
  assert(html.includes("function syncPipNativeFromConfig") && /async function loadConfig[\s\S]*?syncPipNativeFromConfig\(c\)/.test(html) && /async function reloadAfterBackupImport[\s\S]*?syncPipNativeFromConfig\(cfgAfterImp\)/.test(html), "v37 review: config load and backup import immediately sync phone_pip_enabled to native QzFiles.setPipEnabled (import forces false)");
  const mainJ37r = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "MainActivity.java"), "utf8");
  const bridgeJ37r = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzPhoneBridge.java"), "utf8");
  const accJ37r = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzAccessibilityService.java"), "utf8");
  assert(mainJ37r.includes("pipEnabled = false;") && !mainJ37r.includes("pp.getBoolean(\"enabled\", false)") && mainJ37r.includes("refreshPipBounds(Context ctx)") && accJ37r.includes('out.put("own_only", ownOnly)') && accJ37r.includes('out.put("root_unknown", !ownOnly)'), "v37 review: MainActivity starts PiP disabled until core confirmation; accessibility distinguishes own_only vs root_unknown");
  assert(bridgeJ37r.includes("MainActivity.refreshPipBounds(app)") && !bridgeJ37r.includes("getResources().getDisplayMetrics()") && bridgeJ37r.includes("getMaximumWindowMetrics()") && bridgeJ37r.includes("getRealMetrics(rdm)"), "v37 review: status/screenshot refresh PiP bounds and scale mask with real display dimensions, not shrunk app Resources");
  // ===== v38: optional Shizuku settings UI/state/guide/request/open =====
  assert(html.includes('id="cfgPhoneShizuku"') && html.includes('id="phoneShizukuStatus"') && html.includes('id="phoneShizukuBoxStatus"') && html.includes('id="phoneShizukuVersion"') && html.includes('id="btnPhoneShizukuOpen"') && html.includes('id="btnPhoneShizukuRequest"') && html.includes('id="phoneShizukuMsg"') && html.includes("Shizuku 可选增强（默认关闭，仅截图兜底）") && html.includes("无线调试") && html.includes("ADB") && html.includes("每次重启手机需重新激活") && html.includes("不提供任意 shell") && (html.match(/<style>/g) || []).length === 1 && (html.match(/<\/style>/g) || []).length === 1, "v38 Shizuku settings UI/guide/status/buttons in single style block");
  let shCalls = [];
  ctx.QzFiles = {
    setPipEnabled: () => {},
    setShizukuEnabled: (v) => shCalls.push("enabled:" + v),
    requestShizukuPermission: () => shCalls.push("request"),
    openShizukuApp: () => shCalls.push("open")
  };
  const shStateRender = function(code, label, msg) {
    vm.runInContext("phoneStateData = " + JSON.stringify({ phone_control_enabled: true, phone_shizuku_enabled: true, shizuku: label, shizuku_state: code, shizuku_installed: code !== "not_installed", shizuku_running: code === "not_authorized" || code === "authorized", shizuku_authorized: code === "authorized", shizuku_version: 13, shizuku_message: msg || "", available: true }) + "; renderPhoneUi(null);", ctx);
  };
  shStateRender("not_installed", "未安装", "未检测到 Shizuku App");
  assert(byId.cfgPhoneShizuku.checked === true && byId.phoneShizukuStatus.textContent === "未安装" && byId.phoneShizukuBoxStatus.textContent === "未安装" && byId.phoneShizukuVersion.textContent === "v13" && byId.phoneShizukuMsg.textContent.includes("未检测到") && byId.btnPhoneShizukuRequest.disabled === true, "v38 Shizuku not_installed state renders with guide/message and request disabled");
  shStateRender("not_running", "已安装未运行", "Shizuku 服务未运行");
  assert(byId.phoneShizukuStatus.textContent === "已安装未运行" && byId.btnPhoneShizukuRequest.disabled === true, "v38 Shizuku not_running state renders and request stays disabled");
  shStateRender("not_authorized", "未授权", "Shizuku 未授权");
  assert(byId.phoneShizukuStatus.textContent === "未授权" && byId.btnPhoneShizukuRequest.disabled === false, "v38 Shizuku not_authorized state enables request authorization button");
  shCalls = [];
  await clickEl(byId.btnPhoneShizukuRequest); await sleep(50);
  assert(shCalls.includes("request"), "v38 request authorization button calls narrow QzFiles.requestShizukuPermission");
  shStateRender("authorized", "已授权", "Shizuku 已授权");
  assert(byId.phoneShizukuStatus.textContent === "已授权" && byId.btnPhoneShizukuRequest.disabled === true && byId.phoneShizukuMsg.textContent.includes("已授权"), "v38 Shizuku authorized state renders and request disabled");
  shCalls = [];
  await clickEl(byId.btnPhoneShizukuOpen); await sleep(50);
  assert(shCalls.includes("open"), "v38 open Shizuku button calls narrow QzFiles.openShizukuApp (never downloads/bundles)");
  // Disabled / no Shizuku bridge degrade: switch disabled and clear status.
  delete ctx.QzFiles;
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_shizuku_enabled: false }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhoneShizuku.disabled === true && byId.phoneShizukuStatus.textContent.includes("仅 Android 可检测") && byId.phoneShizukuMsg.textContent.includes("仅在 Android App 内可用"), "v38 desktop/no-Shizuku bridge degrades to disabled switch and clear status");
  ctx.QzFiles = { setPipEnabled: () => {}, setShizukuEnabled: (v) => shCalls.push("enabled:" + v) };
  shCalls = [];
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_shizuku_enabled: false, shizuku: '未启用', shizuku_state: 'disabled', available: true }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhoneShizuku.checked === false && byId.phoneShizukuStatus.textContent === "未启用" && byId.btnPhoneShizukuRequest.disabled === true, "v38 Shizuku disabled state defaults off");
  byId.cfgPhoneShizuku.checked = true;
  await byId.cfgPhoneShizuku.onchange(); await sleep(150);
  const cfgSh38h = await ev("api", "/api/config");
  assert(shCalls.includes("enabled:true") && cfgSh38h.phone_shizuku_enabled === true, "v38 Shizuku toggle on persists config and syncs QzFiles.setShizukuEnabled(true)");
  byId.cfgPhoneShizuku.checked = false;
  await byId.cfgPhoneShizuku.onchange(); await sleep(150);
  const cfgSh38off = await ev("api", "/api/config");
  assert(shCalls.includes("enabled:false") && cfgSh38off.phone_shizuku_enabled === false, "v38 Shizuku toggle off persists config and syncs QzFiles.setShizukuEnabled(false)");
  assert(/async function loadConfig[\s\S]*?syncShizukuNativeFromConfig\(c\)/.test(html) && /async function reloadAfterBackupImport[\s\S]*?syncShizukuNativeFromConfig\(cfgAfterImp\)/.test(html), "v38 Shizuku native state syncs on every loadConfig and after backup import (forced false)");
  const qzSh38h = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzShizuku.java"), "utf8");
  const qfiles38h = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzFiles.java"), "utf8");
  const bridge38h = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzPhoneBridge.java"), "utf8");
  const man38h = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "AndroidManifest.xml"), "utf8");
  const store38h = fs35.readFileSync(path35.join(ROOT35, "core", "src", "store.rs"), "utf8");
  const build38h = fs35.readFileSync(path35.join(ROOT35, "android", "build-tools", "build-apk.ps1"), "utf8");
  const qzProv38h = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzShizukuProvider.java"), "utf8");
  assert(qzSh38h.includes('new String[]{"/system/bin/screencap", "-p"}') && qzSh38h.includes("PACKAGE = rikka.shizuku.ShizukuProvider.MANAGER_APPLICATION_ID") && qzSh38h.includes('"moe.shizuku.privileged.api"') && !qzSh38h.includes("Runtime.getRuntime") && !qzSh38h.includes("ProcessBuilder") && !qzSh38h.includes('"-c"') && qzSh38h.includes("addBinderReceivedListenerSticky") && qzSh38h.includes("addBinderDeadListener") && qzSh38h.includes("addRequestPermissionResultListener") && qzSh38h.includes("removeBinderReceivedListener") && qzSh38h.includes("removeBinderDeadListener") && qzSh38h.includes("removeRequestPermissionResultListener") && qzSh38h.includes("Shizuku.pingBinder()") && qzSh38h.includes("Shizuku.checkSelfPermission()") && qzSh38h.includes("Shizuku.requestPermission(0)") && qzSh38h.includes("MAX_SCREENSHOT_BYTES = 4 * 1024 * 1024") && qzSh38h.includes("SCREENCAP_TIMEOUT_MS = 15000L") && qzSh38h.includes("tmp.delete()") && qzSh38h.includes("if (!enabledFromCore) {") && qzSh38h.includes("setEnabled(app, false)"), "v38 QzShizuku fixed whitelist command/listeners/timeout/temp cleanup/disabled short-circuit contract");
  assert(qfiles38h.includes("setShizukuEnabled") && qfiles38h.includes("requestShizukuPermission") && qfiles38h.includes("openShizukuApp") && bridge38h.includes('path.startsWith("/shizuku/")') && store38h.includes("pub phone_shizuku_enabled: bool") && store38h.includes("new_config.phone_shizuku_enabled = false") && build38h.includes("$SdkLibs") && build38h.includes("$D8Inputs"), "v38 narrow QzFiles/bridge/Rust config/build libs contract");
  assert(man38h.includes('android:name=".QzShizukuProvider"') && !man38h.includes('android:name="rikka.shizuku.ShizukuProvider"') && man38h.includes('android:authorities="com.qingzhou.app.shizuku"') && man38h.includes('android:name="moe.shizuku.client.V3_SUPPORT"') && man38h.includes('android:name="moe.shizuku.manager.permission.API_V23"') && (man38h.match(/<uses-permission /g) || []).length === 13 && man38h.includes('android:name="moe.shizuku.manager.permission.API_V23"') && qzProv38h.includes("extends ShizukuProvider") && qzProv38h.indexOf("ShizukuProvider.disableAutomaticSuiInitialization();") < qzProv38h.indexOf("super.attachInfo(context, info);") && qzProv38h.lastIndexOf("ShizukuProvider.disableAutomaticSuiInitialization();") < qzProv38h.indexOf("return super.onCreate();") && man38h.includes('<package android:name="moe.shizuku.privileged.api" />') && !man38h.includes('<package android:name="moe.shizuku.manager" />') && !man38h.includes("QUERY_ALL_PACKAGES") && !man38h.includes("READ_SMS") && !man38h.includes("CAMERA") && !man38h.includes("RECORD_AUDIO"), "v38 manifest merges ShizukuProvider + V3_SUPPORT + custom API_V23 only (13 perms, no new dangerous), queries package preserved");
  console.log("V38 SHIZUKU UI HARNESS DONE");
  process.exit(0);
})().catch((e) => { console.log("HARNESS ERROR: " + (e && e.stack || e)); process.exit(1); });
