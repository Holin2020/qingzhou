//! v30: code_run - a sandboxed synchronous JavaScript tool with opt-in host helpers.
//!
//! Every call gets a brand-new QuickJS-NG runtime/context on a dedicated OS
//! thread. The JS environment still exposes only standard ECMAScript built-ins
//! plus print/console, the optional input value and (v30) a frozen qz helper
//! object. No shell, binary execution, process/env access, module loader or
//! host file access outside the current workspace is exposed.
//!
//! v30 host helpers (all enforced in Rust callbacks; JS references cannot
//! bypass them):
//!   * qz.fs.read/list/exists/write - current workspace only, UTF-8 text,
//!     strict relative paths (no absolute/../backslash/symlink/junction),
//!     200KB per file and 1MB total read+write per call. write requires the
//!     tool argument allow_write:true.
//!   * qz.fetch({url, method?, headers?, body?, timeout_ms?}) - http/https
//!     only, reuses the SSRF guard (loopback/private/IPv6/redirects), no cookie
//!     jar/env proxy, 200KB response cap, HTML converted to text. Requires
//!     allow_network:true.
//! Unattended scheduled tasks may only use read-only calls (no allow_write /
//! allow_network). Network approval follows the existing approve_network
//! setting and permission modes in approval/agent layers.
//!
//! Guards: per-call heap limit (64MB), max stack size (512KB), wall-clock timeout
//! enforced by QuickJS interrupt handler (default 5s, max 30s) plus a hard outer
//! wait, code/input/output/log byte caps. The async entry point spawns a plain
//! OS thread so a runaway script or blocking host fetch never blocks Tokio async
//! workers.

use rquickjs::{CatchResultExt, Context, Function, Runtime, Value as JsValue};
use serde_json::{json, Value as Json};
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_TIMEOUT_MS: u64 = 5_000;
pub const MAX_TIMEOUT_MS: u64 = 30_000;
pub const MAX_CODE_BYTES: usize = 64 * 1024;
pub const MAX_INPUT_BYTES: usize = 256 * 1024;
pub const MAX_OUTPUT_BYTES: usize = 48 * 1024;
const MAX_LOG_BYTES: usize = 16 * 1024;
const MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const MAX_STACK_BYTES: usize = 512 * 1024;
const THREAD_STACK_BYTES: usize = 2 * 1024 * 1024;
const HARD_WAIT_GRACE_MS: u64 = 500;

pub const MAX_FILE_BYTES: usize = 200_000;
pub const MAX_TOTAL_FS_BYTES: usize = 1024 * 1024;
pub const MAX_FETCH_RESPONSE_BYTES: usize = 200 * 1024;
pub const MAX_FETCH_BODY_BYTES: usize = 64 * 1024;
pub const DEFAULT_FETCH_TIMEOUT_MS: u64 = 10_000;
pub const MAX_FETCH_TIMEOUT_MS: u64 = 20_000;
const MAX_FETCH_CALLS: usize = 16;
const MAX_WRITE_RECORDS: usize = 64;
const MAX_FETCH_HEADERS: usize = 32;
const MAX_LIST_ENTRIES: usize = 500;

/// Fixed wrapper evaluated in the fresh context. User code is compiled separately
/// with new Function(...) so arbitrary source text (including })(); cannot break
/// out of this wrapper, and a top-level return works naturally.
const SETUP_JS: &str = r#"(function () {
  "use strict";
  var __logFn = __qz_log;
  var __host = __qz_host;
  var __code = __qz_code;
  var __inputJson = (__qz_input === null ? undefined : __qz_input);
  var __stringify = JSON.stringify;
  var __parse = JSON.parse;
  var __String = String;
  var __Error = Error;
  try { delete globalThis.__qz_log; } catch (e0) {}
  try { delete globalThis.__qz_host; } catch (e0b) {}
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

  function __callHost(op, payload) {
    var raw;
    try { raw = __host(op, __stringify(payload === undefined ? null : payload)); }
    catch (eH) { throw new __Error("宿主调用失败：" + __describe(eH)); }
    var env;
    try { env = __parse(raw); } catch (eJ) { throw new __Error("宿主返回格式异常"); }
    if (!env || env.ok !== true) {
      var msg = (env && typeof env.error === "string" && env.error) ? env.error : "宿主调用失败";
      throw new __Error(msg);
    }
    return env.data;
  }

  var qz = Object.freeze({
    fs: Object.freeze({
      read: function (path) { return __callHost("fs.read", [path]); },
      list: function (path) { return __callHost("fs.list", [path === undefined ? "" : path]); },
      exists: function (path) { return __callHost("fs.exists", [path]); },
      write: function (path, content) { return __callHost("fs.write", [path, content]); }
    }),
    fetch: function (options) { return __callHost("fetch", [options === undefined ? null : options]); }
  });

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
  try { fn = new Function("input", "print", "console", "qz", __code); }
  catch (e9) { return __stringify({ ok: false, kind: "syntax", error: __describe(e9) }); }

  var ret;
  try { ret = fn(input, print, console, qz); }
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

struct ParsedArgs {
    code: String,
    input_json: Option<String>,
    timeout_ms: u64,
    allow_write: bool,
    allow_network: bool,
}

/// v30: capability flags used by approval/agent before executing the script.
/// Only a real JSON boolean true enables a capability.
pub fn code_run_flags(args: &Json) -> (bool, bool) {
    (
        args.get("allow_write").and_then(|v| v.as_bool()).unwrap_or(false),
        args.get("allow_network").and_then(|v| v.as_bool()).unwrap_or(false),
    )
}

fn parse_bool_arg(args: &Json, key: &str) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(false),
        Some(Json::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{} 必须是布尔值 true/false", key)),
    }
}

fn parse_args(args: &Json) -> Result<ParsedArgs, String> {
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
            let n = v.as_u64().ok_or_else(|| format!("timeout_ms 必须是正整数（毫秒，1–{}）", MAX_TIMEOUT_MS))?;
            if n == 0 {
                return Err(format!("timeout_ms 必须是正整数（毫秒，1–{}）", MAX_TIMEOUT_MS));
            }
            n.min(MAX_TIMEOUT_MS)
        }
    };
    let allow_write = parse_bool_arg(args, "allow_write")?;
    let allow_network = parse_bool_arg(args, "allow_network")?;
    Ok(ParsedArgs { code: code.to_string(), input_json, timeout_ms, allow_write, allow_network })
}

fn cap_output_to(s: String, max_bytes: usize) -> String {
    if s.len() <= max_bytes { return s; }
    let orig = s.len();
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) { cut -= 1; }
    let marker = format!("\n…（输出已截断：原长 {} 字节，仅保留前 {} 字节；请减少 print/console.log 输出或缩小返回值，分批处理）", orig, cut);
    let mut out = String::with_capacity(cut + marker.len());
    out.push_str(&s[..cut]);
    out.push_str(&marker);
    out
}

fn cap_output(s: String) -> String {
    cap_output_to(s, MAX_OUTPUT_BYTES)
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
    format!("脚本执行超时（{}ms），已强制中止。请检查是否有死循环、过大的计算或过慢的网络请求；可减少数据量、简化代码，或增大 timeout_ms（最大 {}ms）。", timeout_ms, MAX_TIMEOUT_MS)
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

#[derive(Clone, Debug)]
struct WriteRecord {
    path: String,
    bytes: usize,
    sha256: String,
}

#[derive(Clone, Debug)]
struct FetchReport {
    method: String,
    url: String,
    status: u16,
    bytes: usize,
}

/// Per-call host state shared between the JS thread and the async caller (so a
/// timeout/cancel can still report what was written). All authorization and
/// quota decisions live here in Rust - JS only gets a frozen qz facade.
struct HostState {
    base: Option<PathBuf>,
    allow_write: bool,
    allow_network: bool,
    allow_loopback_for_tests: bool,
    deadline: Instant,
    hard_abort: Arc<AtomicBool>,
    fs_used: AtomicUsize,
    fetch_count: AtomicUsize,
    writes: Mutex<Vec<WriteRecord>>,
    writes_dropped: AtomicUsize,
    fetches: Mutex<Vec<FetchReport>>,
}

impl HostState {
    fn ok(data: Json) -> String {
        serde_json::to_string(&json!({"ok": true, "data": data}))
            .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"宿主结果序列化失败\"}".to_string())
    }
    fn err(msg: impl Into<String>) -> String {
        serde_json::to_string(&json!({"ok": false, "error": msg.into()}))
            .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"宿主调用失败\"}".to_string())
    }

    fn dispatch(&self, op: &str, args_json: &str) -> String {
        let args: Json = match serde_json::from_str(args_json) {
            Ok(v) => v,
            Err(_) => return Self::err("宿主调用参数格式错误"),
        };
        let args = args.as_array().cloned().unwrap_or_default();
        let result: Result<Json, String> = match op {
            "fs.read" => self.fs_read(&args),
            "fs.list" => self.fs_list(&args),
            "fs.exists" => self.fs_exists(&args),
            "fs.write" => self.fs_write(&args),
            "fetch" => self.host_fetch_call(&args),
            _ => Err(format!("未知的宿主能力：{}", op)),
        };
        match result {
            Ok(v) => Self::ok(v),
            Err(e) => Self::err(e),
        }
    }

    fn require_base(&self) -> Result<&PathBuf, String> {
        self.base
            .as_ref()
            .ok_or_else(|| "当前没有可用的工作区上下文；qz.fs 只能在会话/工作区的 code_run 调用中使用".to_string())
    }

    fn ensure_fs_budget(&self, n: usize) -> Result<(), String> {
        let used = self.fs_used.load(Ordering::SeqCst);
        if used.saturating_add(n) > MAX_TOTAL_FS_BYTES {
            return Err(format!(
                "本次调用工作区文件读写总量超过 1MB 上限（{} 字节）：已用 {} 字节，本次还需要 {} 字节；请分批读取/写入",
                MAX_TOTAL_FS_BYTES, used, n
            ));
        }
        Ok(())
    }

    fn charge_fs(&self, n: usize) {
        self.fs_used.fetch_add(n, Ordering::SeqCst);
    }

    fn arg_path(args: &[Json]) -> Result<String, String> {
        let v = args.get(0).and_then(|v| v.as_str()).ok_or_else(|| "path 必须是字符串".to_string())?;
        Ok(v.to_string())
    }

    fn fs_read(&self, args: &[Json]) -> Result<Json, String> {
        let path = Self::arg_path(args)?;
        let base = self.require_base()?;
        let p = crate::store::resolve_ws_strict(base, &path)?;
        let meta = match fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(format!("文件不存在：{}", path)),
            Err(e) => return Err(format!("读取文件失败（{}）：{}", path, e)),
        };
        if crate::store::is_reparse_or_symlink(&meta) {
            return Err(format!("不允许符号链接、联接点或重解析点：{}", path));
        }
        if meta.is_dir() {
            return Err(format!("不是文件（是目录）：{}；请用 qz.fs.list 查看目录", path));
        }
        if meta.len() as usize > MAX_FILE_BYTES {
            return Err(format!(
                "文件过大：{}（{} 字节，单文件读取上限 {} 字节 / 200KB）",
                path, meta.len(), MAX_FILE_BYTES
            ));
        }
        self.ensure_fs_budget(meta.len() as usize)?;
        let bytes = fs::read(&p).map_err(|e| format!("读取文件失败（{}）：{}", path, e))?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(format!(
                "文件过大：{}（{} 字节，单文件读取上限 {} 字节 / 200KB）",
                path, bytes.len(), MAX_FILE_BYTES
            ));
        }
        self.ensure_fs_budget(bytes.len())?;
        let text = String::from_utf8(bytes).map_err(|_| format!("不是有效的 UTF-8 文本，无法读取：{}", path))?;
        self.charge_fs(text.len());
        Ok(Json::String(text))
    }

    fn fs_exists(&self, args: &[Json]) -> Result<Json, String> {
        let path = Self::arg_path(args)?;
        let base = self.require_base()?;
        let p = crate::store::resolve_ws_strict(base, &path)?;
        match fs::symlink_metadata(&p) {
            Ok(meta) => {
                if crate::store::is_reparse_or_symlink(&meta) {
                    return Err(format!("不允许符号链接、联接点或重解析点：{}", path));
                }
                Ok(Json::Bool(true))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Json::Bool(false)),
            Err(e) => Err(format!("检查路径失败（{}）：{}", path, e)),
        }
    }

    fn fs_list(&self, args: &[Json]) -> Result<Json, String> {
        let path = match args.get(0) {
            None | Some(Json::Null) => String::new(),
            Some(Json::String(s)) => s.clone(),
            Some(_) => return Err("path 必须是字符串".into()),
        };
        let base = self.require_base()?;
        let p = if path.trim().is_empty() {
            base.clone()
        } else {
            crate::store::resolve_ws_strict(base, &path)?
        };
        let meta = match fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(format!("目录不存在：{}", path)),
            Err(e) => return Err(format!("列目录失败（{}）：{}", path, e)),
        };
        if crate::store::is_reparse_or_symlink(&meta) {
            return Err(format!("不允许符号链接、联接点或重解析点：{}", path));
        }
        if !meta.is_dir() {
            return Err(format!("不是目录：{}", path));
        }
        let rd = fs::read_dir(&p).map_err(|e| format!("列目录失败（{}）：{}", path, e))?;
        let mut items: Vec<(String, fs::Metadata)> = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Ok(m) = fs::symlink_metadata(entry.path()) else { continue };
            items.push((name, m));
        }
        items.sort_by(|a, b| a.0.cmp(&b.0));
        if items.len() > MAX_LIST_ENTRIES {
            return Err(format!("目录条目过多（{} 项，最多 {} 项），请读取子目录", items.len(), MAX_LIST_ENTRIES));
        }
        let prefix = path.trim().trim_end_matches('/');
        let mut out: Vec<Json> = Vec::new();
        for (name, m) in items {
            let kind = if crate::store::is_reparse_or_symlink(&m) {
                "symlink"
            } else if m.is_dir() {
                "dir"
            } else if m.is_file() {
                "file"
            } else {
                "other"
            };
            let rel = if prefix.is_empty() { name.clone() } else { format!("{}/{}", prefix, name) };
            out.push(json!({
                "name": name,
                "path": rel,
                "kind": kind,
                "size": if kind == "file" { m.len() } else { 0 }
            }));
        }
        Ok(Json::Array(out))
    }

    fn fs_write(&self, args: &[Json]) -> Result<Json, String> {
        if !self.allow_write {
            return Err("未开启写入：code_run 默认只读，qz.fs.write 已拒绝。如需在脚本里写当前工作区文件，请在 code_run 参数传 allow_write:true；谨慎模式需用户批准，工作区自动/完全权限按 workspace_write 规则自动允许并写入审计，无人值守定时任务禁止写入。".into());
        }
        let path = Self::arg_path(args)?;
        let content = args.get(1).and_then(|v| v.as_str()).ok_or_else(|| "content 必须是字符串".to_string())?;
        let base = self.require_base()?;
        let p = crate::store::resolve_ws_strict(base, &path)?;
        let len = content.len();
        if len > MAX_FILE_BYTES {
            return Err(format!("写入内容过大：{} 字节（单文件上限 {} 字节 / 200KB）", len, MAX_FILE_BYTES));
        }
        match fs::symlink_metadata(&p) {
            Ok(meta) => {
                if crate::store::is_reparse_or_symlink(&meta) {
                    return Err(format!("目标不允许是符号链接、联接点或重解析点：{}", path));
                }
                if meta.is_dir() {
                    return Err(format!("目标路径是目录，不能写入：{}", path));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("检查目标失败（{}）：{}", path, e)),
        }
        self.ensure_fs_budget(len)?;
        if let Some(parent) = p.parent() {
            if parent != base {
                fs::create_dir_all(parent).map_err(|e| format!("创建目录失败（{}）：{}", path, e))?;
            }
        }
        // Re-validate after creating parent dirs so a reparse point cannot slip in.
        let p = crate::store::resolve_ws_strict(base, &path)?;
        fs::write(&p, content.as_bytes()).map_err(|e| format!("写入文件失败（{}）：{}", path, e))?;
        let sha256 = crate::extensions::sha256_hex(content.as_bytes());
        self.charge_fs(len);
        {
            let mut writes = self.writes.lock().unwrap();
            if writes.len() < MAX_WRITE_RECORDS {
                writes.push(WriteRecord { path: path.clone(), bytes: len, sha256: sha256.clone() });
            } else {
                self.writes_dropped.fetch_add(1, Ordering::SeqCst);
            }
        }
        Ok(json!({"path": path, "bytes": len, "sha256": sha256, "mode": "overwrite"}))
    }

    fn host_fetch_call(&self, args: &[Json]) -> Result<Json, String> {
        if !self.allow_network {
            return Err("未开启联网：code_run 默认不联网，qz.fetch 已拒绝。如需在脚本里抓取公开文本，请在 code_run 参数传 allow_network:true；开启「联网工具审批」时需用户先批准，无人值守定时任务禁止联网。".into());
        }
        let opts = args
            .get(0)
            .and_then(|v| v.as_object())
            .ok_or_else(|| "qz.fetch 需要参数对象 {url, method?, headers?, body?, timeout_ms?}".to_string())?;
        for key in opts.keys() {
            if !matches!(key.as_str(), "url" | "method" | "headers" | "body" | "timeout_ms") {
                return Err(format!("qz.fetch 不支持参数：{}（支持 url/method/headers/body/timeout_ms）", key));
            }
        }
        let url = opts
            .get("url")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "qz.fetch 缺少 url（仅支持 http/https）".to_string())?;
        let method = opts
            .get("method")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_else(|| "GET".to_string());
        if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD") {
            return Err(format!("不支持的 HTTP 方法：{}（仅支持 GET/POST/PUT/PATCH/DELETE/HEAD）", method));
        }
        const BLOCKED_HEADERS: &[&str] = &[
            "host", "content-length", "connection", "transfer-encoding", "upgrade", "expect",
            "cookie", "authorization", "proxy-authorization", "proxy-connection", "te", "trailer",
        ];
        let mut headers: Vec<(String, String)> = Vec::new();
        if let Some(hv) = opts.get("headers") {
            if !hv.is_null() {
                let hm = hv.as_object().ok_or_else(|| "headers 必须是 {名称: 字符串} 对象".to_string())?;
                if hm.len() > MAX_FETCH_HEADERS {
                    return Err(format!("请求头过多（最多 {} 个）", MAX_FETCH_HEADERS));
                }
                for (k, v) in hm {
                    let name = k.trim();
                    let val = v.as_str().ok_or_else(|| format!("请求头 {} 的值必须是字符串", name))?;
                    if name.is_empty()
                        || name.len() > 128
                        || name.chars().any(|c| c.is_control() || c == ':' || c.is_whitespace())
                    {
                        return Err(format!("请求头名称无效：{}", name));
                    }
                    let lower = name.to_ascii_lowercase();
                    if BLOCKED_HEADERS.contains(&lower.as_str()) {
                        return Err(format!(
                            "请求头 {} 不允许由脚本设置（不自动携带 Cookie/密钥，也禁止覆盖传输控制头）",
                            name
                        ));
                    }
                    if val.contains('\r') || val.contains('\n') || val.len() > 2048 {
                        return Err(format!("请求头 {} 的值无效（不允许换行，最长 2048 字符）", name));
                    }
                    headers.push((name.to_string(), val.to_string()));
                }
            }
        }
        let body = match opts.get("body") {
            None | Some(Json::Null) => None,
            Some(Json::String(s)) => Some(s.clone()),
            Some(_) => return Err("body 必须是字符串".into()),
        };
        if body.is_some() && (method == "GET" || method == "HEAD") {
            return Err(format!("{} 请求不能带 body", method));
        }
        if let Some(b) = &body {
            if b.len() > MAX_FETCH_BODY_BYTES {
                return Err(format!("请求 body 过大（{} 字节，上限 {} 字节 / 64KB）", b.len(), MAX_FETCH_BODY_BYTES));
            }
        }
        let timeout_ms = match opts.get("timeout_ms") {
            None | Some(Json::Null) => DEFAULT_FETCH_TIMEOUT_MS,
            Some(v) => {
                let n = v
                    .as_u64()
                    .ok_or_else(|| format!("qz.fetch timeout_ms 必须是正整数（毫秒，1–{}）", MAX_FETCH_TIMEOUT_MS))?;
                if n == 0 {
                    return Err(format!("qz.fetch timeout_ms 必须是正整数（毫秒，1–{}）", MAX_FETCH_TIMEOUT_MS));
                }
                n.min(MAX_FETCH_TIMEOUT_MS)
            }
        };
        let now = Instant::now();
        if now >= self.deadline || self.hard_abort.load(Ordering::SeqCst) {
            return Err("脚本执行预算已用尽或已被中止，无法发起请求".into());
        }
        let remaining_ms = self.deadline.saturating_duration_since(now).as_millis().max(1) as u64;
        let eff_timeout = timeout_ms.min(remaining_ms);
        let count = self.fetch_count.fetch_add(1, Ordering::SeqCst) + 1;
        if count > MAX_FETCH_CALLS {
            self.fetch_count.fetch_sub(1, Ordering::SeqCst);
            return Err(format!("本次调用网络请求次数超过上限（最多 {} 次）", MAX_FETCH_CALLS));
        }
        // A private current-thread runtime on the JS OS thread: never drops a
        // runtime inside Tokio's async context (and never blocks async workers).
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("网络运行时初始化失败：{}", e))?;
        let req = crate::tools::HostFetchRequest {
            url: url.clone(),
            method: method.clone(),
            headers,
            body,
            timeout_ms: eff_timeout,
            max_bytes: MAX_FETCH_RESPONSE_BYTES,
            abort: Some(self.hard_abort.clone()),
            allow_loopback_for_tests: self.allow_loopback_for_tests,
            allowed_hosts: None,
            https_only: false,
        };
        let out = rt.block_on(async {
            match tokio::time::timeout(Duration::from_millis(remaining_ms), crate::tools::host_fetch(req)).await {
                Ok(r) => r,
                Err(_) => Err(format!("请求超时（脚本剩余时间 {}ms 内未完成）", remaining_ms)),
            }
        });
        match out {
            Ok(resp) => {
                self.fetches.lock().unwrap().push(FetchReport {
                    method: method.clone(),
                    url: resp.url.clone(),
                    status: resp.status,
                    bytes: resp.bytes,
                });
                Ok(json!({
                    "status": resp.status,
                    "url": resp.url,
                    "content_type": resp.content_type,
                    "body": resp.body,
                    "bytes": resp.bytes,
                    "truncated": resp.truncated,
                    "sha256": resp.sha256
                }))
            }
            Err(e) => {
                self.fetches.lock().unwrap().push(FetchReport {
                    method: method.clone(),
                    url: url.clone(),
                    status: 0,
                    bytes: 0,
                });
                Err(format!("qz.fetch 失败：{}", e))
            }
        }
    }

    fn summary(&self, requested_write: bool, requested_network: bool) -> String {
        if !requested_write && !requested_network {
            return String::new();
        }
        let mut lines: Vec<String> = Vec::new();
        let writes = self.writes.lock().unwrap().clone();
        let writes_dropped = self.writes_dropped.load(Ordering::SeqCst);
        if writes.is_empty() && writes_dropped == 0 {
            if requested_write {
                lines.push("本次未写入工作区文件（qz.fs.write 未被调用或未成功）".to_string());
            } else {
                lines.push("本次未写入工作区文件（未开启 allow_write）".to_string());
            }
        } else {
            lines.push(format!("本次写入 {} 个工作区文件：", writes.len() + writes_dropped));
            for w in &writes {
                lines.push(format!("- {}（{} 字节，SHA-256 {}）", w.path, w.bytes, w.sha256));
            }
            if writes_dropped > 0 {
                lines.push(format!("- …另有 {} 个已写入文件未列出（摘要只保留前 {} 个，避免输出过大）", writes_dropped, MAX_WRITE_RECORDS));
            }
        }
        if requested_network {
            let fetches = self.fetches.lock().unwrap().clone();
            if fetches.is_empty() {
                lines.push("本次没有网络请求（qz.fetch 未被调用或未成功）".to_string());
            } else {
                lines.push(format!("本次网络请求 {} 次：", fetches.len()));
                for f in fetches.iter().take(MAX_FETCH_CALLS) {
                    let u: String = f.url.chars().take(160).collect();
                    let st = if f.status == 0 { "失败".to_string() } else { f.status.to_string() };
                    lines.push(format!("- {} {} → {}（{} 字节）", f.method, u, st, f.bytes));
                }
            }
        }
        format!("【宿主能力摘要】\n{}", lines.join("\n"))
    }
}

fn join_with_summary(body: String, summary: String) -> String {
    if summary.is_empty() {
        return cap_output(body);
    }
    // Bound the summary itself and guarantee the final combined output <= 48KB.
    let summary = cap_output_to(summary, MAX_OUTPUT_BYTES / 2);
    let suffix = if body.is_empty() { summary } else { format!("\n{}", summary) };
    let max_body = MAX_OUTPUT_BYTES.saturating_sub(suffix.len() + 200);
    if body.len() <= max_body {
        return format!("{}{}", body, suffix);
    }
    let mut cut = max_body.min(body.len());
    while cut > 0 && !body.is_char_boundary(cut) { cut -= 1; }
    let marker = format!("\n…（输出已截断：原长 {} 字节，仅保留前 {} 字节；请减少输出或缩小返回值）", body.len(), cut);
    let mut out = String::new();
    out.push_str(&body[..cut]);
    out.push_str(&marker);
    out.push_str(&suffix);
    if out.len() <= MAX_OUTPUT_BYTES {
        return out;
    }
    let mut hard = out.len();
    while hard > 0 && (hard > MAX_OUTPUT_BYTES || !out.is_char_boundary(hard)) { hard -= 1; }
    out.truncate(hard);
    out
}

fn attach_summary(result: Result<String, String>, summary: String) -> Result<String, String> {
    if summary.is_empty() {
        return result;
    }
    match result {
        Ok(s) => Ok(join_with_summary(s, summary)),
        Err(e) => Err(join_with_summary(e, summary)),
    }
}

/// Runs inside a fresh OS thread. Returns the formatted tool output or a user-facing error.
fn execute_blocking(
    code: String,
    input_json: Option<String>,
    timeout_ms: u64,
    host: Arc<HostState>,
) -> Result<String, String> {
    let timed_out = Arc::new(AtomicBool::new(false));
    let rt = Runtime::new().map_err(|e| format!("JS 运行时初始化失败：{}", e))?;
    rt.set_memory_limit(MEMORY_LIMIT_BYTES);
    rt.set_max_stack_size(MAX_STACK_BYTES);
    {
        let timed_out = timed_out.clone();
        let host_for_interrupt = host.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            if host_for_interrupt.hard_abort.load(Ordering::SeqCst)
                || Instant::now() >= host_for_interrupt.deadline
            {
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
        let host_sink = host.clone();
        let host_fn = Function::new(ctx.clone(), move |op: String, args_json: String| -> String {
            host_sink.dispatch(&op, &args_json)
        })
        .map_err(|e| format!("JS 宿主函数初始化失败：{}", e))?;
        ctx.globals().set("__qz_host", host_fn).map_err(|e| format!("JS 全局初始化失败：{}", e))?;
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
    if timed_out.load(Ordering::SeqCst) || host.hard_abort.load(Ordering::SeqCst) {
        return Err(cap_output(append_logs(&logs, &timeout_body(timeout_ms))));
    }
    match outcome {
        Err(e) => Err(cap_output(append_logs(&logs, &e))),
        Ok(o) => handle_outcome(o, &logs),
    }
}

/// Execution context for code_run: current workspace (for qz.fs), unattended
/// flag (scheduled tasks cannot opt into write/network) and an optional cancel
/// flag from the chat stream.
#[derive(Clone, Copy)]
pub struct CodeRunCtx<'a> {
    pub store: Option<&'a crate::store::Store>,
    pub workspace_id: Option<&'a str>,
    pub unattended: bool,
    pub cancel: Option<&'a Arc<AtomicBool>>,
}

impl<'a> CodeRunCtx<'a> {
    pub fn none() -> Self {
        Self { store: None, workspace_id: None, unattended: false, cancel: None }
    }
}

async fn wait_cancel(cancel: Option<Arc<AtomicBool>>) {
    match cancel {
        None => std::future::pending::<()>().await,
        Some(c) => loop {
            if c.load(Ordering::SeqCst) { return; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        },
    }
}

/// v30 tool entry point with workspace/approval/cancel context.
pub async fn code_run_in_ctx(args: &Json, ctx: CodeRunCtx<'_>) -> Result<String, String> {
    code_run_in_ctx_inner(args, ctx, false).await
}

/// Test-only entry point allowing a local fixture HTTP server despite the SSRF
/// guard; production code_run_in_ctx always passes false.
#[cfg(test)]
async fn code_run_in_ctx_test(args: &Json, ctx: CodeRunCtx<'_>, allow_loopback: bool) -> Result<String, String> {
    code_run_in_ctx_inner(args, ctx, allow_loopback).await
}

async fn code_run_in_ctx_inner(args: &Json, ctx: CodeRunCtx<'_>, allow_loopback_for_tests: bool) -> Result<String, String> {
    let parsed = parse_args(args)?;
    if ctx.unattended && (parsed.allow_write || parsed.allow_network) {
        let what = match (parsed.allow_write, parsed.allow_network) {
            (true, true) => "写入工作区（allow_write）和联网（allow_network）",
            (true, false) => "写入工作区（allow_write）",
            _ => "联网（allow_network）",
        };
        return Err(format!(
            "定时任务无人值守，code_run 不能{}；只能做纯计算或读取当前工作区文件（请去掉相应参数）。",
            what
        ));
    }
    let base = match (ctx.store, ctx.workspace_id) {
        (Some(store), Some(ws)) => Some(store.workspace_fs_base(ws)?),
        _ => None,
    };
    let abort = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let host = Arc::new(HostState {
        base,
        allow_write: parsed.allow_write,
        allow_network: parsed.allow_network,
        allow_loopback_for_tests,
        deadline: started + Duration::from_millis(parsed.timeout_ms),
        hard_abort: abort.clone(),
        fs_used: AtomicUsize::new(0),
        fetch_count: AtomicUsize::new(0),
        writes: Mutex::new(Vec::new()),
        writes_dropped: AtomicUsize::new(0),
        fetches: Mutex::new(Vec::new()),
    });
    let host_thread = host.clone();
    let timeout_ms = parsed.timeout_ms;
    let code = parsed.code.clone();
    let input_json = parsed.input_json.clone();
    let (tx, mut rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    let thread = std::thread::Builder::new()
        .name("qz-code-run".into())
        .stack_size(THREAD_STACK_BYTES)
        .spawn(move || {
            let res = execute_blocking(code, input_json, timeout_ms, host_thread);
            let _ = tx.send(res);
        })
        .map_err(|e| format!("无法创建脚本执行线程：{}", e))?;
    let wait = Duration::from_millis(timeout_ms.saturating_add(HARD_WAIT_GRACE_MS));
    let deadline_at = tokio::time::Instant::now() + wait;
    let cancel_flag = ctx.cancel.cloned();
    enum WaitResult { Done(Result<Result<String, String>, tokio::sync::oneshot::error::RecvError>), Timeout, Cancelled }
    let waited = tokio::select! {
        r = &mut rx => WaitResult::Done(r),
        _ = tokio::time::sleep_until(deadline_at) => WaitResult::Timeout,
        _ = wait_cancel(cancel_flag) => WaitResult::Cancelled,
    };
    let requested_write = parsed.allow_write;
    let requested_network = parsed.allow_network;
    let result = match waited {
        WaitResult::Done(Ok(res)) => {
            let _ = thread.join();
            res
        }
        WaitResult::Done(Err(_)) => {
            let _ = thread.join();
            Err("脚本执行线程异常退出（未返回结果）；请重试".into())
        }
        WaitResult::Timeout => {
            abort.store(true, Ordering::SeqCst);
            drop(thread);
            Err(timeout_body(timeout_ms))
        }
        WaitResult::Cancelled => {
            abort.store(true, Ordering::SeqCst);
            drop(thread);
            Err("脚本执行已取消（用户停止生成），已请求中止。".to_string())
        }
    };
    let summary = host.summary(requested_write, requested_network);
    attach_summary(result, summary)
}

/// Backwards-compatible pure-JS entry point (no workspace, no approval context).
/// Workspace helpers refuse with a clear error when called through this path.
pub async fn code_run_in(args: &Json) -> Result<String, String> {
    code_run_in_ctx(args, CodeRunCtx::none()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use serde_json::{json, Value};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;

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
    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path()).unwrap();
        (d, s)
    }
    async fn ws_call(s: &Store, args: &Json) -> Result<String, String> {
        ws_call_ex(s, args, false).await
    }
    async fn ws_call_ex(s: &Store, args: &Json, allow_loopback: bool) -> Result<String, String> {
        let ws = s.active_workspace_id();
        let ctx = CodeRunCtx { store: Some(s), workspace_id: Some(&ws), unattended: false, cancel: None };
        if allow_loopback {
            code_run_in_ctx_test(args, ctx, true).await
        } else {
            code_run_in_ctx(args, ctx).await
        }
    }
    async fn unattended_call(s: &Store, args: &Json) -> Result<String, String> {
        let ws = s.active_workspace_id();
        let ctx = CodeRunCtx { store: Some(s), workspace_id: Some(&ws), unattended: true, cancel: None };
        code_run_in_ctx(args, ctx).await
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
        assert_eq!(call("return 6 * 7", None, None).await.unwrap(), "42");
        let err = call("function f(n) { return f(n + 1) + 1; } return f(0);", None, Some(1500)).await.unwrap_err();
        assert!(err.contains("栈") || err.contains("stack") || err.contains("递归"), "{}", err);
        let err = call("return 'x'.repeat(100 * 1024 * 1024).length", None, Some(3000)).await.unwrap_err();
        assert!(err.contains("内存") || err.contains("memory") || err.contains("超时"), "{}", err);
        assert_eq!(call("return 'alive'", None, None).await.unwrap(), "alive");
    }

    #[tokio::test]
    async fn output_and_logs_are_bounded_and_utf8_safe() {
        let out = call("return 'x'.repeat(60000)", None, None).await.unwrap();
        assert!(out.starts_with("xxxx") && out.contains("输出已截断"), "{}", &out[..out.len().min(80)]);
        assert!(out.len() > MAX_OUTPUT_BYTES && out.len() < MAX_OUTPUT_BYTES + 500, "len={}", out.len());
        let out = call("return '中'.repeat(30000)", None, None).await.unwrap();
        assert!(out.contains("输出已截断") && out.starts_with('中'));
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
        let out = call("return Object.getOwnPropertyNames(globalThis).filter(k => ['process','require','fetch','fs','__qz_log','__qz_code','__qz_input','__qz_host','qz'].includes(k)).join(',') || 'none'", None, None).await.unwrap();
        assert_eq!(out, "none");
        let out = call("return [typeof Date, typeof JSON, typeof RegExp, typeof Math, typeof BigInt, typeof qz, Object.isFrozen(qz), Object.isFrozen(qz.fs)].join(',')", None, None).await.unwrap();
        assert_eq!(out, "function,object,function,object,function,object,true,true");
        let out = call("return [typeof globalThis.__qz_host, typeof globalThis.__qz_log, typeof globalThis.qz].join(',')", None, None).await.unwrap();
        assert_eq!(out, "undefined,undefined,undefined");
        let err = call("\"use strict\"; qz.fs.read = function(){}; return 1", None, None).await.unwrap_err();
        assert!(err.contains("TypeError") || err.contains("read only") || err.contains("not extensible") || err.contains("不可"), "{}", err);
        assert_eq!(call("globalThis.__leak = 99; return 1", None, None).await.unwrap(), "1");
        assert_eq!(call("return typeof globalThis.__leak", None, None).await.unwrap(), "undefined");
    }

    #[tokio::test]
    async fn argument_validation_and_limits() {
        assert!(code_run_in(&json!({})).await.unwrap_err().contains("code"));
        assert!(code_run_in(&json!({"code": 123})).await.unwrap_err().contains("code"));
        assert!(code_run_in(&json!({"code": "   "})).await.unwrap_err().contains("不能为空"));
        assert!(call("return 1", None, Some(0)).await.unwrap_err().contains("timeout_ms"));
        assert!(code_run_in(&json!({"code":"return 1","allow_write":"yes"})).await.unwrap_err().contains("allow_write"));
        assert!(code_run_in(&json!({"code":"return 1","allow_network":1})).await.unwrap_err().contains("allow_network"));
        let big_code = " ".repeat(MAX_CODE_BYTES + 1) + "return 1";
        assert!(call(&big_code, None, None).await.unwrap_err().contains("code 过长"));
        let big_input = json!("a".repeat(MAX_INPUT_BYTES + 1));
        assert!(call("return 1", Some(big_input), None).await.unwrap_err().contains("input 过大"));
        let p = parse_args(&json!({"code": "return 1"})).unwrap();
        assert_eq!(p.timeout_ms, DEFAULT_TIMEOUT_MS);
        assert!(!p.allow_write && !p.allow_network);
        let p = parse_args(&json!({"code": "return 1", "timeout_ms": 999999})).unwrap();
        assert_eq!(p.timeout_ms, MAX_TIMEOUT_MS);
        let p = parse_args(&json!({"code": "return 1", "allow_write": true, "allow_network": true})).unwrap();
        assert!(p.allow_write && p.allow_network);
        assert_eq!(code_run_flags(&json!({"allow_write": true, "allow_network": "true"})), (true, false));
        assert_eq!(DEFAULT_TIMEOUT_MS, 5000);
        assert_eq!(MAX_TIMEOUT_MS, 30000);
        assert_eq!(MAX_OUTPUT_BYTES, 48 * 1024);
    }

    #[tokio::test]
    async fn tool_is_read_only_and_not_approval_gated() {
        assert!(crate::tools::find_tool("code_run").is_some());
        assert!(crate::tools::is_read_only_tool("code_run"));
        assert!(!crate::tools::needs_approval("code_run", false));
        assert!(!crate::tools::needs_approval("code_run", true));
    }

    #[tokio::test]
    async fn v30_fs_read_list_exists_write_and_summary_metadata() {
        let (_d, s) = store();
        let ws = s.active_workspace_id();
        s.ws_write_in(&ws, "notes/a.txt", "hello 工作区", "overwrite").unwrap();
        s.ws_write_in(&ws, "b.txt", "B", "overwrite").unwrap();

        let out = ws_call(&s, &json!({"code": "return qz.fs.read('notes/a.txt')"})).await.unwrap();
        assert_eq!(out, "hello 工作区");
        let out = ws_call(&s, &json!({"code": "return [qz.fs.exists('notes/a.txt'), qz.fs.exists('missing.txt')].join(',')"})).await.unwrap();
        assert_eq!(out, "true,false");
        let out = ws_call(&s, &json!({"code": "return qz.fs.list('').map(e => e.path + ':' + e.kind + ':' + e.size).join('|')"})).await.unwrap();
        assert!(out.contains("b.txt:file:1") && out.contains("notes:dir:0"), "{}", out);
        let out = ws_call(&s, &json!({"code": "return qz.fs.list('notes').map(e => e.name).join(',')"})).await.unwrap();
        assert_eq!(out, "a.txt");

        let err = ws_call(&s, &json!({"code": "return qz.fs.write('new/out.txt', 'blocked')"})).await.unwrap_err();
        assert!(err.contains("未开启写入") && err.contains("allow_write:true"), "{}", err);
        assert!(!s.resolve_ws_in(&ws, "new/out.txt").unwrap().exists());

        let marker = "SECRET-WRITE-CONTENT-MARKER-v30";
        let args = json!({"code": format!("return qz.fs.write('new/out.txt', '{}')", marker), "allow_write": true});
        let out = ws_call(&s, &args).await.unwrap();
        assert!(out.contains("\"path\":\"new/out.txt\"") && out.contains("\"bytes\":") && out.contains("\"sha256\":"), "{}", out);
        assert!(out.contains("【宿主能力摘要】") && out.contains("本次写入 1 个工作区文件") && out.contains("- new/out.txt"), "{}", out);
        assert!(out.contains(&crate::extensions::sha256_hex(marker.as_bytes())), "{}", out);
        assert!(!out.contains(marker), "written content must not be echoed: {}", out);
        assert_eq!(s.ws_read_in(&ws, "new/out.txt").unwrap(), marker);

        let out = ws_call(&s, &json!({"code": "return 'no write'", "allow_write": true})).await.unwrap();
        assert!(out.starts_with("no write") && out.contains("本次未写入工作区文件"), "{}", out);
    }

    #[tokio::test]
    async fn v30_fs_rejects_traversal_absolute_and_symlink_or_junction() {
        let (d, s) = store();
        let ws = s.active_workspace_id();
        s.ws_write_in(&ws, "a.txt", "A", "overwrite").unwrap();
        std::fs::write(d.path().join("outside-v30.txt"), "OUTSIDE").unwrap();
        let base = s.workspace_fs_base(&ws).unwrap();
        for bad in ["../outside-v30.txt", "sub/../a.txt", "/etc/passwd", "C:/Windows/win.ini", "a\\b.txt", "./a.txt", "a//b.txt", "CON", "trail."] {
            let read_code = format!("return qz.fs.read({})", serde_json::to_string(bad).unwrap());
            let err = ws_call(&s, &json!({ "code": read_code })).await.unwrap_err();
            assert!(err.contains("路径") || err.contains("不允许") || err.contains("穿越") || err.contains("绝对") || err.contains("保留"), "{} -> {}", bad, err);
            let write_code = format!("return qz.fs.write({}, 'x')", serde_json::to_string(bad).unwrap());
            let err = ws_call(&s, &json!({"code": write_code, "allow_write": true})).await.unwrap_err();
            assert!(err.contains("路径") || err.contains("不允许") || err.contains("穿越") || err.contains("绝对") || err.contains("保留"), "{} -> {}", bad, err);
        }
        assert_eq!(std::fs::read_to_string(d.path().join("outside-v30.txt")).unwrap(), "OUTSIDE");

        let outside = d.path().join("outside-dir-v30");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "OUTSIDE-SECRET").unwrap();
        let link = base.join("jlink");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, &link).unwrap();
        }
        #[cfg(windows)]
        {
            let out = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .output()
                .unwrap();
            assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
        }
        let err = ws_call(&s, &json!({"code": "return qz.fs.read('jlink/secret.txt')"})).await.unwrap_err();
        assert!(err.contains("符号链接") || err.contains("联接点") || err.contains("重解析点"), "{}", err);
        let err = ws_call(&s, &json!({"code": "return qz.fs.write('jlink/evil.txt', 'x')", "allow_write": true})).await.unwrap_err();
        assert!(err.contains("符号链接") || err.contains("联接点") || err.contains("重解析点"), "{}", err);
        assert!(!outside.join("evil.txt").exists());
        let err = crate::tools::run_tool_in(&s, &ws, "workspace_write", &json!({"path":"jlink/evil2.txt","content":"x"})).await.unwrap_err();
        assert!(err.contains("符号链接") || err.contains("联接点") || err.contains("重解析点"), "{}", err);
        assert!(!outside.join("evil2.txt").exists());
        let out = ws_call(&s, &json!({"code": "return qz.fs.list('').filter(e => e.name === 'jlink')[0].kind"})).await.unwrap();
        assert_eq!(out, "symlink");
    }

    #[tokio::test]
    async fn v30_fs_size_quota_and_utf8_limits() {
        let (_d, s) = store();
        let ws = s.active_workspace_id();
        let big = s.resolve_ws_in(&ws, "big.txt").unwrap();
        std::fs::write(&big, "a".repeat(200_001)).unwrap();
        let err = ws_call(&s, &json!({"code": "return qz.fs.read('big.txt')"})).await.unwrap_err();
        assert!(err.contains("文件过大") && err.contains("200000"), "{}", err);
        let err = ws_call(&s, &json!({"code": "return qz.fs.write('big.txt', input)", "input": "a".repeat(200_001), "allow_write": true})).await.unwrap_err();
        assert!(err.contains("写入内容过大") && err.contains("200000"), "{}", err);
        assert_eq!(std::fs::read(big).unwrap().len(), 200_001);
        let bin = s.resolve_ws_in(&ws, "bad.bin").unwrap();
        std::fs::write(&bin, [0xffu8, 0xfe, 0x00, 0x80]).unwrap();
        let err = ws_call(&s, &json!({"code": "return qz.fs.read('bad.bin')"})).await.unwrap_err();
        assert!(err.contains("UTF-8"), "{}", err);
        let code = "for (let i = 0; i < 6; i++) qz.fs.write('q' + i + '.txt', 'x'.repeat(200000)); return 'done'";
        let err = ws_call(&s, &json!({"code": code, "allow_write": true})).await.unwrap_err();
        assert!(err.contains("1MB") && err.contains("本次写入 5 个工作区文件"), "{}", err);
        assert!(!s.resolve_ws_in(&ws, "q5.txt").unwrap().exists());
        for i in 0..6 {
            s.ws_write_in(&ws, &format!("r{}.txt", i), &"y".repeat(190_000), "overwrite").unwrap();
        }
        let code = "let n = 0; for (let i = 0; i < 6; i++) n += qz.fs.read('r' + i + '.txt').length; return n";
        let err = ws_call(&s, &json!({"code": code})).await.unwrap_err();
        assert!(err.contains("1MB") && err.contains("总量"), "{}", err);
    }

    #[tokio::test]
    async fn v30_approval_decisions_and_audit_redaction() {
        let (_d, s) = store();
        use crate::approval::{decide_for_call, record_auto, Decision};
        let plain = json!({"code": "return 1"});
        let w = json!({"code": "return 1", "allow_write": true});
        let n = json!({"code": "return 1", "allow_network": true});
        let wn = json!({"code": "return 1", "allow_write": true, "allow_network": true});
        assert_eq!(decide_for_call(&s, "cautious", "code_run", true, &plain), Decision::Allow);
        assert_eq!(decide_for_call(&s, "cautious", "code_run", true, &w), Decision::Ask);
        assert_eq!(decide_for_call(&s, "cautious", "code_run", true, &n), Decision::Ask);
        assert_eq!(decide_for_call(&s, "cautious", "code_run", false, &n), Decision::Allow);
        assert_eq!(decide_for_call(&s, "cautious", "code_run", false, &w), Decision::Ask);
        assert_eq!(decide_for_call(&s, "cautious", "code_run", true, &wn), Decision::Ask);
        for mode in ["auto", "full"] {
            match decide_for_call(&s, mode, "code_run", false, &w) {
                Decision::AutoAllow { mode: m, .. } => assert_eq!(m, mode),
                other => panic!("{} allow_write expected auto allow, got {:?}", mode, other),
            }
            assert_eq!(decide_for_call(&s, mode, "code_run", false, &plain), Decision::Allow);
        }
        assert_eq!(decide_for_call(&s, "auto", "code_run", true, &n), Decision::Ask);
        assert_eq!(decide_for_call(&s, "auto", "code_run", false, &n), Decision::Allow);
        assert_eq!(decide_for_call(&s, "auto", "code_run", true, &wn), Decision::Ask);
        match decide_for_call(&s, "auto", "code_run", false, &wn) {
            Decision::AutoAllow { .. } => {}
            other => panic!("auto allow_write + ungated network expected auto allow, got {:?}", other),
        }
        match decide_for_call(&s, "full", "code_run", true, &wn) {
            Decision::AutoAllow { .. } => {}
            other => panic!("full expected auto allow, got {:?}", other),
        }
        assert_eq!(decide_for_call(&s, "full", "code_run", false, &n), Decision::Allow);

        let secret = "AUDIT_SECRET_FILE_CONTENT_0123456789";
        let raw = json!({
            "code": format!("qz.fs.write('a.txt', '{}'); return '{}'", secret, secret),
            "input": secret,
            "allow_write": true,
            "timeout_ms": 2000
        }).to_string();
        let output = format!("{}\n【宿主能力摘要】\n- a.txt（{} 字节，SHA-256 abc）", secret, secret.len());
        record_auto(&s, "auto", "code_run", &raw, "自动允许（模式：工作区自动）", true, &output).unwrap();
        let txt = std::fs::read_to_string(s.root().join("audit.jsonl")).unwrap();
        assert!(!txt.contains(secret), "audit must not leak code/input/output content: {}", txt);
        let v: Json = serde_json::from_str(txt.lines().next().unwrap()).unwrap();
        assert_eq!(v["tool"], "code_run");
        assert_eq!(v["decision"], "auto_allowed");
        assert_eq!(v["ok"], true);
        let sum = v["args_summary"].as_str().unwrap();
        assert!(sum.contains("allow_write") && sum.contains("[代码内容已省略") && sum.contains("[输入已省略"), "{}", sum);
        assert!(!v["result_summary"].as_str().unwrap().contains(secret));
        assert_eq!(v["args_sha256"].as_str().unwrap().len(), 64);
    }

    struct HttpFixture {
        addr: String,
        stop: Arc<AtomicBool>,
        requests: Arc<Mutex<Vec<(String, String, String, String)>>>,
        handle: Option<std::thread::JoinHandle<()>>,
    }
    fn find_header(headers: &str, name: &str) -> Option<String> {
        for line in headers.lines().skip(1) {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case(name) { return Some(v.trim().to_string()); }
            }
        }
        None
    }
    fn serve_conn(stream: &mut std::net::TcpStream, port: u16) -> Option<(String, String, String, String)> {
        stream.set_read_timeout(Some(Duration::from_millis(1500))).ok();
        stream.set_write_timeout(Some(Duration::from_millis(1500))).ok();
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        let header_end = loop {
            match stream.read(&mut buf) {
                Ok(0) => return None,
                Ok(n) => {
                    data.extend_from_slice(&buf[..n]);
                    if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") { break pos + 4; }
                    if data.len() > 64 * 1024 { return None; }
                }
                Err(_) => return None,
            }
        };
        let head = String::from_utf8_lossy(&data[..header_end]).to_string();
        let reqline = head.lines().next().unwrap_or("").to_string();
        let mut parts = reqline.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let headers = head.clone();
        let cl = find_header(&headers, "content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
        let mut body = data[header_end..].to_vec();
        while body.len() < cl {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
        body.truncate(cl.min(body.len()));
        let body_str = String::from_utf8_lossy(&body).to_string();
        let respond = |stream: &mut std::net::TcpStream, status: &str, ct: &str, extra: &str, body: &[u8]| {
            let header = format!("HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n", status, ct, body.len(), extra);
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body);
            let _ = stream.flush();
            // Graceful close: FIN + drain so Windows does not reset a still-reading client (WSAECONNABORTED 10053).
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut drain = [0u8; 512];
            for _ in 0..4 {
                match stream.read(&mut drain) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(_) => break,
                }
            }
        };
        match path.as_str() {
            "/text" => respond(stream, "200 OK", "text/plain; charset=utf-8", "", "hello fixture 你好".as_bytes()),
            "/json" => respond(stream, "200 OK", "application/json", "", b"{\"ok\":true,\"v\":7}"),
            "/echo" => {
                let xtest = find_header(&headers, "x-test").unwrap_or_else(|| "-".to_string());
                let cookie = if find_header(&headers, "cookie").is_some() { "yes" } else { "no" };
                let auth = if find_header(&headers, "authorization").is_some() { "yes" } else { "no" };
                let text = format!("{}|{}|{}|cookie={}|auth={}", method, body_str, xtest, cookie, auth);
                respond(stream, "200 OK", "text/plain; charset=utf-8", "", text.as_bytes());
            }
            "/html" => respond(stream, "200 OK", "text/html; charset=utf-8", "", b"<html><body><p>hello <b>world</b></p><script>bad()</script></body></html>"),
            "/redirect" => respond(stream, "302 Found", "text/plain", "Location: /text\r\n", b""),
            "/redirect-localhost" => {
                let loc = format!("Location: http://localhost:{}/text\r\n", port);
                respond(stream, "302 Found", "text/plain", &loc, b"");
            }
            "/redirect-private" => respond(stream, "302 Found", "text/plain", "Location: http://10.255.255.1/x\r\n", b""),
            "/big" => respond(stream, "200 OK", "text/plain", "", "A".repeat(300 * 1024).as_bytes()),
            "/slow" => {
                std::thread::sleep(Duration::from_millis(800));
                respond(stream, "200 OK", "text/plain", "", b"slow done");
            }
            "/binary" => respond(stream, "200 OK", "image/png", "", &[0x89, 0x50, 0x4e, 0x47]),
            "/404" => respond(stream, "404 Not Found", "text/plain", "", b"not found"),
            _ => respond(stream, "200 OK", "text/plain", "", b"ok"),
        }
        Some((method, path, headers, body_str))
    }
    impl HttpFixture {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let port: u16 = addr.rsplit(':').next().unwrap().parse().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop2 = stop.clone();
            let req2 = requests.clone();
            let handle = std::thread::spawn(move || {
                while !stop2.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // Accepted sockets may inherit non-blocking mode on Windows; force blocking reads.
                            let _ = stream.set_nonblocking(false);
                            let req_log = req2.clone();
                            std::thread::spawn(move || {
                                if let Some(r) = serve_conn(&mut stream, port) {
                                    req_log.lock().unwrap().push(r);
                                }
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            });
            Self { addr, stop, requests, handle: Some(handle) }
        }
        fn url(&self, path: &str) -> String { format!("http://{}{}", self.addr, path) }
    }
    impl Drop for HttpFixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(h) = self.handle.take() { let _ = h.join(); }
        }
    }

    #[tokio::test]
    async fn v30_fetch_get_post_html_status_and_headers() {
        let (_d, s) = store();
        let fx = HttpFixture::start();
        let url_text = fx.url("/text");
        let code = format!("const r = qz.fetch({{url: {}}}); return r.status + '|' + r.body;", serde_json::to_string(&url_text).unwrap());
        let out = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap();
        assert!(out.starts_with("200|hello fixture 你好"), "{}", out);
        assert!(out.contains("【宿主能力摘要】") && out.contains("本次网络请求 1 次"), "{}", out);

        let url_echo = fx.url("/echo");
        let code = format!("const r = qz.fetch({{url: {}, method: 'POST', headers: {{'x-test': 'hv1'}}, body: 'abc'}}); return r.status + '|' + r.body;", serde_json::to_string(&url_echo).unwrap());
        let out = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap();
        assert!(out.starts_with("200|POST|abc|hv1|cookie=no|auth=no"), "{}", out);
        {
            let reqs = fx.requests.lock().unwrap();
            let last = reqs.last().unwrap();
            assert_eq!(last.0, "POST");
            assert_eq!(last.1, "/echo");
            let hlow = last.2.to_lowercase();
            assert!(hlow.contains("x-test: hv1"), "{}", last.2);
            assert!(!hlow.contains("cookie:"), "host must not attach cookies: {}", last.2);
            assert!(!hlow.contains("authorization:"), "host must not attach credentials: {}", last.2);
            assert_eq!(last.3, "abc");
        }
        let url_json = fx.url("/json");
        let code = format!("const r = qz.fetch({{url: {}}}); return JSON.parse(r.body).v;", serde_json::to_string(&url_json).unwrap());
        assert!(ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap().starts_with("7"));
        let url_html = fx.url("/html");
        let code = format!("const r = qz.fetch({{url: {}}}); return r.body;", serde_json::to_string(&url_html).unwrap());
        let out = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap();
        assert!(out.starts_with("hello world") && !out.contains("bad()"), "{}", out);
        let url_404 = fx.url("/404");
        let code = format!("const r = qz.fetch({{url: {}}}); return r.status + '|' + r.body;", serde_json::to_string(&url_404).unwrap());
        let out = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap();
        assert!(out.starts_with("404|not found"), "{}", out);
        let url_redir = fx.url("/redirect");
        let code = format!("const r = qz.fetch({{url: {}}}); return r.url + '|' + r.body;", serde_json::to_string(&url_redir).unwrap());
        let out = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap();
        assert!(out.starts_with(&format!("{}|hello fixture 你好", url_text)), "{}", out);

        let before = fx.requests.lock().unwrap().len();
        let err = ws_call_ex(&s, &json!({"code": format!("return qz.fetch({{url: {}}})", serde_json::to_string(&url_text).unwrap())}), true).await.unwrap_err();
        assert!(err.contains("未开启联网") && err.contains("allow_network:true"), "{}", err);
        assert_eq!(fx.requests.lock().unwrap().len(), before);
        for hdr in ["Cookie", "Authorization", "Host", "Content-Length"] {
            let code = format!("return qz.fetch({{url: {}, headers: {{{}: 'x'}}}})", serde_json::to_string(&url_text).unwrap(), serde_json::to_string(hdr).unwrap());
            let err = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap_err();
            assert!(err.contains("不允许由脚本设置"), "{} -> {}", hdr, err);
        }
        let err = ws_call_ex(&s, &json!({"code": format!("return qz.fetch({{url: {}, body: 'x'}})", serde_json::to_string(&url_text).unwrap()), "allow_network": true}), true).await.unwrap_err();
        assert!(err.contains("不能带 body"), "{}", err);
        let err = ws_call_ex(&s, &json!({"code": format!("return qz.fetch({{url: {}, method: 'TRACE'}})", serde_json::to_string(&url_text).unwrap()), "allow_network": true}), true).await.unwrap_err();
        assert!(err.contains("不支持的 HTTP 方法"), "{}", err);
    }

    #[tokio::test]
    async fn v30_fetch_ssrf_protocol_and_redirect_guards() {
        let (_d, s) = store();
        let fx = HttpFixture::start();
        let public_blocked = [
            fx.url("/text"),
            "http://localhost:8080/x".to_string(),
            "http://localhost./x".to_string(),
            "http://10.0.0.1/x".to_string(),
            "http://192.168.1.1/x".to_string(),
            "http://172.16.0.1/x".to_string(),
            "http://169.254.169.254/latest/meta-data/".to_string(),
            "http://[::1]/x".to_string(),
            "http://[fc00::1]/x".to_string(),
            "http://metadata.google.internal/".to_string(),
            "file:///etc/passwd".to_string(),
            "ftp://example.com/x".to_string(),
        ];
        for url in public_blocked {
            let code = format!("return qz.fetch({{url: {}}})", serde_json::to_string(&url).unwrap());
            let err = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), false).await.unwrap_err();
            assert!(
                err.contains("URL 校验失败") || err.contains("scheme") || err.contains("not allowed") || err.contains("invalid url"),
                "{} -> {}", url, err
            );
        }
        assert!(fx.requests.lock().unwrap().is_empty(), "blocked URLs must not send requests");

        for path in ["/redirect-localhost", "/redirect-private"] {
            let url = fx.url(path);
            let code = format!("return qz.fetch({{url: {}}})", serde_json::to_string(&url).unwrap());
            let err = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap_err();
            assert!(err.contains("重定向地址校验失败") || err.contains("not allowed"), "{} -> {}", path, err);
        }
        let url_bin = fx.url("/binary");
        let code = format!("return qz.fetch({{url: {}}})", serde_json::to_string(&url_bin).unwrap());
        let err = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap_err();
        assert!(err.contains("只允许文本响应"), "{}", err);
    }

    #[tokio::test]
    async fn v30_fetch_size_limit_timeout_and_cancel_health() {
        let (_d, s) = store();
        let fx = HttpFixture::start();
        let url_big = fx.url("/big");
        let code = format!("const r = qz.fetch({{url: {}}}); return r.bytes + '|' + r.truncated + '|' + r.body.length;", serde_json::to_string(&url_big).unwrap());
        let out = ws_call_ex(&s, &json!({"code": code, "allow_network": true}), true).await.unwrap();
        assert!(out.starts_with("204800|true|204800"), "{}", out);

        let url_slow = fx.url("/slow");
        let code = format!("return qz.fetch({{url: {}, timeout_ms: 100}})", serde_json::to_string(&url_slow).unwrap());
        let started = Instant::now();
        let err = ws_call_ex(&s, &json!({"code": code, "allow_network": true, "timeout_ms": 4000}), true).await.unwrap_err();
        assert!(err.contains("超时"), "{}", err);
        assert!(started.elapsed() < Duration::from_millis(2500), "timeout took {:?}", started.elapsed());
        assert_eq!(ws_call(&s, &json!({"code": "return 'alive'"})).await.unwrap(), "alive");

        let code = format!("return qz.fetch({{url: {}, timeout_ms: 5000}})", serde_json::to_string(&url_slow).unwrap());
        let started = Instant::now();
        let err = ws_call_ex(&s, &json!({"code": code, "allow_network": true, "timeout_ms": 120}), true).await.unwrap_err();
        assert!(err.contains("超时"), "{}", err);
        assert!(started.elapsed() < Duration::from_millis(2500), "timeout took {:?}", started.elapsed());
        assert_eq!(ws_call(&s, &json!({"code": "return 'alive2'"})).await.unwrap(), "alive2");

        let (_d2, s2) = store();
        let ws2 = s2.active_workspace_id();
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(80)).await; c2.store(true, Ordering::SeqCst); });
        let ctx = CodeRunCtx { store: Some(&s2), workspace_id: Some(&ws2), unattended: false, cancel: Some(&cancel) };
        let err = code_run_in_ctx(&json!({"code": "while (true) {}", "timeout_ms": 5000}), ctx).await.unwrap_err();
        assert!(err.contains("已取消"), "{}", err);
        assert_eq!(ws_call(&s2, &json!({"code": "return 'alive3'"})).await.unwrap(), "alive3");

        let cancel2 = Arc::new(AtomicBool::new(false));
        let c3 = cancel2.clone();
        tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(100)).await; c3.store(true, Ordering::SeqCst); });
        let ctx2 = CodeRunCtx { store: Some(&s2), workspace_id: Some(&ws2), unattended: false, cancel: Some(&cancel2) };
        let code = format!("return qz.fetch({{url: {}, timeout_ms: 5000}})", serde_json::to_string(&url_slow).unwrap());
        let started = Instant::now();
        let err = code_run_in_ctx_test(&json!({"code": code, "allow_network": true, "timeout_ms": 5000}), ctx2, true).await.unwrap_err();
        assert!(err.contains("已取消"), "{}", err);
        assert!(started.elapsed() < Duration::from_millis(2500), "cancel took {:?}", started.elapsed());
        assert_eq!(ws_call(&s2, &json!({"code": "return 'alive4'"})).await.unwrap(), "alive4");
    }

    #[tokio::test]
    async fn v30_unattended_read_only_and_write_network_denied() {
        let (_d, s) = store();
        let ws = s.active_workspace_id();
        s.ws_write_in(&ws, "a.txt", "UNATTENDED-READ", "overwrite").unwrap();
        let out = unattended_call(&s, &json!({"code": "return qz.fs.read('a.txt')"})).await.unwrap();
        assert_eq!(out, "UNATTENDED-READ");
        let out = unattended_call(&s, &json!({"code": "return qz.fs.exists('a.txt') ? qz.fs.list('').length : -1"})).await.unwrap();
        assert_eq!(out, "1");
        for args in [
            json!({"code": "qz.fs.write('b.txt', 'x'); return 'w'", "allow_write": true}),
            json!({"code": "return qz.fetch({url: 'https://example.com'})", "allow_network": true}),
            json!({"code": "return 1", "allow_write": true, "allow_network": true}),
        ] {
            let err = unattended_call(&s, &args).await.unwrap_err();
            assert!(err.contains("无人值守"), "{}", err);
        }
        assert!(!s.resolve_ws_in(&ws, "b.txt").unwrap().exists());
        let err = unattended_call(&s, &json!({"code": "while (true) {}", "timeout_ms": 120})).await.unwrap_err();
        assert!(err.contains("超时"), "{}", err);
    }

    #[tokio::test]
    async fn v30_many_writes_bounded_summary_and_hard_output_cap() {
        let (_d, s) = store();
        let code = "for (let i = 0; i < 600; i++) qz.fs.write('many/f' + i + '.txt', 'x'); return 'y'.repeat(47000);";
        let out = ws_call(&s, &json!({"code": code, "allow_write": true, "timeout_ms": 30000})).await.unwrap();
        assert!(out.len() <= MAX_OUTPUT_BYTES, "combined output must be <= 48KB, got {}", out.len());
        assert!(out.contains("【宿主能力摘要】"), "summary missing");
        assert!(out.contains("本次写入 600 个工作区文件"), "total write count header missing: {}", &out[out.len().saturating_sub(600)..]);
        assert!(out.contains("未列出") && out.contains("64"), "summary must note truncated write list");
        assert!(out.contains("输出已截断"), "oversized body/summary must carry explicit truncation marker");
        // Files themselves were still written (600 tiny files, total 600 bytes).
        assert_eq!(std::fs::read_to_string(s.resolve_ws_in(&s.active_workspace_id(), "many/f0.txt").unwrap()).unwrap(), "x");
        assert_eq!(std::fs::read_to_string(s.resolve_ws_in(&s.active_workspace_id(), "many/f599.txt").unwrap()).unwrap(), "x");
    }

}
