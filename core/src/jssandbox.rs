//! v28: `code_run` — a sandboxed, pure-memory JavaScript computation tool.
//!
//! Design: each call gets a brand-new QuickJS-NG runtime/context on a dedicated
//! OS thread. The JS environment only exposes standard ECMAScript built-ins plus
//! `print(...)` / `console.log(...)` (collected into a bounded buffer) and an
//! optional `input` JSON value. No host objects (no fs, network, process, env,
//! require/import loader, module resolution or binary execution) are registered.
//!
//! Guards: per-call heap limit (QuickJS allocator), max stack size, wall-clock
//! timeout enforced by QuickJS' interrupt handler (and a hard outer wait),
//! code/input/output/log byte caps. The async entry point spawns a plain OS
//! thread so a runaway script never blocks Tokio's async workers.

use rquickjs::{CatchResultExt, Context, Function, Runtime, Value as JsValue};
use serde_json::Value as Json;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_TIMEOUT_MS: u64 = 3_000;
pub const MAX_TIMEOUT_MS: u64 = 10_000;
pub const MAX_CODE_BYTES: usize = 64 * 1024;
pub const MAX_INPUT_BYTES: usize = 256 * 1024;
pub const MAX_OUTPUT_BYTES: usize = 24 * 1024;
const MAX_LOG_BYTES: usize = 16 * 1024;
const MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
const MAX_STACK_BYTES: usize = 512 * 1024;
const THREAD_STACK_BYTES: usize = 2 * 1024 * 1024;
const HARD_WAIT_GRACE_MS: u64 = 500;

/// Fixed wrapper evaluated in the fresh context. User code is compiled separately
/// with `new Function(...)` so arbitrary source text (including `})();`) cannot
/// break out of this wrapper, and a top-level `return` works naturally.
/// The wrapper returns a JSON string describing the outcome; logs go through the
/// native `__qz_log` sink (captured in `print`/`console` before globals are removed).
const SETUP_JS: &str = r#"(function () {
  "use strict";
  var __logFn = __qz_log;
  var __code = __qz_code;
  var __inputJson = (__qz_input === null ? undefined : __qz_input);
  var __stringify = JSON.stringify;
  var __parse = JSON.parse;
  var __String = String;
  var __Error = Error;
  try { delete globalThis.__qz_log; } catch (e0) {}
  try { delete globalThis.__qz_code; } catch (e1) {}
  try { delete globalThis.__qz_input; } catch (e2) {}

  function __short(v) {
    if (typeof v === "string") return v;
    if (v === undefined) return "undefined";
    if (v === null) return "null";
    if (typeof v === "number" || typeof v === "boolean" || typeof v === "bigint") return __String(v);
    if (typeof v === "function") return "[Function " + (v.name || "anonymous") + "]";
    if (typeof v === "symbol") return __String(v);
    try { if (v instanceof __Error) return (v.name || "Error") + (v.message ? ": " + v.message : ""); } catch (e) {}
    try {
      var out = __stringify(v);
      return out === undefined ? __String(v) : out;
    } catch (e3) {
      return "[对象无法序列化]";
    }
  }

  function print() {
    var parts = [];
    for (var i = 0; i < arguments.length; i++) parts.push(__short(arguments[i]));
    __logFn(parts.join(" "));
  }
  var console = { log: print, info: print, warn: print, error: print, debug: print, trace: print };

  function __describe(e) {
    try {
      if (e instanceof __Error) return (e.name || "Error") + (e.message ? ": " + e.message : "");
      return __short(e);
    } catch (e4) {
      return "Error";
    }
  }

  function __fmtResult(v) {
    var t = typeof v;
    if (v === null) return "null";
    if (t === "string") return v;
    if (t === "number" || t === "boolean" || t === "bigint") return __String(v);
    if (t === "undefined") return "undefined";
    if (t === "function") return "[Function " + (v.name || "anonymous") + "]";
    if (t === "symbol") return __String(v);
    try { if (v instanceof __Error) return (v.name || "Error") + (v.message ? ": " + v.message : ""); } catch (e5) {}
    try {
      var out = __stringify(v, function (k, val) { return typeof val === "bigint" ? __String(val) + "n" : val; });
      return out === undefined ? __String(v) : out;
    } catch (e6) {
      var seen = [];
      try {
        var out2 = __stringify(v, function (k, val) {
          if (typeof val === "bigint") return __String(val) + "n";
          if (val && typeof val === "object") {
            if (seen.indexOf(val) >= 0) return "[Circular]";
            seen.push(val);
          }
          return val;
        });
        return out2 === undefined ? __String(v) : out2;
      } catch (e7) {
        return "[返回值无法序列化: " + __short(e7) + "]";
      }
    }
  }

  var input;
  if (__inputJson !== undefined) {
    try { input = __parse(__inputJson); }
    catch (e8) { return __stringify({ ok: false, kind: "input", error: __describe(e8) }); }
  }

  var fn;
  try { fn = new Function("input", "print", "console", __code); }
  catch (e9) { return __stringify({ ok: false, kind: "syntax", error: __describe(e9) }); }

  var ret;
  try { ret = fn(input, print, console); }
  catch (e10) { return __stringify({ ok: false, kind: "runtime", error: __describe(e10) }); }

  try {
    if (ret !== null && (typeof ret === "object" || typeof ret === "function") && typeof ret.then === "function") {
      return __stringify({ ok: false, kind: "async", error: "returned a Promise/thenable" });
    }
  } catch (e11) {
    return __stringify({ ok: false, kind: "runtime", error: __describe(e11) });
  }
  var hasResult = ret !== undefined;
  return __stringify({ ok: true, has_result: hasResult, result: hasResult ? __fmtResult(ret) : "" });
})()"#;

#[derive(Clone, Default)]
struct LogBuffer {
    text: String,
    dropped: usize,
}

struct EvalOutcome {
    ok: bool,
    kind: String,
    error: String,
    has_result: bool,
    result: String,
}

fn parse_args(args: &Json) -> Result<(String, Option<String>, u64), String> {
    let code = args
        .get("code")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing or non-string argument: code".to_string())?;
    if code.trim().is_empty() {
        return Err("code 不能为空；请提供要同步执行的 JavaScript 函数体".into());
    }
    if code.len() > MAX_CODE_BYTES {
        return Err(format!("code 过长（{} 字节，上限 {} 字节）", code.len(), MAX_CODE_BYTES));
    }
    let input_json = match args.get("input") {
        None => None,
        Some(v) => {
            let s = serde_json::to_string(v).map_err(|e| format!("input 无法序列化为 JSON：{}", e))?;
            if s.len() > MAX_INPUT_BYTES {
                return Err(format!("input 过大（序列化后 {} 字节，上限 {} 字节）；请先在脚本外精简数据或分页处理", s.len(), MAX_INPUT_BYTES));
            }
            Some(s)
        }
    };
    let timeout_ms = match args.get("timeout_ms") {
        None | Some(Json::Null) => DEFAULT_TIMEOUT_MS,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| "timeout_ms 必须是正整数（毫秒，1–10000）".to_string())?;
            if n == 0 {
                return Err("timeout_ms 必须是正整数（毫秒，1–10000）".into());
            }
            n.min(MAX_TIMEOUT_MS)
        }
    };
    Ok((code.to_string(), input_json, timeout_ms))
}

fn cap_output(s: String) -> String {
    if s.len() <= MAX_OUTPUT_BYTES { return s; }
    let orig = s.len();
    let mut cut = MAX_OUTPUT_BYTES;
    while cut > 0 && !s.is_char_boundary(cut) { cut -= 1; }
    let marker = format!("\n…（输出已截断：原长 {} 字节，仅保留前 {} 字节；请减少 print/console.log 输出或缩小返回值，分批处理）", orig, cut);
    let mut out = String::with_capacity(cut + marker.len());
    out.push_str(&s[..cut]);
    out.push_str(&marker);
    out
}

fn logs_prefix(logs: &LogBuffer) -> String {
    let mut s = logs.text.clone();
    if logs.dropped > 0 {
        if !s.is_empty() { s.push('\n'); }
        s.push_str(&format!("（另有 {} 条日志因超过 {}KB 日志缓冲上限被丢弃）", logs.dropped, MAX_LOG_BYTES / 1024));
    }
    s
}

fn append_logs(logs: &LogBuffer, body: &str) -> String {
    let prefix = logs_prefix(logs);
    if prefix.is_empty() { body.to_string() } else if body.is_empty() { prefix } else { format!("{}\n{}", prefix, body) }
}

fn timeout_body(timeout_ms: u64) -> String {
    format!("脚本执行超时（{}ms），已强制中止。请检查是否有死循环或过大的计算；可减少数据量、简化代码，或增大 timeout_ms（最大 {}ms）。", timeout_ms, MAX_TIMEOUT_MS)
}

fn handle_outcome(o: EvalOutcome, logs: &LogBuffer) -> Result<String, String> {
    if !o.ok {
        let body = match o.kind.as_str() {
            "syntax" => format!("语法错误：{}", o.error),
            "input" => format!("输入错误：{}", o.error),
            "async" => "不支持的异步脚本：code_run 只同步执行，不支持 Promise/async/await/定时器；请改为同步计算并直接 return 结果。".to_string(),
            _ => {
                let low = o.error.to_ascii_lowercase();
                if low.contains("out of memory") || low.contains("allocation") {
                    format!("错误：脚本运行内存超过 {}MB 上限，已被中止。请分批处理或减少数据量。", MEMORY_LIMIT_BYTES / (1024 * 1024))
                } else if low.contains("stack overflow") || low.contains("call stack") || low.contains("recursion") {
                    format!("错误：递归或调用栈超过上限，已被中止（{}）。", o.error)
                } else {
                    format!("运行时异常：{}", o.error)
                }
            }
        };
        return Err(cap_output(append_logs(logs, &body)));
    }
    let prefix = logs_prefix(logs);
    let mut out = String::new();
    if o.has_result {
        let res = if o.result.is_empty() { "（空字符串）" } else { o.result.as_str() };
        if prefix.is_empty() {
            out.push_str(res);
        } else {
            out.push_str(&prefix);
            out.push_str("\n返回值：");
            out.push_str(res);
        }
    } else if prefix.is_empty() {
        out.push_str("（脚本执行成功，但没有返回值或输出；请用 return 返回结果，或用 print(...)/console.log(...) 输出）");
    } else {
        out.push_str(&prefix);
    }
    Ok(cap_output(out))
}

/// Runs inside a fresh OS thread. Returns the formatted tool output or a user-facing error.
fn execute_blocking(
    code: String,
    input_json: Option<String>,
    timeout_ms: u64,
    hard_abort: Arc<AtomicBool>,
) -> Result<String, String> {
    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms);
    let timed_out = Arc::new(AtomicBool::new(false));
    let rt = Runtime::new().map_err(|e| format!("JS 运行时初始化失败：{}", e))?;
    rt.set_memory_limit(MEMORY_LIMIT_BYTES);
    rt.set_max_stack_size(MAX_STACK_BYTES);
    {
        let timed_out = timed_out.clone();
        let hard_abort = hard_abort.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            if hard_abort.load(Ordering::SeqCst) || Instant::now() >= deadline {
                timed_out.store(true, Ordering::SeqCst);
                true
            } else {
                false
            }
        })));
    }
    let ctx = Context::full(&rt).map_err(|e| format!("JS 上下文初始化失败：{}", e))?;
    let logs_slot: Rc<RefCell<LogBuffer>> = Rc::new(RefCell::new(LogBuffer::default()));
    let outcome: Result<EvalOutcome, String> = ctx.with(|ctx| {
        let sink = logs_slot.clone();
        let log_fn = Function::new(ctx.clone(), move |line: String| {
            let mut buf = sink.borrow_mut();
            if buf.text.len() + line.len() + 1 > MAX_LOG_BYTES {
                buf.dropped += 1;
            } else {
                if !buf.text.is_empty() { buf.text.push('\n'); }
                buf.text.push_str(&line);
            }
        })
        .map_err(|e| format!("JS 日志函数初始化失败：{}", e))?;
        ctx.globals().set("__qz_log", log_fn).map_err(|e| format!("JS 全局初始化失败：{}", e))?;
        ctx.globals().set("__qz_code", code).map_err(|e| format!("JS 全局初始化失败：{}", e))?;
        match input_json {
            Some(j) => ctx.globals().set("__qz_input", j).map_err(|e| format!("JS 全局初始化失败：{}", e))?,
            None => ctx.globals().set("__qz_input", JsValue::new_null(ctx.clone())).map_err(|e| format!("JS 全局初始化失败：{}", e))?,
        }
        let raw = match ctx.eval::<String, _>(SETUP_JS).catch(&ctx) {
            Ok(s) => s,
            Err(e) => return Err(format!("JS 引擎执行失败：{}", e)),
        };
        let parsed: Json = serde_json::from_str(&raw).map_err(|e| format!("JS 返回格式异常：{}", e))?;
        Ok(EvalOutcome {
            ok: parsed.get("ok").and_then(|v| v.as_bool()).unwrap_or(false),
            kind: parsed.get("kind").and_then(|v| v.as_str()).unwrap_or("runtime").to_string(),
            error: parsed.get("error").and_then(|v| v.as_str()).unwrap_or("未知错误").to_string(),
            has_result: parsed.get("has_result").and_then(|v| v.as_bool()).unwrap_or(false),
            result: parsed.get("result").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        })
    });
    let logs = logs_slot.borrow().clone();
    if timed_out.load(Ordering::SeqCst) || hard_abort.load(Ordering::SeqCst) {
        return Err(cap_output(append_logs(&logs, &timeout_body(timeout_ms))));
    }
    match outcome {
        Err(e) => Err(cap_output(append_logs(&logs, &e))),
        Ok(o) => handle_outcome(o, &logs),
    }
}

/// Tool entry point for `code_run`. Pure computation: ignores workspace/store.
pub async fn code_run_in(args: &Json) -> Result<String, String> {
    let (code, input_json, timeout_ms) = parse_args(args)?;
    let abort = Arc::new(AtomicBool::new(false));
    let abort_thread = abort.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    let thread = std::thread::Builder::new()
        .name("qz-code-run".into())
        .stack_size(THREAD_STACK_BYTES)
        .spawn(move || {
            let res = execute_blocking(code, input_json, timeout_ms, abort_thread);
            let _ = tx.send(res);
        })
        .map_err(|e| format!("无法创建脚本执行线程：{}", e))?;
    let wait_ms = timeout_ms.saturating_add(HARD_WAIT_GRACE_MS);
    match tokio::time::timeout(Duration::from_millis(wait_ms), rx).await {
        Ok(Ok(res)) => { let _ = thread.join(); res }
        Ok(Err(_)) => { let _ = thread.join(); Err("脚本执行线程异常退出（未返回结果）；请重试".into()) }
        Err(_) => {
            // Signal the interpreter to abort if it can still reach a check point.
            // Do not block Tokio waiting for a thread that may be stuck in native code.
            abort.store(true, Ordering::SeqCst);
            drop(thread);
            Err(timeout_body(timeout_ms))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(code: &str, input: Option<Json>, timeout_ms: Option<u64>) -> Json {
        let mut m = serde_json::Map::new();
        m.insert("code".into(), json!(code));
        if let Some(v) = input { m.insert("input".into(), v); }
        if let Some(t) = timeout_ms { m.insert("timeout_ms".into(), json!(t)); }
        Json::Object(m)
    }
    async fn call(code: &str, input: Option<Json>, timeout_ms: Option<u64>) -> Result<String, String> {
        code_run_in(&args(code, input, timeout_ms)).await
    }

    #[tokio::test]
    async fn basic_arithmetic_strings_json_and_input_processing() {
        let out = call("return {sum: 2 + 3 * 4, s: 'a' + 'b', len: JSON.parse('{\"x\":[1,2,3]}').x.length}", None, None).await.unwrap();
        assert!(out.contains("\"sum\":14") && out.contains("\"s\":\"ab\"") && out.contains("\"len\":3"), "{}", out);
        let out = call("return input.filter(r => r.n > 1).map(r => r.name + ':' + (r.n * 2)).join(', ')", Some(json!([{"name":"a","n":1},{"name":"b","n":2},{"name":"c","n":3}])), None).await.unwrap();
        assert_eq!(out, "b:4, c:6");
        let out = call("return input === undefined ? 'undef' : JSON.stringify(input)", None, None).await.unwrap();
        assert_eq!(out, "undef");
        let out = call("return input === null ? 'isnull' : typeof input", Some(Json::Null), None).await.unwrap();
        assert_eq!(out, "isnull");
    }

    #[tokio::test]
    async fn csv_text_regexp_date_and_logs_work() {
        let code = r#"
const rows = input.trim().split(/\r?\n/).slice(1).map(l => l.split(',').map(x => x.trim()));
const total = rows.reduce((s, r) => s + Number(r[1]), 0);
print('rows=' + rows.length);
console.log('total=' + total);
return rows.map(r => r[0] + '=' + r[1]).join(';') + '|' + total;
"#;
        let csv = "name,score\nA,10\nB,20\nC,15".to_string();
        let out = call(code, Some(json!(csv)), None).await.unwrap();
        assert!(out.starts_with("rows=3\ntotal=45\n返回值：A=10;B=20;C=15|45"), "{}", out);
        let out = call("return new Date(Date.UTC(2024, 0, 2, 3, 4, 5)).toISOString() + '|' + /^\\d{4}-\\d{2}-\\d{2}$/.test('2024-01-02')", None, None).await.unwrap();
        assert_eq!(out, "2024-01-02T03:04:05.000Z|true");
    }

    #[tokio::test]
    async fn syntax_and_runtime_errors_are_reported() {
        let err = call("return (;", None, None).await.unwrap_err();
        assert!(err.contains("语法错误") && err.contains("SyntaxError"), "{}", err);
        let err = call("return nope + 1;", None, None).await.unwrap_err();
        assert!(err.contains("运行时异常") && err.contains("ReferenceError"), "{}", err);
        let err = call("throw new TypeError('boom')", None, None).await.unwrap_err();
        assert!(err.contains("TypeError: boom"), "{}", err);
        let err = call("return Promise.resolve(1)", None, None).await.unwrap_err();
        assert!(err.contains("异步"), "{}", err);
    }

    #[tokio::test]
    async fn infinite_loop_recursion_and_memory_are_contained() {
        let err = call("while (true) {}", None, Some(120)).await.unwrap_err();
        assert!(err.contains("超时"), "{}", err);
        // A fresh call after a forced timeout still works (no poisoned state).
        assert_eq!(call("return 6 * 7", None, None).await.unwrap(), "42");
        let err = call("function f(n) { return f(n + 1) + 1; } return f(0);", None, Some(1500)).await.unwrap_err();
        assert!(err.contains("栈") || err.contains("stack") || err.contains("递归"), "{}", err);
        let err = call("return 'x'.repeat(100 * 1024 * 1024).length", None, Some(3000)).await.unwrap_err();
        assert!(err.contains("内存") || err.contains("memory") || err.contains("超时"), "{}", err);
        assert_eq!(call("return 'alive'", None, None).await.unwrap(), "alive");
    }

    #[tokio::test]
    async fn output_and_logs_are_bounded_and_utf8_safe() {
        let out = call("return 'x'.repeat(40000)", None, None).await.unwrap();
        assert!(out.starts_with("xxxx") && out.contains("输出已截断"), "{}", &out[..out.len().min(80)]);
        assert!(out.len() > MAX_OUTPUT_BYTES && out.len() < MAX_OUTPUT_BYTES + 400, "len={}", out.len());
        let out = call("return '中'.repeat(20000)", None, None).await.unwrap();
        assert!(out.contains("输出已截断") && out.is_char_boundary(0) && out.starts_with('中'));
        let out = call("for (var i = 0; i < 5000; i++) print('log-line-' + i + '-xxxxxxxx'); return 'done'", None, None).await.unwrap();
        assert!(out.contains("日志缓冲上限") && out.contains("返回值：done"), "{}", out.chars().rev().take(80).collect::<String>());
    }

    #[tokio::test]
    async fn host_capabilities_are_absent_and_state_is_fresh() {
        let names = ["require", "process", "fetch", "fs", "XMLHttpRequest", "WebSocket", "Deno", "Bun", "window", "document", "setTimeout", "setInterval", "setImmediate", "module", "exports", "__dirname", "__filename"];
        let probe = format!("return {}.map(k => typeof globalThis[k]).join(',')", serde_json::to_string(&names).unwrap());
        let out = call(&probe, None, None).await.unwrap();
        assert_eq!(out, names.iter().map(|_| "undefined").collect::<Vec<_>>().join(","));
        let err = call("return require('fs')", None, None).await.unwrap_err();
        assert!(err.contains("ReferenceError"), "{}", err);
        let out = call("return Object.getOwnPropertyNames(globalThis).filter(k => ['process','require','fetch','fs','__qz_log','__qz_code'].includes(k)).join(',') || 'none'", None, None).await.unwrap();
        assert_eq!(out, "none");
        let out = call("return [typeof Date, typeof JSON, typeof RegExp, typeof Math, typeof BigInt].join(',')", None, None).await.unwrap();
        assert_eq!(out, "function,object,function,object,function");
        assert_eq!(call("globalThis.__leak = 99; return 1", None, None).await.unwrap(), "1");
        assert_eq!(call("return typeof globalThis.__leak", None, None).await.unwrap(), "undefined");
    }

    #[tokio::test]
    async fn argument_validation_and_limits() {
        assert!(code_run_in(&json!({})).await.unwrap_err().contains("code"));
        assert!(code_run_in(&json!({"code": 123})).await.unwrap_err().contains("code"));
        assert!(code_run_in(&json!({"code": "   "})).await.unwrap_err().contains("不能为空"));
        assert!(call("return 1", None, Some(0)).await.unwrap_err().contains("timeout_ms"));
        let big_code = " ".repeat(MAX_CODE_BYTES + 1) + "return 1";
        assert!(call(&big_code, None, None).await.unwrap_err().contains("code 过长"));
        let big_input = json!("a".repeat(MAX_INPUT_BYTES + 1));
        assert!(call("return 1", Some(big_input), None).await.unwrap_err().contains("input 过大"));
        let (_, _, t) = parse_args(&json!({"code": "return 1"})).unwrap();
        assert_eq!(t, DEFAULT_TIMEOUT_MS);
        let (_, _, t) = parse_args(&json!({"code": "return 1", "timeout_ms": 999999})).unwrap();
        assert_eq!(t, MAX_TIMEOUT_MS);
    }

    #[tokio::test]
    async fn tool_is_read_only_and_not_approval_gated() {
        assert!(crate::tools::find_tool("code_run").is_some());
        assert!(crate::tools::is_read_only_tool("code_run"));
        assert!(!crate::tools::needs_approval("code_run", false));
        assert!(!crate::tools::needs_approval("code_run", true));
    }
}
