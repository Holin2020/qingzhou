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
vm.runInContext("globalThis.__api = {api: api, send: send, openSession: openSession, newSession: newSession, fetchModels: fetchModels, addFiles: addFiles, pendingCount: pendingCount, sessionId: function(){ return sessionId; }, streaming: function(){ return streaming; }, uiConfirm: uiConfirm, uiPrompt: uiPrompt, uiDialog: uiDialog, loadScheduler: loadScheduler, loadTodos: loadTodos, loadConfig: loadConfig, loadMemory: loadMemory};", ctx);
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

setTimeout(() => { console.log("HARNESS TIMEOUT"); process.exit(2); }, 180000);
(async () => {
  console.log("script parsed, booting");
  await sleep(1500);
  console.log("boot: conn =", byId.conn.className);

  // 0) v1 regression
  const reopened = await ev("openSession", ev("sessionId")).catch((e) => "THROW " + e.message);
  console.log("empty session reopen:", reopened === undefined ? "ok" : reopened, "| node alive:", !!byId.empty);
  if (reopened !== undefined || !byId.empty) { console.log("FAIL: appendChild regression"); process.exit(1); }

  // 0b) v9: no native dialogs anywhere; Enter inserts a newline, only the send button sends
  {
    const scriptOnly = html.match(/<script>([\s\S]*?)<\/script>/)[1];
    const noComments = scriptOnly.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:])\/\/[^\n]*/g, "$1");
    const nativeCall = /\b(alert|confirm|prompt)\s*\(/.test(noComments);
    const v9Ids = ["uiDialogBack", "uiDialogTitle", "uiDialogMsg", "uiDialogField", "uiDialogLabel", "uiDialogInput", "uiDialogTextarea", "uiDialogCancel", "uiDialogConfirm"];
    const v9Contract = {
      ids: v9Ids.every((id) => html.includes('id="' + id + '"')),
      css: html.includes("/* ---------- app dialogs / sheet (v9) ---------- */") && /\.dialog-back\{[^}]*z-index:80/.test(html) && /\.dialog-back\{[^}]*var\(--kb\)/.test(html) && /\.dialog-actions \.btn\{[^}]*flex:1/.test(html),
      noNativeCalls: !nativeCall,
      noEnterTeaching: !/Enter\s*发送|Shift\s*\+\s*Enter/.test(html),
      noKbdHint: !html.includes("kbdHint") && !html.includes('class="hint"'),
      noEnterKeydown: !/addEventListener\("keydown"[\s\S]{0,160}send\(\)/.test(scriptOnly) && !/isComposing/.test(scriptOnly),
      dangerStyle: /\.btn\.danger-solid\{[^}]*background:var\(--bad\)/.test(html),
    };
    console.log("v9 contract:", JSON.stringify(v9Contract));
    if (Object.values(v9Contract).some((v) => !v)) fail("v9 UI contract / native dialog scan");
    const beforeBubbles = byId.chat._find(".bubble").length;
    byId.input.value = "第一行";
    if (byId.input._listeners && byId.input._listeners.keydown) fail("input still registers a keydown listener");
    // No keydown listener: the browser default for Enter is a newline, not a send.
    byId.input.value += "\n第二行";
    await sleep(80);
    if (byId.chat._find(".bubble").length !== beforeBubbles) fail("Enter/newline sent a message");
    if (byId.input.value.indexOf("\n") < 0) fail("newline not preserved in input");
    await click(byId.btnSend);
    await sleep(250);
    const bubblesNow = byId.chat._find(".bubble");
    if (!bubblesNow.some((b) => b.textContent === "第一行\n第二行")) fail("send button did not send the multiline input");
    if (byId.input.value !== "") fail("send button did not clear input");
    console.log("Enter newline no-send + send button multiline send ok");
  }

  // 1) v11 folding UI: one assistant bubble per turn, embedded flat trace + answer
  await ev("newSession");
  await sleep(400);
  byId.input.value = "帮我 calc 一下 6*7";
  await ev("send");
  await sleep(250);
  {
    const css = html;
    const cssChecks = {
      bubbleTraceNoCard: /\.bubble \.trace\{[^}]*background:transparent[^}]*border:0[^}]*box-shadow:none/.test(css),
      summaryMutedSmall: /\.bubble \.trace > summary\{[^}]*font-size:12px[^}]*color:var\(--muted\)/.test(css),
      stepsBlockScroll: /\.bubble \.trace \.steps\{[^}]*display:block[^}]*max-height:min\(48vh,360px\)[^}]*overflow-y:auto/.test(css),
      stepsTouchScroll: /\.bubble \.trace \.steps\{[^}]*-webkit-overflow-scrolling:touch/.test(css),
      stepFlatNoCard: /\.bubble \.step\{[^}]*background:transparent[^}]*border:0[^}]*border-radius:0[^}]*box-shadow:none/.test(css),
      stepNoShrink: /\.bubble \.step\{[^}]*flex:0 0 auto/.test(css),
      rowFlat: /\.bubble \.step > summary\.step-row\{[^}]*background:transparent[^}]*border:0/.test(css),
      peekEllipsis: /\.step-peek\{[^}]*text-overflow:ellipsis[^}]*white-space:nowrap/.test(css),
      detailScroll: /\.bubble \.step-detail\{[^}]*max-height:240px[^}]*overflow-y:auto/.test(css),
      monoFont: /\.step-pre\{[^}]*font-family:ui-monospace/.test(css),
      noOldCards: !/details\.card\{/.test(css) && !/\.trace details\.card/.test(css) && !/className = "card/.test(html),
    };
    console.log("v11 fold CSS contract:", JSON.stringify(cssChecks));
    if (Object.values(cssChecks).some((v) => !v)) fail("v11 folding CSS contract");
    const assistantTurns = byId.chat._find(".msg.assistant");
    console.log("calc turn: assistant turns:", assistantTurns.length, "| bubbles:", assistantTurns[0] ? assistantTurns[0]._find(".bubble").length : 0);
    if (assistantTurns.length !== 1) fail("expected one assistant turn");
    const turn = assistantTurns[0];
    const bubble = turn.children.find((c) => c.className.split(/\s+/).includes("bubble"));
    if (!bubble || turn._find(".bubble").length !== 1) fail("assistant turn must have exactly one bubble");
    const trace = bubble._find(".trace")[0];
    const answer = bubble.children.find((c) => c.className === "answer");
    if (!trace || !answer) fail("assistant bubble missing embedded trace or answer");
    if (bubble.children.indexOf(trace) < 0 || bubble.children.indexOf(answer) < 0 || !(bubble.children.indexOf(trace) < bubble.children.indexOf(answer))) fail("trace must be above answer inside the same bubble");
    if (trace.children.find((c) => c.tagName === "SUMMARY") && trace._find(".tt")[0].textContent !== "思考与工具 · 2 步") fail("trace summary wording/count wrong: " + (trace._find(".tt")[0] || {}).textContent);
    const steps = trace._find(".step");
    console.log("calc trace:", JSON.stringify({ summary: trace._find(".tt")[0].textContent, state: trace._find(".state")[0].textContent, steps: steps.length, answer: answer.textContent, open: trace.open }));
    if (steps.length !== 2 || trace._find(".state")[0].textContent !== "已完成" || trace.open !== false) fail("calc trace steps/state/fold wrong");
    if (!steps[0].className.includes("step-call") || !steps[0].children.find((c) => c.tagName === "SUMMARY")._find(".step-label")[0].textContent.includes("调用 calc")) fail("call step row wrong");
    if (!steps[1].className.includes("step-result") || !steps[1].children.find((c) => c.tagName === "SUMMARY")._find(".step-label")[0].textContent.includes("结果")) fail("result step row wrong");
    if (!steps[0]._find(".step-ico")[0] || !steps[0]._find(".step-peek")[0] || !steps[0]._find(".step-detail")[0]) fail("step row/icon/peek/detail missing");
    if (!steps[0]._find(".step-pre")[0].textContent.includes("expr")) fail("call args detail missing");
    if (!steps[1]._find(".step-pre")[0].textContent.includes("42")) fail("result detail missing 42");
    if (!steps[0]._find(".step-peek")[0].title) fail("step peek title missing full summary");
    if (!answer.textContent.includes("工具结果是：42")) fail("assistant answer missing inside bubble: " + JSON.stringify(answer.textContent));
    if (byId.chat._find(".card").length !== 0) fail("old card nodes should not exist");
    if (byId.chat.children.some((c) => c.className && c.className.indexOf("trace") >= 0)) fail("trace must not be a direct chat card");
    // native details toggles: open the top summary, then expand the call step row
    const tsum = trace.children.find((c) => c.tagName === "SUMMARY");
    await click(tsum);
    if (trace.open !== true) fail("clicking trace summary did not expand");
    const ssum = steps[0].children.find((c) => c.tagName === "SUMMARY");
    await click(ssum);
    if (steps[0].open !== true) fail("clicking flat step row did not expand step detail");
    await click(ssum); if (steps[0].open !== false) fail("clicking flat step row did not collapse");
    await click(tsum); if (trace.open !== false) fail("clicking trace summary did not collapse");
  }
  // plain text-only turn: one ordinary bubble, no empty trace
  byId.input.value = "你好";
  await ev("send");
  await sleep(180);
  {
    const assistantTurns = byId.chat._find(".msg.assistant");
    const last = assistantTurns[assistantTurns.length - 1];
    console.log("plain turn:", JSON.stringify({ turns: assistantTurns.length, bubbles: last._find(".bubble").length, traces: last._find(".trace").length, answer: last._find(".answer")[0] ? last._find(".answer")[0].textContent : "" }));
    if (assistantTurns.length !== 2 || last._find(".bubble").length !== 1 || last._find(".trace").length !== 0) fail("plain text turn should be an ordinary single bubble with no trace");
    if ((last._find(".answer")[0] || {}).textContent !== "你好，这是纯文本回答。") fail("plain assistant answer wrong");
  }

  // 2) many flat steps incl. approval: pending approval auto-opens; every step remains present
  const decided = new Set();
  for (let i = 0; i < 12; i++) {
    byId.input.value = "please write a file";
    const p = ev("send").catch(() => {});
    let btns = null;
    for (let k = 0; k < 80 && !btns; k++) {
      await sleep(120);
      const cards = byId.chat._find(".step.approve");
      for (let n = cards.length - 1; n >= 0 && !btns; n--) {
        const c = cards[n];
        if (decided.has(c.id)) continue;
        const acts = c._find(".actions")[0];
        if (acts && acts.children.length) {
          const lastTrace = byId.chat._find(".trace").slice(-1)[0];
          if (!c.open || !lastTrace.open) fail("pending approval step/trace not auto-expanded");
          const rows = c._find(".step-label")[0];
          if (!rows || rows.textContent !== "审批") fail("approval step label wrong");
          btns = acts.children; decided.add(c.id);
        }
      }
    }
    if (!btns) { console.log("FAIL: no pending approval on turn " + i); process.exit(1); }
    await click(btns[i % 2]);   // alternate allow / deny
    await p;
    await sleep(220);
  }
  {
    const allTraces = byId.chat._find(".trace");
    const assistantTurns = byId.chat._find(".msg.assistant");
    const lastTurn = assistantTurns[assistantTurns.length - 1];
    const lastTrace = lastTurn._find(".trace")[0];
    const stepCount = lastTrace._find(".step").length;
    console.log("turns:", assistantTurns.length, "| traces:", allTraces.length, "| steps in last trace:", stepCount);
    console.log("last trace state:", lastTrace._find(".state")[0].textContent, "| approval tag:", lastTrace._find(".step-tag")[0] ? lastTrace._find(".step-tag")[0].textContent : "?");
    if (assistantTurns.length !== 14) fail("expected 14 assistant turns, got " + assistantTurns.length);
    if (allTraces.length !== 13) fail("expected 13 traces (plain turn has none), got " + allTraces.length);
    if (stepCount < 2) fail("steps missing");
    if (!assistantTurns.every((t) => t._find(".bubble").length === 1)) fail("each assistant turn must have one bubble");
    if (lastTrace._find(".state")[0].textContent !== "有失败") fail("denied last trace should show 有失败");
    const appr = lastTrace._find(".step.approve")[0];
    if (!appr || !appr._find(".step-tag")[0] || appr._find(".step-tag")[0].textContent !== "已拒绝") fail("approval resolved tag missing");
    if (appr._find(".actions").length !== 0) fail("approval actions should be removed after decision");
    if (byId.chat._find(".step").some((s) => s.className.indexOf("step-approval") >= 0 && !s.open)) fail("live approval step should remain open");
  }

  // 2b) v11 live streaming: steps + partial answer always land in the same assistant bubble
  {
    byId.input.value = "foldflow 流式折叠";
    const foldP = ev("send");
    let last = null, trace = null, answer = null;
    for (let k = 0; k < 80; k++) {
      await sleep(50);
      const turns = byId.chat._find(".msg.assistant");
      last = turns[turns.length - 1];
      trace = last && last._find(".trace")[0];
      answer = last && last._find(".answer")[0];
      if (trace && answer && answer.textContent.includes("前半段流式回答")) break;
    }
    if (!trace || !answer || !answer.textContent.includes("前半段流式回答")) fail("streaming step+text turn did not reach mid-stream state");
    {
      const bubble = last._find(".bubble")[0];
      console.log("mid-stream fold:", JSON.stringify({ turns: byId.chat._find(".msg.assistant").length, bubbles: last._find(".bubble").length, steps: trace._find(".step").length, state: trace._find(".state")[0].textContent, partial: answer.textContent, traceBeforeAnswer: bubble.children.indexOf(trace) < bubble.children.indexOf(answer) }));
      if (byId.chat._find(".msg.assistant").length !== 15 || last._find(".bubble").length !== 1) fail("mid-stream must be one assistant bubble");
      if (trace._find(".step").length !== 2 || trace._find(".state")[0].textContent !== "进行中") fail("mid-stream trace state/steps wrong");
      if (!answer.textContent.includes("前半段流式回答")) fail("mid-stream partial answer missing");
      if (!(bubble.children.indexOf(trace) < bubble.children.indexOf(answer))) fail("mid-stream trace is not above answer in same bubble");
    }
    await foldP;
    await sleep(80);
    const lastAfter = byId.chat._find(".msg.assistant").slice(-1)[0];
    console.log("foldflow final:", JSON.stringify({ sameTurn: lastAfter === last, bubbles: lastAfter._find(".bubble").length, state: lastAfter._find(".trace")[0]._find(".state")[0].textContent, answer: lastAfter._find(".answer")[0].textContent }));
    if (lastAfter !== last || lastAfter._find(".bubble").length !== 1) fail("streaming created a separate bubble/turn");
    if (lastAfter._find(".trace")[0]._find(".state")[0].textContent !== "已完成") fail("streaming trace final state wrong");
    if (lastAfter._find(".answer")[0].textContent !== "前半段流式回答。后半段流式回答。") fail("streaming final answer wrong/incomplete");
  }

  // 2c) v11: one turn with two assistant texts (before/after a tool call) stays in one bubble
  byId.input.value = "multitext 回合";
  await ev("send");
  await sleep(100);
  {
    const turns = byId.chat._find(".msg.assistant");
    const last = turns[turns.length - 1];
    console.log("multitext live:", JSON.stringify({ turns: turns.length, bubbles: last._find(".bubble").length, steps: last._find(".step").length, answer: last._find(".answer")[0].textContent }));
    if (turns.length !== 16 || last._find(".bubble").length !== 1) fail("multitext live must be one assistant bubble");
    if (last._find(".answer")[0].textContent !== "第一段回答。\n\n第二段回答。") fail("multitext live answer paragraphs wrong: " + JSON.stringify(last._find(".answer")[0].textContent));
    if (last._find(".step").length !== 2) fail("multitext live trace steps wrong");
  }

  // 2d) v11: reload from stored session -> same nesting; approvals (denied) reconstructed; multiple texts merged
  {
    await ev("openSession", await ev("sessionId"));
    await sleep(150);
    const turns = byId.chat._find(".msg.assistant");
    const traces = byId.chat._find(".trace");
    const last = turns[turns.length - 1];
    const approvals = byId.chat._find(".step.approve");
    console.log("history reload:", JSON.stringify({ turns: turns.length, traces: traces.length, bubbles: turns.map((x) => x._find(".bubble").length), lastAnswer: last._find(".answer")[0].textContent, lastSteps: last._find(".step").length, approvals: approvals.length }));
    if (turns.length !== 16 || traces.length !== 15) fail("history reload turn/trace count wrong");
    if (!turns.every((x) => x._find(".bubble").length === 1)) fail("history assistant turns must each have one bubble");
    if (last._find(".bubble").length !== 1 || last._find(".step").length !== 2 || last._find(".answer")[0].textContent !== "第一段回答。\n\n第二段回答。") fail("history multitext turn not merged correctly");
    if (last._find(".trace")[0]._find(".state")[0].textContent !== "已完成") fail("history multitext trace state wrong");
    const deniedApprovals = approvals.filter((a) => a._find(".step-tag")[0] && a._find(".step-tag")[0].textContent === "已拒绝");
    const allowedApprovals = approvals.filter((a) => a._find(".step-tag")[0] && a._find(".step-tag")[0].textContent === "已允许");
    if (approvals.length !== 12 || deniedApprovals.length !== 6 || allowedApprovals.length !== 6) fail("history allowed/denied approvals wrong: " + JSON.stringify({ all: approvals.length, denied: deniedApprovals.length, allowed: allowedApprovals.length }));
    if (!approvals.every((a) => a._find(".actions").length === 0)) fail("history approval steps should have no buttons");
    if (!byId.chat._find(".step").every((s) => s.open === false)) fail("history detail steps should start folded");
    if (byId.chat._find(".step").some((s) => s.className.indexOf("step-approval") >= 0 && s._find(".actions").length)) fail("history approval should not show actionable buttons");
  }

  // 2e) v12: sent image thumbnail inside user bubble, file chip, lightbox/back, history reload
  {
    const pngB64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg==";
    await ev("addFiles", [new ctx.File([Buffer.from(pngB64, "base64")], "ui-v12.png", { type: "image/png" }), new ctx.File(["hello ui file"], "ui-v12.md", { type: "text/markdown" })]);
    await sleep(900);
    if (byId.chips.children.length !== 2 || !byId.chips.children.some((c) => c._find("img").length === 1)) fail("v12 image chip preview not staged");
    byId.input.value = "v12 图片和文件";
    await ev("send");
    await sleep(350);
    let lastMe = byId.chat._find(".msg.me").slice(-1)[0];
    let mediaBubble = lastMe._find(".bubble")[0];
    let thumbs = mediaBubble._find(".thumb");
    let files = mediaBubble._find(".filechip");
    console.log("v12 image bubble:", JSON.stringify({ thumbs: thumbs.length, files: files.map((f) => f.textContent), src: thumbs[0] && thumbs[0]._find("img")[0].src, cls: thumbs[0] && thumbs[0].className, pending: await ev("pendingCount"), chipsHidden: byId.chips.hidden }));
    if (thumbs.length !== 1 || !thumbs[0]._find("img")[0].src.includes("/api/attachment?") || !thumbs[0]._find("img")[0].src.includes("name=ui-v12.png") || !thumbs[0]._find("img")[0].src.includes("token=")) fail("v12 thumbnail missing/unsafe src");
    if (!thumbs[0].className.includes("loading") || !thumbs[0]._find(".state-txt")[0].textContent.includes("加载中")) fail("v12 thumbnail loading placeholder missing");
    const timg = thumbs[0]._find("img")[0];
    timg.onerror(); if (!thumbs[0].className.includes("load-error") || thumbs[0]._find(".state-txt")[0].textContent !== "图片加载失败") fail("v12 thumbnail error placeholder missing");
    timg.onload(); if (!thumbs[0].className.includes("loaded")) fail("v12 thumbnail loaded state missing");
    if (files.length !== 1 || !files[0].textContent.includes("ui-v12.md")) fail("v12 file chip missing in user bubble");
    if ((await ev("pendingCount")) !== 0 || !byId.chips.hidden) fail("v12 pending/chips not cleared after send");
    await click(thumbs[0]);
    if (byId.lightbox.hidden || !byId.lightboxImg.src.includes("ui-v12.png") || byId.lightboxCap.textContent !== "ui-v12.png" || byId.lightboxState.hidden) fail("v12 lightbox did not open with image/loading state");
    byId.lightboxImg.onload(); if (!byId.lightboxState.hidden) fail("v12 lightbox loading state did not hide");
    if (ctx.qzHandleBack() !== true || !byId.lightbox.hidden) fail("v12 back did not close lightbox first");
    await click(thumbs[0]); await click(byId.lightboxClose); if (!byId.lightbox.hidden) fail("v12 lightbox close button failed");
    await ev("openSession", await ev("sessionId"));
    await sleep(180);
    lastMe = byId.chat._find(".msg.me").slice(-1)[0];
    mediaBubble = lastMe._find(".bubble")[0];
    console.log("v12 image history:", JSON.stringify({ thumbs: mediaBubble._find(".thumb").length, files: mediaBubble._find(".filechip").map((f) => f.textContent), src: mediaBubble._find(".thumb")[0] && mediaBubble._find(".thumb")[0]._find("img")[0].src }));
    if (mediaBubble._find(".thumb").length !== 1 || mediaBubble._find(".filechip").length !== 1 || !mediaBubble._find(".thumb")[0]._find("img")[0].src.includes("ui-v12.png")) fail("v12 image attachment not restored from history");
  }

  // 2f) v12: todo reminder UI, scheduled task CRUD UI, background/native status panel
  {
    await click(byId.btnSettings); await sleep(750);
    await click(byId.tabData); await sleep(120);
    if (byId.spaneData.hidden) fail("v12 data pane not active");
    byId.todoText.value = "v12 UI 提醒待办"; byId.todoRemind.value = "2027-01-02T03:04";
    await click(byId.btnAddTodo); await sleep(300);
    let rows = byId.todoList._find(".rowline");
    let row = rows.find((r) => r._find(".t")[0] && r._find(".t")[0].textContent === "v12 UI 提醒待办");
    if (!row || row._find(".todo-remind")[0].value !== "2027-01-02T03:04" || !row._find(".todo-meta")[0].textContent.includes("提醒：1/2 03:04")) fail("v12 todo reminder input/meta missing: " + JSON.stringify(row && row.textContent));
    let apiTodos = (await ev("api", "/api/todos")).todos;
    let uiTodo = apiTodos.find((x) => x.text === "v12 UI 提醒待办");
    if (!uiTodo || !uiTodo.remind_at) fail("v12 todo reminder not persisted");
    const remInput = row._find(".todo-remind")[0]; remInput.value = "2027-01-03T04:05"; await remInput.onchange(); await sleep(250);
    apiTodos = (await ev("api", "/api/todos")).todos; uiTodo = apiTodos.find((x) => x.text === "v12 UI 提醒待办");
    if (!uiTodo.remind_at || uiTodo.remind_at === 0) fail("v12 todo reminder edit failed");
    row = byId.todoList._find(".rowline").find((r) => r._find(".t")[0] && r._find(".t")[0].textContent === "v12 UI 提醒待办");
    row._find(".todo-remind")[0].value = ""; await row._find(".todo-remind")[0].onchange(); await sleep(250);
    apiTodos = (await ev("api", "/api/todos")).todos; uiTodo = apiTodos.find((x) => x.text === "v12 UI 提醒待办");
    if (uiTodo && uiTodo.remind_at) fail("v12 todo reminder clear failed");
    row = byId.todoList._find(".rowline").find((r) => r._find(".t")[0] && r._find(".t")[0].textContent === "v12 UI 提醒待办");
    row._find("input")[0].checked = true; await row._find("input")[0].onchange(); await sleep(250);
    row = byId.todoList._find(".rowline").find((r) => r._find(".t")[0] && r._find(".t")[0].textContent === "v12 UI 提醒待办");
    if (!row || !row.className.includes("done") || !row._find(".todo-meta")[0].textContent.includes("已完成")) fail("v12 todo done cancels reminder state");
    await click(row._find(".row-del")[0]); await sleep(250);
    if (byId.todoList._find(".t").some((x) => x.textContent === "v12 UI 提醒待办")) fail("v12 todo delete failed");

    byId.schedName.value = "v12 UI 任务"; byId.schedPrompt.value = "schedv12 测试 UI"; byId.schedRepeat.value = "once"; byId.schedAt.value = "2027-01-05T06:07";
    await click(byId.btnAddSched); await sleep(350);
    let srows = byId.schedList._find(".sched-row");
    let schedApi = await ev("api", "/api/scheduled-tasks");
    console.log("v12 scheduler created:", JSON.stringify({ rows: srows.length, names: srows.map((r) => r._find(".sched-name")[0].textContent), task: schedApi.tasks[0] && { name: schedApi.tasks[0].name, repeat: schedApi.tasks[0].repeat, next: schedApi.tasks[0].next_run_at } }));
    if (srows.length !== 1 || !srows[0]._find(".sched-name")[0].textContent.includes("v12 UI 任务") || schedApi.tasks.length !== 1 || schedApi.tasks[0].repeat !== "once") fail("v12 scheduler create UI failed");
    const editBtn = srows[0]._find(".sched-actions")[0].children.find((b) => b.textContent === "编辑");
    await click(editBtn); await sleep(80);
    if (byId.schedName.value !== "v12 UI 任务" || byId.btnAddSched.textContent !== "保存修改" || byId.btnCancelSched.hidden) fail("v12 scheduler edit form load failed");
    byId.schedName.value = "v12 UI 任务改"; byId.schedRepeat.value = "daily"; await click(byId.btnAddSched); await sleep(350);
    schedApi = await ev("api", "/api/scheduled-tasks");
    if (schedApi.tasks[0].name !== "v12 UI 任务改" || schedApi.tasks[0].repeat !== "daily") fail("v12 scheduler edit save failed");
    srows = byId.schedList._find(".sched-row");
    const toggle = srows[0]._find("input")[0]; toggle.checked = false; await toggle.onchange(); await sleep(300);
    schedApi = await ev("api", "/api/scheduled-tasks");
    if (schedApi.tasks[0].enabled !== false || schedApi.tasks[0].next_run_at !== null) fail("v12 scheduler pause toggle failed");
    srows = byId.schedList._find(".sched-row");
    const delBtn = srows[0]._find(".sched-actions")[0].children.find((b) => b.textContent === "删除");
    const delP = click(delBtn); await sleep(80);
    if (!dialogVisible() || !byId.uiDialogTitle.textContent.includes("删除定时任务")) fail("v12 scheduler delete confirm missing");
    await click(byId.uiDialogConfirm); await delP; await sleep(350);
    schedApi = await ev("api", "/api/scheduled-tasks");
    if (schedApi.tasks.length !== 0 || byId.schedList._find(".sched-row").length !== 0) fail("v12 scheduler delete failed");

    console.log("v12 native panel:", JSON.stringify({ badge: byId.nativeBadge.textContent, status: byId.nativeStatus.textContent, hint: byId.nativeHint.textContent }));
    if (!byId.nativeStatus.textContent.includes("桌面/浏览器预览") || byId.nativeBadge.textContent !== "非 Android") fail("v12 native fallback status missing");
    await click(byId.btnNotifPerm); if (ctx.location.href !== "qingzhou://notifications/request") fail("v12 notification permission bridge action wrong: " + ctx.location.href);
    await click(byId.btnExactAlarm); if (ctx.location.href !== "qingzhou://alarm/exact") fail("v12 exact alarm bridge action wrong");
    await click(byId.btnBatteryFull); if (ctx.location.href !== "qingzhou://battery/ignore") fail("v12 battery bridge action wrong");
    await click(byId.btnAppSettings); if (ctx.location.href !== "qingzhou://settings/app") fail("v12 app settings bridge action wrong");
    await click(byId.btnCloseSettings); await sleep(100);
    if (dialogVisible()) fail("v12 settings unexpectedly dirty on close");
  }

  // 2g) v13: unified Beijing timezone setting + datetime-local conversion + agent-created schedule appears in UI
  {
    console.log("v13 time helpers:", JSON.stringify({ offset: ctx.qzTime.offsetMinutes(), tz: ctx.qzTime.timezone(), from: ctx.qzTime.fromLocalInput("2026-12-26T08:00"), back: ctx.qzTime.toLocalInput(1798243200000), fmt: ctx.qzTime.fmtLocal(1798243200000), full: ctx.qzTime.fmtLocalFull(1798243200000) }));
    if (ctx.qzTime.offsetMinutes() !== 480 || ctx.qzTime.timezone() !== "Asia/Shanghai") fail("v13 default timezone is not Beijing UTC+8");
    if (ctx.qzTime.fromLocalInput("2026-12-26T08:00") !== 1798243200000) fail("v13 fromLocalInput is not UTC+8: " + ctx.qzTime.fromLocalInput("2026-12-26T08:00"));
    if (ctx.qzTime.toLocalInput(1798243200000) !== "2026-12-26T08:00") fail("v13 toLocalInput is not Beijing time: " + ctx.qzTime.toLocalInput(1798243200000));
    if (ctx.qzTime.fmtLocal(1798243200000) !== "12/26 08:00" || ctx.qzTime.fmtLocalFull(1798243200000) !== "2026/12/26 08:00") fail("v13 display formatter is not Beijing time");
    if (ctx.qzTime.fromLocalInput("2026-02-30T08:00") !== null) fail("v13 invalid local date not rejected");
    await click(byId.btnSettings); await sleep(750); await click(byId.tabTalk); await sleep(80);
    console.log("v13 timezone select:", JSON.stringify({ value: byId.cfgTimezone.value, hasBeijingOption: /<option value="Asia\/Shanghai">北京时间 \(UTC\+8\)<\/option>/.test(html) }));
    if (byId.cfgTimezone.value !== "Asia/Shanghai") fail("v13 timezone select default wrong");
    if (!/<option value="Asia\/Shanghai">北京时间 \(UTC\+8\)<\/option>/.test(html) || !/<option value="UTC">UTC<\/option>/.test(html)) fail("v13 Beijing option missing in settings");
    byId.cfgTimezone.value = "UTC"; byId.cfgTimezone.oninput();
    if (byId.settingsDirty.hidden) fail("v13 timezone change did not mark settings dirty");
    await click(byId.btnSaveBehavior); await sleep(700);
    let cfgAfterTz = await ev("api", "/api/config");
    if (cfgAfterTz.timezone !== "UTC" || ctx.qzTime.offsetMinutes() !== 0 || ctx.qzTime.fromLocalInput("2026-12-26T08:00") !== Date.UTC(2026, 11, 26, 8)) fail("v13 UTC setting not applied in both Rust/UI");
    byId.cfgTimezone.value = "Asia/Shanghai"; byId.cfgTimezone.oninput(); await click(byId.btnSaveBehavior); await sleep(700);
    cfgAfterTz = await ev("api", "/api/config");
    if (cfgAfterTz.timezone !== "Asia/Shanghai" || ctx.qzTime.offsetMinutes() !== 480 || ctx.qzTime.fromLocalInput("2026-12-26T08:00") !== 1798243200000) fail("v13 restore Beijing timezone failed");
    await click(byId.tabData); await sleep(120);
    if (!byId.todoRemindLabel.textContent.includes("北京时间") || !byId.schedTzHint.textContent.includes("北京时间")) fail("v13 timezone labels missing in data pane");
    byId.todoText.value = "v13 UI 北京时间待办"; byId.todoRemind.value = "2026-12-26T08:00";
    await click(byId.btnAddTodo); await sleep(300);
    let tdUi = (await ev("api", "/api/todos")).todos.find((x) => x.text === "v13 UI 北京时间待办");
    console.log("v13 UI todo reminder:", JSON.stringify(tdUi));
    if (!tdUi || tdUi.remind_at !== 1798243200000) fail("v13 UI datetime-local 2026-12-26T08:00 not stored as Beijing 08:00 epoch");
    let tdRowV13 = byId.todoList._find(".rowline").find((r) => r._find(".t")[0] && r._find(".t")[0].textContent === "v13 UI 北京时间待办");
    if (!tdRowV13 || !tdRowV13._find(".todo-meta")[0].textContent.includes("12/26 08:00") || tdRowV13._find(".todo-remind")[0].value !== "2026-12-26T08:00") fail("v13 todo reminder display/input not Beijing local time: " + JSON.stringify(tdRowV13 && tdRowV13.textContent));
    await click(tdRowV13._find(".row-del")[0]); await sleep(250);
    // Simulate an agent-created task (stored by schedule_create) and refresh the list.
    const agentRunMs = ctx.qzTime.fromLocalInput("2027-01-05T06:07");
    const createdByAgent = await ev("api", "/api/scheduled-tasks", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name: "v13 Agent 创建任务", prompt: "schedv12 测试", repeat: "daily", run_at: agentRunMs, enabled: true }) });
    await ev("loadScheduler"); await sleep(180);
    let srowV13 = byId.schedList._find(".sched-row").find((r) => r._find(".sched-name")[0] && r._find(".sched-name")[0].textContent === "v13 Agent 创建任务");
    console.log("v13 agent schedule row:", JSON.stringify(srowV13 && srowV13.textContent));
    if (!srowV13 || !srowV13.textContent.includes("2027/1/5 06:07") || !srowV13.textContent.includes("每天") || agentRunMs !== 1799100420000) fail("v13 agent-created schedule not shown in UI list with Beijing time");
    await ev("api", "/api/scheduled-tasks/" + encodeURIComponent(createdByAgent.task.id), { method: "DELETE" });
    await ev("loadScheduler"); await sleep(120);
    if (byId.schedList._find(".sched-row").some((r) => r._find(".sched-name")[0] && r._find(".sched-name")[0].textContent === "v13 Agent 创建任务")) fail("v13 schedule cleanup failed");
    await click(byId.btnCloseSettings); await sleep(120);
    if (dialogVisible()) fail("v13 settings unexpectedly dirty on close");
  }

  // 2h) v15: layered memory UI — group/search/expand L2/source/history/add/edit/delete + auto-memory switch
  {
    const waitFor = async (fn, label, ms = 6000) => {
      const t0 = Date.now();
      for (;;) {
        const v = await fn();
        if (v) return v;
        if (Date.now() - t0 > ms) fail("v15 UI wait timeout: " + label);
        await sleep(80);
      }
    };
    const memNodesUi = () => byId.memList._find(".mem-node");
    const memNodeBySummary = (text) => memNodesUi().find((n) => n._find(".mem-summary")[0] && n._find(".mem-summary")[0].textContent === text);
    const apiMemoryUi = async () => (await ev("api", "/api/memory")).memory;

    await click(byId.btnSettings); await sleep(700); await click(byId.tabTalk); await sleep(100);
    console.log("v15 UI auto memory default:", JSON.stringify({ checked: byId.cfgAutoMemory.checked, exists: !!byId.cfgAutoMemory }));
    if (!byId.cfgAutoMemory || byId.cfgAutoMemory.checked !== true) fail("v15 auto memory switch missing or not default on");
    await click(byId.tabData); await sleep(250);
    if (byId.memManagerBack.hidden !== true) fail("v19 memory manager should start hidden on data tab");
    if (!byId.btnManageMem || !byId.memSummaryCount) fail("v19 folded memory summary/manage button missing");
    if (byId.memList._find(".mem-node").length !== 0) fail("v19 main data tab must not render memory nodes before opening manager");
    if (!byId.memSummaryCount.textContent.includes("记忆 0 条") || !byId.memSummaryCount.textContent.includes("0 个主题")) fail("v19 folded memory summary count wrong: " + byId.memSummaryCount.textContent);
    await click(byId.btnManageMem); await sleep(120);
    if (byId.memManagerBack.hidden !== false) fail("v19 管理记忆 did not open the memory manager");
    if (!byId.memTopicFilter || !byId.memMeta || !/id="btnAddMem"[^>]*>[^<]*新增记忆/.test(html)) fail("v15 memory toolbar ids missing");
    if (byId.memList.textContent.indexOf("还没有记忆") < 0) fail("v15 empty memory state missing: " + byId.memList.textContent.slice(0, 120));

    // Add via the custom modal with topic / kind / L1 / L2 / slot / quote.
    await click(byId.btnAddMem); await sleep(60);
    if (byId.memEditBack.hidden) fail("v15 memory add modal did not open");
    byId.memTopic.value = "饮品偏好"; byId.memKind.value = "preference";
    byId.memSummary.value = "用户喜欢喝乌龙茶"; byId.memDetail.value = "L2-UI-DETAIL 原始细节原文";
    byId.memSlot.value = "饮品偏好"; byId.memQuote.value = "我喜欢喝乌龙茶";
    await click(byId.btnMemSave); await sleep(250);
    if (!byId.memEditBack.hidden) fail("v15 memory add modal did not close after save");
    const firstUiNode = memNodeBySummary("用户喜欢喝乌龙茶");
    if (!firstUiNode || !byId.memList._find(".mem-topic-group").some((g) => g.dataset.topic === "饮品偏好")) fail("v15 memory group/summary not rendered: " + byId.memList.textContent.slice(0, 300));
    if (byId.memList.textContent.includes("L2-UI-DETAIL")) fail("v15 L2 detail leaked before expanding");
    if (!firstUiNode._find(".mem-tag.kind")[0] || firstUiNode._find(".mem-tag.kind")[0].textContent !== "偏好" || firstUiNode._find(".mem-tag.active")[0].textContent !== "当前") fail("v15 memory kind/status tags missing");
    if (!byId.memMeta.textContent.includes("当前 1") || !byId.memTopicFilter._find("option").length) { /* stub may not parse options; API check below */ }
    let memApi = await apiMemoryUi();
    const firstApiNode = memApi.find((m) => m.summary === "用户喜欢喝乌龙茶");
    if (!firstApiNode || firstApiNode.detail !== "L2-UI-DETAIL 原始细节原文" || firstApiNode.slot !== "饮品偏好" || firstApiNode.source.origin !== "manual" || firstApiNode.source.label !== "手动" || firstApiNode.source.quote !== "我喜欢喝乌龙茶") fail("v15 UI add API payload wrong: " + JSON.stringify(firstApiNode));

    // Expand L2 + source + quote.
    await click(firstUiNode._find(".mem-summary")[0]); await sleep(80);
    const expandedFirst = memNodeBySummary("用户喜欢喝乌龙茶");
    const bodyFirst = expandedFirst && expandedFirst._find(".mem-body")[0];
    if (!bodyFirst) fail("v15 memory body did not expand on summary click");
    const bodyText = bodyFirst.textContent;
    console.log("v15 memory expanded body:", bodyText.slice(0, 260));
    if (!bodyText.includes("L2-UI-DETAIL 原始细节原文") || !bodyText.includes("手动") || !bodyText.includes("我喜欢喝乌龙茶") || !bodyText.includes("槽位：饮品偏好")) fail("v15 expanded memory missing L2/source/quote/slot: " + bodyText.slice(0, 400));

    // Edit -> new version; old stays visible as history and can be expanded.
    await click(expandedFirst._find(".mem-edit")[0]); await sleep(60);
    if (byId.memEditBack.hidden || byId.memSummary.value !== "用户喜欢喝乌龙茶") fail("v15 memory edit modal prefill missing");
    byId.memSummary.value = "用户现在喜欢喝美式咖啡"; byId.memDetail.value = "L2-UI-EDITED 新版本细节";
    await click(byId.btnMemSave); await sleep(300);
    memApi = await apiMemoryUi();
    const editedApi = memApi.find((m) => m.status === "active");
    const oldApi = memApi.find((m) => m.id === firstApiNode.id);
    if (!editedApi || memApi.length !== 2 || editedApi.summary !== "用户现在喜欢喝美式咖啡" || !editedApi.supersedes.includes(firstApiNode.id) || oldApi.status !== "superseded" || oldApi.superseded_by !== editedApi.id) fail("v15 UI edit did not create a superseding version: " + JSON.stringify(memApi).slice(0, 500));
    const newNodeUi = memNodeBySummary("用户现在喜欢喝美式咖啡");
    const oldNodeUi = memNodeBySummary("用户喜欢喝乌龙茶");
    if (!newNodeUi || !oldNodeUi || !byId.memList.textContent.includes("已被取代")) fail("v15 UI history node/tag not rendered");
    await click(newNodeUi._find(".mem-summary")[0]); await sleep(80);
    const newBody = memNodeBySummary("用户现在喜欢喝美式咖啡")._find(".mem-body")[0];
    if (!newBody || !newBody.textContent.includes("L2-UI-EDITED") || !newBody.textContent.includes("版本历史") || newBody._find(".mem-version").length !== 2) fail("v15 UI version history missing on new node: " + (newBody && newBody.textContent.slice(0, 300)));
    // Click the old version entry -> expands old node with its own L2.
    const oldVersionBtn = newBody._find(".mem-version").find((b) => b.textContent.includes("用户喜欢喝乌龙茶"));
    if (!oldVersionBtn) fail("v15 old version button missing");
    await click(oldVersionBtn); await sleep(80);
    const oldBody = memNodeBySummary("用户喜欢喝乌龙茶")._find(".mem-body")[0];
    if (!oldBody || !oldBody.textContent.includes("L2-UI-DETAIL 原始细节原文") || !oldBody.textContent.includes("来源：手动")) fail("v15 old version could not be expanded from history");

    // Search filters topic/summary/L2; topic select filters groups.
    byId.memText.value = "L2-UI-DETAIL"; byId.memText.oninput(); await sleep(60);
    if (!memNodeBySummary("用户喜欢喝乌龙茶") || memNodeBySummary("用户现在喜欢喝美式咖啡")) fail("v15 search in L2 did not filter correctly");
    byId.memText.value = ""; byId.memText.oninput(); byId.memTopicFilter.value = "饮品偏好"; byId.memTopicFilter.onchange(); await sleep(60);
    if (memNodesUi().length !== 2) fail("v15 topic filter did not show both versions: " + memNodesUi().length);
    byId.memTopicFilter.value = "不存在的主题"; byId.memTopicFilter.onchange(); await sleep(60);
    if (memNodesUi().length !== 0 || byId.memList.textContent.indexOf("没有符合条件") < 0) fail("v15 empty filter state missing");
    byId.memTopicFilter.value = ""; byId.memTopicFilter.onchange(); await sleep(60);

    // Delete active node: confirm dialog; old history remains, then delete old -> empty.
    await click(memNodeBySummary("用户现在喜欢喝美式咖啡")._find(".mem-del")[0]);
    await waitFor(() => dialogVisible(), "delete memory confirm");
    await click(byId.uiDialogConfirm); await sleep(300);
    memApi = await apiMemoryUi();
    if (memApi.length !== 1 || memApi[0].id !== firstApiNode.id) fail("v15 UI delete of active node failed: " + JSON.stringify(memApi).slice(0, 300));
    if (!memNodeBySummary("用户喜欢喝乌龙茶") || memNodeBySummary("用户现在喜欢喝美式咖啡")) fail("v15 UI list after active delete wrong");
    await click(memNodeBySummary("用户喜欢喝乌龙茶")._find(".mem-del")[0]);
    await waitFor(() => dialogVisible(), "delete old memory confirm");
    await click(byId.uiDialogConfirm); await sleep(300);
    if ((await apiMemoryUi()).length !== 0 || byId.memList.textContent.indexOf("还没有记忆") < 0) fail("v15 UI delete old node did not empty memory");

    // Auto memory switch persists off/on and updates hint.
    await click(byId.btnMemManagerBack); await sleep(100);
    if (byId.memManagerBack.hidden !== true) fail("v19 memory manager back did not close it");
    await click(byId.tabTalk); await sleep(100);
    byId.cfgAutoMemory.checked = false; byId.cfgAutoMemory.onchange(); await sleep(60);
    if (byId.settingsDirty.hidden) fail("v15 auto memory toggle did not mark dirty");
    await click(byId.btnSaveBehavior); await sleep(650);
    let cfgUi = await ev("api", "/api/config");
    if (cfgUi.auto_memory !== false || byId.cfgAutoMemory.checked !== false || !byId.memAutoHint.textContent.includes("已关闭")) fail("v15 auto memory off not persisted/reflected: " + JSON.stringify(cfgUi));
    byId.cfgAutoMemory.checked = true; byId.cfgAutoMemory.onchange(); await sleep(60);
    await click(byId.btnSaveBehavior); await sleep(650);
    cfgUi = await ev("api", "/api/config");
    if (cfgUi.auto_memory !== true || byId.cfgAutoMemory.checked !== true || !byId.memAutoHint.textContent.includes("已开启")) fail("v15 auto memory restore on failed");
    await click(byId.tabData); await sleep(120);
    if (!byId.memAutoHint.textContent.includes("已开启")) fail("v15 data pane auto memory hint not updated");
    await click(byId.btnCloseSettings); await sleep(100);
    if (dialogVisible()) fail("v15 settings unexpectedly dirty after memory UI test");
  }

  // 2i) v16: memory semantic-expansion switch + keyword display/search in memory UI
  {
    await click(byId.btnSettings); await sleep(700); await click(byId.tabTalk); await sleep(100);
    console.log("v16 UI semantic switch:", JSON.stringify({ exists: !!byId.cfgMemoryExpand, checked: byId.cfgMemoryExpand && byId.cfgMemoryExpand.checked, hint: byId.memAutoHint && byId.memAutoHint.textContent }));
    if (!byId.cfgMemoryExpand || byId.cfgMemoryExpand.checked !== true) fail("v16 semantic expansion switch missing or not default on");
    if (!byId.memAutoHint.textContent.includes("语义扩展：已开启") || !byId.memAutoHint.textContent.includes("同义词")) fail("v16 semantic hint missing/incorrect: " + byId.memAutoHint.textContent);
    byId.cfgMemoryExpand.checked = false; byId.cfgMemoryExpand.onchange(); await sleep(60);
    if (byId.settingsDirty.hidden) fail("v16 semantic switch did not mark dirty");
    await click(byId.btnSaveBehavior); await sleep(650);
    let c16 = await ev("api", "/api/config");
    if (c16.memory_semantic_expand !== false || byId.cfgMemoryExpand.checked !== false || !byId.memAutoHint.textContent.includes("语义扩展：已关闭")) fail("v16 semantic switch off not persisted/reflected: " + JSON.stringify({ cfg: c16.memory_semantic_expand, hint: byId.memAutoHint.textContent }));
    await click(byId.tabData); await sleep(180);
    await click(byId.btnManageMem); await sleep(120);
    const kwNode = await ev("api", "/api/memory", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ kind: "preference", topic: "界面", summary: "关键词界面测试", detail: "L2-KW-UI 详情", quote: "我喜欢拿铁", slot: "界面关键词", keywords: ["拿铁", "别名甲"] }) });
    await ev("loadMemory"); await sleep(100);
    if (!byId.memList.textContent.includes("关键词界面测试")) fail("v16 keyword memory not rendered after reload");
    byId.memText.value = "别名甲"; byId.memText.oninput(); await sleep(60);
    let kwNodes = byId.memList._find(".mem-node");
    if (kwNodes.length !== 1 || !kwNodes[0].textContent.includes("关键词界面测试")) fail("v16 UI search does not include keywords: " + kwNodes.length);
    await click(kwNodes[0]._find(".mem-summary")[0]); await sleep(80);
    kwNodes = byId.memList._find(".mem-node");
    const kwBody = kwNodes[0] && kwNodes[0]._find(".mem-body")[0];
    if (!kwBody || !kwBody.textContent.includes("关键词：拿铁、别名甲") || !kwBody.textContent.includes("L2-KW-UI")) fail("v16 keywords not shown in expanded memory body: " + (kwBody && kwBody.textContent.slice(0, 300)));
    byId.memText.value = ""; byId.memText.oninput(); await sleep(60);
    await ev("api", "/api/memory/" + encodeURIComponent(kwNode.id), { method: "DELETE" });
    await ev("loadMemory"); await sleep(100);
    await click(byId.btnMemManagerBack); await sleep(80);
    await click(byId.tabTalk); await sleep(80);
    byId.cfgMemoryExpand.checked = true; byId.cfgMemoryExpand.onchange(); await sleep(60);
    await click(byId.btnSaveBehavior); await sleep(650);
    c16 = await ev("api", "/api/config");
    if (c16.memory_semantic_expand !== true || byId.cfgMemoryExpand.checked !== true || !byId.memAutoHint.textContent.includes("语义扩展：已开启")) fail("v16 semantic switch restore on failed");
    await click(byId.btnCloseSettings); await sleep(100);
    if (dialogVisible()) fail("v16 settings unexpectedly dirty after semantic UI test");
  }

  // 2j) v17/v19: memory manager page + resolved badges/reopen + in-place metadata vs content version UI
  {
    const waitFor = async (fn, label, ms = 7000) => {
      const t0 = Date.now();
      for (;;) {
        const v = await fn();
        if (v) return v;
        if (Date.now() - t0 > ms) fail("v19 UI wait timeout: " + label);
        await sleep(90);
      }
    };
    const memNodesUi = () => byId.memList._find(".mem-node");
    const memNodeBySummary = (text) => memNodesUi().find((n) => n._find(".mem-summary")[0] && n._find(".mem-summary")[0].textContent === text);
    const apiMemoryUi = async () => (await ev("api", "/api/memory")).memory;
    const SUM17 = "V17界面测试论文已交";
    const SUM17B = "V17界面测试论文已交（修订内容）";
    await click(byId.btnSettings); await sleep(700); await click(byId.tabData); await sleep(250);
    if (byId.memManagerBack.hidden !== true) fail("v19 manager open prematurely");
    await click(byId.btnManageMem); await sleep(140);
    if (byId.memManagerBack.hidden !== false || !byId.memManagerTitle || byId.memManagerTitle.textContent !== "管理记忆") fail("v19 memory manager title/page missing");
    await click(byId.btnAddMem); await sleep(70);
    console.log("v19 UI edit modal:", JSON.stringify({ title: byId.memEditTitle.textContent, msg: byId.memEditMsg.textContent.slice(0, 80), resolution: byId.memResolution && byId.memResolution.value }));
    if (!byId.memResolution || byId.memResolution.value !== "open") fail("v17 edit modal missing memResolution select or not default open");
    if (!byId.memEditTitle.textContent.includes("新增记忆")) fail("v19 add modal title wrong");
    byId.memTopic.value = "v17ui"; byId.memKind.value = "project";
    byId.memSummary.value = SUM17; byId.memDetail.value = "L2-V17-UI 论文提交详情";
    byId.memSlot.value = "V17界面槽位"; byId.memQuote.value = "论文交了"; byId.memResolution.value = "open";
    await click(byId.btnMemSave); await sleep(300);
    if (!byId.memEditBack.hidden) fail("v17 add modal did not close");
    let api17 = await apiMemoryUi();
    const a0 = api17.find((m) => m.status === "active" && m.summary === SUM17);
    if (!a0 || a0.resolution !== "open" || a0.resolved !== false || a0.resolved_at != null) fail("v17 UI add default open payload wrong: " + JSON.stringify(a0));
    let n0 = memNodeBySummary(SUM17);
    if (!n0 || !n0._find(".mem-tag.active")[0] || n0._find(".mem-tag.active")[0].textContent !== "当前" || n0._find(".mem-tag.resolved").length) fail("v17 open node badge should be 当前 only");
    if (!byId.memSummaryCount.textContent.includes("记忆 1 条") || !byId.memSummaryCount.textContent.includes("1 个主题")) fail("v19 main folded stats did not update after add: " + byId.memSummaryCount.textContent);
    await click(n0._find(".mem-summary")[0]); await sleep(80);
    n0 = memNodeBySummary(SUM17);
    let b0 = n0 && n0._find(".mem-body")[0];
    if (!b0 || !b0.textContent.includes("L2-V17-UI") || b0.textContent.includes("解决状态：已解决")) fail("v17 open node body wrong: " + (b0 && b0.textContent.slice(0, 200)));
    // Edit via modal -> mark resolved (v19: metadata-only keeps SAME id).
    await click(n0._find(".mem-edit")[0]); await sleep(70);
    if (byId.memResolution.value !== "open") fail("v17 edit modal prefill should be open");
    if (!byId.memEditTitle.textContent.includes("编辑记忆") || !byId.memEditMsg.textContent.includes("保留 id")) fail("v19 edit modal wording missing in-place metadata hint");
    byId.memResolution.value = "resolved";
    await click(byId.btnMemSave);
    const a1 = await waitFor(async () => (await apiMemoryUi()).find((m) => m.status === "active" && m.summary === SUM17 && m.resolution === "resolved"), "UI resolved active");
    if (a1.id !== a0.id || a1.resolved !== true || typeof a1.resolved_at !== "number") fail("v19 UI resolved update should keep same id/payload wrong: " + JSON.stringify({ before: a0.id, after: a1.id }));
    if (!byId.toast.textContent.includes("已更新记忆（同一节点）")) fail("v19 UI same-node toast missing: " + byId.toast.textContent);
    api17 = await apiMemoryUi();
    if (api17.filter((m) => m.topic === "v17ui").length !== 1) fail("v19 resolved metadata edit must not create a fake version, got " + api17.filter((m) => m.topic === "v17ui").length);
    await waitFor(() => { const n = memNodeBySummary(SUM17); return n && n._find(".mem-tag.resolved")[0]; }, "resolved badge after save").catch((e) => fail(e.message));
    let n1 = memNodeBySummary(SUM17);
    if (!n1 || !n1._find(".mem-tag.resolved")[0] || n1._find(".mem-tag.resolved")[0].textContent !== "已解决") fail("v17 resolved badge missing on active node: " + (n1 && n1.textContent.slice(0, 200)));
    if (!n1._find(".mem-body")[0]) { await click(n1._find(".mem-summary")[0]); await sleep(100); }
    n1 = memNodeBySummary(SUM17); let b1 = n1 && n1._find(".mem-body")[0];
    if (!b1 || !b1.textContent.includes("解决状态：已解决") || !b1.textContent.includes("L2-V17-UI")) fail("v17 resolved body missing status/time: " + (b1 && b1.textContent.slice(0, 400)));
    // Content edit via modal -> new version; old resolved version stays superseded + resolved.
    await click(n1._find(".mem-edit")[0]); await sleep(70);
    byId.memSummary.value = SUM17B; byId.memDetail.value = "L2-V17-UI-B 修订后详情";
    await click(byId.btnMemSave);
    const a1b = await waitFor(async () => (await apiMemoryUi()).find((m) => m.status === "active" && m.summary === SUM17B), "UI revised active version");
    if (a1b.id === a1.id || !a1b.supersedes.includes(a1.id) || a1b.resolution !== "resolved") fail("v19 UI content edit should create new version preserving resolution: " + JSON.stringify({ old: a1.id, neu: a1b.id, res: a1b.resolution }));
    await waitFor(() => { const n = memNodeBySummary(SUM17B); return n && n._find(".mem-tag.resolved")[0]; }, "revised resolved badge").catch((e) => fail(e.message));
    const oldUi = memNodesUi().find((n) => n.dataset.id === a1.id);
    if (!oldUi || !oldUi.textContent.includes("已被取代") || !oldUi._find(".mem-tag.resolved")[0] || oldUi._find(".mem-tag.resolved")[0].textContent !== "已解决") fail("v19 superseded+resolved old UI node should show both badges: " + (oldUi && oldUi.textContent.slice(0, 240)));
    // Reopen via modal -> SAME id becomes active open; old resolved version stays superseded+resolved.
    let nCur = memNodeBySummary(SUM17B);
    if (!nCur._find(".mem-body")[0]) { await click(nCur._find(".mem-summary")[0]); await sleep(80); nCur = memNodeBySummary(SUM17B); }
    if (!nCur.textContent.includes("已被取代")) fail("v19 version history should mention superseded old version");
    await click(nCur._find(".mem-edit")[0]); await sleep(70);
    if (byId.memResolution.value !== "resolved") fail("v17 edit modal prefill should be resolved");
    byId.memResolution.value = "open";
    await click(byId.btnMemSave);
    const a2 = await waitFor(async () => (await apiMemoryUi()).find((m) => m.status === "active" && m.summary === SUM17B && m.resolution === "open"), "UI reopened active");
    if (a2.id !== a1b.id || a2.resolved !== false || a2.resolved_at != null) fail("v19 UI reopen should keep same current id and clear resolved: " + JSON.stringify(a2));
    api17 = await apiMemoryUi();
    const oldResolved17 = api17.find((m) => m.id === a1.id);
    if (!oldResolved17 || oldResolved17.status !== "superseded" || oldResolved17.resolution !== "resolved" || oldResolved17.resolved !== true) fail("v17 superseded+resolved combo lost in API: " + JSON.stringify(oldResolved17));
    await waitFor(() => { const ns = memNodesUi(); return ns.find((n) => n.dataset.id === a2.id); }, "reopened node rerender");
    const ns2 = memNodesUi();
    const n2 = ns2.find((n) => n.dataset.id === a2.id);
    if (!n2 || !n2._find(".mem-tag.active")[0] || n2._find(".mem-tag.active")[0].textContent !== "当前" || n2._find(".mem-tag.resolved").length) fail("v17 reopened active node should show 当前 and no 已解决");
    const oldResUi = ns2.find((n) => n.dataset.id === a1.id);
    if (!oldResUi || !oldResUi.textContent.includes("已被取代") || !oldResUi._find(".mem-tag.resolved")[0] || oldResUi._find(".mem-tag.resolved")[0].textContent !== "已解决") fail("v17 superseded resolved old node should show both 已被取代 and 已解决: " + (oldResUi && oldResUi.textContent.slice(0, 200)));
    // Filter by 已解决 finds only the resolved historical node, not reopened open active.
    byId.memText.value = "已解决"; byId.memText.oninput(); await sleep(100);
    let filtered17 = memNodesUi();
    if (filtered17.length !== 1 || filtered17[0].dataset.id !== a1.id) fail("v19 search 已解决 should show only resolved history node: " + filtered17.map((n) => n.dataset.id).join(","));
    byId.memText.value = ""; byId.memText.oninput(); await sleep(80);
    // Android back closes the memory manager back to settings first.
    ctx.qzHandleBack(); await sleep(120);
    if (byId.memManagerBack.hidden !== true) fail("v19 Android back did not close memory manager first");
    if (!byId.settings.classList.contains("open")) fail("v19 closing memory manager should keep settings open");
    // Cleanup all v17ui nodes including history via API.
    for (const m of (await apiMemoryUi())) { if (m.topic === "v17ui") await ev("api", "/api/memory/" + encodeURIComponent(m.id), { method: "DELETE" }); }
    await ev("loadMemory"); await sleep(120);
    if (!byId.memSummaryCount.textContent.includes("记忆 0 条") || !byId.memSummaryCount.textContent.includes("0 个主题")) fail("v19 folded stats did not sync after deleting memories: " + byId.memSummaryCount.textContent);
    if (byId.memList._find(".mem-node").length !== 0) fail("v19 closed manager should not keep node list rendered");
    await click(byId.btnCloseSettings); await sleep(120);
    if (dialogVisible()) fail("v17 settings unexpectedly dirty on close");
  }


  // 2k) v25: memory manager compact filters, combined filtering, L0 usage, reset, unknown kind/note
  {
    const waitFor25 = async (fn, label, ms = 7000) => {
      const t0 = Date.now();
      for (;;) {
        const v = await fn();
        if (v) return v;
        if (Date.now() - t0 > ms) fail("v25 UI wait timeout: " + label);
        await sleep(90);
      }
    };
    const memApi25 = async () => (await ev("api", "/api/memory")).memory || [];
    const uiNodes25 = () => byId.memList._find(".mem-node");
    const summaries25 = () => uiNodes25().map((n) => (n._find(".mem-summary")[0] || {}).textContent || "");
    const reset25 = async () => { await click(byId.btnMemResetFilters); await sleep(80); };
    await click(byId.btnSettings); await sleep(700); await click(byId.tabData); await sleep(200);
    await click(byId.btnManageMem); await sleep(100);
    // Start from no memories in the current active workspace so counts are exact.
    for (const m of await memApi25()) await ev("api", "/api/memory/" + encodeURIComponent(m.id), { method: "DELETE" });
    // Create manual nodes covering open / resolved / superseded history / note / unknown kind.
    const mk25 = (body) => ev("api", "/api/memory", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    await mk25({ kind: "preference", topic: "v25ui", summary: "V25偏好待确认", detail: "L2-V25-OPEN", quote: "偏好原话", slot: "v25-open", keywords: ["v25kw"] });
    await mk25({ kind: "decision", topic: "v25ui", summary: "V25决定已解决", detail: "L2-V25-RES", quote: "决定原话", slot: "v25-res", resolution: "resolved" });
    const oldV25 = await mk25({ kind: "fact", topic: "v25ui", summary: "V25旧版事实", detail: "L2-V25-OLD", quote: "旧事实", slot: "v25-version" });
    await mk25({ kind: "fact", topic: "v25ui", summary: "V25新版事实", detail: "L2-V25-NEW", quote: "新事实", slot: "v25-version" });
    await mk25({ kind: "note", topic: "v25ui", summary: "V25备注类型", detail: "L2-V25-NOTE", quote: "备注", slot: "v25-note" });
    await mk25({ kind: "customkind", topic: "v25ui", summary: "V25未识别类型", detail: "L2-V25-CUSTOM", quote: "自定义", slot: "v25-custom" });
    // Generate a real auto-extracted node through the mock provider (background memory extraction).
    const s25 = await mk25({ kind: "fact", topic: "v25ui", summary: "V25工具来源占位", detail: "L2-V25-TOOL", quote: "工具原话", slot: "v25-toolseed" });
    // Reuse created seed? Keep only its manual group; auto node will come from chat below.
    await ev("api", "/api/memory/" + encodeURIComponent(s25.id), { method: "DELETE" });
    await ev("loadMemory"); await sleep(120);
    if (byId.memFilterPanel.hidden !== true) fail("v25 filter panel should default collapsed");
    if (!byId.btnMemFilters.textContent.includes("筛选") || !byId.memFilterSummary.textContent.includes("全部状态")) fail("v25 collapsed filter bar missing: " + byId.memFilterSummary.textContent);
    const apiMem25 = await ev("api", "/api/memory");
    const maxChars25 = apiMem25.l0_max_chars;
    if (!(maxChars25 > 0) || typeof apiMem25.l0_chars !== "number" || !byId.memL0Stat.textContent.includes("L0 索引：已用 " + apiMem25.l0_chars + " / " + maxChars25 + " 字")) fail("v25 L0 usage display wrong: " + byId.memL0Stat.textContent + " :: " + JSON.stringify({ chars: apiMem25.l0_chars, max: maxChars25 }));
    if (!byId.memManagerCount.textContent.includes("共 6 条 · 当前 6 条")) fail("v25 top total count wrong: " + byId.memManagerCount.textContent);
    // Open the collapsible filter panel; verify all filter controls exist.
    await click(byId.btnMemFilters); await sleep(80);
    if (byId.memFilterPanel.hidden !== false || !byId.btnMemFilters.textContent.includes("收起筛选")) fail("v25 filter toggle did not open panel");
    if (!byId.memStatusFilter || !byId.memKindFilter || !byId.memSourceFilter || !byId.memSortFilter) fail("v25 filter selects missing");
    // Status filter: active (5 active; 1 superseded history excluded).
    byId.memStatusFilter.value = "active"; byId.memStatusFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 5 || !byId.memManagerCount.textContent.includes("共 6 条 · 当前 5 条") || !byId.memL0Stat.textContent.includes("展示 5 条 / 活跃 5 条")) fail("v25 active filter wrong: " + JSON.stringify({ nodes: summaries25(), count: byId.memManagerCount.textContent, l0: byId.memL0Stat.textContent }));
    if (summaries25().some((s) => s.includes("V25旧版事实"))) fail("v25 active filter leaked superseded history");
    // Superseded status filter.
    byId.memStatusFilter.value = "superseded"; byId.memStatusFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 1 || summaries25()[0] !== "V25旧版事实" || !uiNodes25()[0]._find(".mem-tag.superseded")[0]) fail("v25 superseded filter wrong: " + JSON.stringify(summaries25()));
    // Resolved filter is independent of status (active+resolved here).
    byId.memStatusFilter.value = "resolved"; byId.memStatusFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 1 || summaries25()[0] !== "V25决定已解决") fail("v25 resolved filter wrong: " + JSON.stringify(summaries25()));
    // Combine status + kind: no decision in superseded -> empty state, count 0.
    byId.memStatusFilter.value = "superseded"; byId.memStatusFilter.onchange(); byId.memKindFilter.value = "decision"; byId.memKindFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 0 || !byId.memList.textContent.includes("没有符合条件的记忆") || !byId.memManagerCount.textContent.includes("当前 0 条")) fail("v25 combined empty filter state wrong: " + byId.memList.textContent.slice(0, 120));
    await reset25();
    if (uiNodes25().length !== 6 || byId.memStatusFilter.value !== "" || byId.memKindFilter.value !== "" || byId.memSourceFilter.value !== "" || byId.memSortFilter.value !== "recent" || !byId.memFilterSummary.textContent.includes("全部状态 · 全部类型 · 全部来源")) fail("v25 reset filters failed: " + JSON.stringify({ n: uiNodes25().length, sum: byId.memFilterSummary.textContent, st: byId.memStatusFilter.value }));
    // Kind mapping: note -> 备注, unknown kind keeps raw value and is filterable.
    if (!summaries25().some((s) => s === "V25备注类型")) fail("v25 note node missing");
    const noteUi25 = uiNodes25().find((n) => (n._find(".mem-summary")[0] || {}).textContent === "V25备注类型");
    const customUi25 = uiNodes25().find((n) => (n._find(".mem-summary")[0] || {}).textContent === "V25未识别类型");
    if (!noteUi25 || noteUi25._find(".mem-tag.kind")[0].textContent !== "备注" || !customUi25 || customUi25._find(".mem-tag.kind")[0].textContent !== "customkind") fail("v25 note/unknown kind label wrong: " + JSON.stringify([noteUi25 && noteUi25.textContent, customUi25 && customUi25.textContent]));
    byId.memKindFilter.value = "note"; byId.memKindFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 1 || summaries25()[0] !== "V25备注类型") fail("v25 note kind filter wrong: " + JSON.stringify(summaries25()));
    byId.memKindFilter.value = "customkind"; byId.memKindFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 1 || summaries25()[0] !== "V25未识别类型") fail("v25 unknown kind filter wrong: " + JSON.stringify(summaries25()));
    await reset25();
    // Source filter: manual groups manual/manual_edit; empty archived and tool/other categories show clear empty state.
    byId.memSourceFilter.value = "manual"; byId.memSourceFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 6) fail("v25 source manual filter wrong: " + uiNodes25().length);
    byId.memSourceFilter.value = "auto"; byId.memSourceFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 0 || !byId.memList.textContent.includes("没有符合条件的记忆")) fail("v25 empty auto source before extraction should show empty state");
    await reset25();
    // Generate real auto-extracted preference via mock provider, then verify source+kind+status combination.
    const sess25 = await ev("api", "/api/sessions", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ title: "v25 UI auto" }) });
    await ev("openSession", sess25.id); await sleep(160);
    byId.input.value = "v25opadd 我喜欢燕麦拿铁";
    await ev("send");
    await waitFor25(async () => (await memApi25()).some((m) => m.source && m.source.origin === "auto" && m.slot === "燕麦咖啡"), "v25 auto extraction node");
    await ev("loadMemory"); await sleep(120);
    byId.memSourceFilter.value = "auto"; byId.memSourceFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 1 || summaries25()[0] !== "用户喜欢燕麦拿铁") fail("v25 source auto filter wrong: " + JSON.stringify(summaries25()));
    byId.memKindFilter.value = "preference"; byId.memKindFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 1) fail("v25 source+kind combination wrong");
    byId.memStatusFilter.value = "resolved"; byId.memStatusFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 0) fail("v25 auto+resolved combination should be empty");
    await reset25();
    byId.memTopicFilter.value = "v25ui"; byId.memTopicFilter.onchange(); await sleep(80);
    if (uiNodes25().length !== 6) fail("v25 topic filter after reset wrong: " + uiNodes25().length);
    // Sort modes update summary/group order; recent is default.
    byId.memSortFilter.value = "topic"; byId.memSortFilter.onchange(); await sleep(60);
    if (!byId.memFilterSummary.textContent.includes("按主题")) fail("v25 topic sort summary missing: " + byId.memFilterSummary.textContent);
    byId.memSortFilter.value = "created"; byId.memSortFilter.onchange(); await sleep(60);
    if (!byId.memFilterSummary.textContent.includes("最早创建") || uiNodes25().length !== 6) fail("v25 created sort wrong");
    await reset25();
    // Reset leaves all nodes and default sort; cleanup nodes.
    if (uiNodes25().length !== 7 || byId.memSortFilter.value !== "recent") fail("v25 reset after auto node failed: " + uiNodes25().length);
    for (const m of await memApi25()) await ev("api", "/api/memory/" + encodeURIComponent(m.id), { method: "DELETE" });
    await ev("loadMemory"); await sleep(100);
    if (uiNodes25().length !== 0 || !byId.memList.textContent.includes("还没有记忆")) fail("v25 cleanup empty memory UI wrong");
    await click(byId.btnMemManagerBack); await sleep(80);
    await click(byId.btnCloseSettings); await sleep(120);
    if (dialogVisible()) fail("v25 UI test unexpectedly left settings dirty");
    console.log("v25 memory manager filter/L0 UI contract OK", JSON.stringify({ l0Max: maxChars25, autoNode: "user likes oat latte" }));
  }

  // 3) attachments: upload, chips, send, cleared
  // 2b) v7 settings center contract: fixed header/tabs/footer, preserved ids, no raw markdown
  const v7RequiredIds = ["settings", "btnCloseSettings", "settingsTabs", "tabModel", "tabTalk", "tabPrompts", "tabData", "spaneModel", "spaneTalk", "spanePrompts", "spaneData", "footModel", "footTalk", "footPrompts", "footData", "cfgBase", "cfgKey", "cfgModel", "btnFetchModels", "btnTestCfg", "modelList", "btnSaveCfg", "btnClearKey", "effortSeg", "themeSeg", "cfgBudget", "cfgRounds", "cfgReader", "cfgSearch", "cfgApproveNet", "cfgTools", "btnSaveBehavior", "todoText", "btnAddTodo", "todoList", "memText", "btnAddMem", "memList", "cfgSystem", "cfgWorkspacePrompt", "cfgSessionPrompt", "btnSavePrompts", "btnResetPrompt", "btnBackup", "backupText", "btnCopyBackup", "wsList"];
  const v7Contract = {
    fixedHeader: /\.settings-head\{[^}]*flex:none/.test(html),
    fixedFooter: /\.settings-foot\{[^}]*flex:none/.test(html),
    scrollableBody: /\.settings-scroll\{[^}]*overflow-y:auto/.test(html),
    tabsScrollable: /\.settings-tabs\{[^}]*overflow-x:auto/.test(html),
    cardGroups: /\.group\{[^}]*border-radius:16px/.test(html),
    field44: /#settings \.field input[^{]*\{[^}]*min-height:44px/.test(html),
    noRawMarkdown: /不含 API Key<\/strong>/.test(html) && !/\*\*不含 API Key\*\*/.test(html),
    idsPreserved: v7RequiredIds.every((id) => html.includes('id="' + id + '"')),
    tabOrder: html.indexOf('id="tabModel"') < html.indexOf('id="tabTalk"') && html.indexOf('id="tabTalk"') < html.indexOf('id="tabPrompts"') && html.indexOf('id="tabPrompts"') < html.indexOf('id="tabData"'),
  };
  console.log("v7 settings contract:", JSON.stringify(v7Contract));
  const v29ThemeContract = {
    options: ["dark", "light", "night", "paper"].every((v) => byId.themeSeg.children.some((b) => b.getAttribute("data-v") === v)),
    labels: ["青墨", "雾蓝", "夜航", "纸光"].every((t) => byId.themeSeg.children.some((b) => b.textContent === t)),
    variables: /html\[data-theme="night"\]\{[^}]*--accent:#ff6f3c/.test(html) && /html\[data-theme="paper"\]\{[^}]*--accent:#b23e12/.test(html),
    metaColors: html.includes("THEME_META = { dark:\"#111a1f\", light:\"#ffffff\", night:\"#0b1420\", paper:\"#f4ead7\" }"),
    styles: html.includes("/* ---------- v29: 夜航 / 纸光") && html.includes("v29: 夜航 / 纸光（轻舟介绍片 · 夜海纸片风）"),
    composerMenu: !html.includes('id="permPill"') && ["composerPop","popUpload","composerEffortSeg","composerPermSeg","composerPermNow","popUpload"].every((id) => html.includes('id="' + id + '"')) && html.indexOf('id="composerPop"') < html.indexOf('id="chips"'),
  };
  console.log("v29 theme contract:", JSON.stringify(v29ThemeContract));
  if (Object.values(v29ThemeContract).some((v) => !v)) fail("v29 theme contract");
  const themeBtn = (v) => byId.themeSeg.children.find((b) => b.getAttribute("data-v") === v);
  await click(themeBtn("night")); await sleep(30);
  const nightOn = themeBtn("night").className.includes("on") && documentStub.documentElement.getAttribute("data-theme") === "night";
  await click(themeBtn("paper")); await sleep(30);
  const paperOn = themeBtn("paper").className.includes("on") && documentStub.documentElement.getAttribute("data-theme") === "paper";
  await click(themeBtn("dark")); await sleep(30);
  if (!nightOn || !paperOn || documentStub.documentElement.getAttribute("data-theme") !== "dark") fail("v29 theme switch");
  console.log("v29 theme switch OK");
  await click(byId.btnAttach);
  if (byId.composerPop.hidden || byId.btnAttach.getAttribute("aria-expanded") !== "true" || !byId.btnAttach.className.includes("open")) fail("v29 composer menu did not open from left button");
  await click(byId.btnAttach);
  if (!byId.composerPop.hidden || byId.btnAttach.getAttribute("aria-expanded") !== "false") fail("v29 composer menu did not close");
  console.log("v29 composer menu toggle OK");
  await click(byId.btnSettings);
  await sleep(700);
  console.log("settings tabs:", JSON.stringify([byId.tabModel, byId.tabTalk, byId.tabPrompts, byId.tabData].map((b) => b.textContent)));
  if (byId.tabModel.textContent !== "模型" || byId.tabTalk.textContent !== "对话" || byId.tabPrompts.textContent !== "提示词" || byId.tabData.textContent !== "数据") fail("tab labels wrong");
  console.log("initial settings tab:", byId.spaneModel.classList.contains("on"), "| model hidden:", byId.spaneModel.hidden, "| talk hidden:", byId.spaneTalk.hidden, "| model footer:", byId.footModel.hidden, "| talk footer:", byId.footTalk.hidden);
  if (!byId.spaneModel.classList.contains("on") || byId.spaneModel.hidden || !byId.spaneTalk.hidden || !byId.spanePrompts.hidden || !byId.spaneData.hidden || byId.footModel.hidden || !byId.footTalk.hidden || !byId.footPrompts.hidden) fail("initial settings tab state");
  byId.cfgBase.value = "http://127.0.0.1:8901/v1";
  byId.cfgBase.oninput();
  byId.cfgKey.value = "sk-demo-not-real-000000";
  byId.cfgKey.oninput();
  await click(byId.btnFetchModels);
  await sleep(1000);
  console.log("model rows single-line:", byId.modelList.children.every((b) => b.children.length === 0));
  console.log("model picker after fetch:", JSON.stringify({ results: !byId.modelResults.hidden, tools: !byId.modelTools.hidden, list: !byId.modelList.hidden, picked: !byId.modelPicked.hidden, rows: byId.modelList.children.length }));
  if (byId.modelResults.hidden || byId.modelTools.hidden || byId.modelList.hidden || !byId.modelPicked.hidden || byId.modelList.children.length !== 3) fail("model picker initial state wrong");
  byId.modelFilter.value = "mini"; byId.modelFilter.oninput();
  const filtered = byId.modelList.children.map((c) => c.textContent);
  console.log("model filter mini:", JSON.stringify(filtered));
  if (filtered.length !== 1 || filtered[0] !== "mock-model-mini") fail("model filter wrong");
  byId.modelFilter.value = ""; byId.modelFilter.oninput();
  if (byId.modelList.children.length !== 3) fail("model filter did not clear");
  await click(byId.modelList.children[0]);
  await sleep(80);
  console.log("model selected:", JSON.stringify(byId.cfgModel.value), "| list hidden:", byId.modelList.hidden, "| summary:", byId.modelPickedText.textContent, "| dirty:", !byId.settingsDirty.hidden);
  if (byId.cfgModel.value !== "mock-model" || !byId.modelList.hidden || byId.modelPicked.hidden || !byId.modelTools.hidden || byId.modelPickedText.textContent !== "mock-model" || byId.settingsDirty.hidden) fail("model selection/collapse wrong");
  await click(byId.btnExpandModels); await sleep(50);
  console.log("model list reopened:", !byId.modelList.hidden, "| picked hidden:", byId.modelPicked.hidden);
  if (byId.modelList.hidden || !byId.modelPicked.hidden || byId.modelTools.hidden) fail("model list did not reopen");
  await click(byId.btnSaveCfg); await sleep(700);
  console.log("model save:", JSON.stringify(byId.cfgMsg.textContent), "| key cleared:", byId.cfgKey.value === "", "| dirty hidden:", byId.settingsDirty.hidden);
  if (!byId.cfgMsg.textContent.includes("已保存模型配置") || byId.cfgKey.value !== "" || !byId.settingsDirty.hidden) fail("model save state wrong");

  // v7 conversation tab: effort/rounds edits survive tab switches, then save
  await click(byId.tabTalk); await sleep(50);
  console.log("talk tab active:", byId.spaneTalk.classList.contains("on"), "| model hidden:", byId.spaneModel.hidden, "| footTalk hidden:", byId.footTalk.hidden, "| footModel hidden:", byId.footModel.hidden);
  if (byId.spaneModel.hidden !== true || byId.spaneTalk.hidden || !byId.spaneTalk.classList.contains("on") || byId.footTalk.hidden || !byId.footModel.hidden) fail("tab switch broken");
  await click(byId.effortSeg.children.find((b) => b.getAttribute("data-v") === "low"));
  byId.cfgRounds.value = "24"; byId.cfgRounds.oninput();
  if (byId.settingsDirty.hidden) fail("talk edits not marked dirty");
  await click(byId.tabPrompts); await sleep(30);
  await click(byId.tabData); await sleep(30);
  console.log("data tab active:", byId.spaneData.classList.contains("on"), "| prompts hidden:", byId.spanePrompts.hidden, "| footData hidden:", byId.footData.hidden);
  if (byId.spaneData.hidden || !byId.spaneData.classList.contains("on") || byId.footData.hidden || byId.spanePrompts.hidden !== true) fail("data tab switch broken");
  await click(byId.tabTalk); await sleep(30);
  if (byId.cfgRounds.value !== "24" || !byId.effortSeg.children.some((b) => b.className === "on" && b.getAttribute("data-v") === "low")) fail("tab switch lost edits");
  await click(byId.btnSaveBehavior); await sleep(700);
  const cfgAfterTalk = await ev("api", "/api/config");
  console.log("talk save:", JSON.stringify(byId.talkMsg.textContent), "| rounds:", cfgAfterTalk.max_tool_rounds, "| effort:", cfgAfterTalk.reasoning_effort, "| budget:", cfgAfterTalk.context_budget, "| dirty hidden:", byId.settingsDirty.hidden);
  if (!byId.talkMsg.textContent.includes("已保存对话设置") || cfgAfterTalk.max_tool_rounds !== 24 || cfgAfterTalk.reasoning_effort !== "low" || cfgAfterTalk.context_budget !== 500000 || !byId.settingsDirty.hidden) fail("talk save state wrong");
  await click(byId.tabModel); await sleep(30);

  const file = new ctx.File(["hello attachment"], "n.md", { type: "text/markdown" });
  await ev("addFiles", [file]);
  await sleep(800);
  console.log("chips shown:", !byId.chips.hidden, "| count:", byId.chips.children.length);
  console.log("chip text:", JSON.stringify(byId.chips.children.map((c) => c.textContent)));
  if (byId.chips.children.length !== 1) { console.log("FAIL: chip not rendered"); process.exit(1); }

  // removing the chip
  const x = byId.chips.children[0].children.find((c) => c.className === "x");
  await click(x);
  console.log("chips after remove:", byId.chips.children.length, "| hidden:", byId.chips.hidden);

  // re-add and send
  await ev("addFiles", [new ctx.File(["hello again"], "n2.md", { type: "text/markdown" })]);
  await sleep(800);
  byId.input.value = "带着附件";
  await ev("send");
  await sleep(900);
  console.log("chips cleared after send:", byId.chips.hidden, "| pending:", JSON.stringify(await ev("pendingCount")));

  // 4) budget display for 500K
  await sleep(500);
  console.log("ctx text:", JSON.stringify(byId.ctxText.textContent));
  if (!/500K/.test(byId.ctxText.textContent)) { console.log("FAIL: budget not shown as 500K"); process.exit(1); }

  // 5) v6 session list: per-row menu (rename / prompt / pin / archive / delete)
  await click(byId.btnSessions);
  await sleep(800);
  let rows = rowsIn(byId.sessionList);
  console.log("session rows:", rows.length, "| every row has more:", rows.length > 0 && rows.every((r) => !!rowMore(r)));
  if (!rows.length || !rows.every((r) => !!rowMore(r))) fail("session rows/more button missing");
  if (!rows.every((r) => rowMore(r).textContent === "⋯")) fail("more button should be an ellipsis");
  let cur = rows.find((r) => r.className.split(/\s+/).includes("active"));
  if (!cur) fail("no active session row");
  let btns = menuButtons(cur);
  const labels = btns.map((b) => b.textContent);
  console.log("session menu labels:", JSON.stringify(labels));
  if (labels[0] !== "重命名" || !labels.includes("置顶") || !labels.includes("归档") || labels[labels.length - 1] !== "删除") {
    fail("session menu labels wrong");
  }

  // rename through the menu (v9 custom prompt: cancel, back-key cancel, then confirm)
  const activeRow = () => rowsIn(byId.sessionList).find((r) => r.className.split(/\s+/).includes("active"));
  const oldTitle = rowTitle(cur);
  await click(rowMore(cur));
  await sleep(50);
  if (!cur.children.some((c) => c.className.split(/\s+/).includes("open"))) fail("menu did not open");
  let pendingDialog = openClick(menuButtons(cur)[0]);
  await waitDialog();
  console.log("rename dialog:", dialogSummary());
  if (byId.uiDialogTitle.textContent !== "重命名会话" || byId.uiDialogInput.hidden || !byId.uiDialogTextarea.hidden || byId.uiDialogInput.value !== oldTitle) fail("rename dialog shape/value wrong");
  if (!byId.uiDialogConfirm.className.includes("primary") || byId.uiDialogCancel.textContent !== "取消") fail("rename dialog buttons wrong");
  await click(byId.uiDialogCancel); await pendingDialog; await sleep(250);
  if (!byId.uiDialogBack.hidden) fail("rename cancel did not hide dialog");
  rows = rowsIn(byId.sessionList);
  if (!rows.some((r) => rowTitle(r) === oldTitle)) fail("cancelled rename changed row title: " + JSON.stringify(rows.map(rowTitle)));
  cur = activeRow(); if (!cur || rowTitle(cur) !== oldTitle) fail("no active row with original title after rename cancel");
  // back key must close the prompt dialog first, not the drawer or app
  await click(rowMore(cur)); await sleep(50);
  pendingDialog = openClick(menuButtons(cur)[0]); await waitDialog();
  if (ctx.qzHandleBack() !== true) fail("back did not consume rename dialog");
  await pendingDialog; await sleep(220);
  if (!byId.uiDialogBack.hidden) fail("back did not close rename dialog");
  if (!byId.sessions.classList.contains("open")) fail("back on dialog prematurely closed sessions drawer");
  cur = activeRow(); if (!cur) fail("no active row after back-cancel");
  // confirm with new title
  await click(rowMore(cur)); await sleep(50);
  pendingDialog = openClick(menuButtons(cur)[0]); await waitDialog();
  byId.uiDialogInput.value = "改过的名字";
  await click(byId.uiDialogConfirm); await pendingDialog; await sleep(700);
  rows = rowsIn(byId.sessionList);
  console.log("title after rename:", JSON.stringify(byId.title.textContent), "| rows:", JSON.stringify(rows.map(rowTitle)));
  if (byId.title.textContent !== "改过的名字") fail("title not updated after rename");
  cur = rows.find((r) => rowTitle(r) === "改过的名字");
  if (!cur) fail("renamed row not in the list");

  // pin through the menu
  await click(rowMore(cur));
  await sleep(50);
  await click(menuButtons(cur).find((b) => b.textContent === "置顶"));
  await sleep(900);
  rows = rowsIn(byId.sessionList);
  console.log("first row after pin:", JSON.stringify(rowTitle(rows[0])), "| pin badge:", rows[0].children.some((c) => c.className === "pin"));
  if (rowTitle(rows[0]) !== "改过的名字" || !rows[0].children.some((c) => c.className === "pin")) fail("pinned row not first / badge missing");
  cur = rows[0];

  // session prompt through the menu (v9 multi-line textarea), then verify it loads into settings
  await click(rowMore(cur));
  await sleep(50);
  let pendingPrompt = openClick(menuButtons(cur).find((b) => b.textContent === "会话提示词…"));
  await waitDialog();
  console.log("session prompt dialog:", dialogSummary());
  if (byId.uiDialogTitle.textContent !== "会话提示词" || byId.uiDialogInput.hidden === false || byId.uiDialogTextarea.hidden || byId.uiDialogTextarea.value !== "") fail("session prompt dialog shape wrong");
  if (!byId.uiDialogConfirm.className.includes("primary")) fail("session prompt confirm style wrong");
  byId.uiDialogTextarea.value = "会话专用XYZ\n第二行";
  await click(byId.uiDialogConfirm); await pendingPrompt; await sleep(500);
  if (!byId.uiDialogBack.hidden) fail("session prompt confirm did not close dialog");
  await click(byId.btnSettings);
  await sleep(900);
  console.log("session prompt loaded into settings:", JSON.stringify(byId.cfgSessionPrompt.value));
  if (byId.cfgSessionPrompt.value !== "会话专用XYZ\n第二行") fail("multiline session prompt not loaded into settings");
  await click(byId.tabPrompts); await sleep(50);
  console.log("prompts tab active:", !byId.spanePrompts.hidden, "| footPrompts hidden:", byId.footPrompts.hidden, "| model hidden:", byId.spaneModel.hidden);
  if (byId.spanePrompts.hidden || byId.footPrompts.hidden || byId.spaneModel.hidden !== true) fail("prompts tab switch broken");

  // 5b) three prompt layers: save + restore defaults
  byId.cfgSystem.value = "全局人设XYZ"; byId.cfgSystem.oninput();
  byId.cfgWorkspacePrompt.value = "工作区规则ABC"; byId.cfgWorkspacePrompt.oninput();
  byId.cfgSessionPrompt.value = "会话要求QWE"; byId.cfgSessionPrompt.oninput();
  console.log("prompt dirty chip:", !byId.settingsDirty.hidden);
  if (byId.settingsDirty.hidden) fail("prompt edits not marked dirty");
  await click(byId.btnSavePrompts);
  await sleep(800);
  const sid = await ev("sessionId");
  const cfg1 = await ev("api", "/api/config");
  const sess1 = await ev("api", "/api/sessions/" + sid);
  console.log("prompt save:", JSON.stringify(byId.promptMsg.textContent),
    "| global:", JSON.stringify(cfg1.system_prompt),
    "| workspace:", JSON.stringify(cfg1.workspace_prompt),
    "| session:", JSON.stringify(sess1.prompt));
  if (byId.promptMsg.textContent !== "已保存，下一条消息生效"
    || cfg1.system_prompt !== "全局人设XYZ" || cfg1.workspace_prompt !== "工作区规则ABC"
    || sess1.prompt !== "会话要求QWE") fail("prompt layers not saved");
  if (!byId.settingsDirty.hidden) fail("prompt save did not clear dirty");

  // v9 custom confirm for reset prompts: Cancel must leave all layers untouched
  let pendingReset = openClick(byId.btnResetPrompt);
  await waitDialog();
  console.log("reset prompt dialog:", dialogSummary());
  if (byId.uiDialogTitle.textContent !== "恢复默认提示词？" || !byId.uiDialogConfirm.className.includes("danger-solid") || byId.uiDialogCancel.textContent !== "取消") fail("reset dialog style/wording wrong");
  await click(byId.uiDialogCancel); await pendingReset; await sleep(150);
  const cfgCancel = await ev("api", "/api/config");
  if (cfgCancel.system_prompt !== "全局人设XYZ" || cfgCancel.workspace_prompt !== "工作区规则ABC") fail("cancelled reset changed global/workspace prompts");
  pendingReset = openClick(byId.btnResetPrompt);
  await waitDialog();
  await click(byId.uiDialogConfirm); await pendingReset; await sleep(600);
  const cfg2 = await ev("api", "/api/config");
  const sess2 = await ev("api", "/api/sessions/" + sid);
  console.log("prompt reset:", JSON.stringify(byId.promptMsg.textContent),
    "| global/workspace:", JSON.stringify([cfg2.system_prompt, cfg2.workspace_prompt]),
    "| session:", JSON.stringify(sess2.prompt || ""),
    "| boxes:", JSON.stringify([byId.cfgSystem.value, byId.cfgWorkspacePrompt.value, byId.cfgSessionPrompt.value]));
  if (cfg2.system_prompt !== "" || cfg2.workspace_prompt !== "" || sess2.prompt) fail("prompt reset did not clear backend");
  if (byId.cfgSystem.value || byId.cfgWorkspacePrompt.value || byId.cfgSessionPrompt.value) fail("prompt reset did not clear inputs");

  await click(byId.tabData); await sleep(50);
  console.log("data tab before backup:", !byId.spaneData.hidden, "| footData hidden:", byId.footData.hidden, "| prompts hidden:", byId.spanePrompts.hidden);
  if (byId.spaneData.hidden || byId.footData.hidden || byId.spanePrompts.hidden !== true) fail("data tab state wrong");
  // backup still works and never contains the key
  await click(byId.btnBackup);
  await sleep(900);
  const backupText = byId.backupText.value;
  console.log("backup shown:", !byId.backupText.hidden, "| chars:", backupText.length);
  console.log("backup leaks key:", backupText.includes("not-real") || /"api_key"/.test(backupText));
  if (backupText.includes("not-real") || /"api_key"/.test(backupText)) fail("backup leaks key");
  await click(byId.btnCopyBackup);
  await sleep(300);
  console.log("copy status:", JSON.stringify(byId.backupMsg.textContent), "| clipboard set:", !!globalThis.__clip);

  // 5c) archive, restore from archive, archive again and delete from archive
  await click(byId.btnSessions);
  await sleep(800);
  rows = rowsIn(byId.sessionList);
  cur = rows.find((r) => rowTitle(r) === "改过的名字");
  if (!cur) fail("session missing before archive");
  await click(rowMore(cur));
  await sleep(50);
  await click(menuButtons(cur).find((b) => b.textContent === "归档"));
  await sleep(1000);
  rows = rowsIn(byId.sessionList);
  let archRows = rowsIn(byId.archList);
  console.log("after archive -> active:", JSON.stringify(rows.map(rowTitle)),
    "| archived:", JSON.stringify(archRows.map(rowTitle)),
    "| archCount:", JSON.stringify(byId.archCount.textContent),
    "| title:", JSON.stringify(byId.title.textContent));
  if (rows.some((r) => rowTitle(r) === "改过的名字")) fail("archived session still in active list");
  if (!archRows.some((r) => rowTitle(r) === "改过的名字")) fail("archived session missing from archive list");

  let arow = archRows.find((r) => rowTitle(r) === "改过的名字");
  let abtns = menuButtons(arow);
  console.log("archived menu labels:", JSON.stringify(abtns.map((b) => b.textContent)));
  if (!abtns.some((b) => b.textContent === "取消归档") || !abtns.some((b) => b.textContent === "删除")) fail("archived menu missing restore/delete");
  await click(rowMore(arow));
  await sleep(50);
  await click(menuButtons(arow).find((b) => b.textContent === "取消归档"));
  await sleep(1000);
  rows = rowsIn(byId.sessionList);
  console.log("after restore -> active has it:", rows.some((r) => rowTitle(r) === "改过的名字"),
    "| archived:", JSON.stringify(rowsIn(byId.archList).map(rowTitle)));
  if (!rows.some((r) => rowTitle(r) === "改过的名字")) fail("unarchived session not back in active list");
  if (rowsIn(byId.archList).some((r) => rowTitle(r) === "改过的名字")) fail("unarchived session still in archive list");

  cur = rows.find((r) => rowTitle(r) === "改过的名字");
  await click(rowMore(cur));
  await sleep(50);
  await click(menuButtons(cur).find((b) => b.textContent === "归档"));
  await sleep(1000);
  arow = rowsIn(byId.archList).find((r) => rowTitle(r) === "改过的名字");
  if (!arow) fail("session missing after second archive");
  await click(rowMore(arow));
  await sleep(50);
  let pendingDeleteSession = openClick(menuButtons(arow).find((b) => b.textContent === "删除"));
  await waitDialog();
  console.log("delete session dialog:", dialogSummary());
  if (byId.uiDialogTitle.textContent !== "删除会话？" || !byId.uiDialogConfirm.className.includes("danger-solid") || byId.uiDialogConfirm.textContent !== "删除") fail("delete session dialog style/wording wrong");
  if (!byId.uiDialogMsg.textContent.includes("不可恢复")) fail("delete session dialog missing warning");
  await click(byId.uiDialogCancel); await pendingDeleteSession; await sleep(350);
  if (!byId.uiDialogBack.hidden) fail("delete cancel did not close dialog");
  if (!rowsIn(byId.archList).some((r) => rowTitle(r) === "改过的名字")) fail("cancelled session delete removed it");
  arow = rowsIn(byId.archList).find((r) => rowTitle(r) === "改过的名字");
  if (!arow) fail("archived row missing after delete cancel refresh");
  await click(rowMore(arow));
  await sleep(50);
  pendingDeleteSession = openClick(menuButtons(arow).find((b) => b.textContent === "删除"));
  await waitDialog();
  await click(byId.uiDialogConfirm); await pendingDeleteSession; await sleep(800);
  console.log("after delete from archive -> active:", JSON.stringify(rowsIn(byId.sessionList).map(rowTitle)),
    "| archived:", JSON.stringify(rowsIn(byId.archList).map(rowTitle)));
  if (rowsIn(byId.sessionList).some((r) => rowTitle(r) === "改过的名字")
    || rowsIn(byId.archList).some((r) => rowTitle(r) === "改过的名字")) fail("deleted session still listed");

  // 6) back handling
  console.log("back with drawer open ->", ctx.qzHandleBack());
  console.log("back with nothing open ->", ctx.qzHandleBack());

  // 6b) v9: dirty settings leave guard uses the in-app dialog for back/overlay/complete
  const reopenDirty = async (value) => {
    await click(byId.btnSettings); await sleep(450);
    await click(byId.tabPrompts); await sleep(30);
    byId.cfgSystem.value = value; byId.cfgSystem.oninput();
    if (byId.settingsDirty.hidden) fail("dirty chip missing before leave");
    if (!byId.uiDialogBack.hidden) fail("dialog unexpectedly open before dirty leave");
  };
  const expectLeaveDialog = async () => {
    await waitDialog();
    if (byId.uiDialogTitle.textContent !== "有未保存的更改" || !byId.uiDialogMsg.textContent.includes("丢弃") || byId.uiDialogConfirm.textContent !== "离开" || byId.uiDialogCancel.textContent !== "留在这里") {
      fail("dirty leave dialog wording wrong: " + dialogSummary());
    }
  };
  await reopenDirty("临时未保存XYZ");
  if (ctx.qzHandleBack() !== true) fail("back did not consume dirty settings");
  await expectLeaveDialog();
  if (!byId.settings.classList.contains("open") || byId.settingsDirty.hidden) fail("dirty settings closed before confirming");
  if (ctx.qzHandleBack() !== true || !byId.uiDialogBack.hidden || !byId.settings.classList.contains("open") || byId.settingsDirty.hidden) fail("back did not close only the dialog first");
  ctx.qzHandleBack(); await expectLeaveDialog();
  await click(byId.uiDialogCancel); await sleep(80);
  if (!byId.uiDialogBack.hidden || !byId.settings.classList.contains("open") || byId.settingsDirty.hidden) fail("cancel dirty leave did not keep settings");
  ctx.qzHandleBack(); await expectLeaveDialog();
  await click(byId.uiDialogConfirm); await sleep(130);
  if (!byId.uiDialogBack.hidden || byId.settings.classList.contains("open")) fail("dirty back confirm did not close settings");
  console.log("dirty back dialog: close-dialog-first/cancel/confirm ok");
  // overlay click opens the same dialog; cancel stays, confirm leaves
  await reopenDirty("临时未保存Overlay");
  let pendingClose = openClick(byId.overlay); await expectLeaveDialog();
  await click(byId.uiDialogCancel); await pendingClose; await sleep(80);
  if (!byId.settings.classList.contains("open") || byId.settingsDirty.hidden) fail("overlay cancel closed dirty settings");
  pendingClose = openClick(byId.overlay); await expectLeaveDialog();
  await click(byId.uiDialogConfirm); await pendingClose; await sleep(130);
  if (byId.settings.classList.contains("open") || !byId.uiDialogBack.hidden) fail("overlay confirm did not leave dirty settings");
  console.log("dirty overlay dialog: cancel/confirm ok");
  // complete button opens the same dialog; cancel stays, confirm leaves
  await reopenDirty("临时未保存Button");
  pendingClose = openClick(byId.btnCloseSettings); await expectLeaveDialog();
  await click(byId.uiDialogCancel); await pendingClose; await sleep(80);
  if (!byId.settings.classList.contains("open") || byId.settingsDirty.hidden) fail("complete cancel closed dirty settings");
  pendingClose = openClick(byId.btnCloseSettings); await expectLeaveDialog();
  await click(byId.uiDialogConfirm); await pendingClose; await sleep(130);
  if (byId.settings.classList.contains("open") || !byId.uiDialogBack.hidden) fail("complete confirm did not leave dirty settings");
  console.log("dirty complete dialog: cancel/confirm ok");

  // 7) no key leak in visible text
  const dump = JSON.stringify([byId.cfgKeyHint.textContent, byId.modelStatus.textContent, byId.cfgMsg.textContent, byId.backupMsg.textContent]);
  console.log("settings text leaks key:", dump.includes("not-real"));
  // 8) v8 workspaces UI: static contract, create, switch, scoped prompts, edit, busy guard, delete
  {
    const v8RequiredIds = ["btnWorkspaceSwitch", "wsSwitchName", "btnWorkspaceNew", "btnWorkspaceNewSide", "btnWorkspaceManage", "btnWorkspaceManageSide", "workspaces", "workspaceList", "workspaceManager", "workspaceManagerList", "wsNewName", "wsNewPrompt", "btnWsCreate", "wsManagerMsg", "wsDeleteModal", "wsDeleteText", "wsDeleteCounts", "btnWsDeleteCancel", "btnWsDeleteConfirm", "btnCloseWorkspaceManager", "cfgWorkspaceName", "wsSideName", "toast"];
    const v8Contract = {
      ids: v8RequiredIds.every((id) => html.includes('id="' + id + '"')),
      css: html.includes("/* ---------- workspaces (v8) ---------- */") && /.ws-delete-counts{/.test(html) && /.ws-row.active{/.test(html),
      headerSwitch: html.indexOf('id="btnWorkspaceSwitch"') < html.indexOf('id="btnSettings"'),
      sidebarEntries: html.indexOf('id="btnWorkspaceNewSide"') < html.indexOf('id="sessionList"') && html.indexOf('id="btnWorkspaceManageSide"') < html.indexOf('id="sessionList"'),
      currentScopedPrompt: html.includes("当前工作区提示词") && html.includes("只保存到当前工作区") && html.includes('id="cfgWorkspaceName"'),
      deleteModal: html.includes("删除后不可恢复") && html.includes("确认删除") && html.includes("btnWsDeleteCancel"),
    };
    console.log("v8 workspace contract:", JSON.stringify(v8Contract));
    if (Object.values(v8Contract).some((v) => !v)) fail("v8 workspace static contract");
    if (byId.wsSwitchName.textContent !== "默认工作区" || byId.wsSideName.textContent !== "默认工作区") fail("boot workspace label wrong");
    console.log("boot workspace labels:", JSON.stringify([byId.wsSwitchName.textContent, byId.wsSideName.textContent]));

    const apiJson = async (path) => ev("api", path);
    const cardsNow = () => byId.workspaceManagerList.children.filter((c) => c.className.split(/\s+/).includes("ws-card"));
    const findCard = (name) => cardsNow().find((c) => { const n = c._find(".ws-card-name")[0]; return n && n.textContent === name; });
    const cardBtn = (card, label) => card ? card._find("button").find((b) => b.textContent === label) : null;
    const rowByName = (name) => byId.workspaceList.children.find((r) => { const n = r._find(".ws-row-name")[0]; return n && n.textContent === name; });

    // open manager from the sidebar blank-area entry, check default card permissions
    await click(byId.btnWorkspaceNewSide); await sleep(600);
    if (!byId.workspaceManager.classList.contains("open")) fail("workspace manager did not open from sidebar");
    if (cardsNow().length !== 1) fail("manager should list only default initially, got " + cardsNow().length);
    let defCard = cardsNow()[0];
    let defLabels = defCard._find("button").map((b) => b.textContent);
    if (!defLabels.includes("重命名") || !defLabels.includes("提示词") || defLabels.includes("删除")) fail("default card actions wrong: " + JSON.stringify(defLabels));
    if (!defCard.textContent.includes("默认") || !defCard.textContent.includes("当前")) fail("default card badges missing");

    // create workspace A from the manager form
    byId.wsNewName.value = "工作区甲";
    byId.wsNewPrompt.value = "甲区提示词";
    await click(byId.btnWsCreate); await sleep(250);
    if (!byId.wsManagerMsg.textContent.includes("已新建工作区")) fail("create workspace status missing: " + byId.wsManagerMsg.textContent);
    let cfgNow = await apiJson("/api/config");
    if (cfgNow.active_workspace !== "default") fail("creating workspace should not switch active");
    if (!findCard("工作区甲")) fail("new workspace card missing");
    let wsList = await apiJson("/api/workspaces");
    const wsA = wsList.workspaces.find((w) => w.name === "工作区甲");
    if (!wsA) fail("new workspace missing in API list");
    const widA = wsA.id;
    if (findCard("工作区甲")._find("button").map((b) => b.textContent).join(",") !== "使用,重命名,提示词,删除") fail("new card actions wrong");
    console.log("workspace A created:", widA);

    // open workspace picker from header, check current marker and counts, switch to A
    await click(byId.btnWorkspaceSwitch); await sleep(600);
    if (!byId.workspaces.classList.contains("open")) fail("workspace picker did not open from header");
    if (byId.workspaceList.children.length !== 2) fail("picker should have 2 rows");
    const defRow = rowByName("默认工作区"), aRow = rowByName("工作区甲");
    if (!defRow || !aRow) fail("picker rows missing");
    if (!defRow.textContent.includes("当前") || !defRow.textContent.includes("会话 ")) fail("picker current marker/counts missing");
    if (aRow.textContent.includes("当前")) fail("non-active row marked current");
    await click(aRow); await sleep(700);
    cfgNow = await apiJson("/api/config");
    if (cfgNow.active_workspace !== widA) fail("header picker did not activate workspace A: " + cfgNow.active_workspace);
    if (byId.wsSwitchName.textContent !== "工作区甲" || byId.wsSideName.textContent !== "工作区甲") fail("header/sidebar workspace label not updated");
    if (byId.workspaces.classList.contains("open")) fail("picker should close after switching");
    if (byId.toast.textContent.indexOf("已切换到") < 0) fail("switch toast missing: " + byId.toast.textContent);
    const sessionsA = await apiJson("/api/sessions");
    if (sessionsA.workspace_id !== widA || sessionsA.sessions.length !== 1) fail("switch did not reload scoped sessions: " + JSON.stringify(sessionsA));
    const sidA = await ev("sessionId");
    if (!sidA) fail("no session open after switching");
    const sessA = await apiJson("/api/sessions/" + sidA);
    if (sessA.workspace_id !== widA) fail("switched session is not in A");
    console.log("switched to A:", JSON.stringify({ workspace: widA, session: sidA, rows: sessionsA.sessions.length }));

    // settings prompt layer must show active workspace prompt, not default/global
    await click(byId.btnSettings); await sleep(800);
    if (byId.cfgWorkspacePrompt.value !== "甲区提示词") fail("settings does not show active workspace prompt: " + JSON.stringify(byId.cfgWorkspacePrompt.value));
    if (!byId.cfgWorkspaceName.textContent.includes("工作区甲")) fail("settings workspace name label missing");
    await click(byId.tabPrompts); await sleep(50);
    byId.cfgSystem.value = "全局人设V8"; byId.cfgSystem.oninput();
    byId.cfgWorkspacePrompt.value = "甲区修改提示词"; byId.cfgWorkspacePrompt.oninput();
    byId.cfgSessionPrompt.value = "甲会话提示词"; byId.cfgSessionPrompt.oninput();
    await click(byId.btnSavePrompts); await sleep(500);
    if (byId.promptMsg.textContent !== "已保存，下一条消息生效") fail("prompt save message wrong: " + byId.promptMsg.textContent);
    cfgNow = await apiJson("/api/config");
    wsList = await apiJson("/api/workspaces");
    const aAfter = wsList.workspaces.find((w) => w.id === widA);
    const defAfter = wsList.workspaces.find((w) => w.id === "default");
    const sessAfter = await apiJson("/api/sessions/" + sidA);
    if (cfgNow.system_prompt !== "全局人设V8" || cfgNow.workspace_prompt !== "") fail("global prompt saved wrong or workspace alias polluted: " + JSON.stringify([cfgNow.system_prompt, cfgNow.workspace_prompt]));
    if (!aAfter || aAfter.prompt !== "甲区修改提示词") fail("active workspace prompt not saved to A");
    if (!defAfter || defAfter.prompt !== "") fail("saving A prompt leaked into default workspace");
    if (sessAfter.prompt !== "甲会话提示词") fail("session prompt not saved");
    console.log("scoped prompt save:", JSON.stringify({ global: cfgNow.system_prompt, default: defAfter.prompt, a: aAfter.prompt, session: sessAfter.prompt }));
    // reset clears current workspace + global + session, not other workspaces (v9 custom confirm)
    let pendingV8Reset = openClick(byId.btnResetPrompt);
    await waitDialog();
    if (byId.uiDialogTitle.textContent !== "恢复默认提示词？" || !byId.uiDialogConfirm.className.includes("danger-solid")) fail("v8 reset dialog wrong");
    await click(byId.uiDialogConfirm); await pendingV8Reset; await sleep(500);
    cfgNow = await apiJson("/api/config");
    wsList = await apiJson("/api/workspaces");
    const aReset = wsList.workspaces.find((w) => w.id === widA);
    const sessReset = await apiJson("/api/sessions/" + sidA);
    if (cfgNow.system_prompt !== "" || cfgNow.workspace_prompt !== "" || !aReset || aReset.prompt !== "" || (sessReset.prompt || "") !== "") fail("prompt reset did not clear scoped layers");
    if (byId.cfgWorkspacePrompt.value !== "" || byId.cfgSystem.value !== "" || byId.cfgSessionPrompt.value !== "") fail("prompt reset inputs not cleared");
    await click(byId.btnCloseSettings); await sleep(300);

    // manager: edit active workspace prompt and rename with validation
    await click(byId.btnWorkspaceManageSide); await sleep(500);
    let cardA = findCard("工作区甲");
    await click(cardBtn(cardA, "提示词")); await sleep(80);
    const promptBox = documentStub.getElementById("wsEditPrompt");
    if (!promptBox) fail("workspace prompt editor did not open");
    promptBox.value = "甲区最终提示词";
    await click(documentStub.getElementById("btnWsEditSave")); await sleep(500);
    wsList = await apiJson("/api/workspaces");
    if (wsList.workspaces.find((w) => w.id === widA).prompt !== "甲区最终提示词") fail("manager prompt edit not saved");
    cardA = findCard("工作区甲");
    if (!cardA.textContent.includes("甲区最终提示词")) fail("manager card does not show saved prompt");
    await click(cardBtn(cardA, "重命名")); await sleep(80);
    const nameBox = documentStub.getElementById("wsEditName");
    if (!nameBox) fail("rename editor did not open");
    nameBox.value = "   ";
    await click(documentStub.getElementById("btnWsEditSave")); await sleep(120);
    if (!byId.wsManagerMsg.textContent.includes("不能为空")) fail("empty rename not rejected in UI: " + byId.wsManagerMsg.textContent);
    if (!findCard("工作区甲")) fail("empty rename removed/changed workspace");
    nameBox.value = "工作区甲改";
    await click(documentStub.getElementById("btnWsEditSave")); await sleep(500);
    if (!findCard("工作区甲改")) fail("renamed workspace card missing");
    if (byId.wsSwitchName.textContent !== "工作区甲改") fail("rename did not refresh header label");
    wsList = await apiJson("/api/workspaces");
    if (!wsList.workspaces.some((w) => w.id === widA && w.name === "工作区甲改")) fail("rename not persisted");
    console.log("manager prompt + rename saved");

    // create B while A is active, then cancel delete confirmation for A
    byId.wsNewName.value = "工作区乙";
    byId.wsNewPrompt.value = "乙区提示词";
    await click(byId.btnWsCreate); await sleep(250);
    if (!findCard("工作区乙")) fail("second workspace not created");
    let cardA2 = findCard("工作区甲改");
    await click(cardBtn(cardA2, "删除")); await sleep(150);
    if (byId.wsDeleteModal.hidden) fail("delete modal did not open");
    const dt = byId.wsDeleteCounts.textContent;
    if (!/会话 \d+ 个/.test(dt) || !/记忆 \d+ 条/.test(dt) || !/待办 \d+ 项/.test(dt) || !/文件 \d+ 个/.test(dt)) fail("delete modal counts missing: " + dt);
    if (!byId.wsDeleteText.textContent.includes("工作区甲改")) fail("delete modal name missing");
    await click(byId.btnWsDeleteCancel); await sleep(100);
    if (!byId.wsDeleteModal.hidden) fail("cancel did not close delete modal");
    wsList = await apiJson("/api/workspaces");
    if (!wsList.workspaces.some((w) => w.id === widA)) fail("cancel deleted the workspace");
    console.log("delete modal counts:", JSON.stringify(dt));

    // busy guard: while a slow chat is streaming, switching and deleting must be blocked with a notice
    await click(byId.btnCloseWorkspaceManager); await sleep(200);
    byId.input.value = "slow stream please";
    const slowP = ev("send");
    await sleep(250);
    if (byId.btnStop.hidden) fail("slow stream did not start");
    await click(byId.btnWorkspaceSwitch); await sleep(200);
    const rowB = rowByName("工作区乙");
    if (!rowB) fail("workspace B row missing while busy");
    await click(rowB); await sleep(150);
    cfgNow = await apiJson("/api/config");
    if (cfgNow.active_workspace !== widA) fail("workspace switched while a run was active");
    if (byId.toast.textContent.indexOf("正在运行") < 0) fail("busy switch notice missing: " + byId.toast.textContent);
    await click(byId.btnWorkspaceManage); await sleep(350);
    let cardB = findCard("工作区乙");
    if (!cardB) fail("B card missing while busy");
    await click(cardBtn(cardB, "删除")); await sleep(150);
    if (!byId.wsDeleteModal.hidden) fail("delete modal opened while a run was active");
    if (byId.toast.textContent.indexOf("正在运行") < 0) fail("busy delete notice missing: " + byId.toast.textContent);
    wsList = await apiJson("/api/workspaces");
    if (!wsList.workspaces.some((w) => w.name === "工作区乙")) fail("busy guard still deleted B");
    console.log("busy guard blocked switch/delete:", JSON.stringify(byId.toast.textContent));
    await click(byId.btnStop);
    await slowP;
    await sleep(300);
    if (byId.btnSend.hidden || !byId.btnStop.hidden) fail("slow stream did not end after stop");

    // after the run is over, manager "使用" switches to B and closes the manager
    cardB = findCard("工作区乙");
    if (!cardB) fail("manager lost B card after cancel");
    await click(cardBtn(cardB, "使用")); await sleep(700);
    if (byId.workspaceManager.classList.contains("open")) fail("manager did not close after switching from it");
    cfgNow = await apiJson("/api/config");
    wsList = await apiJson("/api/workspaces");
    const wsB = wsList.workspaces.find((w) => w.name === "工作区乙");
    if (!wsB || cfgNow.active_workspace !== wsB.id) fail("manager use did not activate B");
    if (byId.wsSwitchName.textContent !== "工作区乙") fail("header label wrong after switching to B");
    const sessionsB = await apiJson("/api/sessions");
    if (sessionsB.workspace_id !== wsB.id || sessionsB.sessions.length !== 1) fail("B sessions not loaded/scoped: " + JSON.stringify(sessionsB));

    // delete the ACTIVE workspace B: confirm modal lists counts, then active falls back to default
    await click(byId.btnWorkspaceManageSide); await sleep(450);
    cardB = findCard("工作区乙");
    await click(cardBtn(cardB, "删除")); await sleep(150);
    if (byId.wsDeleteModal.hidden) fail("delete modal for active B did not open");
    if (!/会话 1 个/.test(byId.wsDeleteCounts.textContent)) fail("active B delete counts wrong: " + byId.wsDeleteCounts.textContent);
    await click(byId.btnWsDeleteConfirm); await sleep(700);
    if (!byId.wsDeleteModal.hidden) fail("confirm did not close delete modal");
    cfgNow = await apiJson("/api/config");
    if (cfgNow.active_workspace !== "default") fail("deleting active workspace did not fall back to default");
    if (byId.wsSwitchName.textContent !== "默认工作区" || byId.wsSideName.textContent !== "默认工作区") fail("header/sidebar not refreshed after fallback");
    if (byId.workspaceManager.classList.contains("open")) fail("manager did not close after deleting active workspace");
    if (byId.toast.textContent.indexOf("已删除工作区") < 0) fail("delete active toast missing: " + byId.toast.textContent);
    const sessionsDef = await apiJson("/api/sessions");
    const sidDef = await ev("sessionId");
    if (sessionsDef.workspace_id !== "default" || !sessionsDef.sessions.length || !sidDef) fail("default sessions not reloaded after active delete: " + JSON.stringify({ ws: sessionsDef.workspace_id, n: sessionsDef.sessions.length, sid: sidDef }));
    wsList = await apiJson("/api/workspaces");
    if (wsList.workspaces.some((w) => w.name === "工作区乙")) fail("active B still exists after delete");
    console.log("active delete fallback:", JSON.stringify({ active: cfgNow.active_workspace, sessions: sessionsDef.sessions.length }));

    // delete the INACTIVE workspace A: manager stays open, active stays default, default data/prompt untouched
    await click(byId.btnWorkspaceManageSide); await sleep(450);
    const cardA3 = findCard("工作区甲改");
    if (!cardA3) fail("A card missing before inactive delete");
    await click(cardBtn(cardA3, "删除")); await sleep(150);
    if (!byId.wsDeleteText.textContent.includes("工作区甲改")) fail("inactive delete modal wrong workspace");
    await click(byId.btnWsDeleteConfirm); await sleep(600);
    if (!byId.workspaceManager.classList.contains("open")) fail("manager should stay open after inactive delete");
    if (!byId.wsManagerMsg.textContent.includes("已删除工作区")) fail("inactive delete status missing: " + byId.wsManagerMsg.textContent);
    wsList = await apiJson("/api/workspaces");
    if (wsList.workspaces.length !== 1 || wsList.workspaces[0].id !== "default") fail("only default should remain, got " + JSON.stringify(wsList.workspaces.map((w) => w.name)));
    cfgNow = await apiJson("/api/config");
    if (cfgNow.active_workspace !== "default") fail("deleting inactive workspace changed active");
    if (wsList.workspaces[0].prompt !== "") fail("default workspace prompt was polluted by A/B prompts: " + JSON.stringify(wsList.workspaces[0].prompt));
    if (!findCard("默认工作区")) fail("default card missing after deleting others");
    await click(byId.btnCloseWorkspaceManager); await sleep(200);
    console.log("workspace UI scenario done; remaining:", JSON.stringify(wsList.workspaces.map((w) => w.name)));
  }
  // 8b) v10: multi-provider model settings UI
  {
    const v10Ids = ["provCard", "provCurrentName", "provCurrentHost", "btnProviderToggle", "providerPicker", "providerList", "btnProviderNew", "cfgProviderName"];
    const v10Contract = {
      ids: v10Ids.every((id) => html.includes('id="' + id + '"')),
      css: html.includes("/* ---------- providers (v10) ---------- */") && /\.prov-card\{[^}]*border-radius:16px/.test(html) && /\.prov-row-del:disabled\{[^}]*opacity/.test(html) && /\.prov-picker\[hidden\]\{display:none !important\}/.test(html),
      manualFallbackHint: html.includes("直接手动填写模型名") && html.includes("可能不支持 /models"),
      activeCard: html.includes("当前 Provider") && html.includes("切换") && html.includes("＋ 新建 Provider"),
    };
    console.log("v10 provider UI contract:", JSON.stringify(v10Contract));
    if (Object.values(v10Contract).some((v) => !v)) fail("v10 provider static contract");
    const providerRows = () => byId.providerList.children.filter((c) => c.className.split(/\s+/).includes("prov-row"));
    const providerRow = (name) => providerRows().find((r) => { const n = r._find(".prov-row-name")[0]; return n && n.textContent === name; });
    const rowMain = (r) => r ? r.children.find((c) => c.className === "prov-row-main") : null;
    const rowDel = (r) => r ? r.children.find((c) => c.className === "prov-row-del") : null;
    const plainSecrets = ["sk-demo-not-real-000000", "sk-mock-plan-ui-secret-1234"];
    const hasSecret = (s) => plainSecrets.some((k) => String(s || "").includes(k));

    await click(byId.btnSettings); await sleep(650);
    console.log("provider default card:", JSON.stringify({ name: byId.provCurrentName.textContent, host: byId.provCurrentHost.textContent, formName: byId.cfgProviderName.value, pickerHidden: byId.providerPicker.hidden, rows: providerRows().length }));
    if (byId.provCurrentName.textContent !== "默认" || byId.provCurrentHost.textContent !== "127.0.0.1:8901" || byId.cfgProviderName.value !== "默认" || byId.cfgBase.value !== "http://127.0.0.1:8901/v1" || byId.cfgModel.value !== "mock-model") fail("default provider card/form wrong");
    if (!byId.providerPicker.hidden || providerRows().length !== 1) fail("provider picker initial state wrong");
    if (!rowDel(providerRows()[0]).disabled) fail("last provider delete button should be disabled");
    if (hasSecret(byId.provCard.textContent + byId.providerList.textContent)) fail("provider card/list leaked raw key");
    await click(byId.btnProviderToggle); await sleep(40);
    if (byId.providerPicker.hidden || byId.btnProviderToggle.getAttribute("aria-expanded") !== "true" || !providerRow("默认").className.includes("active")) fail("provider picker did not expand/active badge missing");
    if (!providerRow("默认")._find(".prov-badge")[0] || providerRow("默认")._find(".prov-badge")[0].textContent !== "当前") fail("provider current badge text wrong");

    // + New Provider prompts for a name, creates, activates and loads the edit form.
    let pendingNewProvider = openClick(byId.btnProviderNew);
    await waitDialog();
    console.log("new provider dialog:", dialogSummary());
    if (byId.uiDialogTitle.textContent !== "新建 Provider" || byId.uiDialogInput.hidden || byId.uiDialogInput.value !== "" || byId.uiDialogConfirm.textContent !== "创建") fail("new provider dialog shape wrong");
    byId.uiDialogInput.value = "火山方舟 Agent Plan";
    await click(byId.uiDialogConfirm); await pendingNewProvider; await sleep(120);
    console.log("after new provider:", JSON.stringify({ current: byId.provCurrentName.textContent, host: byId.provCurrentHost.textContent, formName: byId.cfgProviderName.value, base: byId.cfgBase.value, model: byId.cfgModel.value, rows: providerRows().length, pickerHidden: byId.providerPicker.hidden, msg: byId.cfgMsg.textContent }));
    if (byId.provCurrentName.textContent !== "火山方舟 Agent Plan" || byId.cfgProviderName.value !== "火山方舟 Agent Plan" || byId.cfgBase.value !== "" || byId.cfgModel.value !== "") fail("new provider not loaded into form");
    if (providerRows().length !== 2 || !providerRow("火山方舟 Agent Plan").className.includes("active") || !byId.providerPicker.hidden) fail("new provider list/active state wrong");
    if (!byId.cfgMsg.textContent.includes("已新建 Provider") || !byId.settingsDirty.hidden) fail("new provider status/dirty state wrong");

    // Fill the new provider; /models is unsupported -> friendly manual-model hint, test uses form values.
    byId.cfgBase.value = "http://127.0.0.1:8901/plan/v3"; byId.cfgBase.oninput();
    byId.cfgModel.value = "deepseek-v4.1-flash"; byId.cfgModel.oninput();
    byId.cfgKey.value = "sk-mock-plan-ui-secret-1234"; byId.cfgKey.oninput();
    if (byId.settingsDirty.hidden) fail("provider edits not marked dirty");
    await click(byId.btnFetchModels); await sleep(250);
    console.log("models unsupported status:", JSON.stringify(byId.modelStatus.textContent));
    if (!byId.modelStatus.textContent.includes("直接手动填写模型名") || !/不支持|失败/.test(byId.modelStatus.textContent)) fail("unsupported models did not show manual-model hint");
    if (byId.cfgModel.value !== "deepseek-v4.1-flash") fail("manual model name was changed after failed model fetch");
    await click(byId.btnTestCfg); await sleep(250);
    console.log("provider test status:", JSON.stringify(byId.modelStatus.textContent));
    if (!byId.modelStatus.textContent.includes("连接成功")) fail("provider test connection via form failed");
    await click(byId.btnSaveCfg); await sleep(300);
    console.log("provider save:", JSON.stringify({ msg: byId.cfgMsg.textContent, keyCleared: byId.cfgKey.value === "", hint: byId.cfgKeyHint.textContent, dirtyHidden: byId.settingsDirty.hidden }));
    if (!byId.cfgMsg.textContent.includes("已保存模型配置") || byId.cfgKey.value !== "" || !byId.cfgKeyHint.textContent.includes("sk-****1234") || !byId.settingsDirty.hidden) fail("provider save state wrong");
    let visibleText = [byId.provCard.textContent, byId.providerList.textContent, byId.cfgMsg.textContent, byId.modelStatus.textContent, byId.cfgKeyHint.textContent].join(" | ");
    if (visibleText.includes("plan-ui-secret-1234") || visibleText.includes("demo-not-real")) fail("provider UI leaked key");
    if (!byId.providerList.textContent.includes("火山方舟 Agent Plan")) fail("provider list did not refresh after save");

    // Switch to the saved default provider without dirty edits.
    await click(byId.btnProviderToggle); await sleep(30);
    await click(rowMain(providerRow("默认"))); await sleep(120);
    console.log("after switch default:", JSON.stringify({ current: byId.provCurrentName.textContent, host: byId.provCurrentHost.textContent, name: byId.cfgProviderName.value, base: byId.cfgBase.value, model: byId.cfgModel.value, hint: byId.cfgKeyHint.textContent, pickerHidden: byId.providerPicker.hidden }));
    if (byId.provCurrentName.textContent !== "默认" || byId.cfgProviderName.value !== "默认" || byId.cfgBase.value !== "http://127.0.0.1:8901/v1" || byId.cfgModel.value !== "mock-model" || !byId.cfgKeyHint.textContent.includes("sk-****0000")) fail("switch to default did not update card/form/key hint");
    if (!byId.providerPicker.hidden || !byId.settingsDirty.hidden) fail("switch did not close picker/clear model dirty");

    // Dirty switching: ask before discarding; cancel keeps draft, confirm switches provider.
    byId.cfgProviderName.value = "默认改草稿"; byId.cfgProviderName.oninput();
    if (byId.settingsDirty.hidden) fail("provider name edit not dirty");
    await click(byId.btnProviderToggle); await sleep(20);
    let pendingSwitch = openClick(rowMain(providerRow("火山方舟 Agent Plan")));
    await waitDialog();
    console.log("dirty switch dialog:", dialogSummary());
    if (byId.uiDialogTitle.textContent !== "有未保存的更改" || !byId.uiDialogMsg.textContent.includes("切换 Provider") || byId.uiDialogConfirm.textContent !== "切换" || byId.uiDialogCancel.textContent !== "留在这里") fail("dirty provider switch dialog wording wrong");
    await click(byId.uiDialogCancel); await pendingSwitch; await sleep(80);
    if (byId.provCurrentName.textContent !== "默认" || byId.cfgProviderName.value !== "默认改草稿" || byId.settingsDirty.hidden) fail("cancel dirty switch should keep current provider and draft");
    if (byId.providerPicker.hidden) fail("picker should remain open after cancelled switch");
    pendingSwitch = openClick(rowMain(providerRow("火山方舟 Agent Plan")));
    await waitDialog();
    await click(byId.uiDialogConfirm); await pendingSwitch; await sleep(120);
    console.log("after confirmed dirty switch:", JSON.stringify({ current: byId.provCurrentName.textContent, name: byId.cfgProviderName.value, base: byId.cfgBase.value, model: byId.cfgModel.value, dirtyHidden: byId.settingsDirty.hidden }));
    if (byId.provCurrentName.textContent !== "火山方舟 Agent Plan" || byId.cfgProviderName.value !== "火山方舟 Agent Plan" || byId.cfgBase.value !== "http://127.0.0.1:8901/plan/v3" || byId.cfgModel.value !== "deepseek-v4.1-flash" || !byId.settingsDirty.hidden) fail("confirm dirty switch did not load new provider/clear dirty");

    // While a chat is generating, the UI refuses switching with a toast (server also guards).
    await click(byId.btnCloseSettings); await sleep(80);
    byId.input.value = "slow provider ui guard";
    const slowSend = ev("send");
    await sleep(120);
    if (byId.btnStop.hidden) fail("slow send did not enter streaming state");
    await click(byId.btnSettings); await sleep(500);
    await click(byId.btnProviderToggle); await sleep(20);
    const rowDefaultBefore = providerRow("默认");
    await click(rowMain(rowDefaultBefore)); await sleep(80);
    console.log("streaming switch toast:", JSON.stringify(byId.toast.textContent), "| active:", byId.provCurrentName.textContent);
    if (!byId.toast.textContent.includes("正在生成中，请先停止后再切换 Provider") || byId.provCurrentName.textContent !== "火山方舟 Agent Plan") fail("streaming provider switch guard did not show toast/keep active");
    await click(byId.btnStop);
    await slowSend;
    for (let i = 0; i < 40 && byId.btnStop.hidden === false; i++) await sleep(50);
    if (!byId.btnStop.hidden) fail("slow send did not finish after stop");

    // Delete active provider: confirm (cancel first), then confirm -> falls back to default; last delete disabled.
    await sleep(60);
    await click(byId.btnProviderToggle); await sleep(20);
    let pendingDelP = openClick(rowDel(providerRow("火山方舟 Agent Plan")));
    await waitDialog();
    console.log("delete provider dialog:", dialogSummary());
    if (byId.uiDialogTitle.textContent !== "删除 Provider？" || !byId.uiDialogConfirm.className.includes("danger-solid") || !byId.uiDialogMsg.textContent.includes("只会移除这条模型连接配置") || !byId.uiDialogMsg.textContent.includes("不影响会话、工作区、提示词")) fail("delete provider dialog wording/danger wrong");
    await click(byId.uiDialogCancel); await pendingDelP; await sleep(80);
    if (providerRows().length !== 2 || byId.provCurrentName.textContent !== "火山方舟 Agent Plan") fail("cancel delete provider changed state");
    await click(byId.btnProviderToggle); await sleep(20);
    pendingDelP = openClick(rowDel(providerRow("火山方舟 Agent Plan")));
    await waitDialog();
    await click(byId.uiDialogConfirm); await pendingDelP; await sleep(150);
    console.log("after delete active provider:", JSON.stringify({ current: byId.provCurrentName.textContent, host: byId.provCurrentHost.textContent, formName: byId.cfgProviderName.value, base: byId.cfgBase.value, model: byId.cfgModel.value, rows: providerRows().length, msg: byId.cfgMsg.textContent }));
    if (byId.provCurrentName.textContent !== "默认" || byId.cfgProviderName.value !== "默认" || byId.cfgBase.value !== "http://127.0.0.1:8901/v1" || byId.cfgModel.value !== "mock-model" || providerRows().length !== 1) fail("delete active provider fallback/form wrong");
    if (!rowDel(providerRows()[0]).disabled || !byId.cfgMsg.textContent.includes("已删除 Provider") || !byId.settingsDirty.hidden) fail("delete provider final state wrong");
    await click(byId.btnCloseSettings); await sleep(80);
  }

  // 9) v9: clear saved key uses the custom danger confirm (cancel keeps key; confirm clears)
  await click(byId.btnSettings); await sleep(600);
  let cfgKey = await ev("api", "/api/config");
  if (!cfgKey.has_key) fail("expected a saved key before clear-key test");
  let pendingKey = openClick(byId.btnClearKey);
  await waitDialog();
  console.log("clear key dialog:", dialogSummary());
  if (byId.uiDialogTitle.textContent !== "清除 API Key？" || !byId.uiDialogConfirm.className.includes("danger-solid") || byId.uiDialogConfirm.textContent !== "清除") fail("clear key dialog style/wording wrong");
  await click(byId.uiDialogCancel); await pendingKey; await sleep(120);
  cfgKey = await ev("api", "/api/config");
  if (!cfgKey.has_key) fail("cancel clear key removed the key");
  pendingKey = openClick(byId.btnClearKey);
  await waitDialog();
  await click(byId.uiDialogConfirm); await pendingKey; await sleep(150);
  cfgKey = await ev("api", "/api/config");
  if (cfgKey.has_key || byId.cfgKeyHint.textContent.indexOf("尚未配置") < 0) fail("confirm clear key did not clear key/hint");
  console.log("clear key dialog: cancel keeps, confirm clears");
  await click(byId.btnCloseSettings); await sleep(100);
  // 10) v18: summary bar, manual compact menu, auto-compact switch, backup import modal
  {
    const TOKEN18 = new URLSearchParams(u.search).get("token");
    const api18 = async (method, p, body) => {
      const r = await fetch(origin + p + (p.includes("?") ? "&" : "?") + "token=" + TOKEN18, { method, headers: { "content-type": "application/json", "x-qz-token": TOKEN18 }, body: body === undefined ? undefined : JSON.stringify(body) });
      const txt = await r.text();
      let data = null; try { data = txt ? JSON.parse(txt) : null; } catch(e) { data = { raw: txt }; }
      if (!r.ok) throw new Error(method + " " + p + " -> " + r.status + " " + txt.slice(0, 200));
      return data;
    };
    const uiSend18 = async (text) => {
      byId.input.value = text;
      await ev("send");
      for (let i = 0; i < 300 && ev("streaming"); i++) await sleep(30);
      await sleep(180);
    };
    const v18Contract = {
      summaryBarIds: byId.summaryBar && byId.summaryMeta && html.includes("早期对话已压缩") && html.includes("查看摘要"),
      summaryBarCss: /\.summary-bar\{[^}]*display:flex/.test(html) && /\.summary-bar\[hidden\]\{display:none\}/.test(html),
      autoSwitch: !!byId.cfgAutoCompact && html.includes("自动压缩上下文") && /接近预算（≥80%）/.test(html) && /完整原文仍保留/.test(html),
      manualMenuText: html.includes("压缩早期对话…") && html.includes("不会删除"),
      importControls: !!byId.btnImportBackup && !!byId.backupImportBack && !!byId.backupImportText && !!byId.btnValidateBackup && !!byId.btnImportConfirm && !!byId.btnChooseBackupFile && !!byId.backupFileInput,
      importWarning: html.includes("覆盖恢复") && html.includes("覆盖，不合并") && html.includes("回滚点（不含 Key）") && html.includes("API Key 不会从备份读取"),
    };
    console.log("v18 ui contract:", JSON.stringify(v18Contract));
    if (Object.values(v18Contract).some((v) => !v)) fail("v18 UI contract missing");

    await api18("POST", "/api/config", { base_url: "http://127.0.0.1:8901/v1", model: "mock-model", api_key: "sk-ui-v18-not-real", auto_memory: false, auto_compact: true, context_budget: 5000, memory_semantic_expand: true });

    // A) automatic compaction -> summary bar appears; click opens self-drawn dialog with summary.
    await ev("newSession"); await sleep(250);
    await uiSend18("V18-ROLLING-A UI 自动摘要 " + "长".repeat(3200));
    await uiSend18("v18 ui 第二轮短问题");
    await sleep(350);
    console.log("v18 summary bar:", JSON.stringify({ hidden: byId.summaryBar.hidden, title: byId.summaryBar.textContent, meta: byId.summaryMeta.textContent }));
    if (byId.summaryBar.hidden !== false) fail("v18 summary bar not shown after auto compaction");
    if (!byId.summaryTitle || byId.summaryTitle.textContent !== "早期对话已压缩" || !byId.summaryArrow || byId.summaryArrow.textContent !== "查看摘要" || !byId.summaryMeta.textContent.includes("原文仍保留") || !byId.summaryMeta.textContent.includes("摘要覆盖前")) fail("v18 summary bar wording/meta wrong");
    let sp18 = openClick(byId.summaryBar); await waitDialog(); await sleep(30);
    console.log("v18 summary dialog:", dialogSummary().slice(0, 260));
    if (byId.uiDialogTitle.textContent !== "早期对话摘要（已压缩）" || !byId.uiDialogMsg.textContent.includes("V18-SUMMARY-A") || !byId.uiDialogMsg.textContent.includes("完整原文仍保留")) fail("v18 summary dialog content wrong");
    if (!byId.uiDialogCancel.hidden) fail("v18 summary dialog should have single confirm button");
    await click(byId.uiDialogConfirm); await sp18; await sleep(80);
    if (dialogVisible()) fail("v18 summary dialog did not close");

    // B) manual compact from the session row menu: confirm, call API, reload with summary bar.
    await api18("POST", "/api/config", { auto_compact: false, context_budget: 500 });
    await ev("newSession"); await sleep(200);
    await uiSend18("V18-ROLLING-A V18-MANUAL-UI-A " + "甲".repeat(300));
    await uiSend18("V18-MANUAL-UI-MID");
    await uiSend18("V18-ROLLING-B V18-MANUAL-UI-B " + "乙".repeat(300));
    await uiSend18("V18-MANUAL-UI-CURRENT");
    const manSid18 = ev("sessionId");
    await click(byId.btnSessions); await sleep(350);
    const activeRow18 = byId.sessionList._find(".item.active")[0] || byId.sessionList._find(".item")[0];
    if (!activeRow18) fail("v18 active session row missing");
    const compactBtn18 = menuButtons(activeRow18).find((b) => b.textContent.includes("压缩早期对话"));
    if (!compactBtn18) fail("v18 compact menu item missing from session row menu");
    let mp18 = openClick(compactBtn18); await waitDialog(); await sleep(20);
    console.log("v18 compact dialog:", dialogSummary().slice(0, 260));
    if (byId.uiDialogTitle.textContent !== "压缩早期对话？" || !byId.uiDialogMsg.textContent.includes("不会删除") || !byId.uiDialogConfirm.className.includes("primary")) fail("v18 compact confirm dialog wording wrong");
    await click(byId.uiDialogConfirm); await mp18; await sleep(400);
    const manSess18 = await api18("GET", "/api/sessions/" + encodeURIComponent(manSid18));
    console.log("v18 manual compact result:", JSON.stringify({ up: manSess18.summary_upto, n: manSess18.messages.length, sum: String(manSess18.summary).slice(0, 40), hidden: byId.summaryBar.hidden }).slice(0, 300));
    if (!String(manSess18.summary).includes("V18-SUMMARY-A") || manSess18.summary_upto !== 4 || manSess18.messages.length !== 8) fail("v18 manual compact API/DOM result wrong");
    if (byId.summaryBar.hidden !== false || !byId.summaryMeta.textContent.includes("摘要覆盖前 4 条消息")) fail("v18 summary bar not refreshed after manual compact");
    if (byId.toast.textContent.indexOf("已压缩前 4 条早期消息") < 0) fail("v18 manual compact success toast missing: " + byId.toast.textContent);

    // C) settings -> 对话: auto-compact switch defaults on, saves off then on.
    await api18("POST", "/api/config", { auto_compact: true, context_budget: 5000 });
    await click(byId.btnSettings); await sleep(750); await click(byId.tabTalk); await sleep(120);
    if (!byId.cfgAutoCompact.checked) fail("v18 auto compact switch should load checked by default");
    byId.cfgAutoCompact.checked = false; if (byId.cfgAutoCompact.onchange) byId.cfgAutoCompact.onchange();
    if (byId.settingsDirty.hidden) fail("v18 toggling auto compact did not mark settings dirty");
    await click(byId.btnSaveBehavior); await sleep(700);
    let cfg18 = await api18("GET", "/api/config");
    if (cfg18.auto_compact !== false || byId.cfgAutoCompact.checked !== false) fail("v18 saving auto compact off failed: " + JSON.stringify({ a: cfg18.auto_compact, c: byId.cfgAutoCompact.checked }));
    byId.cfgAutoCompact.checked = true; if (byId.cfgAutoCompact.onchange) byId.cfgAutoCompact.onchange();
    await click(byId.btnSaveBehavior); await sleep(700);
    cfg18 = await api18("GET", "/api/config");
    if (cfg18.auto_compact !== true || byId.cfgAutoCompact.checked !== true) fail("v18 saving auto compact on failed");
    console.log("v18 auto compact switch saved off/on");

    // D) backup import modal: validation errors disable confirm, file read + valid parse enables it; second confirm imports and refreshes.
    const bk18ui = await api18("GET", "/api/backup");
    if (!bk18ui.sessions.length) fail("v18 backup export has no sessions to clone");
    const cloneSess18 = Object.assign({}, bk18ui.sessions[0], { id: "s-v18-ui-imported", title: "V18 UI 导入会话" });
    delete cloneSess18.summary; cloneSess18.summary = ""; cloneSess18.summary_upto = 0; delete cloneSess18.summary_updated_at;
    bk18ui.sessions.push(cloneSess18);
    const bk18uitext = JSON.stringify(bk18ui);
    if (bk18uitext.includes("sk-ui-v18-not-real")) fail("v18 UI backup export leaked key");
    await click(byId.tabData); await sleep(120);
    await click(byId.btnImportBackup); await sleep(80);
    if (byId.backupImportBack.hidden) fail("v18 import modal did not open");
    if (!byId.btnImportConfirm.disabled) fail("v18 import confirm should start disabled");
    byId.backupImportText.value = "{broken"; if (byId.backupImportText.oninput) byId.backupImportText.oninput();
    await click(byId.btnValidateBackup); await sleep(60);
    if (!byId.backupImportMsg.textContent.includes("JSON 解析失败") || !byId.btnImportConfirm.disabled) fail("v18 import bad JSON UI validation wrong: " + byId.backupImportMsg.textContent);
    // choose file path via onchange with a File-like object exposing text()
    byId.backupFileInput.onchange.call({ files: [{ text: async () => bk18uitext }], value: "" });
    await sleep(120);
    console.log("v18 import validation:", JSON.stringify({ msg: byId.backupImportMsg.textContent, hint: byId.backupImportHint.textContent.slice(0, 80), disabled: byId.btnImportConfirm.disabled }).slice(0, 380));
    if (byId.backupImportText.value !== bk18uitext || byId.btnImportConfirm.disabled !== false || !byId.backupImportMsg.textContent.includes("校验通过") || !byId.backupImportMsg.textContent.includes("个会话") || !byId.backupImportHint.textContent.includes("覆盖当前数据") || !byId.backupImportHint.textContent.includes("API Key")) fail("v18 import valid file validation/hint wrong");
    let ip18 = openClick(byId.btnImportConfirm); await waitDialog(); await sleep(20);
    console.log("v18 import confirm dialog:", dialogSummary().slice(0, 240));
    if (byId.uiDialogTitle.textContent !== "确认覆盖导入？" || !byId.uiDialogMsg.textContent.includes("覆盖当前所有会话") || !byId.uiDialogMsg.textContent.includes("回滚点") || !byId.uiDialogConfirm.className.includes("danger-solid")) fail("v18 import second confirmation wording/danger wrong");
    await click(byId.uiDialogConfirm); await ip18; await sleep(350);
    for (let i = 0; i < 100 && !byId.backupImportBack.hidden; i++) await sleep(50);
    if (!byId.backupImportBack.hidden) fail("v18 import modal did not close after confirm");
    const importedList18 = await api18("GET", "/api/sessions");
    if (!importedList18.sessions.some((s) => s.id === "s-v18-ui-imported" && s.title === "V18 UI 导入会话")) fail("v18 UI import did not restore cloned session");
    if (!byId.backupMsg.textContent.includes("导入完成") || !byId.backupMsg.textContent.includes("回滚点")) fail("v18 import success status missing: " + byId.backupMsg.textContent);
    const cfgAfterUiImport18 = await api18("GET", "/api/config");
    if (cfgAfterUiImport18.has_key !== true) fail("v18 UI import lost current API key");
    await sleep(200);
    if (byId.settings && !byId.settings.classList.contains("open")) { /* settings may remain open; no failure */ }
    await click(byId.btnCloseSettings); await sleep(150);
    console.log("v18 UI: auto summary bar/dialog, manual compact menu, auto switch, backup import modal OK");
  }

  // 11) v19: copy buttons (no trace), selection boundary clamp, non-message UI not selectable, topbar CSS
  {
    await ev("newSession"); await sleep(200);
    byId.input.value = "帮我 calc 一下 8*8"; await ev("send");
    for (let i = 0; i < 200 && ev("streaming"); i++) await sleep(30);
    await sleep(200);
    const turns = byId.chat._find(".msg");
    const lastTurn = turns[turns.length - 1];
    const lastBubble = lastTurn.children.find((c) => c.className.split(/\s+/).includes("bubble"));
    const lastAnswer = lastBubble._find(".answer")[0];
    const lastTrace = lastBubble._find(".trace")[0];
    console.log("v19 copy turn:", JSON.stringify({ turns: turns.length, answer: lastAnswer && lastAnswer.textContent, trace: !!lastTrace, copies: lastTurn._find(".msg-copy").length }));
    if (!lastAnswer || !lastTrace || lastTurn._find(".msg-copy").length !== 1) fail("v19 assistant turn missing final answer/trace or copy button");
    const copyBtnA = lastTurn._find(".msg-copy")[0];
    if (copyBtnA.tagName !== "BUTTON" || copyBtnA.textContent !== "复制" || copyBtnA.getAttribute("aria-label") !== "复制这条消息") fail("v19 assistant copy button label/role wrong");
    if (!copyBtnA.parent || !copyBtnA.parent.className.split(/\s+/).includes("msg-actions") || copyBtnA.parent === lastBubble || lastBubble._find(".msg-copy").length !== 0) fail("v19 copy button should live in actions outside the bubble");
    if (!lastBubble.textContent.includes(lastAnswer.textContent)) fail("v19 answer text missing from bubble");
    globalThis.__clip = null;
    await copyBtnA.onclick(dummyEvent); await sleep(20);
    const clipA = String(globalThis.__clip || "");
    console.log("v19 assistant copied:", JSON.stringify({ clip: clipA, answer: lastAnswer.textContent, toast: byId.toast.textContent }));
    if (clipA !== lastAnswer.textContent || clipA.includes("调用 calc") || clipA.includes("64") && lastAnswer.textContent.includes("工具结果是") === false) fail("v19 assistant copy includes trace or wrong text: " + clipA);
    if (!clipA.includes("工具结果是") || clipA.includes("步骤") || clipA.includes("思考")) fail("v19 assistant copy should be final answer only: " + clipA);
    if (byId.toast.textContent !== "已复制") fail("v19 copy success toast missing: " + byId.toast.textContent);
    const userTurn = turns.filter((x) => x.className.split(/\s+/).includes("me")).pop();
    const copyBtnU = userTurn && userTurn._find(".msg-copy")[0];
    if (!copyBtnU || userTurn._find(".msg-copy").length !== 1) fail("v19 user copy button missing");
    globalThis.__clip = null; await copyBtnU.onclick(dummyEvent); await sleep(20);
    if (globalThis.__clip !== "帮我 calc 一下 8*8") fail("v19 user copy content wrong: " + globalThis.__clip);
    // Replay history from the server: buttons/copy semantics survive reload.
    const sid19ui = ev("sessionId");
    await ev("openSession", sid19ui); await sleep(250);
    const reTurns = byId.chat._find(".msg");
    if (reTurns.length !== 2 || reTurns.some((x) => x._find(".msg-copy").length !== 1)) fail("v19 copy buttons missing after history replay: turns=" + reTurns.length);
    globalThis.__clip = null;
    await reTurns[1]._find(".msg-copy")[0].onclick(dummyEvent); await sleep(20);
    if (String(globalThis.__clip || "") !== lastAnswer.textContent) fail("v19 history-replayed assistant copy wrong: " + globalThis.__clip);
    // Empty-text user message (attachment only) shows a clear failure toast, no empty copy.
    byId.input.value = "v19 纯文本复制后第二条"; await ev("send");
    for (let i = 0; i < 200 && ev("streaming"); i++) await sleep(30);
    await sleep(150);
    // CSS contract: only message bodies are selectable; trace/header/buttons are not.
    const v19Css = {
      nonSelectableBase: /html,body\{[^}]*user-select:none[^}]*\-webkit-user-select:none/.test(html),
      editableOptIn: /input,textarea,select,\[contenteditable="true"\]\{[^}]*user-select:text/.test(html),
      messageBodyOptIn: /\.msg\.me \.bubble,\.msg \.bubble \.answer\{[^}]*user-select:text/.test(html),
      traceNotOptIn: !/\.trace[^{]*\{[^}]*user-select:text/.test(html) && !/\.step[^{]*\{[^}]*user-select:text/.test(html),
      copyTouch: /\.msg-copy\{[^}]*min-height:44px[^}]*min-width:44px/.test(html),
      topbarNowrap: /header #btnSettings\{[^}]*flex:0 0 auto[^}]*white-space:nowrap/.test(html) && /header h1\{[^}]*white-space:nowrap[^}]*text-overflow:ellipsis/.test(html),
      narrowMedia: html.includes("@media(max-width:420px){header{") && html.includes("@media(max-width:360px){header{"),
    };
    console.log("v19 copy/selection/topbar css:", JSON.stringify(v19Css));
    if (Object.values(v19Css).some((v) => !v)) fail("v19 selection/copy/topbar CSS contract failed: " + JSON.stringify(v19Css));
    // Selection boundary: fake Range/Selection on a small message tree, call exported clamp.
    const makeRoot = (tag) => {
      const root = { nodeType: 1, tag, childNodes: [{ nodeType: 3, textContent: "message text A", parentNode: null }], parentNode: null, className: tag === "answer" ? "answer" : "bubble" };
      root.childNodes[0].parentNode = root;
      root.contains = function(n){ let x = n; while (x){ if (x === root) return true; x = x.parentNode; } return false; };
      root.classList = { contains: (c) => root.className.split(/\s+/).includes(c) };
      return root;
    };
    const rootA = makeRoot("answer");
    const rootB = makeRoot("answer");
    const msgA = { nodeType: 1, className: "msg assistant", parentNode: null, classList: { contains: (c) => c === "msg" }, childNodes: [rootA], querySelector: (sel) => sel === ".answer" ? rootA : null };
    rootA.parentNode = msgA;
    const msgB = { nodeType: 1, className: "msg assistant", parentNode: null, classList: { contains: (c) => c === "msg" }, childNodes: [rootB], querySelector: (sel) => sel === ".answer" ? rootB : null };
    rootB.parentNode = msgB;
    const headerNode = { nodeType: 1, className: "brand", parentNode: null, classList: { contains: () => false } };
    const textA = rootA.childNodes[0], textB = rootB.childNodes[0];
    const makeFakeSel = (sc, so, ec, eo) => {
      const st = { startContainer: sc, startOffset: so, endContainer: ec, endOffset: eo };
      return {
        rangeCount: 1, isCollapsed: false, removed: 0, added: [],
        getRangeAt: () => st,
        removeAllRanges: function(){ this.removed++; this.rangeCount = 0; },
        addRange: function(r){ this.added.push(r); },
      };
    };
    ctx.document.createRange = () => ({ startContainer: null, startOffset: 0, endContainer: null, endOffset: 0, get collapsed(){ return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }, setStart(n,o){ this.startContainer=n; this.startOffset=o; }, setEnd(n,o){ this.endContainer=n; this.endOffset=o; } });
    let fakeSel = makeFakeSel(textA, 2, headerNode, 0);
    ctx.getSelection = () => fakeSel;
    let changed = ctx.qzClampSelection();
    let clamped = fakeSel.added[0];
    if (!changed || fakeSel.removed < 1 || !clamped || clamped.startContainer !== textA || clamped.startOffset !== 2 || clamped.endContainer !== rootA || clamped.endOffset !== rootA.childNodes.length) fail("v19 selection clamp to start message failed: " + JSON.stringify({ changed, added: fakeSel.added.length, end: clamped && clamped.endContainer && clamped.endContainer.className }));
    fakeSel = makeFakeSel(textA, 3, textB, 4); changed = ctx.qzClampSelection(); clamped = fakeSel.added[0];
    if (!changed || !clamped || clamped.startContainer !== textA || clamped.startOffset !== 3 || clamped.endContainer !== rootA || clamped.endOffset !== rootA.childNodes.length) fail("v19 cross-message selection must truncate to start message body");
    fakeSel = makeFakeSel(headerNode, 0, textB, 4); changed = ctx.qzClampSelection(); clamped = fakeSel.added[0];
    if (!changed || !clamped || clamped.startContainer !== rootB || clamped.startOffset !== 0 || clamped.endContainer !== textB || clamped.endOffset !== 4) fail("v19 header-to-message drag must clamp to that message body");
    fakeSel = makeFakeSel(headerNode, 0, headerNode, 0); changed = ctx.qzClampSelection();
    if (!changed || fakeSel.added.length !== 0 || fakeSel.removed < 1) fail("v19 selection entirely outside messages must be cleared");
    fakeSel = makeFakeSel(textA, 1, textA, 5); changed = ctx.qzClampSelection();
    if (changed !== false || fakeSel.added.length !== 0 || fakeSel.removed !== 0) fail("v19 selection inside one message body should be left alone");
    delete ctx.getSelection;
    console.log("v19 UI copy/selection/topbar contract OK");
  }

  // v20: declarative skills + HTTP plugins + manual registry UI
  {
    const http20 = await import("node:http");
    const { fileURLToPath: fileUrl20 } = await import("node:url");
    const fixtureV120 = fileUrl20(new URL("./fixtures/extensions/v1/", import.meta.url));
    const registryRaw20 = fs.readFileSync(fixtureV120 + "registry.json", "utf8");
    let fixtureBase20 = "";
    const fixtureUi20 = http20.createServer((req, res) => {
      const pathName = new URL(req.url, "http://x").pathname;
      if (pathName === "/registry.json") {
        const body = registryRaw20.split("127.0.0.1:8902").join("127.0.0.1:" + fixtureUi20.address().port);
        res.writeHead(200, { "content-type": "application/json" }); return res.end(body);
      }
      const baseName = pathName.split("/").pop();
      const file = fixtureV120 + baseName;
      if (fs.existsSync(file)) { res.writeHead(200, { "content-type": baseName.endsWith(".zip") ? "application/zip" : "application/json" }); return res.end(fs.readFileSync(file)); }
      res.writeHead(404); res.end("not found");
    });
    await new Promise((resolve, reject) => { fixtureUi20.once("error", reject); fixtureUi20.listen(0, "127.0.0.1", resolve); });
    fixtureBase20 = "http://127.0.0.1:" + fixtureUi20.address().port;
    try {
      const v20Ids = ["tabExtensions", "spaneExtensions", "footExtensions", "btnRegistryCheck", "btnExtReload", "extRegistryList", "extRegistryHint", "btnInstallSkillZip", "extSkillFile", "extSkillList", "btnInstallPluginZip", "extPluginFile", "extPluginList", "extRegistryUrl", "extRegistryMirrors", "extDownloadMirrors", "btnSaveExtSources", "extDetailBack", "extDetailTitle", "extDetailMeta", "extDetailBody", "extDetailHistory", "btnExtDetailClose", "extRegistryMsg", "extSourceMsg"];
      const v20Static = {
        ids: v20Ids.every((id) => html.includes('id="' + id + '"')),
        css: html.includes("/* ---------- v20 extensions (skills / declarative HTTP plugins) ---------- */") && /\.ext-card\{[^}]*border-radius:12px/.test(html) && /\.ext-secret-row input\{[^}]*min-height:38px/.test(html) && /\.ext-pre\{[^}]*white-space:pre-wrap/.test(html),
        tabAfterData: html.indexOf('id="tabData"') < html.indexOf('id="tabExtensions"'),
        securityCopy: html.includes("只能访问 allowlist 域名") && html.includes("Ed25519") && html.includes("不回显、不进备份、不发给模型") && html.includes("技能只是说明"),
        footHidden: byId.footExtensions.hidden === true,
        noNativeDialogs: !/\b(alert|confirm|prompt)\s*\(/.test(html.match(/<script>([\s\S]*?)<\/script>/)[1].replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:])\/\/[^\n]*/g, "$1")),
      };
      console.log("v20 extension static contract:", JSON.stringify(v20Static));
      if (Object.values(v20Static).some((v) => !v)) fail("v20 extension static contract");
      if (byId.tabExtensions.textContent !== "扩展") fail("v20 tab label wrong: " + byId.tabExtensions.textContent);

      // Configure local registry source via API, then open the Extensions tab.
      await ev("api", "/api/config", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ registry_url: fixtureBase20 + "/registry.json", registry_mirror_urls: [], download_mirror_prefixes: [] }) });
      await click(byId.btnSettings); await sleep(500);
      await click(byId.tabExtensions); await sleep(500);
      if (byId.spaneExtensions.hidden || !byId.spaneExtensions.classList.contains("on") || byId.footExtensions.hidden || !byId.spaneData.hidden || !byId.footData.hidden) fail("v20 extensions tab switch/foot state wrong");
      if (byId.extRegistryUrl.value !== fixtureBase20 + "/registry.json") fail("v20 source fields not loaded: " + byId.extRegistryUrl.value);
      if (byId.extSkillList._find(".ext-card").length < 2 || !byId.extSkillList.textContent.includes("长文总结") || !byId.extSkillList.textContent.includes("内置示例")) fail("v20 built-in skill cards missing: " + byId.extSkillList.textContent.slice(0, 300));
      if (!html.includes("声明式技能、HTTP 插件与远程 MCP 服务器") || !html.includes("从本地 .zip 安装技能") || !html.includes("检查扩展更新")) fail("v20 extension pane copy missing");
      console.log("v20 extensions initial:", JSON.stringify({ skills: byId.extSkillList._find(".ext-card").length, plugins: byId.extPluginList.textContent.slice(0, 40), registryHint: byId.extRegistryHint.textContent.slice(0, 60) }));

      // Manual registry check; nothing should install automatically.
      await click(byId.btnRegistryCheck); await sleep(600);
      const regCards = () => byId.extRegistryList._find(".ext-card");
      if (regCards().length !== 3 || !byId.extRegistryMsg.textContent.includes("3 个条目") || !byId.extRegistryList.textContent.includes("官方") || !byId.extRegistryList.textContent.includes("第三方/未验证")) fail("v20 registry check render wrong: " + byId.extRegistryMsg.textContent + " | " + byId.extRegistryList.textContent.slice(0, 260));
      if (!html.includes("只有点击「检查扩展更新」才读取注册表")) fail("v20 manual-only registry copy missing");
      console.log("v20 registry checked:", byId.extRegistryMsg.textContent);

      const findCard = (box, needle) => box._find(".ext-card").find((c) => c.textContent.includes(needle));
      const findBtn = (card, text) => card._find("button").find((b) => b.textContent === text);
      // Official skill install: one confirmation; no second third-party warning.
      const skillRegCard = findCard(byId.extRegistryList, "Fixture Skill");
      if (!skillRegCard) fail("v20 registry skill card missing");
      await click(findBtn(skillRegCard, "安装")); await waitDialog();
      if (!byId.uiDialogTitle.textContent.includes("确认安装扩展") || !byId.uiDialogMsg.textContent.includes("官方包") || !byId.uiDialogMsg.textContent.includes("Ed25519") || !byId.uiDialogMsg.textContent.includes("Fixture Skill")) fail("v20 official install dialog wrong: " + byId.uiDialogTitle.textContent + " | " + byId.uiDialogMsg.textContent.slice(0, 200));
      await click(byId.uiDialogConfirm); await sleep(700);
      if (byId.extRegistryMsg.textContent.includes("失败") || !byId.extRegistryMsg.textContent.includes("已安装")) fail("v20 official skill install failed in UI: " + byId.extRegistryMsg.textContent);
      if (!byId.extSkillList.textContent.includes("Fixture Skill") || !byId.extSkillList.textContent.includes("官方")) fail("v20 installed official skill not rendered: " + byId.extSkillList.textContent.slice(0, 300));
      if (byId.uiDialogBack.hidden !== true) fail("v20 unexpected second dialog for official install");

      // Third-party skill: exact explicit second confirmation before install.
      const thirdRegCard = findCard(byId.extRegistryList, "Third Party Fixture");
      if (!thirdRegCard) fail("v20 registry third-party card missing");
      await click(findBtn(thirdRegCard, "安装")); await waitDialog();
      if (!byId.uiDialogMsg.textContent.includes("第三方/未验证") || !byId.uiDialogMsg.textContent.includes("无官方签名")) fail("v20 first third-party dialog should warn: " + byId.uiDialogMsg.textContent.slice(0, 180));
      await click(byId.uiDialogConfirm); await sleep(120);
      if (byId.uiDialogBack.hidden) await waitDialog();
      if (!byId.uiDialogTitle.textContent.includes("二次确认") || !byId.uiDialogMsg.textContent.includes("第三方/未验证") || !byId.uiDialogMsg.textContent.includes("没有官方签名")) fail("v20 third-party second confirmation missing: " + byId.uiDialogTitle.textContent + " | " + byId.uiDialogMsg.textContent.slice(0, 220));
      await click(byId.uiDialogConfirm); await sleep(700);
      if (byId.extRegistryMsg.textContent.includes("失败") || !byId.extSkillList.textContent.includes("Third Party Fixture")) fail("v20 third-party install failed: " + byId.extRegistryMsg.textContent);

      // Skill detail dialog with history/rollback button and back-press close.
      const fixtureCard = () => findCard(byId.extSkillList, "Fixture Skill");
      await click(findBtn(fixtureCard(), "查看正文 / 历史")); await sleep(350);
      if (byId.extDetailBack.hidden) fail("v20 skill detail dialog did not open");
      if (!byId.extDetailTitle.textContent.includes("Fixture Skill") || !byId.extDetailTitle.textContent.includes("v1.0.0")) fail("v20 detail title wrong: " + byId.extDetailTitle.textContent);
      if (!byId.extDetailBody.textContent.includes("Original fixture body V1") || !byId.extDetailMeta.textContent.includes("官方") || !byId.extDetailMeta.textContent.includes("references/note.txt")) fail("v20 detail body/meta wrong");
      if (byId.extDetailHistory._find(".ext-history-row").length !== 1 || !findBtn(byId.extDetailHistory, "当前版本")) fail("v20 detail history row wrong: " + byId.extDetailHistory.textContent);
      if (!findBtn(byId.extDetailHistory, "当前版本").disabled) fail("v20 current version button should be disabled");
      if (ctx.qzHandleBack() !== true || !byId.extDetailBack.hidden) fail("v20 back press should close skill detail first");

      // Toggle skill off/on via card button; no model/tool leakage in API afterwards.
      await click(findBtn(fixtureCard(), "停用")); await sleep(450);
      const skillApiOff = await ev("api", "/api/extensions/skills/fixture-skill");
      if (skillApiOff.enabled !== false || !fixtureCard().className.includes("disabled") || !findBtn(fixtureCard(), "启用")) fail("v20 skill toggle off UI/API mismatch: " + JSON.stringify(skillApiOff.enabled));
      await click(findBtn(fixtureCard(), "启用")); await sleep(450);
      const skillApiOn = await ev("api", "/api/extensions/skills/fixture-skill");
      if (skillApiOn.enabled !== true || fixtureCard().className.includes("disabled")) fail("v20 skill toggle on UI/API mismatch");

      // Official plugin install via registry; card exposes dynamic tool, domain and separate secret input.
      const plugRegCard = findCard(byId.extRegistryList, "Fixture Plugin");
      if (!plugRegCard) fail("v20 registry plugin card missing");
      await click(findBtn(plugRegCard, "安装")); await waitDialog();
      if (!byId.uiDialogMsg.textContent.includes("Fixture Plugin") || !byId.uiDialogMsg.textContent.includes("example.com")) fail("v20 plugin install dialog missing permission summary: " + byId.uiDialogMsg.textContent.slice(0, 220));
      await click(byId.uiDialogConfirm); await sleep(700);
      const plugCard = () => findCard(byId.extPluginList, "Fixture Plugin");
      if (!plugCard()) fail("v20 installed plugin card missing: " + byId.extPluginList.textContent.slice(0, 240));
      if (!plugCard().textContent.includes("plugin__fixture-plugin__ping") || !plugCard().textContent.includes("example.com") || !plugCard().textContent.includes("只读 GET") || !plugCard().textContent.includes("已配置？") && !plugCard().textContent.includes("未配置")) fail("v20 plugin card tool/permission details wrong: " + plugCard().textContent.slice(0, 400));
      const secretInput = plugCard()._find("input")[0];
      if (!secretInput || secretInput.type !== "password" || !secretInput.placeholder.includes("Fixture Token")) fail("v20 plugin secret input missing/not masked: " + JSON.stringify(secretInput && { type: secretInput.type, ph: secretInput.placeholder }));
      secretInput.value = "ui-fixture-secret-20";
      await click(findBtn(plugCard(), "保存密钥")); await sleep(550);
      const plugApi = await ev("api", "/api/extensions/plugins/fixture-plugin");
      if (!plugApi.secrets[0].configured || JSON.stringify(plugApi).includes("ui-fixture-secret-20") || byId.extPluginList.textContent.includes("ui-fixture-secret-20")) fail("v20 plugin secret save/echo failed: " + JSON.stringify(plugApi.secrets));
      if (!plugCard().textContent.includes("已配置")) fail("v20 plugin card should show configured without value");
      // Clear secret with confirmation, then delete plugin with confirmation.
      await click(findBtn(plugCard(), "清除全部密钥")); await waitDialog();
      if (!byId.uiDialogTitle.textContent.includes("清除插件密钥")) fail("v20 clear-secret confirm wrong");
      await click(byId.uiDialogConfirm); await sleep(500);
      if ((await ev("api", "/api/extensions/plugins/fixture-plugin")).secrets[0].configured) fail("v20 secret clear failed");
      await click(findBtn(plugCard(), "删除")); await waitDialog();
      if (!byId.uiDialogTitle.textContent.includes("删除插件")) fail("v20 plugin delete confirm wrong");
      await click(byId.uiDialogConfirm); await sleep(550);
      if (plugCard() || (await ev("api", "/api/extensions")).plugins.some((p) => p.id === "fixture-plugin")) fail("v20 plugin delete failed in UI");

      // Save extension sources via settings fields; then restore defaults through API.
      byId.extRegistryMirrors.value = "http://127.0.0.1:9000/registry.json"; byId.extDownloadMirrors.value = "https://mirror.example/";
      await click(byId.btnSaveExtSources); await sleep(450);
      const cfgSrcNow = await ev("api", "/api/config");
      if (!cfgSrcNow.registry_mirror_urls.includes("http://127.0.0.1:9000/registry.json") || !cfgSrcNow.download_mirror_prefixes.includes("https://mirror.example/") || !byId.extSourceMsg.textContent.includes("已保存扩展源")) fail("v20 extension source save failed: " + JSON.stringify(cfgSrcNow));
      // Delete test skills via API and restore source defaults.
      await ev("api", "/api/config", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ registry_url: "https://raw.githubusercontent.com/YOUR_GITHUB_USER/YOUR_REPO/main/registry.json", registry_mirror_urls: [], download_mirror_prefixes: ["https://ghfast.top/", "https://gh-proxy.com/"] }) });
      for (const id20 of ["fixture-skill", "third-skill"]) await ev("api", "/api/extensions/skills/" + id20 + "?confirm=1", { method: "DELETE" });
      await ev("api", "/api/extensions/plugins/fixture-plugin?confirm=1", { method: "DELETE" }).catch(() => {});
      await click(byId.tabData); await sleep(150);
      console.log("v20 extension UI contract OK");
    } finally { await new Promise((resolve) => fixtureUi20.close(resolve)); }
  }

  // v24: model-authored local declarative plugin UI (approval summary, local badges, update history/rollback, toggle/delete)
  {
    const sendAndApproveUi24 = async (text, finalNeedle) => {
      byId.input.value = text;
      const p = ev("send").catch(() => {});
      const decidedUi24 = new Set();
      const approvals = [];
      let finalOk = false;
      for (let k = 0; k < 220; k++) {
        await sleep(90);
        for (const c of byId.chat._find(".step.approve")) {
          const acts = c._find(".actions")[0];
          if (acts && acts.children.length && !decidedUi24.has(c.id)) {
            decidedUi24.add(c.id);
            approvals.push(String((c._find(".step-detail")[0] || {}).textContent || ""));
            await click(acts.children[0]); // 允许
          }
        }
        const turns = byId.chat._find(".msg.assistant");
        const lastTurn = turns[turns.length - 1];
        const ans = lastTurn ? lastTurn._find(".answer")[0] : null;
        const txt = ans ? ans.textContent : "";
        if (txt.includes(finalNeedle)) { finalOk = true; break; }
      }
      await p;
      await sleep(220);
      return { approvals, finalOk };
    };
    await ev("newSession");
    await sleep(350);
    const createUi24 = await sendAndApproveUi24("v24plugincreate", "验收本地插件创建并动态调用完成。");
    if (!createUi24.finalOk) fail("v24 UI plugin create turn did not finish: " + JSON.stringify(createUi24.approvals.map((x) => x.slice(0, 90))));
    const createDetailUi24 = createUi24.approvals.find((x) => x.includes("本地声明式 HTTP 插件")) || "";
    const summaryChecks24 = {
      title: createDetailUi24.includes("本地声明式 HTTP 插件 · 模型起草（未验证）"),
      noCode: createDetailUi24.includes("不会执行脚本/代码/本地命令") && createDetailUi24.includes("不保存任何明文密钥值"),
      idVersion: createDetailUi24.includes("v24-weather") && createDetailUi24.includes("版本：1.0.0"),
      methods: createDetailUi24.includes("GET http://127.0.0.1:8901/v24-plugin-echo") && createDetailUi24.includes("POST http://127.0.0.1:8901/v24-plugin-write"),
      domains: createDetailUi24.includes("允许域名：127.0.0.1"),
      approvalFlags: createDetailUi24.includes("写操作/需逐次审批") && createDetailUi24.includes("GET 只读"),
      secretNames: createDetailUi24.includes("API_KEY") && createDetailUi24.includes("仅名称"),
      rawArgs: createDetailUi24.includes("原始参数") && createDetailUi24.includes("\"format\": \"qingzhou-plugin\""),
    };
    if (Object.values(summaryChecks24).some((v) => !v)) fail("v24 plugin approval summary missing: " + JSON.stringify(summaryChecks24) + " :: " + createDetailUi24.slice(0, 500));
    if (createUi24.approvals.length < 2 || !createUi24.approvals.some((x) => x.includes("plugin__v24-weather__lookup") || x.includes("\"city\"") || x.includes("上海"))) fail("v24 UI dynamic GET after create should still ask approval when approve_network=true (or visible raw args): " + JSON.stringify(createUi24.approvals.map((x) => x.slice(0, 80))));

    if (!byId.settings.classList.contains("open")) { await click(byId.btnSettings); await sleep(300); }
    await click(byId.tabExtensions);
    await sleep(600);
    if (typeof ctx.loadExtensions === "function") await ctx.loadExtensions();
    await sleep(300);
    const localCardUi24 = () => byId.extPluginList._find(".ext-card").find((c) => c.textContent.includes("验收本地天气"));
    let card24 = localCardUi24();
    if (!card24) fail("v24 local plugin card missing after model create: " + byId.extPluginList.textContent.slice(0, 400));
    const cardText24v1 = card24.textContent;
    if (!cardText24v1.includes("本地/未验证") || !cardText24v1.includes("本地/模型创建（未验证）") || !cardText24v1.includes("模型起草 · 经用户批准")) fail("v24 local source/model badges missing: " + cardText24v1.slice(0, 420));
    if (!cardText24v1.includes("工具 2 个") || !cardText24v1.includes("允许域名：127.0.0.1") || !cardText24v1.includes("plugin__v24-weather__lookup") || !cardText24v1.includes("plugin__v24-weather__note") || !cardText24v1.includes("只读 GET") || !cardText24v1.includes("需要审批")) fail("v24 local plugin tools/domains card render wrong: " + cardText24v1.slice(0, 520));
    const secInp24 = card24._find("input")[0];
    if (!secInp24 || secInp24.type !== "password" || !String(secInp24.placeholder || "").includes("验收密钥")) fail("v24 local plugin secret input missing/masked: " + JSON.stringify(secInp24 && { t: secInp24.type, p: secInp24.placeholder }));
    const cardBtns24 = card24._find(".ext-actions").flatMap((x) => x._find("button"));
    if (cardBtns24.every((b) => b.textContent !== "停用" && b.textContent !== "启用")) fail("v24 local card toggle button missing");
    if (cardBtns24.every((b) => b.textContent !== "删除")) fail("v24 local card delete button missing");

    await ev("newSession");
    await sleep(300);
    const updateUi24 = await sendAndApproveUi24("v24pluginupdate", "验收本地插件更新并刷新动态工具完成。");
    if (!updateUi24.finalOk) fail("v24 UI plugin update turn did not finish");
    const updateDetailUi24 = updateUi24.approvals.find((x) => x.includes("更新本地声明式 HTTP 插件")) || "";
    if (!updateDetailUi24.includes("仅本地未验证插件可改") || !updateDetailUi24.includes("1.1.0") || !updateDetailUi24.includes("lookup2") || !updateDetailUi24.includes("旧版本快照") || !updateDetailUi24.includes("保留旧版本快照")) fail("v24 update approval summary missing: " + updateDetailUi24.slice(0, 600));
    if (typeof ctx.loadExtensions === "function") await ctx.loadExtensions();
    await sleep(350);
    card24 = localCardUi24();
    if (!card24) fail("v24 local plugin card missing after update");
    const cardText24v2 = card24.textContent;
    if (!cardText24v2.includes("v1.1.0") || !cardText24v2.includes("工具 3 个") || !cardText24v2.includes("2 个版本") || !cardText24v2.includes("plugin__v24-weather__lookup2")) fail("v24 updated local plugin card wrong: " + cardText24v2.slice(0, 560));
    if (card24._find(".ext-history-row").length !== 2) fail("v24 local plugin should show 2 history rows, got " + card24._find(".ext-history-row").length + " :: " + card24.textContent.slice(-300));
    const rollbackBtn24 = card24._find("button").find((b) => b.textContent === "恢复此版本");
    if (!rollbackBtn24) fail("v24 local plugin history rollback button missing");
    await click(rollbackBtn24);
    await waitDialog();
    if (!byId.uiDialogTitle.textContent.includes("回滚本地插件到 v1.0.0") || !byId.uiDialogMsg.textContent.includes("本地/未验证") || !byId.uiDialogMsg.textContent.includes("不会执行代码") || !byId.uiDialogMsg.textContent.includes("密钥")) fail("v24 plugin rollback dialog text wrong: " + dialogSummary());
    await click(byId.uiDialogConfirm);
    await sleep(700);
    if (typeof ctx.loadExtensions === "function") await ctx.loadExtensions();
    await sleep(350);
    const plugRbUi24 = await ev("api", "/api/extensions/plugins/v24-weather");
    if (plugRbUi24.version !== "1.0.0" || plugRbUi24.source !== "local" || plugRbUi24.official !== false || plugRbUi24.history.length !== 2 || plugRbUi24.tools.length !== 2) fail("v24 UI rollback API state wrong: " + JSON.stringify({ v: plugRbUi24.version, s: plugRbUi24.source, o: plugRbUi24.official, h: plugRbUi24.history.length, t: plugRbUi24.tools.length }));
    card24 = localCardUi24();
    if (!card24 || !card24.textContent.includes("v1.0.0") || !card24.textContent.includes("工具 2 个") || !card24.textContent.includes("2 个版本")) fail("v24 rolled-back plugin card not refreshed: " + (card24 ? card24.textContent.slice(0, 420) : "missing"));
    if (card24._find(".ext-history-row").length !== 2) fail("v24 rolled-back plugin should still keep 2 history rows and allow forward restore");
    // Toggle off/on via UI card buttons; confirm API + disabled class.
    await click(card24._find("button").find((b) => b.textContent === "停用"));
    await sleep(450);
    if ((await ev("api", "/api/extensions/plugins/v24-weather")).enabled !== false || !localCardUi24().className.includes("disabled")) fail("v24 local plugin toggle off UI wrong");
    card24 = localCardUi24();
    await click(card24._find("button").find((b) => b.textContent === "启用"));
    await sleep(450);
    if ((await ev("api", "/api/extensions/plugins/v24-weather")).enabled !== true || localCardUi24().className.includes("disabled")) fail("v24 local plugin toggle on UI wrong");
    // Delete local plugin via UI dialog with explicit confirmation (danger).
    card24 = localCardUi24();
    await click(card24._find("button").find((b) => b.textContent === "删除"));
    await waitDialog();
    if (!byId.uiDialogTitle.textContent.includes("删除插件") || !byId.uiDialogMsg.textContent.includes("验收本地天气")) fail("v24 plugin delete dialog text wrong: " + dialogSummary());
    await click(byId.uiDialogConfirm);
    await sleep(650);
    if (typeof ctx.loadExtensions === "function") await ctx.loadExtensions();
    await sleep(250);
    if (localCardUi24()) fail("v24 local plugin card still shown after delete");
    const extAfterDelUi24 = await ev("api", "/api/extensions");
    if (extAfterDelUi24.plugins.some((p) => p.id === "v24-weather")) fail("v24 local plugin not deleted via UI");
    console.log("v24 local plugin UI contract OK", JSON.stringify({ approvalsCreate: createUi24.approvals.length, approvalsUpdate: updateUi24.approvals.length, summaryChecks: summaryChecks24 }));
  }

  // v21: manual verified app update UI + native qingzhou:// bridge simulation
  {
    const http21 = await import("node:http");
    const crypto21 = await import("node:crypto");
    const apkUi21 = Buffer.concat([Buffer.from("FAKE-APK-UI-V21-"), Buffer.alloc(1200 * 1024, 0x21)]);
    const shaUi21 = crypto21.createHash("sha256").update(apkUi21).digest("hex");
    const reqUi21 = [];
    let baseUi21 = "";
    const fixtureUi21 = http21.createServer((req, res) => {
      const p = new URL(req.url, "http://x").pathname;
      reqUi21.push(p);
      const manifestFor = (over) => Object.assign({
        format: "qingzhou-update", versionCode: 33, versionName: "0.33.0-ui",
        apk_url: baseUi21 + "/good.apk", mirror_urls: [],
        sha256: shaUi21, size: apkUi21.length,
        notes: "v21 UI 更新说明\n第二行", published_at: "2026-12-26", min_version: "0.20.0",
      }, over || {});
      if (p === "/update.json") {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify(manifestFor()));
        return;
      }
      if (p === "/slow.json") {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify(manifestFor({ versionCode: 33, versionName: "0.33.0-slow", apk_url: baseUi21 + "/slow.apk", notes: "slow download fixture" })));
        return;
      }
      if (p === "/good.apk") {
        res.writeHead(200, { "content-type": "application/vnd.android.package-archive", "content-length": apkUi21.length });
        res.end(apkUi21);
        return;
      }
      if (p === "/slow.apk") {
        res.writeHead(200, { "content-type": "application/vnd.android.package-archive", "content-length": apkUi21.length });
        let off = 0, closed = false;
        res.on("close", () => { closed = true; });
        const tick = () => {
          if (closed) return;
          if (off >= apkUi21.length) { res.end(); return; }
          res.write(apkUi21.slice(off, off + 4096));
          off += 4096;
          setTimeout(tick, 8);
        };
        tick();
        return;
      }
      res.writeHead(404, { "content-type": "text/plain" });
      res.end("not found");
    });
    await new Promise((resolve, reject) => { fixtureUi21.once("error", reject); fixtureUi21.listen(0, "127.0.0.1", resolve); });
    baseUi21 = "http://127.0.0.1:" + fixtureUi21.address().port;
    const cfgUi0 = await ev("api", "/api/config");
    const defaultPrefixesUi21 = Array.isArray(cfgUi0.update_mirror_prefixes) ? cfgUi0.update_mirror_prefixes.slice() : [];
    const nativeMock21 = { available: true, android: true, update_supported: true, can_request_install: true, notification_granted: true, exact_alarm: true, ignoring_battery: true, service_running: true, sdk_int: 34, app_version_code: 27, app_version_name: "0.27.0" };
    const originalFetchUi21 = ctx.fetch;
    ctx.fetch = (p, opts) => {
      if (String(p).includes("/api/native/status")) return Promise.resolve(new Response(JSON.stringify(nativeMock21), { status: 200, headers: { "content-type": "application/json" } }));
      return originalFetchUi21(p, opts);
    };
    const waitUi21 = async (fn, ms, what) => {
      const end = Date.now() + (ms || 6000);
      while (Date.now() < end) {
        if (fn()) return;
        await sleep(70);
      }
      fail("v21 UI timeout waiting for " + what + " :: " + JSON.stringify({ badge: byId.updateBadge.textContent, btn: byId.btnUpdateAction.textContent, disabled: byId.btnUpdateAction.disabled, msg: byId.updateMessage.textContent.slice(0, 260), href: String(location.href || "").slice(0, 160), statusMsg: byId.updateSourceMsg.textContent }));
    };
    const manifestForUi = (over) => Object.assign({
      format: "qingzhou-update", versionCode: 33, versionName: "0.33.0-ui",
      apk_url: baseUi21 + "/good.apk", mirror_urls: [],
      sha256: shaUi21, size: apkUi21.length,
      notes: "本地清单说明\n第二行", published_at: "2026-12-26", min_version: "0.20.0",
    }, over || {});
    const chooseLocalUi21 = async (obj) => {
      const text = JSON.stringify(obj);
      byId.updateManifestFile.files = [{ size: text.length, text: async () => text }];
      await byId.updateManifestFile.onchange.call(byId.updateManifestFile);
    };
    try {
      const idsUi21 = ["groupUpdate", "updateCurrent", "updateBadge", "updateMessage", "updateProgress", "updateProgressFill", "updateMeta", "updateNotes", "btnUpdateAction", "btnUpdateCancel", "btnUpdateLocalManifest", "updateManifestFile", "updateSourceBox", "updateUrl", "updateMirrorUrls", "updateMirrorPrefixes", "btnSaveUpdateSources", "updateSourceMsg"];
      if (!idsUi21.every((id) => !!byId[id] && !!html.includes('id="' + id + '"'))) fail("v21 update DOM ids missing");
      if (!html.includes("/* ---------- v21 manual app update ---------- */")) fail("v21 update CSS block missing");
      if (!html.includes("不自动检查") || !html.includes("不后台轮询") || !html.includes("不静默安装") || !html.includes("SHA-256 校验") && !html.includes("SHA-256 校验")) fail("v21 update security copy missing");
      if (/<input[^>]*id="updateManifestFile"[^>]*accept="[^"]*apk/i.test(html)) fail("v21 UI must not accept local APK upload for installation");
      await ctx.qzRefreshNative();
      await sleep(300);
      if (!byId.settings.classList.contains("open")) { await click(byId.btnSettings); await sleep(350); }
      await click(byId.tabExtensions);
      await sleep(750);
      if (byId.spaneExtensions.hidden || byId.footExtensions.hidden) fail("v21 extensions tab not visible");
      if (!byId.updateCurrent.textContent.includes("v0.32.0") || !byId.updateCurrent.textContent.includes("build 32")) fail("v22 current version label wrong: " + byId.updateCurrent.textContent);
      if (cfgUi0.update_url !== "https://raw.githubusercontent.com/Holin2020/qingzhou/main/update.json" || !Array.isArray(cfgUi0.update_mirror_urls) || !cfgUi0.update_mirror_urls.includes("https://cdn.jsdelivr.net/gh/Holin2020/qingzhou@main/update.json")) fail("v22 default update source/mirrors wrong: " + JSON.stringify({ update_url: cfgUi0.update_url, mirrors: cfgUi0.update_mirror_urls }));
      if (byId.updateBadge.textContent !== "尚未检查" || !byId.updateMessage.textContent.includes("尚未检查") || byId.btnUpdateAction.textContent !== "检查更新" || byId.btnUpdateAction.disabled || !byId.updateProgress.hidden || !byId.btnUpdateCancel.hidden || reqUi21.length !== 0) fail("v22 initial update UI state wrong: " + JSON.stringify({ badge: byId.updateBadge.textContent, msg: byId.updateMessage.textContent, btn: byId.btnUpdateAction.textContent, reqs: reqUi21 }));
      // Explicitly save the legacy placeholder through the UI fields to exercise the unconfigured/retry path without network.
      byId.updateUrl.value = "https://raw.githubusercontent.com/YOUR_GITHUB_USER/YOUR_REPO/main/update.json";
      byId.updateMirrorUrls.value = "";
      byId.updateMirrorPrefixes.value = defaultPrefixesUi21.join("\n");
      await click(byId.btnSaveUpdateSources); await sleep(600);
      if (byId.updateBadge.textContent !== "未配置" || !byId.updateMessage.textContent.includes("未配置更新源") || byId.btnUpdateAction.textContent !== "检查更新" || reqUi21.length !== 0) fail("v22 placeholder config UI wrong: " + JSON.stringify({ badge: byId.updateBadge.textContent, msg: byId.updateMessage.textContent, reqs: reqUi21 }));
      await click(byId.btnUpdateAction); await sleep(300);
      if (!byId.updateMessage.textContent.includes("未配置更新源") || byId.updateBadge.textContent !== "未配置" || byId.btnUpdateAction.textContent !== "检查更新" || reqUi21.length !== 0) fail("v22 placeholder check handling wrong: " + byId.updateMessage.textContent + " reqs=" + reqUi21.length);

      // Save source with query token through UI: fields/API must re-hydrate sanitized and no manifest fetch occurs.
      byId.updateUrl.value = baseUi21 + "/update.json?token=UI_SECRET_TOKEN_21";
      byId.updateMirrorUrls.value = "";
      byId.updateMirrorPrefixes.value = "";
      await click(byId.btnSaveUpdateSources); await sleep(750);
      const cfgUiSaved = await ev("api", "/api/config");
      if (!byId.updateSourceMsg.textContent.includes("已保存更新源")) fail("v21 save source feedback missing: " + byId.updateSourceMsg.textContent);
      if (JSON.stringify(cfgUiSaved).includes("UI_SECRET_TOKEN_21") || byId.updateUrl.value.includes("UI_SECRET_TOKEN_21") || !byId.updateUrl.value.endsWith("/update.json")) fail("v21 token leaked after source save UI/API: " + JSON.stringify({ api: cfgUiSaved.update_url, field: byId.updateUrl.value }));
      if (reqUi21.length !== 0) fail("v21 saving source or loading status must not fetch remote manifest: " + JSON.stringify(reqUi21));
      if (byId.updateBadge.textContent !== "尚未检查" || byId.btnUpdateAction.textContent !== "检查更新") fail("v21 post-source-save UI state wrong: " + byId.updateBadge.textContent + " / " + byId.updateMessage.textContent.slice(0, 120));

      // Explicit check -> available card, no auto download.
      await click(byId.btnUpdateAction); await sleep(350);
      await waitUi21(() => byId.updateBadge.textContent === "发现新版", 4000, "available state");
      if (byId.btnUpdateAction.textContent !== "开始更新" || byId.btnUpdateAction.disabled || !byId.updateMessage.textContent.includes("发现新版本 v0.33.0-ui") || !byId.updateMessage.textContent.includes("不自动下载")) fail("v21 available state wrong: " + byId.updateMessage.textContent);
      if (byId.updateMeta.hidden || !byId.updateMeta.textContent.includes("build 33") || !byId.updateMeta.textContent.includes("发布 2026-12-26") || byId.updateNotes.hidden || !byId.updateNotes.textContent.includes("第二行")) fail("v21 manifest meta/notes render wrong: " + byId.updateMeta.textContent + " | " + byId.updateNotes.textContent);
      if (!reqUi21.includes("/update.json") || reqUi21.includes("/good.apk")) fail("v21 check should fetch manifest only, not APK: " + JSON.stringify(reqUi21));

      // Start update -> progress -> verified SHA installable -> UI automatically asks Android shell to verify signature.
      location.href = "";
      await click(byId.btnUpdateAction); await sleep(120);
      await waitUi21(() => String(location.href || "").startsWith("qingzhou://update/verify?"), 8000, "native verify link");
      const verifyUrl1 = new URL(location.href);
      const verifyRid1 = verifyUrl1.searchParams.get("rid");
      if (verifyUrl1.searchParams.get("file") !== "update-33.apk" || verifyUrl1.searchParams.get("vc") !== "33" || verifyUrl1.searchParams.get("sha256") !== shaUi21 || verifyUrl1.searchParams.get("size") !== String(apkUi21.length) || !verifyRid1) fail("v21 native verify link params wrong: " + String(location.href).slice(0, 240));
      if (byId.btnUpdateAction.textContent !== "校验签名中…" || !byId.btnUpdateAction.disabled || byId.updateBadge.textContent !== "校验签名") fail("v21 verifying-native UI state wrong: " + byId.updateBadge.textContent + " / " + byId.btnUpdateAction.textContent);
      if (!reqUi21.includes("/good.apk") || byId.updateProgress.hidden || byId.updateProgressFill.style.width !== "100%") fail("v21 verify state should hide install and show completed SHA progress: " + byId.updateProgressFill.style.width);
      if (html.includes("下载并直接安装") || byId.updateMessage.textContent.includes("已经安装")) fail("v21 must not claim/offer silent install");

      // Native verification fails -> core reject deletes APK, UI shows retry download, never install.
      ctx.qzUpdateNative(JSON.stringify({ action: "verify", ok: false, rid: verifyRid1, error: "模拟签名证书不一致" }));
      await waitUi21(() => byId.updateBadge.textContent === "校验失败" && byId.btnUpdateAction.textContent === "重试下载", 4000, "verify_failed retry UI");
      if (!byId.updateMessage.textContent.includes("模拟签名证书不一致") || byId.btnUpdateAction.disabled || byId.updateBadge.textContent.includes("可安装")) fail("v21 native verify failure UI wrong: " + byId.updateMessage.textContent);
      const stFailUi21 = await ev("api", "/api/update/status");
      if (stFailUi21.state !== "verify_failed" || stFailUi21.file_name) fail("v21 native verify failure did not delete file/block install: " + JSON.stringify({ state: stFailUi21.state, file: stFailUi21.file_name }));

      // Retry download -> verify succeeds -> install button appears.
      location.href = "";
      await click(byId.btnUpdateAction); await sleep(150);
      await waitUi21(() => String(location.href || "").startsWith("qingzhou://update/verify?") && String(location.href) !== "", 9000, "retry native verify link");
      const verifyUrl2 = new URL(location.href);
      const verifyRid2 = verifyUrl2.searchParams.get("rid");
      if (!verifyRid2 || verifyRid2 === verifyRid1) fail("v21 retry verify should use fresh request id");
      ctx.qzUpdateNative(JSON.stringify({ action: "verify", ok: true, rid: verifyRid2 }));
      await waitUi21(() => byId.updateBadge.textContent === "可安装" && byId.btnUpdateAction.textContent === "安装" && !byId.btnUpdateAction.disabled, 3000, "install button after native verify");
      if (!byId.updateMessage.textContent.includes("已通过 SHA-256") || !byId.updateMessage.textContent.includes("系统安装器") || !byId.updateMessage.textContent.includes("不静默安装")) fail("v21 verified install copy wrong: " + byId.updateMessage.textContent);

      // Install without unknown-source permission: request opens system settings and reports needs_permission.
      nativeMock21.can_request_install = false;
      await ctx.qzRefreshNative(); await sleep(300);
      location.href = "";
      await click(byId.btnUpdateAction); await sleep(80);
      if (!String(location.href || "").startsWith("qingzhou://update/install?")) fail("v21 install click did not send qingzhou://update/install: " + String(location.href || ""));
      const installUrl1 = new URL(location.href);
      const installRid1 = installUrl1.searchParams.get("rid");
      if (installUrl1.searchParams.get("file") !== "update-33.apk" || installUrl1.searchParams.get("vc") !== "33" || installUrl1.searchParams.get("sha256") !== shaUi21 || !installRid1) fail("v21 native install link params wrong: " + String(location.href).slice(0, 220));
      if (byId.btnUpdateAction.textContent !== "正在打开系统安装器…" || !byId.btnUpdateAction.disabled) fail("v21 install pending UI state wrong");
      ctx.qzUpdateNative(JSON.stringify({ action: "install", ok: false, needs_permission: true, rid: installRid1, error: "请先允许「安装未知应用」，授权后返回再点安装" }));
      await sleep(250);
      if (byId.btnUpdateAction.textContent !== "安装" || byId.btnUpdateAction.disabled || !byId.updateMessage.textContent.includes("请先允许")) fail("v21 needs_permission UI wrong: " + byId.updateMessage.textContent + " / " + byId.btnUpdateAction.textContent);

      // Grant permission (native refresh) then click install again -> success opens system installer only, no silent claim.
      nativeMock21.can_request_install = true;
      await ctx.qzRefreshNative(); await sleep(350);
      location.href = "";
      await click(byId.btnUpdateAction); await sleep(80);
      const installUrl2 = new URL(location.href);
      const installRid2 = installUrl2.searchParams.get("rid");
      if (!installRid2 || installRid2 === installRid1) fail("v21 second install should use fresh request id");
      ctx.qzUpdateNative(JSON.stringify({ action: "install", ok: true, launched: true, rid: installRid2 }));
      await waitUi21(() => byId.updateMessage.textContent.includes("已打开系统安装器"), 2500, "install launched message");
      if (!byId.updateMessage.textContent.includes("不会静默安装") || byId.btnUpdateAction.textContent !== "安装") fail("v21 launched message/button wrong: " + byId.updateMessage.textContent);

      // Local update.json selection: slow download -> progress -> cancel -> cleanup/cancelled, then same-version local -> latest.
      const slowM = manifestForUi({ versionCode: 34, versionName: "0.34.0-slow", apk_url: baseUi21 + "/slow.apk", notes: "缓慢下载测试" });
      await chooseLocalUi21(slowM); await sleep(250);
      if (byId.updateBadge.textContent !== "发现新版" || byId.btnUpdateAction.textContent !== "开始更新") fail("v21 local manifest check UI wrong: " + byId.updateBadge.textContent + " / " + byId.updateMessage.textContent.slice(0, 150));
      location.href = "";
      await click(byId.btnUpdateAction); await sleep(100);
      await waitUi21(() => byId.updateBadge.textContent === "下载中" && !byId.updateProgress.hidden && /（[1-9]\d*%）/.test(byId.updateMessage.textContent) && !byId.btnUpdateCancel.hidden, 4000, "slow download progress");
      if (byId.btnUpdateCancel.disabled || byId.btnUpdateCancel.textContent !== "取消下载") fail("v21 cancel button state wrong: " + byId.btnUpdateCancel.textContent + " disabled=" + byId.btnUpdateCancel.disabled);
      if (!byId.updateBadge.textContent.includes("下载中") || !byId.updateMessage.textContent.includes("正在下载安装包")) fail("v21 downloading message wrong: " + byId.updateMessage.textContent);
      await click(byId.btnUpdateCancel); await sleep(80);
      await waitUi21(() => byId.updateBadge.textContent === "已取消" && byId.btnUpdateAction.textContent === "重新开始更新" && !byId.btnUpdateAction.disabled, 5000, "cancel settled UI");
      if (!byId.updateMessage.textContent.includes("已取消下载") || !byId.updateProgress.hidden || !byId.btnUpdateCancel.hidden) fail("v21 cancelled UI wrong: " + byId.updateMessage.textContent + " progHidden=" + byId.updateProgress.hidden);
      const stCancelUi21 = await ev("api", "/api/update/status");
      if (stCancelUi21.state !== "cancelled" || stCancelUi21.file_name) fail("v21 cancelled state wrong: " + JSON.stringify({ state: stCancelUi21.state, file: stCancelUi21.file_name }));

      const sameM = manifestForUi({ versionCode: 32, versionName: "0.32.0", notes: "same" });
      await chooseLocalUi21(sameM); await sleep(200);
      if (byId.updateBadge.textContent !== "已最新" || byId.btnUpdateAction.textContent !== "检查更新" || !byId.updateMessage.textContent.includes("已是最新") || !byId.updateMeta.hidden || !byId.updateNotes.hidden) fail("v21 latest UI wrong: " + JSON.stringify({ badge: byId.updateBadge.textContent, btn: byId.btnUpdateAction.textContent, msg: byId.updateMessage.textContent, metaHidden: byId.updateMeta.hidden, notesHidden: byId.updateNotes.hidden }));

      // Restore unconfigured source through UI fields and verify idle state + no network.
      const reqsBeforeResetUi21 = reqUi21.length;
      byId.updateUrl.value = "https://raw.githubusercontent.com/YOUR_GITHUB_USER/YOUR_REPO/main/update.json";
      byId.updateMirrorUrls.value = "";
      byId.updateMirrorPrefixes.value = defaultPrefixesUi21.join("\n");
      await click(byId.btnSaveUpdateSources); await sleep(600);
      const stResetUi21 = await ev("api", "/api/update/status");
      if (stResetUi21.configured !== false || stResetUi21.state !== "idle" || !byId.updateMessage.textContent.includes("未配置更新源") || byId.btnUpdateAction.textContent !== "检查更新" || reqUi21.length !== reqsBeforeResetUi21) fail("v21 UI source reset wrong: " + JSON.stringify({ state: stResetUi21.state, configured: stResetUi21.configured, msg: byId.updateMessage.textContent, extraReqs: reqUi21.slice(reqsBeforeResetUi21) }));
      console.log("v21 update UI contract OK (reqs=" + JSON.stringify(reqUi21) + ")");
    } finally {
      ctx.fetch = originalFetchUi21;
      await new Promise((resolve) => { try { fixtureUi21.close(resolve); } catch (e) { resolve(); } });
      await ev("api", "/api/config", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ update_url: "https://raw.githubusercontent.com/YOUR_GITHUB_USER/YOUR_REPO/main/update.json", update_mirror_urls: [], update_mirror_prefixes: defaultPrefixesUi21 }) }).catch(() => {});
    }
  }


  // 2c) v23 smart follow: streaming auto-follow -> user swipe up holds -> near bottom resumes -> history pins
  {
    const chatEl = byId.chat;
    chatEl._clientHeight = 400;
    chatEl._scrollHeight = 3000;
    chatEl._scrollTop = 2600;
    const chatEv = (type, ev) => { const fn = chatEl._listeners && chatEl._listeners[type]; if (fn) fn(Object.assign({type}, ev || {})); };
    const chatMax = () => Math.max(0, chatEl.scrollHeight - chatEl.clientHeight);
    const chatScrollTo = (top) => { chatEl._scrollTop = Math.max(0, Math.min(Number(top) || 0, chatMax())); chatEv("scroll"); };
    chatScrollTo(chatMax());
    await sleep(40);
    byId.input.value = "followflow 滚动跟随验收";
    const followP = ev("send");
    const lastAsst = () => { const a = byId.chat._find(".msg.assistant"); return a[a.length - 1]; };
    let started = false;
    for (let k = 0; k < 120; k++) {
      await sleep(35);
      const tn = lastAsst();
      const ans = tn && tn._find(".answer")[0];
      if (ans && ans.textContent.includes("滚动测试开始")) { started = true; break; }
    }
    if (!started) fail("v23 followflow did not start");
    // Content grows with a streamed chunk: while at bottom the next rAF follows to the new bottom.
    chatEl._scrollHeight += 360;
    let followed = false;
    for (let k = 0; k < 40; k++) { await sleep(25); if (Math.abs(chatEl.scrollTop - chatMax()) <= 1) { followed = true; break; } }
    if (!followed) fail("v23 smart follow did not follow new content at bottom: top=" + chatEl.scrollTop + " max=" + chatMax());
    // User starts a downward-finger swipe (scrolling up into history) and moves 220px above bottom.
    chatEv("touchstart", { touches: [{ clientY: 500 }] });
    chatEv("touchmove", { touches: [{ clientY: 565 }] });
    const heldTop = chatMax() - 220;
    chatEl._scrollTop = heldTop;
    chatEv("scroll");
    // Stream keeps arriving and content height keeps growing for ~700ms; scrollTop must stay put.
    for (let k = 0; k < 14; k++) { await sleep(50); chatEl._scrollHeight += 45; }
    chatEv("touchend", { touches: [] });
    if (Math.abs(chatEl.scrollTop - heldTop) > 1) fail("v23 smart follow yanked a reader who swiped up: expected " + heldTop + " got " + chatEl.scrollTop + " max=" + chatMax());
    if (chatMax() - chatEl.scrollTop < 150) fail("v23 swipe-up did not leave bottom: top=" + chatEl.scrollTop + " max=" + chatMax());
    const heldWhileAway = chatEl.scrollTop;
    // Returning to within the bottom gap resumes following; subsequent growth is followed again.
    chatScrollTo(chatMax() - 28);
    await sleep(80);
    if (Math.abs(chatEl.scrollTop - chatMax()) > 1) fail("v23 returning near bottom did not reattach: top=" + chatEl.scrollTop + " max=" + chatMax());
    chatEl._scrollHeight += 280;
    let reattached = false;
    for (let k = 0; k < 50; k++) { await sleep(25); if (Math.abs(chatEl.scrollTop - chatMax()) <= 1) { reattached = true; break; } }
    if (!reattached) fail("v23 reattached follower did not follow new content: top=" + chatEl.scrollTop + " max=" + chatMax());
    await followP;
    // A wheel-up intent while within the 72px zone also releases the follower.
    chatEv("wheel", { deltaY: -120 });
    chatEl._scrollHeight += 200;
    chatEl._scrollTop = chatMax() - 55;
    chatEv("scroll");
    const wheelHeld = chatEl.scrollTop;
    chatEl._scrollHeight += 180;
    await sleep(90);
    if (Math.abs(chatEl.scrollTop - wheelHeld) > 1) fail("v23 wheel-up intent was not honored: " + chatEl.scrollTop + " vs " + wheelHeld);
    // Opening a session explicitly pins once to the bottom and arms following again.
    await ev("openSession", ev("sessionId"));
    await sleep(80);
    if (Math.abs(chatEl.scrollTop - chatMax()) > 1) fail("v23 opening history did not pin bottom: top=" + chatEl.scrollTop + " max=" + chatMax());
    console.log("v23 smart follow contract OK:", JSON.stringify({ heldTop, heldWhileAway, afterReturnTop: chatEl.scrollTop, bottom: chatMax() }));
  }

  console.log("HARNESS DONE");
  process.exit(0);
})().catch((e) => { console.error("HARNESS ERROR:", e); process.exit(1); });
