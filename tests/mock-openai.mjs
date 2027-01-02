// Mock OpenAI-compatible server for Qingzhou acceptance tests.
// No real key is used; any bearer token is accepted.
// Scenario is chosen by the text of the last user message:
//   contains "calc"  -> one tool call (calc), then a final answer once a tool result arrives
//   contains "write" -> one tool call (workspace_write), then a final answer
//   contains "slow"  -> a long stream of text deltas (for the cancel test)
//   otherwise        -> plain streamed text
import http from "node:http";
import fs from "node:fs";

const PORT = Number(process.env.MOCK_PORT || 8901);
const RECORD_FILE = process.env.MOCK_RECORD || "mock-requests.json";
let requests = [];
try { requests = JSON.parse(fs.readFileSync(RECORD_FILE, "utf8")); } catch (e) { requests = []; }
if (process.env.MOCK_RESET === "1") { requests = []; }

function sse(res, obj) {
  res.write("data: " + JSON.stringify(obj) + "\n\n");
}
function textChunk(res, text) {
  sse(res, { choices: [{ index: 0, delta: { content: text } }] });
}
function toolChunk(res, id, name, args) {
  sse(res, {
    choices: [
      { index: 0, delta: { tool_calls: [{ index: 0, id, type: "function", function: { name, arguments: args } }] } },
    ],
  });
}
function toolChunks(res, calls) {
  sse(res, { choices: [{ index: 0, delta: { tool_calls: calls.map((c, i) => ({ index: i, id: c.id, type: "function", function: { name: c.name, arguments: c.args } })) } }] });
}

let failNext = Number(process.env.MOCK_FAIL_NEXT || 0);
let failedSoFar = 0;

const server = http.createServer((req, res) => {
  // Simulate a network blip: kill the connection before any response is written.
  if (failNext > 0 && (req.url.startsWith("/v1/chat/completions") || req.url.startsWith("/zen/go/v1/chat/completions"))) {
    failNext -= 1;
    failedSoFar += 1;
    req.socket.destroy();
    return;
  }
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", async () => {
    // v24 local declarative plugin echo endpoints (GET and POST).
    if (req.url.startsWith("/v24-plugin-echo") || req.url.startsWith("/v24-plugin-write")) {
      const u = new URL(req.url, "http://x");
      res.writeHead(200, { "content-type": "application/json" });
      return res.end(JSON.stringify({ echo_plugin: true, endpoint: "v24", method: req.method, msg: u.searchParams.get("city") || "", auth: req.headers["authorization"] || "", body: body || "" }));
    }
    // v20 declarative HTTP plugin echo endpoint (GET and POST).
    if (req.url.startsWith("/v20-plugin-echo")) {
      const u = new URL(req.url, "http://x");
      res.writeHead(200, { "content-type": "application/json" });
      return res.end(JSON.stringify({ echo_plugin: true, method: req.method, msg: u.searchParams.get("msg") || "", auth: req.headers["authorization"] || "", body: body || "" }));
    }
    if (req.url.startsWith("/__control")) {
      const n = Number(new URL(req.url, "http://x").searchParams.get("fail") || 0);
      failNext = n;
      failedSoFar = 0;
      res.writeHead(200, { "content-type": "application/json" });
      return res.end(JSON.stringify({ ok: true, failNext }));
    }
    const authHeader = req.headers["authorization"] || "";
    const token = authHeader.startsWith("Bearer ") ? authHeader.slice(7) : "";
    // Volc Ark Agent Plan style: /models is not supported; the model name is entered manually.
    if (req.url.startsWith("/plan/v3/models")) {
      res.writeHead(404, { "content-type": "application/json" });
      return res.end(JSON.stringify({ error: { message: "models endpoint not supported" } }));
    }
    // Model list, in both shapes a client may try.
    if (req.url.startsWith("/v1/models") || req.url.startsWith("/models") || req.url.startsWith("/zen/go/v1/models")) {
      // Only the test tokens are accepted, so a wrong key must fail.
      if (!token || (!token.includes("mock") && !token.includes("demo"))) {
        res.writeHead(401, { "content-type": "application/json" });
        return res.end(JSON.stringify({ error: { message: "invalid api key" } }));
      }
      const models = [
        { id: "mock-model", object: "model" },
        { id: "mock-model-mini", object: "model", name: "Mock Mini" },
        { id: "mock-reasoner", object: "model" },
      ];
      res.writeHead(200, { "content-type": "application/json" });
      return res.end(JSON.stringify({ object: "list", data: models }));
    }
    // OpenCode-style behaviour: the non-versioned chat path does not exist,
    // and the real path requires an x-opencode-session header.
    // Vendor-prefix shape (OpenCode Zen): only the /v1 path exists under the prefix.
    const isVendor = req.url.startsWith("/zen/go/v1/chat/completions");
    const isPlan = req.url.startsWith("/plan/v3/chat/completions");
    const isChat = isVendor || isPlan || req.url.startsWith("/v1/chat/completions") || req.url.startsWith("/chat/completions");
    if (req.url.startsWith("/zen/go/chat/completions")) {
      res.writeHead(405, { "content-type": "application/json" });
      return res.end(JSON.stringify({ error: { message: "method or path not allowed" } }));
    }
    if (req.url.startsWith("/chat/completions")) {
      res.writeHead(405, { "content-type": "application/json" });
      return res.end(JSON.stringify({ error: { message: "method or path not allowed" } }));
    }
    if (isChat) {
      // A missing model is a business error (400), which must not be retried elsewhere.
      let requested = "";
      try { requested = (JSON.parse(body || "{}").model) || ""; } catch (e) {}
      if (requested === "no-such-model") {
        res.writeHead(400, { "content-type": "application/json" });
        return res.end(JSON.stringify({ error: { message: "model not found: " + requested } }));
      }
      const sid = req.headers["x-opencode-session"];
      if (!sid) {
        res.writeHead(400, { "content-type": "application/json" });
        return res.end(JSON.stringify({ error: { message: "MissingSessionID: Request is missing x-opencode-session header" } }));
      }
      const ua = req.headers["user-agent"] || "";
      if (!ua.startsWith("qingzhou/")) {
        res.writeHead(400, { "content-type": "application/json" });
        return res.end(JSON.stringify({ error: { message: "bad user agent: " + ua } }));
      }
    }
    if (!req.url.startsWith("/v1/chat/completions") && !isVendor && !isPlan) {
      res.writeHead(404, { "content-type": "application/json" });
      return res.end(JSON.stringify({ error: { message: "not found" } }));
    }
    let payload = {};
    try { payload = JSON.parse(body || "{}"); } catch (e) {}

    // Record what the core sent, so tests can assert on the request shape.
    const rec = {
      url: req.url,
      hasTools: Array.isArray(payload.tools) && payload.tools.length > 0,
      toolNames: (payload.tools || []).map((t) => (t.function && t.function.name) || "").filter(Boolean),
      toolChoice: payload.tool_choice || null,
      reasoningEffort: Object.prototype.hasOwnProperty.call(payload, "reasoning_effort")
        ? payload.reasoning_effort
        : null,
      session: req.headers["x-opencode-session"] || null,
      ua: req.headers["user-agent"] || "",
      model: payload.model || "",
      auth: token,
      messages: (payload.messages || []).length,
      maxTokens: payload.max_tokens === undefined ? null : payload.max_tokens,
      contentShapes: (payload.messages || []).map((mm) => (Array.isArray(mm.content) ? "parts" : typeof mm.content)),
      systemPrompt: (payload.messages || []).find((mm) => mm.role === "system")?.content || "",
      hasImagePart: JSON.stringify(payload.messages || []).includes('"image_url"'),
      roles: (payload.messages || []).map((mm) => mm.role),
      images: (payload.messages || []).map((mm, i) => {
        if (!Array.isArray(mm.content)) return null;
        const imgs = mm.content.filter((p) => p && p.type === "image_url").map((p) => {
          const u = String(p.image_url?.url || "");
          return { urlStart: u.slice(0, 40), len: u.length };
        });
        if (!imgs.length) return null;
        return { i, role: mm.role, count: imgs.length, images: imgs, text: mm.content.filter((p) => p && p.type === "text").map((p) => p.text || "").join(" ").slice(0, 300) };
      }).filter(Boolean),
      toolCalls: (payload.messages || []).flatMap((mm, i) => (mm.tool_calls || []).map((c) => ({ i, id: c.id, name: c.function?.name, args: c.function?.arguments }))),
      toolResults: (payload.messages || []).filter((mm) => mm.role === "tool").map((mm) => ({ name: mm.name, tool_call_id: mm.tool_call_id, content: String(mm.content || "").slice(0, 260) })),
      textHasAttachmentNote: JSON.stringify(payload.messages || []).includes("不是指令"),
      allText: (payload.messages || []).map((mm) => typeof mm.content === "string" ? mm.content : JSON.stringify(mm.content || "")).join("\n").slice(0, 12000),
      purpose: (payload.messages || []).some((mm) => mm.role === "system" && String(mm.content || "").includes("上下文压缩摘要器")) ? "context_compact" : (payload.messages || []).some((mm) => mm.role === "system" && String(mm.content || "").includes("后台记忆抽取器")) ? "memory_extract" : (payload.messages || []).some((mm) => mm.role === "system" && String(mm.content || "").includes("记忆检索扩展器")) ? "memory_expand" : "chat",
    };
    requests.push(rec);
    // Atomic-ish write: background memory extraction may record a request while the
    // acceptance script reads the log. On Windows a reader can briefly make rename fail
    // with EPERM/EBUSY, so retry the rename before touching the file directly.
    const tmpRecord = RECORD_FILE + "." + process.pid + ".tmp";
    fs.writeFileSync(tmpRecord, JSON.stringify(requests, null, 1));
    let renamed = false;
    for (let attempt = 0; attempt < 100 && !renamed; attempt++) {
      try { fs.renameSync(tmpRecord, RECORD_FILE); renamed = true; }
      catch (e) { if (e.code !== "EPERM" && e.code !== "EBUSY" && e.code !== "EACCES") throw e; Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10); }
    }
    if (!renamed) { try { fs.writeFileSync(RECORD_FILE, JSON.stringify(requests, null, 1)); } catch (e) {} try { fs.unlinkSync(tmpRecord); } catch (e) {} }


    const messages = payload.messages || [];
    const lastUser = [...messages].reverse().find((m) => m.role === "user");
    const userText = lastUser ? (typeof lastUser.content === "string" ? lastUser.content : Array.isArray(lastUser.content) ? lastUser.content.filter((p) => p && p.type === "text").map((p) => p.text || "").join(" ") : "") : "";
    const allUserText = messages.filter((m) => m.role === "user").map((m) => typeof m.content === "string" ? m.content : Array.isArray(m.content) ? m.content.filter((p) => p && p.type === "text").map((p) => p.text || "").join(" ") : "").join("\n");
    const lastUserImages = lastUser && Array.isArray(lastUser.content) ? lastUser.content.filter((p) => p && p.type === "image_url") : [];
    const sawViewImageResult = messages.some((m) => m.role === "tool" && m.name === "view_image");
    const hasViewTool = Array.isArray(payload.tools) && payload.tools.some((t) => t.function && t.function.name === "view_image");
    // Only look at messages after the last user turn; older tool results belong to past turns.
    const lastUserIdx = messages.map((m) => m.role).lastIndexOf("user");
    const sinceUser = messages.slice(lastUserIdx + 1);
    const sawToolResult = sinceUser.some((m) => m.role === "tool");
    const toolResults = sinceUser.filter((m) => m.role === "tool").map((m) => m.content).join(" | ");

    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

    // v16 optional semantic query expansion: separate marker/purpose, strict terms JSON.
    const isMemoryExpansion = messages.some((m) => m.role === "system" && String(m.content || "").includes("记忆检索扩展器"));
    if (isMemoryExpansion) {
      const all = messages.map((m) => typeof m.content === "string" ? m.content : "").join("\n");
      if (all.includes("v16expandfail") || all.includes("扩展失败")) { res.writeHead(500, { "content-type": "application/json" }); return res.end(JSON.stringify({ error: { message: "mock memory expansion failure" } })); }
      if (all.includes("v16expandbadjson") || all.includes("坏JSON")) { res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache", connection: "keep-alive" }); textChunk(res, "这不是 JSON 只是一段坏输出"); await sleep(5); res.write("data: [DONE]\n\n"); return res.end(); }
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache", connection: "keep-alive" });
      const reply = JSON.stringify({ terms: ["咖啡", "美式", "饮品"] });
      for (const ch of reply) textChunk(res, ch);
      await sleep(5); res.write("data: [DONE]\n\n"); return res.end();
    }
    // v15 background memory extractor: a separate system prompt marker, no tools.
    const isMemoryExtract = messages.some((m) => m.role === "system" && String(m.content || "").includes("后台记忆抽取器"));
    if (isMemoryExtract) {
      const all = messages.map((m) => typeof m.content === "string" ? m.content : "").join("\n");
      if (all.includes("v15autofail")) {
        res.writeHead(500, { "content-type": "application/json" });
        return res.end(JSON.stringify({ error: { message: "mock memory extractor failure" } }));
      }
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache", connection: "keep-alive" });
      const memChunk = (memories) => JSON.stringify({ memories });
      let reply = memChunk([]);
      const relatedId25 = (slot) => {
        const m = all.match(new RegExp("id=([^\\s|]+) \\| status=active \\| resolution=(?:open|resolved) \\| slot=" + slot));
        return m ? m[1] : "m-missing-v25";
      };
      if (all.includes("v25opupdate")) reply = memChunk([
        { op: "update", target_id: relatedId25("饮品偏好"), kind: "preference", topic: "饮品", summary: "用户现在更喜欢喝美式咖啡", detail: "改喝美式。L2-V25-UPDATE", quote: "其实我现在更喜欢喝美式咖啡", slot: "饮品偏好", keywords: ["美式", "咖啡"] },
        { op: "skip", kind: "note", topic: "跳过", summary: "不要写入的跳过项", detail: "skip", quote: "跳过", slot: "v25-skip" },
        { op: "add", kind: "note", topic: "复盘", summary: "助手建议你先观察两天", detail: "待用户确认，尚未验证", quote: "助手建议你先观察两天", slot: "噪声自评" },
        { op: "add", kind: "project", topic: "工作", summary: "用户明确要求记住：周五提交报告", detail: "用户说记住周五提交报告。L2-V25-REMEMBER", quote: "记住：周五提交报告", slot: "周报提交", keywords: ["周报", "提交", "周五"] },
        { op: "update", target_id: "m-does-not-exist-v25", kind: "preference", topic: "早餐", summary: "用户早餐常吃燕麦", detail: "非法 target 降级新增。L2-V25-FALLBACK", quote: "早餐我一般吃燕麦", slot: "早餐习惯", keywords: ["燕麦", "早餐"] },
        { op: "resolve", target_id: "m-does-not-exist-v25r", summary: "不存在的已完成任务", detail: "非法 resolve 跳过", quote: "不存在的任务", slot: "不存在任务" }
      ]);
      else if (all.includes("v25opresolve")) reply = memChunk([{ op: "resolve", target_id: relatedId25("论文状态"), summary: "论文已经提交", detail: "论文已提交。L2-V25-RESOLVE", quote: "论文已经提交了", slot: "论文状态", keywords: ["论文", "提交"] }]);
      else if (all.includes("v25resolveadd")) reply = memChunk([{ op: "resolve", summary: "周报已提交", detail: "周报已经发出。L2-V25-WEEKLY-NEW", quote: "周报已经提交了", slot: "周报状态", resolution: "resolved", keywords: ["周报", "提交"] }]);
      else if (all.includes("v25opadd")) reply = memChunk([
        { op: "add", kind: "preference", topic: "饮品", summary: "用户喜欢燕麦拿铁", detail: "用户说喜欢燕麦拿铁。L2-V25-ADD", quote: "我喜欢燕麦拿铁", slot: "燕麦咖啡", keywords: ["燕麦拿铁", "咖啡"] },
        { op: "add", kind: "preference", topic: "饮品", summary: "用户喜欢燕麦拿铁", detail: "用户说喜欢燕麦拿铁。L2-V25-ADD", quote: "我喜欢燕麦拿铁", slot: "燕麦咖啡", keywords: ["燕麦拿铁", "咖啡"] }
      ]);
      else if (all.includes("v25remember")) reply = memChunk([{ op: "add", kind: "note", topic: "运维", summary: "用户要求记住：助手建议先备份再升级", detail: "用户明确说记住这条建议。L2-V25-EXPLICIT", quote: "记住：助手建议先备份再升级", slot: "备份提醒" }]);
      else if (all.includes("v26openverify")) reply = memChunk([{ op: "add", kind: "fact", topic: "账户", summary: "用户尚未验证账户", detail: "用户说还没验证这个账户。L2-V26-OPEN-VERIFY", quote: "我还没验证这个账户", slot: "账户验证", keywords: ["账户", "验证"] }]);
      else if (all.includes("v26openpending")) reply = memChunk([{ op: "add", kind: "decision", topic: "事项", summary: "用户待确认的事", detail: "用户说这个事待确认。L2-V26-OPEN-PENDING", quote: "这个事待确认", slot: "待确认事项", keywords: ["待确认", "事项"] }]);
      else if (all.includes("v26noiseassistant")) reply = memChunk([
        { op: "add", kind: "note", topic: "修复", summary: "助手建议改 X，待用户确认", detail: "修复尚未验证", quote: "助手建议改 X，待用户确认", slot: "助手建议改X" },
        { op: "add", kind: "note", topic: "修复", summary: "修复尚未验证", detail: "助手自己的进度汇报", quote: "修复尚未验证", slot: "助手进度修复" }
      ]);
      else if (all.includes("v26rememberpending")) reply = memChunk([{ op: "add", kind: "project", topic: "项目", summary: "项目还没确认", detail: "用户明确要求记住项目还没确认。L2-V26-REMEMBER-PENDING", quote: "记住：项目还没确认", slot: "项目确认", keywords: ["项目", "确认"] }]);
      else if (all.includes("v26resolveverified")) reply = memChunk([{ op: "resolve", target_id: relatedId25("账户验证"), summary: "用户已通过账户验证", detail: "验证通过。L2-V26-RESOLVED", quote: "验证通过了", slot: "账户验证", resolution: "resolved", keywords: ["账户", "验证"] }]);
      else if (all.includes("v15autodelay")) { await sleep(1500); reply = memChunk([{ kind: "preference", topic: "运动", summary: "用户喜欢傍晚散步", detail: "延迟抽取的细节。L2-DELAY-DETAIL", quote: "我喜欢傍晚散步", slot: "运动习惯" }]); }
      else if (all.includes("v15autosave") || all.includes("v15autodup")) reply = memChunk([{ kind: "preference", topic: "饮品", summary: "用户喜欢喝乌龙茶", detail: "用户说喜欢喝乌龙茶，尤其是清香型。L2-AUTO-DETAIL", quote: "我喜欢喝乌龙茶", slot: "饮品偏好" }]);
      else if (all.includes("v15autoupdate")) reply = memChunk([{ kind: "preference", topic: "饮品", summary: "用户现在更喜欢喝美式咖啡", detail: "用户更正：现在更喜欢美式咖啡。L2-AUTO-V2", quote: "其实我更喜欢喝美式咖啡", slot: "饮品偏好" }]);
      else if (all.includes("v15autosensitive")) reply = memChunk([{ kind: "fact", topic: "账户", summary: "用户的 API Key 是 sk-abc123456789", detail: "API Key 是 sk-abc123456789", quote: "我的 API Key 是 sk-abc123456789", slot: "凭证" }]);
      else if (all.includes("v15autobadjson")) reply = "这不是 JSON，只是一段失败输出";
      else if (all.includes("v17autoresolve")) reply = memChunk([{ kind: "project", topic: "任务", summary: "论文已经提交", detail: "论文已提交，等待答辩。L2-V17-RESOLVED", quote: "我的论文已经交了", slot: "论文状态", keywords: ["论文", "提交"], resolution: "resolved" }]);
      else if (all.includes("v16autokw")) reply = memChunk([{ kind: "preference", topic: "饮品偏好", summary: "用户偏爱拿铁", detail: "用户喜欢拿铁咖啡，通常会点热拿铁。L2-KW-DETAIL", quote: "我平时爱喝拿铁", slot: "拿铁偏好", keywords: ["拿铁", "咖啡", "牛奶", "饮品"] }]);
      else if (all.includes("v15autoslot")) reply = memChunk([{ kind: "fact", topic: "项目", summary: "轻舟项目采用单文件 UI 与 Rust 核心", detail: "项目架构决定：Rust 核心 + 单文件 HTML UI。L2-SLOT", quote: "轻舟是 Rust 核心加单文件 UI", slot: "轻舟架构" }, { kind: "preference", topic: "界面", summary: "用户偏好深色青墨主题", detail: "用户喜欢青墨深色主题。L2-THEME", quote: "我喜欢青墨主题", slot: "主题偏好" }]);
      for (const ch of reply) textChunk(res, ch);
      await sleep(5);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    // v18 rolling context summary: separate marker/purpose, no tools, max_tokens capped.
    const isContextCompact = messages.some((m) => m.role === "system" && String(m.content || "").includes("上下文压缩摘要器"));
    if (isContextCompact) {
      const all = messages.map((m) => typeof m.content === "string" ? m.content : "").join("\n");
      if (all.includes("v18compactfail")) { res.writeHead(500, { "content-type": "application/json" }); return res.end(JSON.stringify({ error: { message: "mock context compact failure" } })); }
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache", connection: "keep-alive" });
      let reply = "早期对话摘要：保留了用户目标、关键事实、决定与待办；细节可能省略。";
      const sawA = all.includes("V18-ROLLING-A") || all.includes("V18-SUMMARY-A");
      if (sawA && all.includes("V18-ROLLING-B")) reply = "V18-SUMMARY-AB 滚动合并摘要：保留目标、决定、待办与新增段要点。";
      else if (all.includes("V18-ROLLING-A")) reply = "V18-SUMMARY-A 首次滚动摘要：保留目标、决定与待办。";
      if (all.includes("v18compactfence")) reply = "```text\n" + reply + "\n```";
      for (const ch of reply) textChunk(res, ch);
      await sleep(5); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (allUserText.includes("schedfail")) {
      res.writeHead(500, { "content-type": "application/json" });
      return res.end(JSON.stringify({ error: { message: "mock scheduled provider failure" } }));
    }
    // Simulate a non-vision provider rejecting a request that carries image_url parts.
    if (lastUserImages.length > 0 && allUserText.includes("viewimg reject")) {
      res.writeHead(400, { "content-type": "application/json" });
      return res.end(JSON.stringify({ error: { message: "this model does not support image_url input" } }));
    }
    res.writeHead(200, {
      "content-type": "text/event-stream",
      "cache-control": "no-cache",
      connection: "keep-alive",
    });


    // v42: model-invoked generic TTS tool (speak_text) scenario.
    if (userText.includes("v42speak")) {
      if (!sawToolResult) {
        toolChunk(res, "call_v42_speak", "speak_text", JSON.stringify({ text: "你好，轻舟现在可以用语音自己说话了。", speed: 1.0 }));
      } else {
        textChunk(res, "轻舟已通过语音工具朗读完成。");
      }
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (!sawViewImageResult && userText.includes("viewimg") && hasViewTool) {
      let args = { name: "view-shot.png" };
      if (userText.includes("badargs")) args = {};
      else if (userText.includes("badnotimg")) args = { path: "view-note.md" };
      else if (userText.includes("badtraversal")) args = { path: "../config.json" };
      else if (userText.includes("badoversize")) args = { path: "view-huge.png" };
      else if (userText.includes("badmissing")) args = { path: "missing.png" };
      if (userText.includes("multi")) {
        toolChunks(res, [
          { id: "call_view_multi_1", name: "view_image", args: JSON.stringify({ name: "view-shot.png" }) },
          { id: "call_view_multi_2", name: "view_image", args: JSON.stringify({ path: "view-shot2.png" }) },
        ]);
      } else {
        toolChunk(res, "call_view_1", "view_image", JSON.stringify(args));
      }
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("foldflow")) {
      if (!sawToolResult) {
        toolChunk(res, "call_fold_1", "get_time", "{}");
        await sleep(10);
        res.write("data: [DONE]\n\n");
        return res.end();
      }
      for (const part of ["前半段流式回答。", "后半段流式回答。"]) {
        textChunk(res, part);
        await sleep(120);
      }
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("multitext")) {
      if (!sawToolResult) {
        textChunk(res, "第一段回答。");
        toolChunk(res, "call_multitext_1", "calc", JSON.stringify({ expr: "6*7" }));
        await sleep(10);
        res.write("data: [DONE]\n\n");
        return res.end();
      }
      for (const ch of "第二段回答。") { textChunk(res, ch); await sleep(4); }
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("schedv12")) {
      if (!sawToolResult) {
        toolChunks(res, [
          { id: "call_sched_write", name: "workspace_write", args: JSON.stringify({ path: "sched-should-not-exist.txt", content: "x", mode: "overwrite" }) },
          { id: "call_sched_todo", name: "todo_list", args: "{}" },
          { id: "call_sched_deny_todo_update", name: "todo_update", args: JSON.stringify({ id: "t-unattended", done: true }) },
          { id: "call_sched_deny_schedule_create", name: "schedule_create", args: JSON.stringify({ name: "不应创建", prompt: "x", run_at: "2030-01-01 08:00", repeat: "once" }) },
          { id: "call_sched_allow_list", name: "schedule_list", args: "{}" },
          { id: "call_sched_deny_plugin_create", name: "plugin_create", args: JSON.stringify({ id: "unattended-should-not-exist", name: "无人值守不能建", version: "1.0.0", description: "x", tools: [] }) },
          { id: "call_sched_deny_plugin_update", name: "plugin_update", args: JSON.stringify({ id: "any-local" }) },
          { id: "call_sched_allow_plugin_list", name: "plugin_list", args: "{}" },
        ]);
      } else {
        textChunk(res, "定时任务总结：已查看待办。");
      }
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    function bjLocalFuture(days, hh, mm) {
      const nb = new Date(Date.now() + 8 * 3600000);
      const b = new Date(Date.UTC(nb.getUTCFullYear(), nb.getUTCMonth(), nb.getUTCDate() + days, hh - 8, mm, 0, 0));
      const bj = new Date(b.getTime() + 8 * 3600000);
      const p2 = (n) => String(n).padStart(2, "0");
      return bj.getUTCFullYear() + "-" + p2(bj.getUTCMonth() + 1) + "-" + p2(bj.getUTCDate()) + " " + p2(bj.getUTCHours()) + ":" + p2(bj.getUTCMinutes());
    }
    if (userText.includes("v20skilllist")) {
      if (!sawToolResult) toolChunks(res, [
        { id: "call_v20_skill_list", name: "skill_list", args: "{}" },
        { id: "call_v20_skill_read", name: "skill_read", args: JSON.stringify({ id: "long-doc-summary", file: "templates/summary.md" }) }
      ]);
      else textChunk(res, "验收技能列表与参考文件已读取。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v20skillcreate")) {
      if (!sawToolResult) toolChunk(res, "call_v20_skill_create", "skill_create", JSON.stringify({ id: "accept-skill", name: "验收技能", version: "1.0.0", description: "验收创建技能", trigger: "用户要求验收技能时", body: "# 验收步骤\n先读技能结果", references: { "references/a.txt": "验收参考 A" } }));
      else textChunk(res, "验收技能已创建。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v20skillread")) {
      if (!sawToolResult) toolChunk(res, "call_v20_skill_read_created", "skill_read", JSON.stringify({ id: "accept-skill", file: "references/a.txt" }));
      else textChunk(res, "验收技能内容已读取。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    // v24: model-authored local declarative HTTP plugin lifecycle via real model tool protocol.
    const v24Url = (p) => "http://127.0.0.1:" + PORT + p;
    const v24Tool = (name, extra) => Object.assign({
      name, description: "验收声明式工具 " + name,
      input_schema: { type: "object", properties: { city: { type: "string" } }, required: ["city"] },
      method: "GET", url_template: v24Url("/v24-plugin-echo?city={city}"),
      headers: { Authorization: "Bearer {{secret.API_KEY}}" },
      allowed_domains: ["127.0.0.1"], timeout_ms: 5000, max_response_bytes: 2048
    }, extra || {});
    const v24ToolsV1 = () => [
      v24Tool("lookup"),
      v24Tool("note", { description: "验收写操作工具", method: "POST", url_template: v24Url("/v24-plugin-write"), headers: {}, body_template: "{\"city\":\"{city}\"}", read_only: false, requires_approval: true })
    ];
    const v24ToolsV2 = () => [
      v24Tool("lookup"),
      v24Tool("lookup2"),
      v24Tool("note", { description: "验收写操作工具", method: "POST", url_template: v24Url("/v24-plugin-write"), headers: {}, body_template: "{\"city\":\"{city}\"}", read_only: false, requires_approval: true })
    ];
    const v24Manifest = (id, version, description, tools) => ({
      format: "qingzhou-plugin", schema: 1, id, name: "验收本地天气", version, description,
      secrets: [{ key: "API_KEY", label: "验收密钥", description: "用户之后在扩展页填写", required: false }],
      tools
    });
    if (userText.includes("v24plugincreatedeny")) {
      if (!sawToolResult) toolChunk(res, "call_v24_create_deny", "plugin_create", JSON.stringify({ manifest: v24Manifest("v24-denied", "1.0.0", "被拒绝的本地插件", v24ToolsV1()) }));
      else textChunk(res, "验收插件创建被拒绝。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v24pluginbad")) {
      if (!sawToolResult) { const badM = v24Manifest("v24-bad", "1.0.0", "带代码字段的坏插件", v24ToolsV1()); badM.code = "console.log('must-not-run')"; toolChunk(res, "call_v24_bad", "plugin_create", JSON.stringify({ manifest: badM })); }
      else textChunk(res, "验收坏插件被拒绝。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v24plugincreate")) {
      if (!sawToolResult) toolChunk(res, "call_v24_create", "plugin_create", JSON.stringify({ manifest: v24Manifest("v24-weather", "1.0.0", "模型起草的本地验收插件 v1", v24ToolsV1()) }));
      else if (toolResults.includes("已创建本地声明式 HTTP 插件") && !toolResults.includes("外部插件返回")) toolChunk(res, "call_v24_lookup", "plugin__v24-weather__lookup", JSON.stringify({ city: "上海" }));
      else textChunk(res, "验收本地插件创建并动态调用完成。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v24pluginupdatedeny")) {
      if (!sawToolResult) toolChunk(res, "call_v24_update_deny", "plugin_update", JSON.stringify({ id: "v24-weather", version: "9.9.9", description: "被拒绝的更新" }));
      else textChunk(res, "验收插件更新被拒绝。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v24pluginupdate")) {
      if (!sawToolResult) toolChunk(res, "call_v24_update", "plugin_update", JSON.stringify({ id: "v24-weather", version: "1.1.0", description: "模型更新的本地验收插件 v1.1", tools: v24ToolsV2() }));
      else if (toolResults.includes("已更新本地插件") && !toolResults.includes("外部插件返回")) toolChunk(res, "call_v24_lookup2", "plugin__v24-weather__lookup2", JSON.stringify({ city: "北京" }));
      else textChunk(res, "验收本地插件更新并刷新动态工具完成。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v24pluginlist")) {
      if (!sawToolResult) toolChunks(res, [
        { id: "call_v24_list", name: "plugin_list", args: "{}" },
        { id: "call_v24_read", name: "plugin_read", args: JSON.stringify({ id: "v24-weather" }) }
      ]);
      else textChunk(res, "验收插件列表与详情已读取。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v24pluginecho")) {
      if (!sawToolResult) toolChunk(res, "call_v24_echo", "plugin__v24-weather__lookup", JSON.stringify({ city: "杭州" }));
      else textChunk(res, "验收本地插件密钥脱敏调用完成。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v24pluginwrite")) {
      if (!sawToolResult) toolChunk(res, "call_v24_write", "plugin__v24-weather__note", JSON.stringify({ city: "上海" }));
      else textChunk(res, "验收本地插件写操作完成。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v24pluginrollback")) {
      if (!sawToolResult) toolChunk(res, "call_v24_rollback", "plugin_rollback", JSON.stringify({ id: "v24-weather" }));
      else textChunk(res, "验收本地插件回滚完成。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v20pluginwrite")) {
      if (!sawToolResult) toolChunk(res, "call_v20_plugin_write", "plugin__ext-echo__set", JSON.stringify({ msg: "v20-write-msg" }));
      else textChunk(res, "插件写工具已完成。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v20plugin")) {
      if (!sawToolResult) toolChunk(res, "call_v20_plugin_echo", "plugin__ext-echo__echo", JSON.stringify({ msg: "v20-plugin-msg" }));
      else textChunk(res, "插件只读工具已完成。");
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v13time") && !sawToolResult) {
      toolChunk(res, "call_v13_time", "get_time", "{}");
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("v13todo") && !userText.includes("v13todoupdate")) {
      if (!sawToolResult) {
        toolChunk(res, "call_v13_todo_add", "todo_add", JSON.stringify({ text: "交作业", remind_at: bjLocalFuture(1, 8, 0) }));
      } else {
        textChunk(res, "已添加待办提醒。");
      }
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("v13todoupdate")) {
      const trs = sinceUser.filter((m) => m.role === "tool");
      if (trs.length === 0) {
        const mid = /t-[0-9a-f]+/.exec(userText);
        const args = { id: mid ? mid[0] : "t-missing", text: "交数学作业", remind_at: bjLocalFuture(1, 9, 30), done: true };
        if (userText.includes("cleartodo")) args.remind_at = "";
        toolChunk(res, "call_v13_todo_update", "todo_update", JSON.stringify(args));
      } else {
        textChunk(res, "已更新待办。");
      }
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("v13schedule") && !userText.includes("v13scheduleupdate") && !userText.includes("v13scheduledelete")) {
      if (!sawToolResult) {
        toolChunk(res, "call_v13_schedule_create", "schedule_create", JSON.stringify({ name: "v13晨间汇报", prompt: "总结未完成待办", run_at: bjLocalFuture(2, 8, 0), repeat: "daily" }));
      } else {
        textChunk(res, "已创建定时任务。");
      }
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("v13scheduleupdate")) {
      const trs = sinceUser.filter((m) => m.role === "tool");
      if (trs.length === 0) {
        const mid = /task-[0-9a-f]+/.exec(userText);
        toolChunk(res, "call_v13_schedule_update", "schedule_update", JSON.stringify({ id: mid ? mid[0] : "task-missing", name: "v13改后的任务", run_at: bjLocalFuture(3, 9, 15), repeat: "once", enabled: true }));
      } else {
        textChunk(res, "已更新定时任务。");
      }
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("v13scheduledelete")) {
      const trs = sinceUser.filter((m) => m.role === "tool");
      if (trs.length === 0) {
        const mid = /task-[0-9a-f]+/.exec(userText);
        toolChunk(res, "call_v13_schedule_delete", "schedule_delete", JSON.stringify({ id: mid ? mid[0] : "task-missing" }));
      } else {
        textChunk(res, "已删除定时任务。");
      }
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    // v15 memory tool scenarios (read-only recall/get and approval-gated save/update).
    if (userText.includes("v15memrecall") && !sawToolResult) {
      toolChunk(res, "call_v15_mem_recall", "memory_recall", JSON.stringify({ query: "咖啡" }));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v15memget") && !sawToolResult) {
      const mid = /m-[0-9a-f]+/.exec(userText);
      toolChunk(res, "call_v15_mem_get", "memory_get", JSON.stringify({ id: mid ? mid[0] : "m-missing" }));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v15memsave") && !sawToolResult) {
      toolChunk(res, "call_v15_mem_save", "memory_save", JSON.stringify({ kind: "preference", topic: "界面偏好", summary: "用户偏好青墨深色主题", detail: "L2-MANUAL-TOOL-DETAIL 来自模型保存", quote: "我喜欢青墨主题", slot: "主题偏好" }));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v15memupdate") && !sawToolResult) {
      const mid = /m-[0-9a-f]+/.exec(userText);
      toolChunk(res, "call_v15_mem_update", "memory_update", JSON.stringify({ id: mid ? mid[0] : "m-missing", summary: "用户偏好青墨深色主题（已确认）", detail: "L2-MANUAL-TOOL-V2" }));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    // v16 retrieval scenarios: real memory_recall/memory_search tool args, including CJK long queries.
    if (userText.includes("v16recall") && !sawToolResult) {
      let query = "我平时喜欢喝什么咖啡";
      const extra = {};
      if (userText.includes("mixed")) query = "Rust核心和单文件UI怎么配合？";
      else if (userText.includes("single")) query = "茶";
      else if (userText.includes("stop")) query = "的了吗";
      else if (userText.includes("punct")) query = "咖啡，美式！";
      else if (userText.includes("sem") || userText.includes("true") || userText.includes("false")) query = "饮料";
      else if (userText.includes("fail")) query = "扩展失败饮料";
      else if (userText.includes("badjson")) query = "坏JSON饮料";
      else if (userText.includes("kw")) query = "牛奶";
      else if (userText.includes("topic")) { query = "咖啡"; extra.topic = "饮品偏好"; }
      if (userText.includes("history")) extra.include_history = true;
      if (userText.includes("expandtrue")) extra.expand = true;
      if (userText.includes("expandfalse")) extra.expand = false;
      toolChunk(res, "call_v16_recall", "memory_recall", JSON.stringify(Object.assign({ query }, extra)));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v16search") && !sawToolResult) {
      const query = userText.includes("mixed") ? "Rust核心怎么配合？" : "我平时喜欢喝什么咖啡";
      toolChunk(res, "call_v16_search", "memory_search", JSON.stringify({ query }));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    // v17 retrieval/status/resolved scenarios.
    if (userText.includes("v17recall") && !sawToolResult) {
      const args = { query: "饮品偏好" };
      if (userText.includes("embed")) args.query = "你还记得我的饮品偏好是什么吗";
      else if (userText.includes("history")) { args.query = "咖啡"; args.include_history = true; }
      else if (userText.includes("activeonly")) args.query = "咖啡";
      else if (userText.includes("oldonly")) { args.query = "旧版专属细节"; args.include_history = true; }
      else if (userText.includes("resolved")) args.query = "论文提交了吗";
      else if (userText.includes("pending")) args.query = "还有哪些待办没做";
      toolChunk(res, "call_v17_recall", "memory_recall", JSON.stringify(args));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v17update") && !sawToolResult) {
      const mid = /m-[0-9a-f]+/.exec(userText);
      const args = { id: mid ? mid[0] : "m-missing" };
      if (userText.includes("reopen")) args.resolved = false; else args.resolved = true;
      toolChunk(res, "call_v17_update", "memory_update", JSON.stringify(args));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    // v19 memory tool scenarios: clear save wording, in-place metadata, content version, exact-slot current first.
    if (userText.includes("v19tool save first") && !sawToolResult) {
      toolChunk(res, "call_v19_save1", "memory_save", JSON.stringify({ kind: "fact", topic: "v19工具", summary: "v19工具旧摘要", detail: "L2-V19-TOOL-OLD", quote: "v19旧引用", slot: "v19工具槽" }));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v19tool save second") && !sawToolResult) {
      toolChunk(res, "call_v19_save2", "memory_save", JSON.stringify({ kind: "fact", topic: "v19工具", summary: "v19工具新摘要", detail: "L2-V19-TOOL-NEW", quote: "v19新引用", slot: "v19工具槽" }));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v19tool meta") && !sawToolResult) {
      const mid = /m-[0-9a-f]+/.exec(userText);
      toolChunk(res, "call_v19_meta", "memory_update", JSON.stringify({ id: mid ? mid[0] : "m-missing", resolved: true, keywords: ["v19kw", "别名"], quote: "v19工具改引用" }));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v19tool content") && !sawToolResult) {
      const mid = /m-[0-9a-f]+/.exec(userText);
      toolChunk(res, "call_v19_content", "memory_update", JSON.stringify({ id: mid ? mid[0] : "m-missing", summary: "v19工具真正改内容", detail: "L2-V19-TOOL-CONTENT" }));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    if (userText.includes("v19tool recall") && !sawToolResult) {
      const args = { query: "qingzhou-memory-system-test-v19" };
      if (userText.includes("history")) args.include_history = true;
      if (userText.includes("recalldup")) { args.query = "v19-dup-slot"; args.include_history = true; }
      toolChunk(res, "call_v19_recall", "memory_recall", JSON.stringify(args));
      await sleep(10); res.write("data: [DONE]\n\n"); return res.end();
    }
    // v27: Office tools + permission modes + unattended write denial.
    if (userText.includes("v27officeflow")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) {
        toolChunk(res, "call_v27_office_create", "office_create", JSON.stringify({ path: "v27/agent.docx", blocks: [ { type: "heading", text: "v27 自动验收", level: 1 }, { type: "paragraph", text: "由 mock 模型触发创建 Word 文档" } ] }));
      } else if (toolsDone === 1) {
        toolChunk(res, "call_v27_office_edit", "office_edit", JSON.stringify({ path: "v27/agent.docx", ops: [ { op: "append_paragraph", text: "第二次调用追加的段落" } ] }));
      } else { textChunk(res, "v27officeflow 完成"); }
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v27autowrite") || userText.includes("v27unattendedwrite")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) {
        toolChunk(res, "call_v27_write", "workspace_write", JSON.stringify({ path: "v27/auto.txt", content: "v27 auto allowed content", mode: "overwrite" }));
      } else { textChunk(res, "v27write 完成"); }
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v27memorydelete")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) { toolChunk(res, "call_v27_memdel", "memory_delete", JSON.stringify({ id: "m-v27-does-not-exist" })); }
      else { textChunk(res, "v27memdel 完成"); }
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v27plugincreate")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) { toolChunk(res, "call_v27_plugcreate", "plugin_create", JSON.stringify({ name: "v27-auto-plugin" })); }
      else { textChunk(res, "v27plugincreate 完成"); }
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    // v28: sandboxed code_run scenarios.
    if (userText.includes("v28coderun")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) {
        toolChunk(res, "call_v28_code_run", "code_run", JSON.stringify({
          code: "const xs = input.filter(x => x % 2 === 0); print('even=' + xs.length); return xs.reduce((a, b) => a + b, 0);",
          input: [1, 2, 3, 4, 5, 6],
          timeout_ms: 2000,
        }));
      } else { textChunk(res, "v28coderun 完成"); }
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v28timeout")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) { toolChunk(res, "call_v28_timeout", "code_run", JSON.stringify({ code: "while (true) {}", timeout_ms: 120 })); }
      else { textChunk(res, "v28timeout 完成"); }
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v28hostprobe")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) { toolChunk(res, "call_v28_hostprobe", "code_run", JSON.stringify({ code: "return [typeof require, typeof process, typeof fetch, typeof fs, typeof globalThis.__qz_log].join(',')" })); }
      else { textChunk(res, "v28hostprobe 完成"); }
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    // v30: code_run host helpers (workspace read/write, fetch approval, output caps) + phone control.
    if (userText.includes("v30dirflagless")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_flagless", "code_run", JSON.stringify({ code: "return qz.fs.write('v30/noflag.txt', 'blocked');" }));
      else textChunk(res, "v30dirflagless 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30dirreject")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_reject", "code_run", JSON.stringify({ code: "return qz.fs.write('v30/rejected.txt', 'rejected');", allow_write: true }));
      else textChunk(res, "v30dirreject 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30dirapprove")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_approve", "code_run", JSON.stringify({ code: "return qz.fs.write('v30/approved.txt', 'approved-by-user');", allow_write: true }));
      else textChunk(res, "v30dirapprove 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30dirauto")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_auto", "code_run", JSON.stringify({ code: "return qz.fs.write('v30/auto.txt', 'auto-allowed');", allow_write: true }));
      else textChunk(res, "v30dirauto 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30dirfull")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_full", "code_run", JSON.stringify({ code: "return qz.fs.write('v30/full.txt', 'full-allowed');", allow_write: true }));
      else textChunk(res, "v30dirfull 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30dirwrite")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_write", "code_run", JSON.stringify({ code: "return qz.fs.write('v30/out.txt', 'HELLO-V30-WRITE');", allow_write: true }));
      else textChunk(res, "v30dirwrite 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30dirread")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_read", "code_run", JSON.stringify({ code: "return [qz.fs.exists('v30/out.txt'), qz.fs.read('v30/out.txt'), qz.fs.list('v30').length].join('|');" }));
      else textChunk(res, "v30dirread 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30dirunattendwrite")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_unattend_write", "code_run", JSON.stringify({ code: "return qz.fs.write('v30/unattended.txt', 'nope');", allow_write: true }));
      else textChunk(res, "v30dirunattendwrite 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30dirunattendread")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_unattend_read", "code_run", JSON.stringify({ code: "return qz.fs.read('v30/out.txt');" }));
      else textChunk(res, "v30dirunattendread 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30codefetch")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_fetch", "code_run", JSON.stringify({ code: "return qz.fetch({url: 'http://127.0.0.1:9/v30-fetch', timeout_ms: 300});", allow_network: true }));
      else textChunk(res, "v30codefetch 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30codetrunc")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_trunc", "code_run", JSON.stringify({ code: "return 'x'.repeat(60000);" }));
      else textChunk(res, "v30codetrunc 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30codehost")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_host", "code_run", JSON.stringify({ code: "return [typeof qz, Object.isFrozen(qz), typeof qz.fs.read, typeof qz.fetch, typeof globalThis.__qz_host].join(',');" }));
      else textChunk(res, "v30codehost 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30phonestatus")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_phone_status", "phone_status", "{}");
      else textChunk(res, "v30phonestatus 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30phonesnapshot")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_phone_snapshot", "phone_snapshot", "{}");
      else textChunk(res, "v30phonesnapshot 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v35phoneopenname")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v35_phone_open_name", "phone_open_app", JSON.stringify({ app_name: "示例应用" }));
      else textChunk(res, "v35phoneopenname 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v35phoneopensec")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v35_phone_open_sec", "phone_open_app", JSON.stringify({ app_name: "手机管家" }));
      else textChunk(res, "v35phoneopensec 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v35phoneopen")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v35_phone_open", "phone_open_app", JSON.stringify({ package: "com.example.demo" }));
      else textChunk(res, "v35phoneopen 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30phonetap")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_phone_tap", "phone_tap", JSON.stringify({ x: 120, y: 340 }));
      else textChunk(res, "v30phonetap 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30phonelongpress")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_phone_long", "phone_long_press", JSON.stringify({ x: 120, y: 340, duration_ms: 700 }));
      else textChunk(res, "v30phonelongpress 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30phoneswipe")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_phone_swipe", "phone_swipe", JSON.stringify({ x1: 10, y1: 20, x2: 30, y2: 40 }));
      else textChunk(res, "v30phoneswipe 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30phonekey")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_phone_key", "phone_key", JSON.stringify({ key: "back" }));
      else textChunk(res, "v30phonekey 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30phoneinput")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_phone_snap_for_input", "phone_snapshot", "{}");
      else if (toolsDone === 1) {
        const rm = String(toolResults || "").match(/\[(r\d+-\d+)\]/);
        const ref = rm ? rm[1] : "r-missing-1";
        toolChunk(res, "call_v30_phone_input", "phone_input", JSON.stringify({ ref: ref, text: "V30-ACCEPT-SECRET-INPUT-777", clear: true }));
      } else textChunk(res, "v30phoneinput 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30phonescreenshot")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_phone_shot", "phone_screenshot", "{}");
      else textChunk(res, "v30phonescreenshot 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v30phonehighrisk")) {
      const toolsDone = sinceUser.filter((m) => m.role === "tool").length;
      if (toolsDone === 0) toolChunk(res, "call_v30_phone_snap_hr", "phone_snapshot", "{}");
      else if (toolsDone === 1) toolChunk(res, "call_v30_phone_tap_hr", "phone_tap", JSON.stringify({ x: 60, y: 60 }));
      else textChunk(res, "v30phonehighrisk 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    // v31: select the first exposed mcp__v31leak__ tool (used for metadata secret-echo test).
    if (userText.includes("v31mcppick")) {
      const donePick = sinceUser.filter((m) => m.role === "tool").length;
      if (donePick === 0) {
        const picked = (payload.tools || []).find((t) => t && t.function && String(t.function.name || "").startsWith("mcp__v31leak__"));
        if (picked) toolChunk(res, "call_v31mcppick", picked.function.name, "{}");
        else textChunk(res, "v31mcppick 找不到已暴露工具");
      } else {
        textChunk(res, "v31mcppick 完成");
      }
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    // v31: remote HTTP MCP tools (approval modes, SSE, isError, disabled, unattended, second server).
    const mcpPrompt31 = [
      ["v31mcpcautious", "mcp__v31mock__echo", { msg: "hello-cautious", secret_arg: "MCP-ARG-SECRET-31", huge: "x".repeat(300) }],
      ["v31mcpauto", "mcp__v31mock__echo", { msg: "hello-auto" }],
      ["v31mcpfull", "mcp__v31mock__echo", { msg: "hello-full" }],
      ["v31mcpsse", "mcp__v31mock__echo", { msg: "hello-sse" }],
      ["v31mcpdisabled", "mcp__v31mock__echo", { msg: "hello-disabled" }],
      ["v31mcpfail", "mcp__v31mock__fail", {}],
      ["v31mcpschedule", "mcp__v31mock__echo", { msg: "hello-schedule" }],
      ["v31mcpsecond", "mcp__v31second__echo", { msg: "hello-second" }],
    ];
    for (const [key31, toolName31, argsObj31] of mcpPrompt31) {
      if (userText.includes(key31)) {
        const toolsDone31 = sinceUser.filter((m) => m.role === "tool").length;
        if (toolsDone31 === 0) toolChunk(res, "call_" + key31, toolName31, JSON.stringify(argsObj31));
        else textChunk(res, key31 + " 完成");
        res.write("data: [DONE]\n\n"); res.end(); return;
      }
    }
    // v32: code plugin tool scenarios (read/write/network/path traversal/registry).
    const codePrompt32 = [
      ["v32codeargsecret", "code__v32code__read", { op: "read", path: "v32/note.txt", token: "V32-ARG-TOKEN-LEAK", api_key: "sk-v32-arg-key-leak", password: "V32-ARG-PASSWORD-LEAK", authorization: "Bearer V32-ARG-AUTH-LEAK", nested: { secret: "V32-NESTED-SECRET-LEAK" }, harmless: "v32-visible-arg" }],
      ["v32coderead", "code__v32code__read", { op: "read", path: "v32/note.txt" }],
      ["v32codewrite", "code__v32code__write", { op: "write", path: "v32/out.txt", content: "HELLO-V32-CODE" }],
      ["v32codenet", "code__v32code__net", { op: "net", url: "https://evil.example.com/x" }],
      ["v32codebadpath", "code__v32code__read", { op: "read", path: "../outside.txt" }],
      ["v32coderegread", "code__v32reg__read", { op: "read", path: "v32/note.txt" }],
    ];
    for (const [key32, toolName32, argsObj32] of codePrompt32) {
      if (userText.includes(key32)) {
        const toolsDone32 = sinceUser.filter((m) => m.role === "tool").length;
        if (toolsDone32 === 0) toolChunk(res, "call_" + key32, toolName32, JSON.stringify(argsObj32));
        else textChunk(res, key32 + " 完成");
        res.write("data: [DONE]\n\n"); res.end(); return;
      }
    }
    // v33: in-app browser tool scenarios.
    if (userText.includes("v33browseropen")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_open", "browser_open", JSON.stringify({ url: "https://example.com/page" }));
      else textChunk(res, "v33browseropen 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserredirect")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_open_redirect", "browser_open", JSON.stringify({ url: "https://example.com/redirect" }));
      else textChunk(res, "v33browserredirect 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browsersnapshot")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_snap", "browser_snapshot", "{}");
      else textChunk(res, "v33browsersnapshot 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserclick")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_snap_click", "browser_snapshot", "{}");
      else if (done === 1) {
        const rm = String(toolResults || "").match(/ref=(r\d+-[a-z0-9]+)/);
        toolChunk(res, "call_v33_click", "browser_click", JSON.stringify({ ref: rm ? rm[1] : "r1-missing" }));
      } else textChunk(res, "v33browserclick 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browsertype")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_snap_type", "browser_snapshot", "{}");
      else if (done === 1) {
        const refs = [...String(toolResults || "").matchAll(/ref=(r\d+-[a-z0-9]+)/g)].map((m) => m[1]);
        toolChunk(res, "call_v33_type", "browser_type", JSON.stringify({ ref: refs[1] || "r2-missing", text: "V33-TYPED-SECRET-999", submit: true }));
      } else textChunk(res, "v33browsertype 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserstale")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_open_stale", "browser_open", JSON.stringify({ url: "https://example.com/page" }));
      else if (done === 1) toolChunk(res, "call_v33_snap_stale", "browser_snapshot", "{}");
      else if (done === 2 || done === 3) {
        const rm = String(toolResults || "").match(/ref=(r\d+-[a-z0-9]+)/);
        toolChunk(res, "call_v33_click_stale_" + done, "browser_click", JSON.stringify({ ref: rm ? rm[1] : "r1-missing" }));
      } else textChunk(res, "v33browserstale 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserscroll")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_scroll", "browser_scroll", JSON.stringify({ dir: "down", amount: 600 }));
      else textChunk(res, "v33browserscroll 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserflow")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_flow_open", "browser_open", JSON.stringify({ url: "https://example.com/page" }));
      else if (done === 1) toolChunk(res, "call_v33_flow_snap", "browser_snapshot", "{}");
      else if (done === 2) toolChunk(res, "call_v33_flow_scroll", "browser_scroll", JSON.stringify({ dir: "down", amount: 600 }));
      else if (done === 3) {
        const rm = String(toolResults || "").match(/ref=(r\d+-[a-z0-9]+)/);
        toolChunk(res, "call_v33_flow_click", "browser_click", JSON.stringify({ ref: rm ? rm[1] : "r1-missing" }));
      }
      else if (done === 4) toolChunk(res, "call_v33_flow_back", "browser_back", "{}");
      else if (done === 5) toolChunk(res, "call_v33_flow_forward", "browser_forward", "{}");
      else if (done === 6) toolChunk(res, "call_v33_flow_close", "browser_close", "{}");
      else if (done === 7) toolChunk(res, "call_v33_flow_status", "browser_status", "{}");
      else textChunk(res, "v33browserflow 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserscreenshot")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_shot_open", "browser_open", JSON.stringify({ url: "https://example.com/page" }));
      else if (done === 1) toolChunk(res, "call_v33_shot", "browser_screenshot", "{}");
      else if (done === 2) {
        const pm = String(toolResults || "").match(/已保存浏览器截图到工作区：([^（\s]+)/);
        toolChunk(res, "call_v33_view_shot", "view_image", JSON.stringify({ path: pm ? pm[1] : "screenshots/browser-missing.png" }));
      } else textChunk(res, "v33browserscreenshot 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserssrf")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_ssrf", "browser_open", JSON.stringify({ url: "http://127.0.0.1/secret" }));
      else textChunk(res, "v33browserssrf 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserplainhttp")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_plain_http", "browser_open", JSON.stringify({ url: "http://example.com/page" }));
      else textChunk(res, "v33browserplainhttp 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserfile")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_file", "browser_open", JSON.stringify({ url: "file:///etc/passwd" }));
      else textChunk(res, "v33browserfile 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserbackground")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_bg", "browser_open", JSON.stringify({ url: "https://example.com/foreground-error" }));
      else textChunk(res, "v33browserbackground 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v33browserunattended")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v33_unattended", "browser_snapshot", "{}");
      else textChunk(res, "v33browserunattended 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    // v36: download_file scenarios
    if (userText.includes("v36downloadssrf")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v36_dl_ssrf", "download_file", JSON.stringify({ url: "https://127.0.0.1/file.bin?token=V36-DOWNLOAD-QUERY-SECRET", path: "downloads/v36.bin", max_bytes: 1048576, timeout_ms: 5000 }));
      else textChunk(res, "v36downloadssrf 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v36downloadhttp")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v36_dl_http", "download_file", JSON.stringify({ url: "http://example.com/file.bin" }));
      else textChunk(res, "v36downloadhttp 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("v36downloadunattended")) {
      const done = sinceUser.filter((m) => m.role === "tool").length;
      if (done === 0) toolChunk(res, "call_v36_dl_unattended", "download_file", JSON.stringify({ url: "https://example.com/file.bin" }));
      else textChunk(res, "v36downloadunattended 完成");
      res.write("data: [DONE]\n\n"); res.end(); return;
    }
    if (userText.includes("followflow")) {
      if (!sawToolResult) {
        textChunk(res, "滚动测试开始。");
        toolChunk(res, "call_follow_1", "get_time", "{}");
        await sleep(10);
        res.write("data: [DONE]\n\n");
        return res.end();
      }
      for (let i = 0; i < 45; i++) {
        textChunk(res, "这是第" + (i + 1) + "段流式回复：上海今天晴，气温较低，外出请记得保暖并注意路面结冰，慢一点走更安全。" + (i === 44 ? "【完】" : "\n"));
        await sleep(90);
        if (res.writableEnded) return;
      }
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("slow")) {
      for (let i = 0; i < 200; i++) {
        textChunk(res, "tick" + i + " ");
        await sleep(120);
        if (res.writableEnded) return;
      }
      res.write("data: [DONE]\n\n");
      return res.end();
    }

    // Always call a tool, so the core hits its round limit and must send a final
    // request without tools.
    // Keep calling a tool for as long as the core offers tools, so the round limit is hit.
    if (userText.includes("loop") && Array.isArray(payload.tools) && payload.tools.length > 0) {
      toolChunk(res, "call_loop_" + Date.now(), "get_time", "{}");
      await sleep(10);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("calc") && !sawToolResult) {
      toolChunk(res, "call_calc_1", "calc", JSON.stringify({ expr: "6*7" }));
      await sleep(20);
      res.write("data: [DONE]\n\n");
      return res.end();
    }
    if (userText.includes("write") && !sawToolResult) {
      toolChunk(
        res,
        "call_write_1",
        "workspace_write",
        JSON.stringify({ path: "note.txt", content: "hello from tool", mode: "overwrite" })
      );
      await sleep(20);
      res.write("data: [DONE]\n\n");
      return res.end();
    }

    if (userText.includes("reason")) {
      sse(res, { choices: [{ index: 0, delta: { reasoning_content: "thinking..." } }] });
      await sleep(20);
    }

    const answer = (sawViewImageResult && lastUserImages.length > 0)
      ? ("我看到了 " + lastUserImages.length + " 张图片。")
      : sawToolResult
        ? "工具结果是：" + toolResults
        : "你好，这是纯文本回答。";
    for (const ch of answer) {
      textChunk(res, ch);
      await sleep(5);
    }
    res.write("data: [DONE]\n\n");
    res.end();
  });
});

server.listen(PORT, "127.0.0.1", () => {
  console.log("mock OpenAI server on http://127.0.0.1:" + PORT + "/v1");
});
