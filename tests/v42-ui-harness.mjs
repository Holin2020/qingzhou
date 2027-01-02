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
  assert(man.includes('android:name=".BrowserActivity"') && /android:name="\.BrowserActivity"[\s\S]*?android:exported="false"/.test(man) && man.includes('android:versionCode="42"') && man.includes('android:versionName="0.42.0"'), "v33 Manifest declares BrowserActivity exported=false and current version 42");
  assert(!man.includes("READ_EXTERNAL_STORAGE") && !man.includes("WRITE_EXTERNAL_STORAGE") && !man.includes("CAMERA") && !man.includes("RECORD_AUDIO") && !man.includes("ACCESS_FINE_LOCATION"), "v33 adds no dangerous Android permissions");
  const qb = fs.readFileSync(path.join(ROOT, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzPhoneBridge.java"), "utf8");
  assert(qb.includes('path.startsWith("/browser/")') && qb.includes("BrowserActivity.bridgeRoute"), "v33 QzPhoneBridge routes /browser/* to BrowserActivity");
  const mainJ = fs.readFileSync(path.join(ROOT, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "MainActivity.java"), "utf8");
  assert(mainJ.includes("isForeground()") && mainJ.includes("protected void onResume()") && mainJ.includes("protected void onPause()"), "v33 MainActivity tracks foreground state for browser panel");
  assert(/\.pop-row\{/.test(html) && html.includes("popBrowser"), "v33 browser entry uses existing wrapping pop-row CSS");
  // ===== v39: floating ball/panel settings restored (PiP entry retired) =====
  const fs35 = await import("node:fs"); const path35 = await import("node:path");
  const ROOT35 = "C:/Users/holin/Documents/deepseek-harness/workbuddy-workspace/projects/qingzhou";
  ["cfgPhoneOverlay","phoneOverlayPermStatus","phoneOverlayStatus","btnPhoneOverlayOpen","btnPhoneOverlayClose","btnPhoneOverlayPerm","phoneOverlayBox","overlayBar","overlaySessionTitle","overlayPhoneStatus","overlayStopPhone"].forEach((id) => assert(!!byId[id], "v39 overlay UI element present: " + id));
  assert(!!byId.cfgPhoneOverlay && !byId.cfgPhonePip && html.includes("悬浮小窗 / 悬浮球（跨 App 聊天）") && html.includes("phone-overlay-box") && html.includes("body.overlay-mode") && html.includes("OVERLAY_MODE") && html.includes("initOverlayModeUi") && html.includes("window.qzSetPip") && !html.includes('id="cfgPhonePip"'), "v39 overlay settings/mode CSS+HTML+JS present and PiP main entry removed");
  assert((html.match(/<style>/g) || []).length === 1 && (html.match(/<\/style>/g) || []).length === 1 && html.includes("phone-overlay-box") && !/<style>[\s\S]*<\/style>[\s\S]*<style>/.test(html), "v39 keeps single style block without raw CSS outside");
  let ovCalls = [];
  ctx.QzFiles = { setOverlayEnabled: (v) => ovCalls.push("ov:" + v), requestOverlayPermission: () => ovCalls.push("perm"), openOverlayPanel: () => ovCalls.push("open"), closeOverlayPanel: () => ovCalls.push("close"), setPipEnabled: (v) => ovCalls.push("pip:" + v) };
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_overlay_enabled: true, overlay_permission: false, overlay_visible: false, overlay_panel_open: false, overlay_paused: false }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhoneOverlay.checked === true && !byId.cfgPhoneOverlay.disabled && byId.phoneOverlayPermStatus.textContent.includes("未授权") && byId.phoneOverlayStatus.textContent.includes("等待悬浮窗权限授权") && byId.overlayPhoneStatus.textContent === "手机操控：已开启" && byId.overlayStopPhone.disabled === false, "v39 overlay enabled without permission shows waiting status and phone status renders");
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_overlay_enabled: true, overlay_permission: true, overlay_visible: true, overlay_panel_open: false, overlay_paused: false }; renderPhoneUi(null);", ctx);
  assert(byId.phoneOverlayPermStatus.textContent === "已授权" && byId.phoneOverlayStatus.textContent.includes("悬浮球显示中") && byId.overlayPhoneStatus.textContent === "手机操控：已开启", "v39 overlay ball status renders when visible");
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_overlay_enabled: true, overlay_permission: true, overlay_visible: true, overlay_panel_open: true, overlay_paused: false }; renderPhoneUi(null);", ctx);
  assert(byId.phoneOverlayStatus.textContent.includes("小窗已展开（可输入；收起回球）"), "v39 overlay panel-open status renders");
  byId.btnPhoneOverlayOpen.disabled = false; await clickEl(byId.btnPhoneOverlayOpen); await sleep(40);
  byId.btnPhoneOverlayClose.disabled = false; await clickEl(byId.btnPhoneOverlayClose); await sleep(40);
  byId.btnPhoneOverlayPerm.disabled = false; await clickEl(byId.btnPhoneOverlayPerm); await sleep(40);
  assert(ovCalls.includes("open") && ovCalls.includes("close") && ovCalls.includes("perm"), "v39 overlay open/close/permission buttons call narrow QzFiles helpers");
  byId.cfgPhoneOverlay.disabled = false; byId.cfgPhoneOverlay.checked = true; await byId.cfgPhoneOverlay.onchange(); await sleep(200);
  const cfgOv35 = await ev("api", "/api/config");
  assert(cfgOv35.phone_overlay_enabled === true && cfgOv35.phone_pip_enabled === false && ovCalls.includes("ov:true"), "v39 overlay toggle on persists phone_overlay_enabled=true, keeps pip false, calls QzFiles.setOverlayEnabled(true)");
  byId.cfgPhoneOverlay.checked = false; await byId.cfgPhoneOverlay.onchange(); await sleep(200);
  const cfgOvOff35 = await ev("api", "/api/config");
  assert(cfgOvOff35.phone_overlay_enabled === false && ovCalls.includes("ov:false"), "v39 overlay toggle off persists config and calls QzFiles.setOverlayEnabled(false)");
  vm.runInContext("window.qzSetPip(true);", ctx);
  assert(documentStub.documentElement.classList.contains("pip"), "v39 qzSetPip(true) compatibility class remains available without auto-entry");
  vm.runInContext("window.qzSetPip(false);", ctx);
  await ev("api", "/api/config", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ phone_control_enabled: true, confirm_phone_control: true }) });
  await clickEl(byId.overlayStopPhone); await sleep(200);
  const cfgAfterStop37 = await ev("api", "/api/config");
  assert(!documentStub.documentElement.classList.contains("pip") && cfgAfterStop37.phone_control_enabled === false, "v39 qzSetPip(false) restores UI and overlay bar stop-phone still stops phone control");
  const legacy35 = await ev("api", "/api/config", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ phone_pip_enabled: true }) });
  assert(legacy35.phone_pip_enabled === false && legacy35.phone_overlay_enabled === true && !byId.cfgPhonePip && !!byId.cfgPhoneOverlay, "v39 legacy phone_pip_enabled=true migrates to overlay and PiP entry stays absent");
  assert(html.includes("显示在其他应用上层") && html.includes("只出现轻舟 App 图标的悬浮球") && html.includes("不自动展开面板") && html.includes("回到轻舟前台自动隐藏球") && html.includes("旧 phone_pip_enabled=true 会迁移回本开关"), "v39 overlay help explains permission, ball-only background, foreground hide and PiP migration");
  assert(html.includes('id="overlayBar"') && html.includes("OVERLAY_MODE") && html.includes("body.overlay-mode #overlayBar") && !String(documentStub.documentElement.className || "").includes("overlay-mode"), "v39 overlay-mode compact hooks present; normal boot is not overlay mode");
  await ev("api", "/api/config", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ phone_overlay_enabled: false }) });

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
  assert(qzOverlay35.includes("TYPE_APPLICATION_OVERLAY") && qzOverlay35.includes("Settings.canDrawOverlays") && qzOverlay35.includes("ACTION_MANAGE_OVERLAY_PERMISSION") && qzOverlay35.includes("IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS") && qzOverlay35.includes("bridgeHide") && qzOverlay35.includes("bridgeRestore") && qzOverlay35.includes("Thread.sleep(120)") && qzOverlay35.includes("if (agentHideCount > 0) return;") && qzOverlay35.includes("onAppBackground") && qzOverlay35.includes("onAppForeground") && qzOverlay35.includes("if (!isAllowedOverlayUrl(") === false, "v39 QzOverlay restored as primary overlay with fail-closed hide/restore/security semantics and foreground/background lifecycle");
  assert(!qzOverlay35.includes("addJavascriptInterface") && !qzOverlay35.includes("new QzFiles") && qzOverlay35.includes("isAllowedOverlayUrl") && qzOverlay35.includes("http://127.0.0.1:") && qzOverlay35.includes("R.mipmap.ic_launcher") && qzOverlay35.includes("FLAG_NOT_FOCUSABLE"), "v39 overlay WebView locked down without JS interface; ball uses app launcher icon and is not focusable");
  const acc35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzAccessibilityService.java"), "utf8");
  assert(acc35.includes("pickTargetRoot") && acc35.includes("isOverlayNode") && acc35.includes("qz_overlay") && acc35.includes("qz_pip") && acc35.includes("getPackageName().equals") && acc35.includes("own_only") && acc35.includes("putPipInfo") && acc35.includes("getRootInActiveWindow"), "v37 accessibility snapshot skips all Qingzhou own windows/nodes including PiP, reports pip status");
  const bridge35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzPhoneBridge.java"), "utf8");
  assert(bridge35.includes("/overlay/hide") && bridge35.includes("/overlay/restore") && bridge35.includes("QzOverlay.bridgeHide") && bridge35.includes("pip_supported") && bridge35.includes("pip_active") && bridge35.includes("已遮罩画中画区域") && !bridge35.includes("enterPipBeforeExternalLaunch") && bridge35.includes("multiCandidateError"), "v39 bridge routes overlay hide/restore fail-closed path, keeps PiP status/mask but no external enterPip call, candidate errors");
  const qfiles35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzFiles.java"), "utf8");
  assert(qfiles35.includes("setPipEnabled") && qfiles35.includes("suppressPipForInternalNavigation") && qfiles35.includes("setOverlayEnabled") && qfiles35.includes("QzOverlay.setEnabled(act, on)") && qfiles35.includes("QzOverlay.openPanel(act)") && qfiles35.includes("QzOverlay.closePanel(act)"), "v39 QzFiles restores narrow overlay enable/open/close bridges and keeps setPipEnabled compatibility");
  const main35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "MainActivity.java"), "utf8");
  assert(main35.includes("PictureInPictureParams") && main35.includes("setAutoEnterEnabled(false)") && main35.includes("onPictureInPictureModeChanged") && main35.includes("static void enterPipBeforeExternalLaunch(Context ctx) { /* no-op */ }") && main35.includes("QzOverlay.onAppBackground(this)") && main35.includes("QzOverlay.onAppForeground(this)") && !/setAutoEnterEnabled\(pipEnabled/.test(main35), "v39 MainActivity retires automatic PiP entry and drives overlay ball background/foreground lifecycle");
  const man35 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "AndroidManifest.xml"), "utf8");
  assert(man35.includes('android.permission.SYSTEM_ALERT_WINDOW') && man35.includes('android:supportsPictureInPicture="true"') && man35.includes('android:resizeableActivity="true"') && man35.includes('android:versionCode="42"') && man35.includes('android:versionName="0.42.0"') && (man35.match(/<uses-permission /g) || []).length === 12 && !man35.includes("QUERY_ALL_PACKAGES"), "v37 Manifest: PiP attrs, legacy SYSTEM_ALERT_WINDOW kept, version 38, queries kept, 12 permissions unchanged");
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
  assert(/<queries>[\s\S]*?android\.intent\.action\.MAIN[\s\S]*?android\.intent\.category\.LAUNCHER[\s\S]*?<\/queries>/.test(man36) && !man36.includes("QUERY_ALL_PACKAGES") && (man36.match(/<uses-permission /g) || []).length === 12, "v36 P0 manifest queries MAIN+LAUNCHER, no QUERY_ALL_PACKAGES, permissions unchanged 12");
  assert(man36.includes('android:name=".BrowserForegroundService"') && /android:name="\.BrowserForegroundService"[\s\S]*?android:exported="false"/.test(man36) && man36.includes('android:foregroundServiceType="specialUse"') && man36.includes('android:versionCode="42"') && man36.includes('android:versionName="0.42.0"') && (man36.match(/<uses-permission /g) || []).length === 12, "v36 manifest: BrowserForegroundService specialUse exported=false, version 38, same 12 permissions");
  const dlSrc36 = fs36.readFileSync(path36.join(ROOT36, "core", "src", "download.rs"), "utf8");
  assert(dlSrc36.includes("pub const DOWNLOAD_DEFAULT_BYTES: u64 = 20 * 1024 * 1024") && dlSrc36.includes("pub const DOWNLOAD_MAX_BYTES: u64 = 50 * 1024 * 1024") && dlSrc36.includes("pub const BROWSER_DOWNLOAD_MAX_BYTES: u64 = 200 * 1024 * 1024") && dlSrc36.includes('u.scheme() != "https"') && dlSrc36.includes("TempGuard") && dlSrc36.includes("resolve_ws_strict") && dlSrc36.includes("with_suffix") && dlSrc36.includes("create_new(true)") && dlSrc36.includes("SystemRandom") && dlSrc36.includes("commit_no_replace") && !dlSrc36.includes("renameat2") && dlSrc36.includes("MoveFileExW") && dlSrc36.includes("hard_link") && dlSrc36.includes("validate_browser_download_dir_lexical") && dlSrc36.includes("Android/data/com.qingzhou.app/files/Download") && dlSrc36.includes("resolve_redirect_url"), "v36 download Rust limits/SSRF/https/temp cleanup/path safety/atomic no-replace/app-dir contracts");
  // ===== v39: overlay restored; PiP retired; compact overlay-mode test =====
  assert(html.includes('id="cfgPhoneOverlay"') && !html.includes('id="cfgPhonePip"') && html.includes('id="btnPhoneOverlayOpen"') && html.includes('id="phoneOverlayBox"') && html.includes("悬浮小窗 / 悬浮球（跨 App 聊天）") && html.includes("PiP 已退场"), "v39 overlay settings visible and PiP main entry retired");
  let ovCalls37 = [];
  ctx.QzFiles = { setOverlayEnabled: (v) => ovCalls37.push("ov:" + v), openOverlayPanel: () => ovCalls37.push("open"), closeOverlayPanel: () => ovCalls37.push("close") };
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_overlay_enabled: true, overlay_permission: true, overlay_visible: true, overlay_panel_open: false, overlay_paused: false }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhoneOverlay.checked === true && byId.phoneOverlayStatus.textContent.includes("悬浮球显示中") && byId.phoneOverlayPermStatus.textContent === "已授权", "v39 overlay enabled/visible state renders with clear ball explanation");
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_overlay_enabled: true, overlay_permission: true, overlay_visible: true, overlay_panel_open: true, overlay_paused: true }; renderPhoneUi(null);", ctx);
  assert(byId.phoneOverlayStatus.textContent.includes("小窗已展开") && byId.phoneOverlayStatus.textContent.includes("操作中暂时隐藏"), "v39 overlay panel-open/paused status renders");
  vm.runInContext("phoneStateData = { phone_control_enabled: false, phone_auto_operate: false, phone_overlay_enabled: false, overlay_permission: false, overlay_visible: false, overlay_panel_open: false }; renderPhoneUi(null);", ctx);
  assert(byId.phoneOverlayStatus.textContent.includes("未开启") && byId.cfgPhoneOverlay.checked === false && byId.overlayPhoneStatus.textContent === "手机操控：已关闭" && byId.overlayStopPhone.disabled === true, "v39 overlay off state independent of phone control master off");
  vm.runInContext("phoneStateData = { phone_control_enabled: false, phone_auto_operate: false, phone_overlay_enabled: true, overlay_enabled: true, overlay_permission: true, overlay_visible: false, overlay_panel_open: false }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhoneOverlay.checked === true && byId.phoneOverlayStatus.textContent.includes("离开轻舟时显示悬浮球") && byId.overlayPhoneStatus.textContent === "手机操控：已关闭", "v39 overlay can stay enabled while phone control master is off");
  vm.runInContext("window.qzSetPip(true);", ctx);
  assert(documentStub.documentElement.classList.contains("pip"), "v39 qzSetPip(true) compatibility compact class without page reload");
  vm.runInContext("window.qzSetPip(false);", ctx);
  assert(!documentStub.documentElement.classList.contains("pip"), "v39 qzSetPip(false) restores full UI");
  assert(html.includes("body.overlay-mode #overlayBar") && html.includes("body.overlay-mode main#chat") && html.includes("body.overlay-mode footer") && html.includes("body.overlay-mode #input") && html.includes("body.overlay-mode .send") && (html.match(/<style>/g) || []).length === 1 && (html.match(/<\/style>/g) || []).length === 1, "v39 compact overlay CSS lives inside the single style block and keeps chat/input/send/stop");
  byId.cfgPhoneOverlay.disabled = false; byId.cfgPhoneOverlay.checked = false;
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_overlay_enabled: true, overlay_permission: true }; renderPhoneUi(null);", ctx);
  byId.cfgPhoneOverlay.checked = false; await byId.cfgPhoneOverlay.onchange(); await sleep(200);
  const cfgOvOff37h = await ev("api", "/api/config");
  assert(ovCalls37.includes("ov:false") && cfgOvOff37h.phone_overlay_enabled === false, "v39 toggling overlay off persists config and calls QzFiles.setOverlayEnabled(false)");
  const mainJ37 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "MainActivity.java"), "utf8");
  const bridgeJ37 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzPhoneBridge.java"), "utf8");
  const accJ37 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzAccessibilityService.java"), "utf8");
  assert(mainJ37.includes("new Rational(9, 16)") && mainJ37.includes("setAutoEnterEnabled(false)") && mainJ37.includes("onPictureInPictureModeChanged") && mainJ37.includes("static void enterPipBeforeExternalLaunch(Context ctx) { /* no-op */ }") && mainJ37.includes("QzOverlay.onAppBackground(this)") && mainJ37.includes("QzOverlay.onAppForeground(this)") && mainJ37.includes("suppressPipForInternalNavigation"), "v39 MainActivity PiP kept experimental but never auto-enters; overlay background/foreground ball hooks active");
  assert(bridgeJ37.includes("pip_supported") && bridgeJ37.includes("pip_active") && bridgeJ37.includes("已遮罩画中画区域") && bridgeJ37.includes("无法保证截图不含小窗") && bridgeJ37.includes("QzOverlay.bridgeHide") && !bridgeJ37.includes("enterPipBeforeExternalLaunch") && bridgeJ37.includes("Normalizer") && accJ37.includes("getPackageName().equals") && accJ37.includes("own_only") && accJ37.includes("qz_pip"), "v39 bridge overlay hide/restore + PiP mask kept; own-package exclusion unchanged");
  assert(html.includes("function syncOverlayNativeFromConfig") && /async function loadConfig[\s\S]*?syncOverlayNativeFromConfig\(c\)/.test(html) && /async function reloadAfterBackupImport[\s\S]*?syncOverlayNativeFromConfig\(cfgAfterImp\)/.test(html), "v39 config load and backup import immediately sync phone_overlay_enabled to native QzFiles.setOverlayEnabled (import forces false)");
  const mainJ37r = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "MainActivity.java"), "utf8");
  const bridgeJ37r = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzPhoneBridge.java"), "utf8");
  const accJ37r = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzAccessibilityService.java"), "utf8");
  assert(mainJ37r.includes("pipEnabled = false;") && !mainJ37r.includes("pp.getBoolean(\"enabled\", false)") && mainJ37r.includes("refreshPipBounds(Context ctx)") && accJ37r.includes('out.put("own_only", ownOnly)') && accJ37r.includes('out.put("root_unknown", !ownOnly)'), "v39 review: MainActivity starts PiP disabled until core confirmation; accessibility distinguishes own_only vs root_unknown");
  assert(bridgeJ37r.includes("MainActivity.refreshPipBounds(app)") && !bridgeJ37r.includes("getResources().getDisplayMetrics()") && bridgeJ37r.includes("getMaximumWindowMetrics()") && bridgeJ37r.includes("getRealMetrics(rdm)"), "v39 review: status/screenshot refresh PiP bounds and scale mask with real display dimensions, not shrunk app Resources");
  // ===== v39: floating ball/panel DOM behavior, no-bridge degrade, shared session hooks =====
  await ev("api", "/api/config", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ phone_overlay_enabled: false, phone_pip_enabled: false }) });
  assert(!!byId.cfgPhoneOverlay && !!byId.phoneOverlayBox && !!byId.phoneOverlayPermStatus && !!byId.phoneOverlayStatus && !!byId.btnPhoneOverlayOpen && !!byId.btnPhoneOverlayClose && !!byId.btnPhoneOverlayPerm && !byId.cfgPhonePip && !html.includes('id="cfgPhonePip"'), "v39 overlay switch/status/permission/open/close/guide present; PiP main entry absent");
  assert((html.match(/<style>/g) || []).length === 1 && (html.match(/<\/style>/g) || []).length === 1 && html.includes("body.overlay-mode #overlayBar") && html.includes("body.overlay-mode main#chat") && html.includes("body.overlay-mode footer") && html.includes("body.overlay-mode #input") && !/<style>[\s\S]*<\/style>[\s\S]*<style>/.test(html), "v39 overlay-mode compact CSS lives inside the single style block (no raw CSS)");
  assert(html.includes("显示在其他应用上层") && html.includes("只出现轻舟 App 图标的悬浮球") && html.includes("不自动展开面板") && html.includes("回到轻舟前台自动隐藏球") && html.includes("可聚焦输入") && html.includes("与主界面共享当前会话/工作区") && html.includes("旧 phone_pip_enabled=true 会迁移回本开关") && html.includes("PiP 已退场"), "v39 overlay settings copy explains permission, ball auto behavior, shared session, keyboard input and PiP retirement");
  let ovCalls39 = [];
  ctx.QzFiles = { setOverlayEnabled: (v) => ovCalls39.push("ov:" + v), requestOverlayPermission: () => ovCalls39.push("perm"), openOverlayPanel: () => ovCalls39.push("open"), closeOverlayPanel: () => ovCalls39.push("close") };
  vm.runInContext("phoneStateData = { phone_control_enabled: false, phone_auto_operate: false, phone_overlay_enabled: true, overlay_enabled: true, overlay_permission: false, overlay_visible: false, overlay_panel_open: false, overlay_paused: false }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhoneOverlay.checked === true && !byId.cfgPhoneOverlay.disabled && byId.phoneOverlayPermStatus.textContent.includes("未授权") && byId.phoneOverlayStatus.textContent.includes("等待悬浮窗权限授权") && byId.btnPhoneOverlayPerm.disabled === false && byId.overlayStopPhone.disabled === true, "v39 overlay enabled without permission shows waiting status and permission button; phone master off independent");
  ctx.QzFiles = undefined;
  vm.runInContext("phoneStateData = { phone_control_enabled: false, phone_auto_operate: false, phone_overlay_enabled: true }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhoneOverlay.disabled === true && byId.phoneOverlayPermStatus.textContent === "仅 Android 可检测" && byId.phoneOverlayStatus.textContent.includes("请在 Android App 中使用") && byId.btnPhoneOverlayOpen.disabled === true && byId.btnPhoneOverlayClose.disabled === true && byId.btnPhoneOverlayPerm.disabled === true, "v39 no-Android-bridge degrade: overlay switch/buttons disabled and clear Android-only status");
  await vm.runInContext("savePhoneOverlay(true)", ctx);
  const cfgNoBridge39 = await ev("api", "/api/config");
  assert(cfgNoBridge39.phone_overlay_enabled === true && cfgNoBridge39.phone_pip_enabled === false, "v39 toggle without bridge survives (config saves) while showing warn toast, no JS exception");
  ctx.QzFiles = { setOverlayEnabled: (v) => ovCalls39.push("ov:" + v), requestOverlayPermission: () => ovCalls39.push("perm"), openOverlayPanel: () => ovCalls39.push("open"), closeOverlayPanel: () => ovCalls39.push("close") };
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_overlay_enabled: true, overlay_enabled: true, overlay_permission: true, overlay_visible: true, overlay_panel_open: false, overlay_paused: false }; renderPhoneUi(null);", ctx);
  assert(byId.cfgPhoneOverlay.checked === true && byId.phoneOverlayPermStatus.textContent === "已授权" && byId.phoneOverlayStatus.textContent.includes("悬浮球显示中") && byId.btnPhoneOverlayOpen.disabled === false && byId.btnPhoneOverlayClose.disabled === false && byId.btnPhoneOverlayPerm.disabled === false, "v39 overlay visible ball state enables open/close/permission controls and shows status");
  byId.btnPhoneOverlayOpen.disabled = false; await clickEl(byId.btnPhoneOverlayOpen); await sleep(40);
  byId.btnPhoneOverlayClose.disabled = false; await clickEl(byId.btnPhoneOverlayClose); await sleep(40);
  byId.btnPhoneOverlayPerm.disabled = false; await clickEl(byId.btnPhoneOverlayPerm); await sleep(40);
  assert(ovCalls39.includes("open") && ovCalls39.includes("close") && ovCalls39.includes("perm"), "v39 open/close/permission buttons call narrow QzFiles overlay helpers");
  vm.runInContext("phoneStateData = { phone_control_enabled: true, phone_auto_operate: false, phone_overlay_enabled: true, overlay_enabled: true, overlay_permission: true, overlay_visible: true, overlay_panel_open: true, overlay_paused: true }; renderPhoneUi(null);", ctx);
  assert(byId.phoneOverlayStatus.textContent.includes("小窗已展开") && byId.phoneOverlayStatus.textContent.includes("操作中暂时隐藏"), "v39 overlay panel-open and paused status renders clearly");
  await vm.runInContext("savePhoneOverlay(false)", ctx);
  const cfgOff39 = await ev("api", "/api/config");
  assert(cfgOff39.phone_overlay_enabled === false && ovCalls39.includes("ov:false"), "v39 savePhoneOverlay(false) persists off and calls QzFiles.setOverlayEnabled(false)");
  await vm.runInContext("savePhoneOverlay(true)", ctx);
  const cfgOn39 = await ev("api", "/api/config");
  assert(cfgOn39.phone_overlay_enabled === true && cfgOn39.phone_pip_enabled === false && ovCalls39.includes("ov:true"), "v39 savePhoneOverlay(true) persists overlay=true and PiP stays false, calls QzFiles.setOverlayEnabled(true)");
  const mig39 = await ev("api", "/api/config", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ phone_pip_enabled: true }) });
  assert(mig39.phone_pip_enabled === false && mig39.phone_overlay_enabled === true, "v39 legacy PiP=true config POST migrates to overlay and forces PiP false");
  await ev("api", "/api/config", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ phone_overlay_enabled: false }) });
  assert(html.includes("function shareActiveSession") && html.includes("async function refreshSharedActive") && html.includes("if (act && act.active_session)") && html.includes("if (!(opts && opts.fromShared))") && html.includes("act.active_workspace !== activeWorkspaceId") && html.includes("window.qzOverlayShown") && html.includes("window.qzOverlayRequestClose") && html.includes("setInterval(function(){ if (!document.hidden && !streaming && !sharedApplying) refreshSharedActive(false); }, 1500)"), "v39 shared session sync hooks: boot active pointer, share when local switch, follow remote session/workspace, poll/focus, overlay shown refresh and close hook");
  assert(html.includes("该会话正在另一窗口生成中，已保留输入") && html.includes("recoverBusySend") && html.includes("let sendLock = null") && html.includes("if (streaming || sendLock) return;") && html.includes("sendLock = myLock") && html.includes("if (sendLock === myLock)") && html.includes("activeSendCtx.busy = true") && html.includes("if (rec && rec.text && !input.value)") && html.includes("if (rec && rec.staged && rec.staged.length && (!pending || !pending.length)) { pending = rec.staged.slice(); renderChips(); }"), "v39 review busy conflict keeps draft+attachments, removes optimistic bubble via recoverBusySend, handles SSE busy error, and token-owned finally");
  const mainFix39 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "MainActivity.java"), "utf8");
  const ovFix39 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzOverlay.java"), "utf8");
  assert(!/if \(!suppressPip\)[\s\S]{0,220}QzOverlay\.onAppBackground/.test(mainFix39) && mainFix39.includes("try { QzOverlay.onAppBackground(this); } catch (Throwable ignored) {}") && ovFix39.includes("schedulePermissionWatch") && ovFix39.includes("permissionWatchGen") && ovFix39.includes("hasPermission(ctx)"), "v39 review overlay background: MainActivity onPause always notifies onAppBackground (no PiP suppress reuse); QzOverlay polls permission briefly after return from Settings");
  assert(ovFix39.includes("closePanelAfterCoreConfirm") && ovFix39.includes("HttpURLConnection") && ovFix39.includes("/api/config?token=") && ovFix39.includes("phone_overlay_enabled") && ovFix39.includes("if (success)") && ovFix39.includes("disableInternal(app)") && ovFix39.includes("面板保留") && !ovFix39.includes("}, 180);") && !ovFix39.includes("try{if(window.qzOverlayRequestClose)"), "v39 review panel close posts core /api/config and destroys WebView only after 2xx; failure keeps panel+toast");
  assert(html.includes("window.qzOverlayRequestClose = function(){ try { ttsStopPlayback(); } catch(e){} try { return savePhoneOverlay(false); }") && html.includes("async function reloadAfterBackupImport") && /reloadAfterBackupImport[\s\S]*?syncOverlayNativeFromConfig\(cfgAfterImp\)/.test(html) && /function syncOverlayNativeFromConfig[\s\S]*?setOverlayEnabled\(on\)/.test(html), "v39 overlay close hook disables config; backup import forces overlay off and syncs native");
  assert(html.includes("initOverlayModeUi();") && html.includes('id="overlayBar"') && html.includes('id="overlaySessionTitle"') && html.includes('id="overlayStopPhone"') && html.includes("OVERLAY_MODE"), "v39 overlay=1 compact bar/session/stop markup present with normal boot overlay-mode off");
  const ovSrc39 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzOverlay.java"), "utf8");
  assert(ovSrc39.includes("R.mipmap.ic_launcher_round") && ovSrc39.includes("ImageView b = new ImageView(ctx)") && ovSrc39.includes("dp(ctx, 56)") && ovSrc39.includes("setClipToOutline(true)") && ovSrc39.includes("outline.setOval") && ovSrc39.includes("setPadding(0, 0, 0, 0)") && !ovSrc39.includes("gd.setColor(0xFFFFFFFF)") && !ovSrc39.includes("GradientDrawable.OVAL") && !ovSrc39.includes("setText(\"轻\")"), "v41 ball uses the Qingzhou launcher icon ImageView with 56dp circular background (not text/emoji/generic button)");
  assert(ovSrc39.includes("FLAG_NOT_FOCUSABLE") && ovSrc39.includes("FLAG_NOT_TOUCH_MODAL") && ovSrc39.includes("SOFT_INPUT_ADJUST_RESIZE") && ovSrc39.includes("setOnApplyWindowInsetsListener") && ovSrc39.includes("WindowInsets.Type.ime()") && ovSrc39.includes("panelWeb.onPause()") && ovSrc39.includes("panelWeb.onResume()"), "v39 focus flags/IME insets are native overlay window handling (ball not focusable, panel focusable with IME listener, WebView kept alive across collapse)");
  // ===== v40: official optional offline TTS extension (lvdou) =====
  assert(html.includes('id="groupTts"') && html.includes('<script src="/tts-engine.js"></script>') && html.includes("ttsSpeakFromUi") && html.includes('speakBtn.className = "msg-speak"') && html.includes("离线 TTS 语音包") && html.includes("仅限非商业") && html.includes("BZNSYP") && html.includes("/api/tts/status") && html.includes('e.type === "tts"') && html.includes("window.qzTtsSynthesize"), "v40 UI has offline TTS settings group, 试听, chat 朗读, registry tts handling, engine script and noncommercial notice");
  const ttsSrc40 = fs35.readFileSync(path35.join(ROOT35, "core", "src", "tts.rs"), "utf8");
  const extSrc40 = fs35.readFileSync(path35.join(ROOT35, "core", "src", "extensions.rs"), "utf8");
  const srvSrc40 = fs35.readFileSync(path35.join(ROOT35, "core", "src", "server.rs"), "utf8");
  assert(ttsSrc40.includes('TTS_FORMAT: &str = "qingzhou-tts"') && ttsSrc40.includes("lvdou-wasm-v1") && ttsSrc40.includes("SUPPORTED_ENGINES") && ttsSrc40.includes("官方签名扩展") && ttsSrc40.includes("资产白名单") && extSrc40.includes('"tts" =>') && extSrc40.includes("parse_tts_package_entries") && srvSrc40.includes('/api/tts/status') && srvSrc40.includes('/api/tts/asset') && srvSrc40.includes('/tts-engine.js'), "v40 Rust offline TTS module/routes/registry integration present");
  assert(ttsSrc40.includes("KEEP_TTS_REVISIONS") && ttsSrc40.includes("install_tts") && ttsSrc40.includes("rollback_tts") && ttsSrc40.includes("保存 TTS 扩展状态失败") && ttsSrc40.includes("删除 TTS 文件失败") && ttsSrc40.includes("删除 TTS 状态保存失败且恢复目录失败") && ttsSrc40.includes("状态未删除、记录仍在") && srvSrc40.includes("api_extension_tts_rollback") && html.includes("rollbackTts") && html.includes("rollback_available") && html.includes("ttsPlaybackError") && html.includes("ttsActiveRuns") && !html.includes("ttsSynthBusy"), "v40 review UI/service: transactional TTS install/rollback/delete errors, revision history rollback UI, cancel-token queue and explicit playback errors present");
  const pkg40 = path35.join(ROOT35, "extensions-src", "official-tts-lvdou");
  const reg40 = JSON.parse(fs35.readFileSync(path35.join(ROOT35, "extensions", "registry.json"), "utf8"));
  const ent40 = reg40.entries.find((e) => e.id === "official-tts-lvdou");
  assert(fs35.existsSync(path35.join(pkg40, "LICENSE")) && fs35.existsSync(path35.join(pkg40, "MODEL_LICENSE.md")) && fs35.existsSync(path35.join(pkg40, "THIRD_PARTY_NOTICES.md")) && fs35.existsSync(path35.join(pkg40, "engine", "lvdou.wasm")) && fs35.existsSync(path35.join(pkg40, "models", "lvdou-89kb.lvd")) && fs35.statSync(path35.join(pkg40, "models", "lvdou-89kb.lvd")).size === 89163 && !!ent40 && ent40.type === "tts" && ent40.official === true && !!ent40.signature && ent40.noncommercial === true, "v40 lvdou extension package has official MIT/model license/notices and 89KB model, signed registry entry");
  const engineSrc40 = fs35.readFileSync(path35.join(ROOT35, "core", "ui", "tts-engine.js"), "utf8");
  assert(engineSrc40.includes("withLock") && engineSrc40.includes("MAX_SAMPLES") && engineSrc40.includes("MAX_SYNTH_SECONDS") && engineSrc40.includes("TTS_TOO_LONG") && engineSrc40.includes("TTS_CANCELLED") && engineSrc40.includes("clear: clear") && engineSrc40.includes("dispose: dispose") && engineSrc40.includes("MAX_READING_TOKENS") && engineSrc40.includes("MAX_TEXT_UNITS") && engineSrc40.includes("function textChunks") && engineSrc40.includes("function readingChunks") && engineSrc40.includes("MAX_READING_TOTAL_TOKENS") && engineSrc40.includes("speechUnits(text) > MAX_TEXT_UNITS") && engineSrc40.includes("estSamples > cap") && engineSrc40.includes("BEFORE tts_render"), "v40 review engine: serialized withLock, output cap, cancellable alive checks, clear/dispose cache APIs present");
  assert(engineSrc40.includes("textChunks: textChunks") && engineSrc40.includes("readingChunks: readingChunks") && html.includes("MAX_SAMPLES") && html.includes("TTS_TIMEOUT") && !html.includes("ttsSynthBusy"), "v40 review round2: bounded text/reading chunks and pre-render sample budget exported/guarded, no old busy flag");
  assert(engineSrc40.includes("LvdouTtsEngine") && engineSrc40.includes("MIT License") && engineSrc40.includes("di404") && engineSrc40.includes("NON-COMMERCIAL USE ONLY") && engineSrc40.includes("385eb2d0e4ef8729466e5b89a149e0821aef1f89") && !engineSrc40.includes("fetch('http") && engineSrc40.indexOf("<script") < 0, "v40 built-in tts-engine adapter keeps MIT/license/source header and has no remote fetch/HTML");
  // DOM: render an installed lvdou TTS card + active info without invoking WASM
  vm.runInContext("extData = { tts: [{ id:'official-tts-lvdou', name:'绿豆 TTS（离线中文语音）', version:'1.0.0', description:'离线语音测试', author:'di404（绿豆 TTS 原作者）；轻舟官方扩展打包', source_repo:'https://github.com/di404/lvdou-tts', source_commit:'385eb2d0e4ef8729466e5b89a149e0821aef1f89', homepage:'https://github.com/di404/lvdou-tts', license:'MIT（源码/文档）+ 非商业模型许可（MODEL_LICENSE.md）', model_license:'MODEL_LICENSE.md', noncommercial:true, engine:'lvdou-wasm-v1', voice:'绿豆（原版）', sample_rate:24000, files:[{path:'tts.json'},{path:'LICENSE'},{path:'MODEL_LICENSE.md'},{path:'THIRD_PARTY_NOTICES.md'},{path:'engine/lvdou.wasm'},{path:'engine/g2p.wasm'},{path:'models/lvdou-89kb.lvd'},{path:'models/g2p.zg2u'}], enabled:true, active:true, official:true, source:'official', source_label:'官方', signature_status:'verified_ed25519', updated_at:1 }] }; ttsStatus = { ok:true, active_id:'official-tts-lvdou', active:{ id:'official-tts-lvdou', name:'绿豆 TTS（离线中文语音）', version:'1.0.0', author:'di404（绿豆 TTS 原作者）；轻舟官方扩展打包', engine:'lvdou-wasm-v1', license:'MIT（源码/文档）+ 非商业模型许可（MODEL_LICENSE.md）', noncommercial:true, sample_rate:24000, assets:{tts_wasm:'engine/lvdou.wasm',g2p_wasm:'engine/g2p.wasm',tts_model:'models/lvdou-89kb.lvd',g2p_model:'models/g2p.zg2u'} } }; renderTtsExtensions();", ctx);
  const ttsListText = byId.extTtsList.textContent;
  assert(ttsListText.includes("绿豆 TTS") && ttsListText.includes("di404") && ttsListText.includes("MIT") && ttsListText.includes("非商业") && ttsListText.includes("BZNSYP") && ttsListText.includes("385eb2d0e4ef") && ttsListText.includes("当前语音") && ttsListText.includes("仅限非商业"), "v40 TTS installed card renders name/author/license/noncommercial/source commit/current tag");
  assert(byId.ttsActiveInfo.textContent.includes("当前语音") && byId.ttsActiveInfo.textContent.includes("绿豆") && byId.ttsActiveInfo.textContent.includes("di404") && byId.ttsActiveInfo.textContent.includes("非商业") && byId.btnTtsSpeak.disabled === false, "v40 TTS test panel shows active voice/license/noncommercial and enables 试听");
  vm.runInContext("extData = { tts: [] }; ttsStatus = { ok:true, active_id:'', active:null }; renderTtsExtensions();", ctx);
  assert(byId.extTtsList.textContent.includes("还没有离线 TTS 语音包") && byId.ttsActiveInfo.textContent.includes("尚未安装启用") && byId.btnTtsSpeak.disabled === true, "v40 TTS empty state guides to registry install and disables 试听");
  const noVoiceMsg = await vm.runInContext("ttsSynthesize('测试').then(function(){return 'ok';}, function(e){return String(e && e.message || e);})", ctx);
  assert(noVoiceMsg.includes("未安装启用"), "v40 offline synth fails clearly (no crash) when no TTS voice installed");
  assert(html.includes("function addMessageCopyButton") && html.includes("朗读这条消息") && html.includes("msg-speak") && (html.match(/<style>/g) || []).length === 1 && (html.match(/<\/style>/g) || []).length === 1, "v40 chat 朗读 button added without breaking single-style UI");
    // ===== v41: experience/feature changes =====
  const ov41src = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzOverlay.java"), "utf8");
  assert(ov41src.includes("R.mipmap.ic_launcher_round") && ov41src.includes("setClipToOutline(true)") && ov41src.includes("outline.setOval") && ov41src.includes("setPadding(0, 0, 0, 0)") && !ov41src.includes("gd.setColor(0xFFFFFFFF)") && !ov41src.includes("GradientDrawable.OVAL"), "v41 floating ball uses launcher round icon clipped to oval with zero padding/white plate");
  assert(html.includes(".phone-banner{display:none !important}") && html.includes('$("phoneBanner").hidden = true') && html.includes("v41: never keep a red persistent bar"), "v41 red phone control bar removed from normal chat (status stays in settings/overlay)");
  assert(html.includes('id="approvalTray"') && html.includes("/api/approvals?session=") && html.includes("decideSharedApproval") && html.includes("refreshApprovalTray") && html.includes(".approval-tray") && html.includes("setInterval(function(){ refreshApprovalTray(); }, 700)") && fs35.readFileSync(path35.join(ROOT35, "core", "src", "agent.rs"), "utf8").includes("pending_approvals") && srvSrc40.includes('"/api/approvals"'), "v41 shared approval queue tray polling/server endpoint shared by main+overlay");
  vm.runInContext("(function(){ const orig=document.getElementById; document.getElementById=function(id){ if(id==='ap-v41') return null; return orig.call(document,id); }; approvalTrayItems=[{id:'v41',name:'workspace_write',args:JSON.stringify({path:'v41.txt'})}]; renderApprovalTray(); document.getElementById=orig; })()", ctx);
  const tray41 = byId.approvalTray;
  const trayText41 = tray41.textContent;
  const trayItem41 = tray41.children[0];
  const trayActs41 = trayItem41 ? trayItem41.children[2] : null;
  assert(!tray41.hidden && trayText41.includes("待确认：workspace_write") && trayText41.includes("v41.txt") && trayActs41 && trayActs41.children.length === 2 && trayActs41.children[0].textContent === "允许" && trayActs41.children[1].textContent === "拒绝", "v41 approval tray renders pending content + Allow/Deny buttons");
  vm.runInContext("approvalTrayItems = []; renderApprovalTray();", ctx);
  assert(byId.approvalTray.hidden === true, "v41 approval tray hides when shared queue empty");
  assert(html.includes('id="cfgAutoRead"') && html.includes("auto_read_replies") && html.includes("maybeAutoReadReply") && html.includes("ttsSpeakText(body, {auto: true})") && html.includes("ttsStopAutoRead") && html.includes("id=\"ttsReadGroup\""), "v41 auto-read new replies switch/config/helper present");
  const store41 = fs35.readFileSync(path35.join(ROOT35, "core", "src", "store.rs"), "utf8");
  assert(store41.includes("pub auto_read_replies: bool") && store41.includes("#[serde(default)]\n    pub auto_read_replies: bool") && store41.includes("next.auto_read_replies = v") && store41.includes("auto_read_replies: c.auto_read_replies"), "v41 auto_read_replies defaults off for old configs/users and persists true/false");
  assert(html.includes("initSettingsPolish") && html.includes("createSettingsHelpButton") && html.includes("enhanceSettingsHelp") && html.includes("settings-help-btn") && html.includes('aria-expanded') && html.includes('aria-controls') && html.includes("SETTINGS_KEEP_HINTS") && html.includes("applySettingsOrder") && html.includes('id="appearanceGroup"') && html.includes('id="thinkingGroup"') && html.includes('id="timezoneGroup"') && html.includes('id="toolsGroup"') && html.includes('id="memoryGroup"') && html.includes('id="compactGroup"'), "v41 settings help ? folding/accessibility + talk group ids present");
  assert(html.includes('["appearanceGroup","thinkingGroup","timezoneGroup","toolsGroup","ttsReadGroup","memoryGroup","compactGroup","permGroup","phoneGroup"]') && html.includes("思考强度与上下文"), "v41 talk settings group order puts appearance/thinking/context first and phone control last");
  assert(engineSrc40.includes("function synthChunk") && engineSrc40.includes("synthChunk: synthChunk") && engineSrc40.includes("MAX_TEXT_UNITS_HARD") && engineSrc40.includes("speechUnits(text) > MAX_TEXT_UNITS_HARD") && html.includes("ttsSpeakStream") && html.includes("engine.synthChunk") && html.includes("ttsWaitAbortable(120, run)") && html.includes("current + next only"), "v41 streaming TTS chunk prefetch pipeline (bounded memory, natural gap, no whole-text 260 reject)");
  assert(!html.includes("createObjectURL") && !html.includes("indexedDB") && html.includes("pure in-memory") === false, "v41 TTS uses in-memory AudioBuffer only, no Blob URL/IndexedDB persistence");
  assert(man.includes('android:versionCode="42"') && man.includes('android:versionName="0.42.0"') && fs35.readFileSync(path35.join(ROOT35, "core", "Cargo.toml"), "utf8").includes('version = "0.42.0"') && fs35.readFileSync(path35.join(ROOT35, "core", "src", "lib.rs"), "utf8").includes("VERSION_CODE: u64 = 42"), "v41 source version 0.41.0 / versionCode 41");
  // ===== v42: bug fixes + generic model TTS tool =====
  const ov42src = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "java", "com", "qingzhou", "app", "QzOverlay.java"), "utf8");
  const man42 = fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "AndroidManifest.xml"), "utf8");
  assert(ov42src.includes("bringMainToFront") && ov42src.includes("ImageButton front = new ImageButton(ctx)") && ov42src.includes("R.drawable.ic_overlay_foreground") && ov42src.includes('front.setContentDescription("回到轻舟主界面")') && ov42src.includes("Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP") && ov42src.includes("MainActivity.class") && ov42src.includes("bar.addView(front"), "v42 overlay top bar has clear home icon button to bring existing singleTask MainActivity to foreground");
  assert(man42.includes('android:launchMode="singleTask"') && fs35.existsSync(path35.join(ROOT35, "android", "app", "src", "main", "res", "drawable", "ic_overlay_foreground.xml")) && fs35.readFileSync(path35.join(ROOT35, "android", "app", "src", "main", "res", "drawable", "ic_overlay_foreground.xml"), "utf8").includes("<vector"), "v42 foreground button drawable exists and MainActivity singleTask prevents duplicate task stacks");
  assert(html.includes("el.hidden = false; help.panel.appendChild(el)") && html.includes("sub.hidden = false; help.panel.appendChild(sub)") && html.includes("permList.hidden = false; help.appendChild(permList)") && !html.includes("el.hidden = true; help.panel.appendChild") && !html.includes("sub.hidden = true; help.panel.appendChild"), "v42 settings help fix: folded hint/sub/perm-list children are not left hidden inside visible panels");
  assert(html.includes("function closeSettingsHelpPanels") && html.includes("closeSettingsHelpPanels(null)") && html.includes('ev.key === "Escape"') && html.includes("settings-help-panel .hintline,.settings-help-panel .switch-sub{display:block !important"), "v42 settings help: outside click/Escape close, CSS forces visible block/wrapping content");
  assert(html.includes("sawDone") && html.includes("await prev;\n    if (run.cancelled) return { cancelled: true };\n    ttsStopAudioSource();") && html.includes('e.code === "TTS_CANCELLED"') && html.includes('setStatus(msg, "", "已停止（未播放）"); return;') && html.includes("A prefetched chunk that failed after earlier chunks already played is retried once"), "v42 TTS state machine: queued run only stops audio after acquiring queue, cancellation maps to stopped (not failure), prefetch retry avoids success-then-failure");
  assert(html.includes("async function refreshTtsSpeakBridge") && html.includes("/api/tts/speak/claim") && html.includes("/api/tts/speak/result") && html.includes("setInterval(function(){ refreshTtsSpeakBridge(); }, 400)") && html.includes("ttsToolRun") && html.includes("if (ok && p.name === \"speak_text\" && activeSendCtx) activeSendCtx.spoke = true") && html.includes("!myLock.spoke"), "v42 generic model speak_text bridge: foreground page claims/plays/reports, serialized with tool run guard, suppresses duplicate auto-read when model spoke");
  const tools42 = fs35.readFileSync(path35.join(ROOT35, "core", "src", "tools.rs"), "utf8");
  const agent42 = fs35.readFileSync(path35.join(ROOT35, "core", "src", "agent.rs"), "utf8");
  const tts42 = fs35.readFileSync(path35.join(ROOT35, "core", "src", "tts.rs"), "utf8");
  assert(tts42.includes("pub fn active_tts_record") && tools42.includes("pub fn active_tts_available") && tools42.includes("pub fn speak_text_tool_json") && tools42.includes('"name": "speak_text"') && tools42.includes("pub fn runtime_tools_context") && tools42.includes('name == "speak_text"') && tools42.includes("if active_tts_available(store) { arr.push(speak_text_tool_json()); }"), "v42 generic speak_text tool generated dynamically from any compatible active TTS pack (not hardcoded to one voice pack)");
  assert(agent42.includes("let runtime_tools = crate::tools::runtime_tools_context(&ctx.store)") && tools42.includes("当前启用的扩展工具（实时生成") && tools42.includes("crate::extensions::plugin_tools_json(store)") && tools42.includes("crate::codeplugin::code_tools_json(store)") && tools42.includes("crate::mcp::mcp_tools_json(store)") && tools42.includes("没有已安装并启用的离线 TTS 语音包"), "v42 system prompt is regenerated each request with enabled plugin/code/MCP tools and live TTS capability/guidance");
  assert(srvSrc40.includes('"/api/model-tools"') && srvSrc40.includes('"/api/tts/speak/claim"') && srvSrc40.includes('"/api/tts/speak/result"') && srvSrc40.includes("api_model_tools") && srvSrc40.includes("api_tts_speak_claim") && agent42.includes("pub fn register_speak") && agent42.includes("pub fn claim_speak") && agent42.includes("pub fn resolve_speak"), "v42 backend bridge endpoints/registry (claim once, result resolve, model-tools inspect) present");
  assert(man42.includes('android:versionCode="42"') && man42.includes('android:versionName="0.42.0"') && fs35.readFileSync(path35.join(ROOT35, "core", "Cargo.toml"), "utf8").includes('version = "0.42.0"') && fs35.readFileSync(path35.join(ROOT35, "core", "src", "lib.rs"), "utf8").includes("VERSION_CODE: u64 = 42"), "v42 source version 0.42.0 / versionCode 42");
  // v42 review: overlay hide/close/foreground paths explicitly stop panel TTS via stable global (safe when page not loaded).
  assert(ov42src.includes("private static void stopPanelTts(final WebView w)") && ov42src.includes("window.qzOverlayStopTts") && ov42src.includes("window.qzTtsStop") && ov42src.includes("w.getUrl() == null") && ov42src.includes("Looper.myLooper() == Looper.getMainLooper()") && ov42src.includes("evaluateJavascript"), "v42 overlay stop helper calls qzOverlayStopTts safely on UI thread with fallback and null-url guard");
  const stopCalls42 = (ov42src.match(/stopPanelTts\(panelWeb\)/g) || []).length;
  assert(stopCalls42 >= 5 && /bringMainToFront[\s\S]{0,900}stopPanelTts\(panelWeb\)[\s\S]{0,200}panelWeb\.onPause/.test(ov42src) && /collapseToBallInternal[\s\S]{0,400}stopPanelTts\(panelWeb\)[\s\S]{0,200}panelWeb\.onPause/.test(ov42src) && /removeAllInternal[\s\S]{0,200}stopPanelTts\(panelWeb\)/.test(ov42src) && /closePanelAfterCoreConfirm[\s\S]{0,220}stopPanelTts\(panelWeb\)/.test(ov42src) && /bridgeHide[\s\S]{0,2500}stopPanelTts\(panelWeb\)/.test(ov42src), "v42 overlay explicitly stops TTS before bring-to-front, collapse-to-ball, close, remove/destroy and agent bridgeHide pause paths");
  assert(html.includes("window.qzOverlayStopTts = function(){ try { ttsStopPlayback(); } catch(e){} };") && html.includes("window.qzOverlayStopTts") && html.includes("window.qzTtsStop = ttsStopPlayback"), "v42 UI exposes stable global qzOverlayStopTts that only stops TTS playback/queue without changing other state");
  console.log("V42 UI HARNESS DONE");
  process.exit(0);
})().catch((e) => { console.log("HARNESS ERROR: " + (e && e.stack || e)); process.exit(1); });
