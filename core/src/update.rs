//! v21: manual, verified self-update pipeline.
//!
//! Security model:
//! - the remote manifest is fetched ONLY after an explicit user check (no startup check, no background polling);
//! - every manifest/APK URL must be HTTPS (loopback HTTP and local file URLs are allowed for tests/manual fallback);
//! - downloads stream to app-owned updates/ with strict size limits, cancellation and cleanup;
//! - every candidate (primary or mirror) must pass the manifest SHA-256 and exact size before it becomes installable;
//! - the Rust core never launches the installer and never verifies Android signing certificates: the Android shell
//!   re-verifies SHA-256, package name, versionCode and the APK signing certificate with PackageManager before the
//!   user-confirmed system installer is opened.

use crate::store::{Config, Store};
use futures_util::StreamExt;
use ring::digest;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const UPDATE_FORMAT: &str = "qingzhou-update";
pub const MAX_UPDATE_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_UPDATE_APK_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_UPDATE_NOTES_CHARS: usize = 8000;
pub const MAX_UPDATE_MIRRORS: usize = 12;
pub const MAX_UPDATE_PREFIXES: usize = 8;
pub const UPDATE_MANIFEST_TIMEOUT_SECS: u64 = 15;
pub const UPDATE_DOWNLOAD_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct UpdateManifest {
    pub format: String,
    #[serde(rename = "versionCode")]
    pub version_code: u64,
    #[serde(rename = "versionName")]
    pub version_name: String,
    pub apk_url: String,
    #[serde(default)]
    pub mirror_urls: Vec<String>,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
    pub published_at: String,
    #[serde(default)]
    pub min_version: String,
}

impl UpdateManifest {
    /// Safe public view for UI/status output: query strings/fragments/userinfo are stripped from URLs so a
    /// user-supplied token in a URL is never echoed through update status messages.
    pub fn public_json(&self) -> Value {
        json!({
            "format": self.format,
            "versionCode": self.version_code,
            "versionName": self.version_name,
            "apk_url": sanitize_url_for_display(&self.apk_url),
            "mirror_urls": self.mirror_urls.iter().map(|u| sanitize_url_for_display(u)).collect::<Vec<_>>(),
            "sha256": self.sha256,
            "size": self.size,
            "notes": self.notes,
            "published_at": self.published_at,
            "min_version": self.min_version,
        })
    }
}

pub fn is_placeholder_update_url(raw: &str) -> bool {
    let s = raw.trim();
    s.is_empty() || s.contains("YOUR_GITHUB_USER") || s.contains("YOUR_REPO") || s.contains("YOUR_GITHUB")
}

fn clean_control(s: &str, allow_newlines: bool) -> bool {
    s.chars().all(|c| {
        let code = c as u32;
        if c == '\n' || c == '\r' || c == '\t' { allow_newlines } else { code >= 0x20 && code != 0x7f }
    })
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16);
            let lo = (b[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) { out.push((h * 16 + l) as u8); i += 3; continue; }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Maps a file:// URL to a local path without platform-specific URL parser refusal for tilde/slash paths.
fn local_file_path(u: &Url) -> Result<PathBuf, String> {
    if let Ok(p) = u.to_file_path() { if !p.as_os_str().is_empty() { return Ok(p); } }
    let host = u.host_str().unwrap_or("");
    let raw = u.path();
    if raw.is_empty() && host.is_empty() { return Err("本地文件 URL 缺少路径".into()); }
    #[allow(unused_mut)]
    let mut path = if host.is_empty() { percent_decode(raw) } else { format!("//{}{}", host, percent_decode(raw)) };
    if path.is_empty() { return Err("本地文件 URL 缺少路径".into()); }
    #[cfg(windows)] {
        let bytes = path.as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' { path.remove(0); }
        path = path.replace('/', "\\");
    }
    Ok(PathBuf::from(path))
}

/// Validates a URL used by the manual updater. HTTPS only, with loopback HTTP and local file URLs as the
/// documented exceptions. Credentials in URLs are rejected; display/status helpers strip query/fragment.
pub fn validate_update_url(raw: &str) -> Result<(), String> {
    let s = raw.trim();
    if s.is_empty() { return Err("URL 为空".into()); }
    if s.chars().count() > 1500 { return Err("URL 过长".into()); }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) { return Err("URL 不能包含空白或控制字符".into()); }
    let u = Url::parse(s).map_err(|_| "URL 格式无效".to_string())?;
    if !u.username().is_empty() || u.password().is_some() { return Err("URL 不能包含用户名/密码".into()); }
    match u.scheme() {
        "https" => {
            if u.host_str().map(|h| h.is_empty()).unwrap_or(true) { return Err("HTTPS URL 缺少主机名".into()); }
            Ok(())
        }
        "http" => {
            let h = u.host_str().unwrap_or("").to_ascii_lowercase();
            if h == "127.0.0.1" || h == "localhost" || h == "::1" || h == "[::1]" { Ok(()) }
            else { Err("更新 URL 必须使用 HTTPS（仅 localhost/127.0.0.1 或本地文件例外）".into()) }
        }
        "file" => {
            let path = local_file_path(&u)?;
            if path.as_os_str().is_empty() { return Err("本地文件 URL 缺少路径".into()); }
            Ok(())
        }
        other => Err(format!("不支持的更新 URL 协议：{}（只允许 https / 本机 http / file）", other)),
    }
}

fn validate_network_update_url(url: &Url) -> Result<(), String> {
    validate_update_url(url.as_str())?;
    if url.scheme() != "https" && url.scheme() != "http" { return Err("仅允许 HTTPS/本机 HTTP".into()); }
    Ok(())
}

pub fn validate_mirror_prefix(raw: &str) -> Result<(), String> {
    let s = raw.trim();
    if s.is_empty() { return Err("镜像前缀为空".into()); }
    if s.chars().count() > 400 { return Err("镜像前缀过长".into()); }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) { return Err("镜像前缀不能包含空白/控制字符".into()); }
    let probe = if s.contains("{url}") { s.replace("{url}", "https://example.com/path/file.apk") } else { s.to_string() };
    validate_update_url(&probe).map_err(|e| format!("镜像前缀无效：{}", e))
}

fn mirror_prefix_apply(prefix: &str, url: &str) -> String {
    let p = prefix.trim();
    if p.contains("{url}") { p.replace("{url}", url) }
    else if p.ends_with('/') { format!("{}{}", p, url) }
    else { format!("{}/{}", p, url) }
}

/// Display/status form of a mirror prefix: strips query/fragment (possible tokens) and userinfo while keeping
/// normal prefixes such as https://mirror.example/ or https://mirror.example/{url} intact.
pub fn sanitize_mirror_prefix_for_display(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() { return String::new(); }
    let cut = s.find(|c| c == '?' || c == '#').map(|i| &s[..i]).unwrap_or(s);
    if cut.is_empty() { return "(无效前缀)".to_string(); }
    if cut.contains("{url}") {
        const SENTINEL: &str = "__QZ_URL_PLACEHOLDER__";
        let probe = cut.replace("{url}", SENTINEL);
        if let Ok(mut u) = Url::parse(&probe) {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            return u.to_string().replace(SENTINEL, "{url}");
        }
        return "(无效前缀)".to_string();
    }
    if cut.contains("://") { return sanitize_url_for_display(cut); }
    "(无效前缀)".to_string()
}

/// Strips query/fragment/userinfo from a URL for display/status/logging. Invalid strings are not echoed raw.
pub fn sanitize_url_for_display(raw: &str) -> String {
    let trimmed = raw.trim();
    match Url::parse(trimmed) {
        Ok(mut u) => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.set_query(None);
            u.set_fragment(None);
            u.to_string()
        }
        Err(_) => if trimmed.is_empty() { String::new() } else { "(无效 URL)".to_string() },
    }
}

fn manifest_string_field(o: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(v) = o.get(*k) {
            if let Some(s) = v.as_str() { return Some(s.to_string()); }
        }
    }
    None
}

fn parse_mirrors(o: &serde_json::Map<String, Value>) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    let mut saw_key = false;
    for key in ["mirror_urls", "mirrors"] {
        let Some(v) = o.get(key) else { continue; };
        if v.is_null() { continue; }
        saw_key = true;
        let arr = v.as_array().ok_or_else(|| format!("{} 必须是字符串数组", key))?;
        if arr.len() > MAX_UPDATE_MIRRORS { return Err(format!("{} 最多 {} 个镜像", key, MAX_UPDATE_MIRRORS)); }
        for item in arr {
            let raw = item.as_str().ok_or_else(|| format!("{} 只能包含字符串 URL", key))?.trim();
            if raw.is_empty() { return Err(format!("{} 不能包含空 URL", key)); }
            validate_update_url(raw).map_err(|e| format!("{} 含无效 URL：{}", key, e))?;
            if !out.iter().any(|x| x == raw) { out.push(raw.to_string()); }
        }
    }
    let _ = saw_key;
    if out.len() > MAX_UPDATE_MIRRORS { return Err(format!("镜像总数最多 {} 个", MAX_UPDATE_MIRRORS)); }
    Ok(out)
}

/// Parses and validates one update manifest JSON value. Unknown extra keys are allowed for forward compatibility.
pub fn parse_update_manifest(v: &Value) -> Result<UpdateManifest, String> {
    let o = v.as_object().ok_or_else(|| "更新清单必须是 JSON 对象".to_string())?;
    let format = o.get("format").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if format != UPDATE_FORMAT { return Err(format!("更新清单 format 应为 {}（收到 {}）", UPDATE_FORMAT, if format.is_empty() { "空".into() } else { format.clone() })); }
    let version_code = match o.get("versionCode").or_else(|| o.get("version_code")) {
        Some(Value::Number(n)) => n.as_u64().ok_or_else(|| "versionCode 必须是非负整数".to_string())?,
        Some(_) => return Err("versionCode 必须是整数".into()),
        None => return Err("缺少 versionCode".into()),
    };
    if version_code == 0 { return Err("versionCode 必须大于 0".into()); }
    if version_code > 2_100_000_000 { return Err("versionCode 超出允许范围".into()); }
    let version_name = manifest_string_field(o, &["versionName", "version_name"]).ok_or_else(|| "缺少 versionName".to_string())?.trim().to_string();
    if version_name.is_empty() || version_name.chars().count() > 64 || !clean_control(&version_name, false) { return Err("versionName 需要 1-64 个可见字符".into()); }
    let apk_url = match o.get("apk_url") { Some(Value::String(s)) => s.trim().to_string(), Some(_) => return Err("apk_url 必须是字符串".into()), None => return Err("缺少 apk_url".into()) };
    validate_update_url(&apk_url).map_err(|e| format!("apk_url 无效：{}", e))?;
    let mirror_urls = parse_mirrors(o)?;
    let sha256 = match o.get("sha256") { Some(Value::String(s)) => s.trim().to_ascii_lowercase(), Some(_) => return Err("sha256 必须是字符串".into()), None => return Err("缺少 sha256".into()) };
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) { return Err("sha256 必须是 64 位十六进制字符串".into()); }
    let size = match o.get("size") {
        Some(Value::Number(n)) => n.as_u64().ok_or_else(|| "size 必须是非负整数".to_string())?,
        Some(_) => return Err("size 必须是整数".into()),
        None => return Err("缺少 size".into()),
    };
    if size == 0 { return Err("size 必须大于 0".into()); }
    if size > MAX_UPDATE_APK_BYTES { return Err(format!("APK 大小 {} 超过上限 {} 字节（{} MiB）", size, MAX_UPDATE_APK_BYTES, MAX_UPDATE_APK_BYTES / (1024 * 1024))); }
    let notes = match o.get("notes") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(_) => return Err("notes 必须是字符串".into()),
        None => return Err("缺少 notes".into()),
    };
    if notes.chars().count() > MAX_UPDATE_NOTES_CHARS { return Err(format!("notes 最多 {} 字", MAX_UPDATE_NOTES_CHARS)); }
    if !clean_control(&notes, true) { return Err("notes 含不支持的控制字符".into()); }
    let published_at = match o.get("published_at") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) if n.is_u64() || n.is_i64() => n.to_string(),
        Some(_) => return Err("published_at 必须是字符串或整数时间戳".into()),
        None => return Err("缺少 published_at".into()),
    };
    if published_at.is_empty() || published_at.chars().count() > 80 || !clean_control(&published_at, false) { return Err("published_at 无效（1-80 字符）".into()); }
    let min_version = match o.get("min_version") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => {
            let t = s.trim().to_string();
            if t.chars().count() > 32 || t.chars().any(|c| c.is_whitespace() || c.is_control() || !(c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '+' || c == '_')) {
                return Err("min_version 格式无效".into());
            }
            t
        }
        Some(_) => return Err("min_version 必须是字符串".into()),
    };
    Ok(UpdateManifest { format, version_code, version_name, apk_url, mirror_urls, sha256, size, notes, published_at, min_version })
}

pub fn parse_manifest_text(text: &str) -> Result<UpdateManifest, String> {
    if text.as_bytes().len() > MAX_UPDATE_MANIFEST_BYTES { return Err(format!("更新清单超过 {} KB 上限", MAX_UPDATE_MANIFEST_BYTES / 1024)); }
    if text.trim().is_empty() { return Err("更新清单为空".into()); }
    let v: Value = serde_json::from_str(text).map_err(|e| format!("更新清单不是有效 JSON：{}", e))?;
    parse_update_manifest(&v)
}

fn manifest_candidates(cfg: &Config) -> Result<Vec<String>, String> {
    let primary = cfg.update_url.trim();
    if is_placeholder_update_url(primary) { return Err("未配置更新源：请先在设置→扩展→应用更新里填写真实 update.json 地址".into()); }
    validate_update_url(primary).map_err(|e| format!("更新源 URL 无效：{}", e))?;
    let mut out: Vec<String> = Vec::new();
    let mut add = |u: &str| { let s = u.trim(); if !s.is_empty() && !out.iter().any(|x| x == s) { out.push(s.to_string()); } };
    add(primary);
    for m in &cfg.update_mirror_urls {
        if validate_update_url(m).is_ok() { add(m); }
    }
    for p in cfg.update_mirror_prefixes.iter().take(MAX_UPDATE_PREFIXES) {
        if validate_mirror_prefix(p).is_ok() { let c = mirror_prefix_apply(p, primary); if validate_update_url(&c).is_ok() { add(&c); } }
    }
    if out.is_empty() { return Err("没有可用的更新源 URL".into()); }
    Ok(out)
}

fn reqwest_error_text(e: &reqwest::Error) -> String {
    if e.is_timeout() { "请求超时".into() }
    else if e.is_connect() { "无法连接".into() }
    else if e.is_redirect() { "重定向被拒绝或次数过多".into() }
    else if e.is_body() || e.is_decode() { "读取响应失败".into() }
    else { "网络请求失败".into() }
}

fn build_http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 8 { return attempt.error("too many redirects"); }
        match validate_network_update_url(attempt.url()) { Ok(()) => attempt.follow(), Err(_) => attempt.error("redirect blocked") }
    });
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(policy)
        .user_agent(crate::user_agent())
        .build()
        .map_err(|e| format!("HTTP 客户端初始化失败：{}", reqwest_error_text(&e)))
}

async fn fetch_manifest_bytes_once(client: Option<&reqwest::Client>, url: &str) -> Result<Vec<u8>, String> {
    validate_update_url(url)?;
    let parsed = Url::parse(url).map_err(|_| "URL 无效".to_string())?;
    if parsed.scheme() == "file" {
        let path = local_file_path(&parsed)?;
        let meta = fs::metadata(&path).map_err(|_| "无法读取本地清单文件".to_string())?;
        if !meta.is_file() { return Err("本地清单路径不是文件".into()); }
        if meta.len() > MAX_UPDATE_MANIFEST_BYTES as u64 { return Err(format!("更新清单超过 {} KB 上限", MAX_UPDATE_MANIFEST_BYTES / 1024)); }
        let bytes = fs::read(&path).map_err(|_| "无法读取本地清单文件".to_string())?;
        if bytes.len() > MAX_UPDATE_MANIFEST_BYTES { return Err(format!("更新清单超过 {} KB 上限", MAX_UPDATE_MANIFEST_BYTES / 1024)); }
        return Ok(bytes);
    }
    let client = match client { Some(c) => c, None => return Err("网络请求失败".into()) };
    let resp = client.get(url).send().await.map_err(|e| format!("读取更新清单失败：{}", reqwest_error_text(&e)))?;
    let status = resp.status();
    if !status.is_success() { return Err(format!("更新清单返回 HTTP {}", status.as_u16())); }
    if let Some(len) = resp.content_length() { if len > MAX_UPDATE_MANIFEST_BYTES as u64 { return Err(format!("更新清单超过 {} KB 上限", MAX_UPDATE_MANIFEST_BYTES / 1024)); } }
    let mut buf: Vec<u8> = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("读取更新清单失败：{}", reqwest_error_text(&e)))?;
        if buf.len() + chunk.len() > MAX_UPDATE_MANIFEST_BYTES { return Err(format!("更新清单超过 {} KB 上限", MAX_UPDATE_MANIFEST_BYTES / 1024)); }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn fetch_manifest_bytes(url: &str) -> Result<Vec<u8>, String> {
    let parsed = Url::parse(url).map_err(|_| "URL 无效".to_string())?;
    if parsed.scheme() == "file" { return fetch_manifest_bytes_once(None, url).await; }
    let client = build_http_client(UPDATE_MANIFEST_TIMEOUT_SECS)?;
    // Loopback/transient socket resets can happen while fetching small manifests; retry identical reads
    // briefly before moving on to configured mirrors. HTTP status/size errors are not retried.
    let mut last = String::new();
    for attempt in 0..3 {
        match fetch_manifest_bytes_once(Some(&client), url).await {
            Ok(bytes) => return Ok(bytes),
            Err(e) => {
                let retryable = e.contains("读取更新清单失败");
                last = e;
                if !retryable || attempt == 2 { break; }
                tokio::time::sleep(std::time::Duration::from_millis(70)).await;
            }
        }
    }
    Err(last)
}
/// Fetch + parse the manifest from the primary update URL, then configured full mirrors, then accelerator
/// prefixes applied to the primary. Returns the manifest and a sanitized source label. Errors never include
/// full URLs/query strings.
pub async fn fetch_update_manifest(store: &Store) -> Result<(UpdateManifest, String), String> {
    let cfg = store.config();
    let candidates = manifest_candidates(&cfg)?;
    let mut errors: Vec<String> = Vec::new();
    for (i, url) in candidates.iter().enumerate() {
        let result: Result<UpdateManifest, String> = match fetch_manifest_bytes(url).await {
            Ok(bytes) => match std::str::from_utf8(&bytes) { Ok(text) => parse_manifest_text(text), Err(_) => Err("更新清单不是 UTF-8 文本".into()) },
            Err(e) => Err(e),
        };
        match result {
            Ok(m) => return Ok((m, sanitize_url_for_display(url))),
            Err(e) => errors.push(format!("第{}个更新源：{}", i + 1, e)),
        }
    }
    Err(format!("检查更新失败：{}", summarize_errors(&errors)))
}

fn summarize_errors(errors: &[String]) -> String {
    let mut out = String::new();
    for e in errors {
        let part = if out.is_empty() { e.clone() } else { format!("；{}", e) };
        if out.chars().count() + part.chars().count() > 700 { out.push_str("；其他镜像也失败"); break; }
        out.push_str(&part);
    }
    out
}

pub fn version_meets_minimum(min_version: &str) -> bool {
    if min_version.trim().is_empty() { return true; }
    !crate::extensions::version_gt(min_version, crate::VERSION)
}

fn safe_now() -> u64 { crate::store::now_ts() }

#[derive(Debug, Clone)]
struct Runtime {
    state: String,
    manifest: Option<UpdateManifest>,
    error: Option<String>,
    message: Option<String>,
    downloaded: u64,
    total: u64,
    attempt: u32,
    source: Option<String>,
    file_name: Option<String>,
    cancel: Option<Arc<AtomicBool>>,
    updated_at: u64,
}

impl Runtime {
    fn idle() -> Self {
        Self { state: "idle".into(), manifest: None, error: None, message: None, downloaded: 0, total: 0, attempt: 0, source: None, file_name: None, cancel: None, updated_at: safe_now() }
    }
}

fn is_busy(state: &str) -> bool { matches!(state, "checking" | "downloading" | "verifying") }

fn updates_dir(root: &Path) -> PathBuf { root.join("updates") }
fn cleanup_updates(root: &Path) { let _ = fs::remove_dir_all(updates_dir(root)); }
fn final_file_name(version_code: u64) -> String { format!("update-{}.apk", version_code) }

pub struct UpdateManager { inner: Mutex<Runtime> }

impl UpdateManager {
    pub fn new(root: &Path) -> Self {
        cleanup_updates(root);
        Self { inner: Mutex::new(Runtime::idle()) }
    }

    fn status_json_with(&self, cfg: &Config, rt: &Runtime) -> Value {
        let percent = if rt.total > 0 { ((rt.downloaded.min(rt.total) * 100) / rt.total).min(100) } else { 0 };
        json!({
            "ok": true,
            "supported": true,
            "configured": !is_placeholder_update_url(&cfg.update_url),
            "manifest_url": sanitize_url_for_display(&cfg.update_url),
            "update_mirror_urls": cfg.update_mirror_urls.iter().map(|u| sanitize_url_for_display(u)).collect::<Vec<_>>(),
            "update_mirror_prefixes": cfg.update_mirror_prefixes.iter().map(|p| sanitize_mirror_prefix_for_display(p)).collect::<Vec<_>>(),
            "current_version_code": crate::VERSION_CODE,
            "current_version_name": crate::VERSION,
            "state": rt.state,
            "busy": is_busy(&rt.state),
            "manifest": rt.manifest.as_ref().map(|m| m.public_json()),
            "downloaded": rt.downloaded,
            "total": rt.total,
            "percent": percent,
            "attempt": rt.attempt,
            "source": rt.source,
            "file_name": rt.file_name,
            "error": rt.error,
            "message": rt.message,
            "can_cancel": rt.state == "downloading",
            "max_apk_bytes": MAX_UPDATE_APK_BYTES,
            "updated_at": rt.updated_at,
        })
    }

    pub fn status_json(&self, store: &Store) -> Value {
        let cfg = store.config();
        let rt = self.inner.lock().unwrap().clone();
        self.status_json_with(&cfg, &rt)
    }

    fn snapshot_unlocked(&self, store: &Store, rt: &Runtime) -> Value {
        let cfg = store.config();
        self.status_json_with(&cfg, rt)
    }

    /// Config source changes reset a non-busy update state and clear any downloaded APK. If a download/check is
    /// in flight, it is left alone (the user can cancel/retry; the next check after it ends uses the new source).
    pub fn reset_if_idle(&self, store: &Store) -> Value {
        {
            let mut rt = self.inner.lock().unwrap();
            if is_busy(&rt.state) { return self.status_json_with(&store.config(), &rt); }
            cleanup_updates(store.root());
            *rt = Runtime::idle();
        }
        self.status_json(store)
    }

    /// Explicit user-triggered manifest check. local_text (if Some) is a manually selected update.json and is
    /// parsed directly without network; otherwise update.json is fetched from the configured source(s).
    pub async fn check(&self, store: &Store, local_text: Option<String>) -> Result<Value, String> {
        {
            let mut rt = self.inner.lock().unwrap();
            if is_busy(&rt.state) { return Err("正在检查或下载更新，请稍候".into()); }
            cleanup_updates(store.root());
            let mut fresh = Runtime::idle();
            fresh.state = "checking".into();
            fresh.message = Some("正在检查更新…".into());
            *rt = fresh;
        }
        let fetched: Result<(UpdateManifest, String), String> = match local_text {
            Some(text) => parse_manifest_text(&text).map(|m| (m, "manual:local".to_string())),
            None => fetch_update_manifest(store).await,
        };
        let mut rt = self.inner.lock().unwrap();
        match fetched {
            Ok((manifest, source)) => {
                rt.source = Some(source);
                rt.manifest = Some(manifest.clone());
                rt.updated_at = safe_now();
                rt.cancel = None;
                rt.downloaded = 0;
                rt.total = manifest.size;
                rt.attempt = 0;
                rt.file_name = None;
                if manifest.version_code <= crate::VERSION_CODE {
                    rt.state = "latest".into();
                    rt.error = None;
                    rt.message = Some(if manifest.version_code < crate::VERSION_CODE {
                        format!("已是最新（更新源版本 v{} 不高于当前 v{}）", manifest.version_name, crate::VERSION)
                    } else {
                        format!("已是最新 v{}（build {}）", crate::VERSION, crate::VERSION_CODE)
                    });
                } else if !version_meets_minimum(&manifest.min_version) {
                    rt.state = "error".into();
                    rt.manifest = None;
                    rt.error = Some(format!("当前版本 v{} 低于此更新要求的最低版本 v{}", crate::VERSION, manifest.min_version));
                    rt.message = None;
                } else {
                    rt.state = "available".into();
                    rt.error = None;
                    rt.message = Some(format!("发现新版本 v{}（build {}）", manifest.version_name, manifest.version_code));
                }
                Ok(self.snapshot_unlocked(store, &rt))
            }
            Err(e) => {
                rt.state = "error".into();
                rt.manifest = None;
                rt.source = None;
                rt.error = Some(e.clone());
                rt.message = None;
                rt.file_name = None;
                rt.updated_at = safe_now();
                Err(e)
            }
        }
    }

    /// Starts (or retries) the streaming download + SHA-256 verification task in the background.
    pub async fn start_download(self: &Arc<Self>, store: &Store) -> Result<Value, String> {
        let cfg = store.config();
        let root = store.root().to_path_buf();
        let (manifest, cancel) = {
            let mut rt = self.inner.lock().unwrap();
            if is_busy(&rt.state) { return Err("正在下载或校验更新，请稍候".into()); }
            let Some(manifest) = rt.manifest.clone() else { return Err("请先点击「检查更新」获取可用的更新清单".into()); };
            if manifest.version_code <= crate::VERSION_CODE { return Err("当前已是最新版本，无需下载更新".into()); }
            if !matches!(rt.state.as_str(), "available" | "verify_failed" | "cancelled" | "installable" | "error") {
                return Err(format!("当前状态不能开始下载（{}），请先检查更新", rt.state));
            }
            if !version_meets_minimum(&manifest.min_version) { return Err("当前版本低于更新要求的最低版本".into()); }
            let cancel = Arc::new(AtomicBool::new(false));
            rt.state = "downloading".into();
            rt.error = None;
            rt.message = Some("准备下载安装包…".into());
            rt.downloaded = 0;
            rt.total = manifest.size;
            rt.attempt = 0;
            rt.source = None;
            rt.file_name = None;
            rt.updated_at = safe_now();
            rt.cancel = Some(cancel.clone());
            (manifest, cancel)
        };
        cleanup_updates(&root);
        let mgr = self.clone();
        let cfg_for_task = cfg;
        tokio::spawn(async move { run_download(mgr, root, cfg_for_task, manifest, cancel).await; });
        Ok(self.status_json(store))
    }

    /// Requests cancellation of an in-flight download. The background task cleans files and settles on "cancelled".
    pub fn cancel(&self, store: &Store) -> Result<Value, String> {
        let cfg = store.config();
        let mut rt = self.inner.lock().unwrap();
        if rt.state != "downloading" { return Err("当前没有正在下载的更新".into()); }
        if let Some(flag) = &rt.cancel { flag.store(true, Ordering::SeqCst); }
        rt.message = Some("正在取消下载…".into());
        rt.updated_at = safe_now();
        Ok(self.status_json_with(&cfg, &rt))
    }

    /// Called by the UI after the Android shell reports that package/signature verification failed. Deletes the
    /// downloaded APK and records verify_failed so no install can be attempted; user may retry the download.
    pub fn reject_native_verify(&self, store: &Store, reason: &str) -> Result<Value, String> {
        let cfg = store.config();
        let mut rt = self.inner.lock().unwrap();
        if rt.state != "installable" { return Err("当前没有等待安装的更新包".into()); }
        cleanup_updates(store.root());
        let clean_reason = reason.chars().filter(|c| !c.is_control()).take(280).collect::<String>();
        let clean_reason = if clean_reason.trim().is_empty() { "安装包签名/包名/版本校验未通过".to_string() } else { format!("安装包校验未通过：{}", clean_reason.trim()) };
        rt.state = "verify_failed".into();
        rt.file_name = None;
        rt.downloaded = 0;
        rt.cancel = None;
        rt.error = Some(format!("{}；安装包已删除，不会安装", clean_reason));
        rt.message = None;
        rt.updated_at = safe_now();
        Ok(self.status_json_with(&cfg, &rt))
    }

    fn set_progress(&self, downloaded: u64, total: u64, attempt: u32, source: &str) {
        let mut rt = self.inner.lock().unwrap();
        if rt.state == "downloading" {
            rt.downloaded = downloaded;
            rt.total = total;
            rt.attempt = attempt;
            rt.source = Some(source.to_string());
            rt.updated_at = safe_now();
        }
    }

    fn set_verifying(&self, downloaded: u64, total: u64, attempt: u32, source: &str) {
        let mut rt = self.inner.lock().unwrap();
        if rt.state == "downloading" {
            rt.state = "verifying".into();
            rt.downloaded = downloaded;
            rt.total = total;
            rt.attempt = attempt;
            rt.source = Some(source.to_string());
            rt.message = Some("下载完成，正在校验 SHA-256…".into());
            rt.updated_at = safe_now();
        }
    }

}

fn apk_candidates(cfg: &Config, manifest: &UpdateManifest) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |u: &str| {
        let s = u.trim();
        if s.is_empty() || validate_update_url(s).is_err() { return; }
        if !out.iter().any(|x| x == s) { out.push(s.to_string()); }
    };
    add(&manifest.apk_url);
    for m in &manifest.mirror_urls { add(m); }
    for p in cfg.update_mirror_prefixes.iter().take(MAX_UPDATE_PREFIXES) {
        if validate_mirror_prefix(p).is_ok() {
            let cand = mirror_prefix_apply(p, &manifest.apk_url);
            add(&cand);
        }
    }
    out
}

enum DownloadOutcome { Complete, Cancelled, Failed(String) }

async fn download_one(url: &str, part: &Path, expected_size: u64, cancel: &Arc<AtomicBool>, mgr: &Arc<UpdateManager>, attempt: u32, source: &str) -> DownloadOutcome {
    if cancel.load(Ordering::SeqCst) { return DownloadOutcome::Cancelled; }
    let parsed = match Url::parse(url) { Ok(u) => u, Err(_) => return DownloadOutcome::Failed("URL 无效".into()) };
    if validate_update_url(url).is_err() { return DownloadOutcome::Failed("URL 不符合安全策略".into()); }
    if let Some(parent) = part.parent() { if fs::create_dir_all(parent).is_err() { return DownloadOutcome::Failed("无法创建临时目录".into()); } }
    if parsed.scheme() == "file" {
        let path = match local_file_path(&parsed) { Ok(p) => p, Err(_) => return DownloadOutcome::Failed("本地文件 URL 无效".into()) };
        let meta = match fs::metadata(&path) { Ok(m) => m, Err(_) => return DownloadOutcome::Failed("无法读取本地 APK 文件".into()) };
        if !meta.is_file() { return DownloadOutcome::Failed("本地 APK 路径不是文件".into()); }
        if meta.len() != expected_size { return DownloadOutcome::Failed(format!("文件大小 {} 与清单 {} 不一致", meta.len(), expected_size)); }
        let mut src = match fs::File::open(&path) { Ok(f) => f, Err(_) => return DownloadOutcome::Failed("无法打开本地 APK 文件".into()) };
        let mut dst = match fs::File::create(part) { Ok(f) => f, Err(_) => return DownloadOutcome::Failed("无法创建临时下载文件".into()) };
        let mut copied: u64 = 0; let mut buf = [0u8; 65536];
        loop {
            if cancel.load(Ordering::SeqCst) { drop(dst); return DownloadOutcome::Cancelled; }
            let n = match src.read(&mut buf) { Ok(n) => n, Err(_) => return DownloadOutcome::Failed("读取本地 APK 失败".into()) };
            if n == 0 { break; }
            copied += n as u64;
            if copied > expected_size { return DownloadOutcome::Failed("下载内容超过清单声明的大小".into()); }
            if dst.write_all(&buf[..n]).is_err() { return DownloadOutcome::Failed("写入临时下载文件失败".into()); }
            mgr.set_progress(copied, expected_size, attempt, source);
        }
        if let Err(e) = dst.flush() { let _ = e; return DownloadOutcome::Failed("写入临时下载文件失败".into()); }
        if cancel.load(Ordering::SeqCst) { return DownloadOutcome::Cancelled; }
        if copied != expected_size { return DownloadOutcome::Failed("下载大小与清单不一致".into()); }
        return DownloadOutcome::Complete;
    }
    let client = match build_http_client(UPDATE_DOWNLOAD_TIMEOUT_SECS) { Ok(c) => c, Err(e) => return DownloadOutcome::Failed(e) };
    let resp = match client.get(url).send().await {
        Ok(r) => r,
        Err(e) => return if cancel.load(Ordering::SeqCst) { DownloadOutcome::Cancelled } else { DownloadOutcome::Failed(reqwest_error_text(&e)) },
    };
    let status = resp.status();
    if !status.is_success() { return DownloadOutcome::Failed(format!("HTTP {}", status.as_u16())); }
    if let Some(len) = resp.content_length() {
        if len > expected_size || len > MAX_UPDATE_APK_BYTES { return DownloadOutcome::Failed(format!("响应大小 {} 与清单不符或超过上限", len)); }
        if len != expected_size { return DownloadOutcome::Failed(format!("响应大小 {} 与清单 {} 不一致", len, expected_size)); }
    }
    let mut dst = match fs::File::create(part) { Ok(f) => f, Err(_) => return DownloadOutcome::Failed("无法创建临时下载文件".into()) };
    let mut downloaded: u64 = 0;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        if cancel.load(Ordering::SeqCst) { drop(dst); return DownloadOutcome::Cancelled; }
        let chunk = match chunk { Ok(c) => c, Err(e) => return DownloadOutcome::Failed(reqwest_error_text(&e)) };
        downloaded += chunk.len() as u64;
        if downloaded > expected_size || downloaded > MAX_UPDATE_APK_BYTES { drop(dst); return DownloadOutcome::Failed("下载内容超过清单声明的大小".into()); }
        if dst.write_all(&chunk).is_err() { return DownloadOutcome::Failed("写入临时下载文件失败".into()); }
        mgr.set_progress(downloaded, expected_size, attempt, source);
    }
    if dst.flush().is_err() { return DownloadOutcome::Failed("写入临时下载文件失败".into()); }
    if cancel.load(Ordering::SeqCst) { return DownloadOutcome::Cancelled; }
    if downloaded != expected_size { return DownloadOutcome::Failed(format!("下载大小 {} 与清单 {} 不一致", downloaded, expected_size)); }
    DownloadOutcome::Complete
}

enum HashOutcome { Match(String), Cancelled, Failed }

fn sha256_file(path: &Path, cancel: &Arc<AtomicBool>) -> HashOutcome {
    let mut file = match fs::File::open(path) { Ok(f) => f, Err(_) => return HashOutcome::Failed };
    let mut ctx = digest::Context::new(&digest::SHA256);
    let mut buf = [0u8; 65536];
    loop {
        if cancel.load(Ordering::SeqCst) { return HashOutcome::Cancelled; }
        let n = match file.read(&mut buf) { Ok(n) => n, Err(_) => return HashOutcome::Failed };
        if n == 0 { break; }
        ctx.update(&buf[..n]);
    }
    let digest = ctx.finish();
    let hash: String = digest.as_ref().iter().map(|b| format!("{:02x}", b)).collect();
    HashOutcome::Match(hash)
}

async fn run_download(mgr: Arc<UpdateManager>, root: PathBuf, cfg: Config, manifest: UpdateManifest, cancel: Arc<AtomicBool>) {
    let dir = updates_dir(&root);
    let _ = fs::remove_dir_all(&dir);
    if fs::create_dir_all(&dir).is_err() {
        finish_error(&mgr, &root, &manifest, "无法创建更新缓存目录".to_string(), false);
        return;
    }
    let final_name = final_file_name(manifest.version_code);
    let final_path = dir.join(&final_name);
    let part_path = dir.join(format!("update-{}.apk.part", manifest.version_code));
    let candidates = apk_candidates(&cfg, &manifest);
    if candidates.is_empty() {
        finish_error(&mgr, &root, &manifest, "更新清单没有可用的下载 URL".to_string(), false);
        return;
    }
    let mut errors: Vec<String> = Vec::new();
    let mut any_hash_mismatch = false;
    let total_candidates = candidates.len();
    for (idx, url) in candidates.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) { mgr.finish_cancelled_for_root(&root); return; }
        let attempt = (idx + 1) as u32;
        let source = sanitize_url_for_display(url);
        let _ = fs::remove_file(&part_path);
        match download_one(url, &part_path, manifest.size, &cancel, &mgr, attempt, &source).await {
            DownloadOutcome::Complete => {}
            DownloadOutcome::Cancelled => { mgr.finish_cancelled_for_root(&root); return; }
            DownloadOutcome::Failed(e) => { let _ = fs::remove_file(&part_path); errors.push(format!("第{}个下载源：{}", attempt, e)); continue; }
        }
        mgr.set_verifying(manifest.size, manifest.size, attempt, &source);
        let actual_hash = match sha256_file(&part_path, &cancel) {
            HashOutcome::Match(h) => h,
            HashOutcome::Cancelled => { mgr.finish_cancelled_for_root(&root); return; }
            HashOutcome::Failed => { let _ = fs::remove_file(&part_path); errors.push(format!("第{}个下载源：校验安装包时读取失败", attempt)); continue; }
        };
        if actual_hash != manifest.sha256 {
            let _ = fs::remove_file(&part_path);
            any_hash_mismatch = true;
            errors.push(format!("第{}个下载源：SHA-256 校验失败", attempt));
            continue;
        }
        if cancel.load(Ordering::SeqCst) { mgr.finish_cancelled_for_root(&root); return; }
        if fs::rename(&part_path, &final_path).is_err() {
            let _ = fs::remove_file(&part_path);
            finish_error(&mgr, &root, &manifest, "保存校验通过的安装包失败".to_string(), false);
            return;
        }
        let _ = fs::remove_file(&part_path);
        {
            let mut rt = mgr.inner.lock().unwrap();
            rt.state = "installable".into();
            rt.downloaded = manifest.size;
            rt.total = manifest.size;
            rt.attempt = attempt;
            rt.source = Some(source);
            rt.file_name = Some(final_name.clone());
            rt.cancel = None;
            rt.error = None;
            rt.message = Some("下载完成并通过 SHA-256 校验；等待安装包签名校验".into());
            rt.updated_at = safe_now();
            let _ = &manifest;
        }
        return;
    }
    if total_candidates == 0 { finish_error(&mgr, &root, &manifest, "更新清单没有可用的下载 URL".to_string(), false); }
    else if any_hash_mismatch {
        let msg = format!("安装包校验失败（SHA-256 不匹配），已删除下载文件，可重试：{}", summarize_errors(&errors));
        finish_error(&mgr, &root, &manifest, msg, true);
    } else {
        let msg = format!("下载失败（已尝试全部镜像，可重试）：{}", summarize_errors(&errors));
        finish_error(&mgr, &root, &manifest, msg, false);
    }
}

fn finish_error(mgr: &Arc<UpdateManager>, root: &Path, manifest: &UpdateManifest, error: String, verify_failed: bool) {
    cleanup_updates_at(root);
    let mut rt = mgr.inner.lock().unwrap();
    rt.state = if verify_failed { "verify_failed".into() } else { "error".into() };
    rt.error = Some(error);
    rt.message = None;
    rt.downloaded = 0;
    rt.total = manifest.size;
    rt.file_name = None;
    rt.cancel = None;
    rt.manifest = Some(manifest.clone());
    rt.updated_at = safe_now();
}

fn cleanup_updates_at(root: &Path) { let _ = fs::remove_dir_all(updates_dir(root)); }

impl UpdateManager {
    fn finish_cancelled_for_root(&self, root: &Path) {
        cleanup_updates_at(root);
        let mut rt = self.inner.lock().unwrap();
        rt.state = "cancelled".into();
        rt.downloaded = 0;
        rt.file_name = None;
        rt.cancel = None;
        rt.error = None;
        rt.message = Some("已取消下载，临时文件已清理".into());
        rt.updated_at = safe_now();
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration as StdDuration, Instant};

    #[derive(Clone)]
    struct MockRoute { status: u16, body: Vec<u8>, slow: bool }
    struct MockServer { base: String, stop: Arc<AtomicBool>, join: Option<thread::JoinHandle<()>> }
    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(j) = self.join.take() { let _ = j.join(); }
        }
    }
    fn mock_server(routes: HashMap<String, MockRoute>) -> MockServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let routes = Arc::new(routes);
        let join = thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let routes = routes.clone();
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(StdDuration::from_secs(3)));
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut line = String::new();
                            if reader.read_line(&mut line).is_err() { return; }
                            let path = line.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
                            loop { let mut h = String::new(); match reader.read_line(&mut h) { Ok(0) => break, Ok(_) => { if h == "\r\n" || h == "\n" { break; } }, Err(_) => break } }
                            let route = routes.get(&path).cloned().unwrap_or(MockRoute { status: 404, body: b"not found".to_vec(), slow: false });
                            let head = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n", route.status, route.body.len());
                            if stream.write_all(head.as_bytes()).is_err() { return; }
                            if route.slow {
                                for chunk in route.body.chunks(4096) {
                                    if stream.write_all(chunk).is_err() { return; }
                                    let _ = stream.flush();
                                    thread::sleep(StdDuration::from_millis(8));
                                }
                            } else { let _ = stream.write_all(&route.body); }
                            let _ = stream.flush();
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(StdDuration::from_millis(4)),
                    Err(_) => thread::sleep(StdDuration::from_millis(4)),
                }
            }
        });
        MockServer { base: format!("http://127.0.0.1:{}", addr.port()), stop, join: Some(join) }
    }
    fn sha_hex(bytes: &[u8]) -> String {
        let d = digest::digest(&digest::SHA256, bytes);
        d.as_ref().iter().map(|b| format!("{:02x}", b)).collect()
    }
    fn manifest_json(version_code: u64, apk_url: &str, size: u64, sha: &str, mirrors: Vec<String>) -> Value {
        json!({
            "format": "qingzhou-update",
            "versionCode": version_code,
            "versionName": "v21.0.0",
            "apk_url": apk_url,
            "mirror_urls": mirrors,
            "sha256": sha,
            "size": size,
            "notes": "修复与改进\n第二行",
            "published_at": "2026-12-26",
            "min_version": "0.20.0"
        })
    }
    fn wait_state(mgr: &Arc<UpdateManager>, store: &Store, wanted: &[&str], timeout_ms: u64) -> Value {
        let deadline = Instant::now() + StdDuration::from_millis(timeout_ms);
        loop {
            let s = mgr.status_json(store);
            let st = s.get("state").and_then(|v| v.as_str()).unwrap_or("");
            if wanted.contains(&st) { return s; }
            if Instant::now() >= deadline { panic!("timeout waiting for {:?}, last state={} error={:?}", wanted, st, s.get("error")); }
            thread::sleep(StdDuration::from_millis(12));
        }
    }

    #[test]
    fn manifest_parses_required_fields_and_aliases() {
        let v = json!({
            "format": "qingzhou-update", "versionCode": 2201, "versionName": "v2.21.0",
            "apk_url": "https://example.com/a.apk", "mirrors": ["https://mirror.example.com/a.apk", "https://mirror.example.com/a.apk"],
            "sha256": "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789",
            "size": 123456, "notes": "line1\nline2\tok", "published_at": 1766707200, "min_version": "0.20.0", "extra_future": true
        });
        let m = parse_update_manifest(&v).unwrap();
        assert_eq!(m.version_code, 2201);
        assert_eq!(m.version_name, "v2.21.0");
        assert_eq!(m.sha256, "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789");
        assert_eq!(m.mirror_urls.len(), 1);
        assert_eq!(m.published_at, "1766707200");
        assert_eq!(m.min_version, "0.20.0");
        let p = m.public_json();
        assert_eq!(p["versionCode"], 2201);
        assert!(p.get("apk_url").is_some());
        // local file URL is allowed for manual/offline testing
        let mut lf = v.clone();
        lf["apk_url"] = json!("file:///tmp/qingzhou-update-test.apk");
        lf["mirror_urls"] = json!([]);
        assert!(parse_update_manifest(&lf).is_ok());
    }

    #[test]
    fn manifest_rejects_bad_schema_and_urls() {
        let base = json!({"format":"qingzhou-update","versionCode":22,"versionName":"0.21.1","apk_url":"https://example.com/a.apk","mirror_urls":[],"sha256":"a".repeat(64),"size":10,"notes":"n","published_at":"2026-12-26"});
        assert!(parse_update_manifest(&base).is_ok());
        let cases: Vec<(&str, Box<dyn Fn(&mut Value)>)> = vec![
            ("bad format", Box::new(|v| { v["format"] = json!("other"); })),
            ("missing versionCode", Box::new(|v| { v.as_object_mut().unwrap().remove("versionCode"); })),
            ("string versionCode", Box::new(|v| { v["versionCode"] = json!("22"); })),
            ("float versionCode", Box::new(|v| { v["versionCode"] = json!(22.5); })),
            ("zero versionCode", Box::new(|v| { v["versionCode"] = json!(0); })),
            ("empty versionName", Box::new(|v| { v["versionName"] = json!(" "); })),
            ("missing apk", Box::new(|v| { v.as_object_mut().unwrap().remove("apk_url"); })),
            ("http non-loopback", Box::new(|v| { v["apk_url"] = json!("http://example.com/a.apk"); })),
            ("ftp", Box::new(|v| { v["apk_url"] = json!("ftp://example.com/a.apk"); })),
            ("credentials", Box::new(|v| { v["apk_url"] = json!("https://user:pass@example.com/a.apk"); })),
            ("bad sha length", Box::new(|v| { v["sha256"] = json!("abc"); })),
            ("bad sha char", Box::new(|v| { v["sha256"] = json!("z".repeat(64)); })),
            ("zero size", Box::new(|v| { v["size"] = json!(0); })),
            ("huge size", Box::new(|v| { v["size"] = json!(MAX_UPDATE_APK_BYTES + 1); })),
            ("missing notes", Box::new(|v| { v.as_object_mut().unwrap().remove("notes"); })),
            ("notes too long", Box::new(|v| { v["notes"] = json!("x".repeat(MAX_UPDATE_NOTES_CHARS + 1)); })),
            ("missing published", Box::new(|v| { v.as_object_mut().unwrap().remove("published_at"); })),
            ("bad mirrors", Box::new(|v| { v["mirror_urls"] = json!("https://x/a.apk"); })),
            ("mirror evil", Box::new(|v| { v["mirror_urls"] = json!(["http://evil.example/a.apk"]); })),
            ("bad min_version", Box::new(|v| { v["min_version"] = json!("bad version!"); })),
        ];
        for (name, mutate) in cases {
            let mut v = base.clone(); mutate(&mut v);
            assert!(parse_update_manifest(&v).is_err(), "expected rejection: {}", name);
        }
        // exact size and manifest text limits
        let mut max_ok = base.clone(); max_ok["size"] = json!(MAX_UPDATE_APK_BYTES);
        assert!(parse_update_manifest(&max_ok).is_ok());
        let mut huge = base.clone(); huge["notes"] = "x".repeat(100000).into();
        assert!(parse_manifest_text(&huge.to_string()).is_err());
        assert!(parse_manifest_text("not json").is_err());
        assert!(parse_manifest_text("").is_err());
    }

    #[test]
    fn url_policy_placeholder_and_mirror_prefix() {
        assert!(validate_update_url("https://example.com/update.json").is_ok());
        assert!(validate_update_url("http://127.0.0.1:8080/u.json").is_ok());
        assert!(validate_update_url("http://localhost:8080/u.json").is_ok());
        assert!(validate_update_url("file:///tmp/a.apk").is_ok());
        assert!(validate_update_url("http://evil.com/u.json").is_err());
        assert!(validate_update_url("https://user:pass@example.com/u").is_err());
        assert!(validate_update_url("javascript:alert(1)").is_err());
        assert!(validate_update_url(" https://example.com/a b ").is_err());
        assert!(is_placeholder_update_url(""));
        assert!(is_placeholder_update_url(crate::extensions::LEGACY_UPDATE_URL));
        assert!(!is_placeholder_update_url(crate::extensions::DEFAULT_UPDATE_URL));
        assert!(crate::extensions::DEFAULT_UPDATE_URL.contains("Holin2020/qingzhou"));
        assert!(crate::extensions::DEFAULT_REGISTRY_URL.contains("Holin2020/qingzhou/main/extensions/registry.json"));
        assert_eq!(crate::extensions::default_update_mirror_urls().len(), 2);
        assert!(!is_placeholder_update_url("https://example.com/update.json"));
        assert!(validate_mirror_prefix("https://ghfast.top/").is_ok());
        assert!(validate_mirror_prefix("https://mirror.example/{url}").is_ok());
        assert!(validate_mirror_prefix("http://127.0.0.1:9000/{url}").is_ok());
        assert!(validate_mirror_prefix("http://evil.example/{url}").is_err());
        assert!(validate_mirror_prefix("javascript:{url}").is_err());
        assert!(validate_mirror_prefix("").is_err());
        // display strips query tokens and userinfo; invalid is not echoed
        assert_eq!(sanitize_url_for_display("https://example.com/a.json?token=SECRET"), "https://example.com/a.json");
        let s = sanitize_url_for_display("https://user:pw@example.com/a?token=SECRET#f");
        assert!(!s.contains("SECRET") && !s.contains("pw") && !s.contains('?'));
        assert_eq!(sanitize_url_for_display("not a url SECRET"), "(无效 URL)");
        assert_eq!(sanitize_mirror_prefix_for_display("https://mirror.example/?token=SECRET&url={url}"), "https://mirror.example/");
        assert_eq!(sanitize_mirror_prefix_for_display("https://mirror.example/{url}"), "https://mirror.example/{url}");
        assert!(!sanitize_mirror_prefix_for_display("https://user:pw@mirror.example/{url}?x=1").contains("pw"));
    }

    #[test]
    fn min_version_and_semver_comparison() {
        assert!(version_meets_minimum(""));
        assert!(version_meets_minimum("0.20.0"));
        assert!(version_meets_minimum(crate::VERSION));
        assert!(!version_meets_minimum("9.9.9"));
    }

    #[tokio::test]
    async fn check_latest_available_incompatible_errors_and_config_validation() {
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(d.path()).unwrap();
        let mgr = Arc::new(UpdateManager::new(store.root()));
        // config validation: invalid update_url/mirrors/prefixes rejected, valid accepted
        assert!(store.update_config(&json!({"update_url":"http://evil.example/update.json"})).is_err());
        assert!(store.update_config(&json!({"update_mirror_urls":["http://evil.example/u.json"]})).is_err());
        assert!(store.update_config(&json!({"update_mirror_prefixes":["http://evil.example/{url}"]})).is_err());
        let cfg = store.update_config(&json!({"update_url":"https://example.com/update.json","update_mirror_urls":[],"update_mirror_prefixes":["https://ghfast.top/"]})).unwrap();
        assert_eq!(cfg.update_mirror_prefixes, vec!["https://ghfast.top/"]);
        assert_eq!(cfg.app_version_code, crate::VERSION_CODE);
        // placeholder config refuses network with clear unconfigured error
        store.update_config(&json!({"update_url": crate::extensions::LEGACY_UPDATE_URL})).unwrap();
        let err = mgr.check(&store, None).await.unwrap_err();
        assert!(err.contains("未配置更新源"), "err={}", err);
        assert_eq!(mgr.status_json(&store)["state"], "error");
        // same / older version -> latest, no download allowed
        let m_same = manifest_json(crate::VERSION_CODE, "https://example.com/a.apk", 10, &"a".repeat(64), vec![]);
        let s = mgr.check(&store, Some(m_same.to_string())).await.unwrap();
        assert_eq!(s["state"], "latest");
        assert_eq!(s["configured"], false);
        assert_eq!(s["current_version_code"], crate::VERSION_CODE);
        assert!(mgr.start_download(&store).await.is_err());
        let m_old = manifest_json(1, "https://example.com/a.apk", 10, &"a".repeat(64), vec![]);
        assert_eq!(mgr.check(&store, Some(m_old.to_string())).await.unwrap()["state"], "latest");
        // newer version with higher min_version is refused
        let mut m_min = manifest_json(crate::VERSION_CODE + 1, "https://example.com/a.apk", 10, &"a".repeat(64), vec![]);
        m_min["min_version"] = json!("9.9.9");
        let s_min = mgr.check(&store, Some(m_min.to_string())).await.unwrap();
        assert_eq!(s_min["state"], "error");
        assert!(s_min["error"].as_str().unwrap().contains("最低版本"));
        // invalid local manifest -> 400 state error
        assert!(mgr.check(&store, Some("{}".into())).await.is_err());
        assert_eq!(mgr.status_json(&store)["state"], "error");
        // config source change resets non-busy state/files
        let mut m_new = manifest_json(crate::VERSION_CODE + 1, "https://example.com/a.apk", 10, &"a".repeat(64), vec![]);
        m_new["min_version"] = json!("0.20.0");
        let s = mgr.check(&store, Some(m_new.to_string())).await.unwrap();
        assert_eq!(s["state"], "available");
        mgr.reset_if_idle(&store);
        assert_eq!(mgr.status_json(&store)["state"], "idle");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn manifest_mirror_prefix_token_redaction_and_download_fallback() {
        let apk = b"fake-apk-content-for-v21-mirror-test".to_vec();
        let sha = sha_hex(&apk);
        let m = manifest_json(crate::VERSION_CODE + 1, "MIRROR_PLACEHOLDER", apk.len() as u64, &sha, vec![]);
        let mut routes2: HashMap<String, MockRoute> = HashMap::new();
        routes2.insert("/good.apk".into(), MockRoute { status: 200, body: apk.clone(), slow: false });
        let s2 = mock_server(routes2);
        let good_manifest = m.to_string().replace("MIRROR_PLACEHOLDER", &format!("{}/missing.apk", s2.base)).replace("PRIMARY_APK", &format!("{}/missing.apk", s2.base));
        // Put mirror after a deliberately 404 primary APK, then a prefix that also works? Use explicit mirror URL.
        let mut mm: Value = serde_json::from_str(&good_manifest).unwrap();
        mm["mirror_urls"] = json!([format!("{}/good.apk", s2.base)]);
        let manifest_text = mm.to_string();
        // manifest served by primary with a secret query; status must not leak query token
        let mut routes1: HashMap<String, MockRoute> = HashMap::new();
        routes1.insert("/update.json".into(), MockRoute { status: 200, body: manifest_text.into_bytes(), slow: false });
        let s1 = mock_server(routes1);
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(d.path()).unwrap();
        store.update_config(&json!({
            "update_url": format!("{}/update.json?token=SUPERSECRET", s1.base),
            "update_mirror_urls": [],
            "update_mirror_prefixes": []
        })).unwrap();
        let mgr = Arc::new(UpdateManager::new(store.root()));
        let s = mgr.check(&store, None).await.unwrap();
        assert_eq!(s["state"], "available");
        let js = s.to_string();
        assert!(!js.contains("SUPERSECRET"), "status leaked token: {}", js);
        assert!(!js.contains("token="));
        assert!(s["manifest"]["apk_url"].as_str().unwrap().contains("/missing.apk"));
        let start = mgr.start_download(&store).await.unwrap();
        assert_eq!(start["state"], "downloading");
        let done = wait_state(&mgr, &store, &["installable", "error", "verify_failed"], 30000);
        assert_eq!(done["state"], "installable", "status={}", done);
        assert_eq!(done["attempt"], 2);
        assert_eq!(done["file_name"], format!("update-{}.apk", crate::VERSION_CODE + 1));
        let file = store.root().join("updates").join(done["file_name"].as_str().unwrap());
        assert_eq!(fs::read(&file).unwrap(), apk);
        // rejecting native verification deletes the APK and blocks install
        let rej = mgr.reject_native_verify(&store, "签名证书不一致").unwrap();
        assert_eq!(rej["state"], "verify_failed");
        assert!(rej.get("file_name").map(|v| v.is_null()).unwrap_or(true));
        assert!(!file.exists());
        assert!(rej["error"].as_str().unwrap().contains("已删除"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bad_sha_and_size_mismatch_fail_closed_and_cleanup() {
        let apk = b"some different bytes".to_vec();
        let mut routes: HashMap<String, MockRoute> = HashMap::new();
        routes.insert("/apk".into(), MockRoute { status: 200, body: apk.clone(), slow: false });
        let srv = mock_server(routes);
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(d.path()).unwrap();
        let mgr = Arc::new(UpdateManager::new(store.root()));
        // wrong SHA -> verify_failed, deleted
        let wrong_sha = "0".repeat(64);
        let mut m = manifest_json(crate::VERSION_CODE + 1, &format!("{}/apk", srv.base), apk.len() as u64, &wrong_sha, vec![]);
        mgr.check(&store, Some(m.to_string())).await.unwrap();
        mgr.start_download(&store).await.unwrap();
        let s = wait_state(&mgr, &store, &["verify_failed", "error", "installable"], 30000);
        assert_eq!(s["state"], "verify_failed", "status={}", s);
        assert!(s["error"].as_str().unwrap().contains("SHA-256"));
        assert!(!store.root().join("updates").join(format!("update-{}.apk", crate::VERSION_CODE + 1)).exists());
        // check declared size mismatch (server sends actual content-length differing from manifest) -> error, no file
        m["sha256"] = json!(sha_hex(&apk));
        m["size"] = json!((apk.len() + 10) as u64);
        mgr.check(&store, Some(m.to_string())).await.unwrap();
        mgr.start_download(&store).await.unwrap();
        let s = wait_state(&mgr, &store, &["error", "installable", "verify_failed"], 30000);
        assert_eq!(s["state"], "error", "status={}", s);
        assert!(!store.root().join("updates").join(format!("update-{}.apk", crate::VERSION_CODE + 1)).exists());
        // all mirrors 404 -> clear retryable error
        let mut m404 = manifest_json(crate::VERSION_CODE + 1, &format!("{}/missing", srv.base), apk.len() as u64, &sha_hex(&apk), vec![format!("{}/missing2", srv.base)]);
        m404["min_version"] = json!("0.20.0");
        mgr.check(&store, Some(m404.to_string())).await.unwrap();
        mgr.start_download(&store).await.unwrap();
        let s = wait_state(&mgr, &store, &["error", "installable"], 30000);
        assert_eq!(s["state"], "error");
        assert!(s["error"].as_str().unwrap().contains("下载失败"));
        assert!(!store.root().join("updates").join(format!("update-{}.apk", crate::VERSION_CODE + 1)).exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_download_cleans_temporary_file_and_can_retry() {
        let apk: Vec<u8> = (0..1_200_000u32).map(|i| (i % 251) as u8).collect();
        let sha = sha_hex(&apk);
        let mut routes: HashMap<String, MockRoute> = HashMap::new();
        routes.insert("/slow.apk".into(), MockRoute { status: 200, body: apk.clone(), slow: true });
        let srv = mock_server(routes);
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(d.path()).unwrap();
        let mgr = Arc::new(UpdateManager::new(store.root()));
        let m = manifest_json(crate::VERSION_CODE + 1, &format!("{}/slow.apk", srv.base), apk.len() as u64, &sha, vec![]);
        mgr.check(&store, Some(m.to_string())).await.unwrap();
        mgr.start_download(&store).await.unwrap();
        let deadline = Instant::now() + StdDuration::from_secs(5);
        loop {
            let s = mgr.status_json(&store);
            if s["state"] == "downloading" && s["downloaded"].as_u64().unwrap_or(0) > 0 { break; }
            if Instant::now() >= deadline { panic!("no progress: {}", s); }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
        let c = mgr.cancel(&store).unwrap();
        assert_eq!(c["state"], "downloading");
        let s = wait_state(&mgr, &store, &["cancelled", "installable", "error"], 30000);
        assert_eq!(s["state"], "cancelled", "status={}", s);
        assert!(s.get("file_name").map(|v| v.is_null()).unwrap_or(true));
        let dir = store.root().join("updates");
        assert!(!dir.exists() || fs::read_dir(&dir).unwrap().count() == 0, "temporary files left: {:?}", fs::read_dir(&dir).map(|x| x.count()));
        // after cancel, retry downloads the same manifest successfully
        mgr.start_download(&store).await.unwrap();
        let done = wait_state(&mgr, &store, &["installable", "error", "verify_failed"], 30000);
        assert_eq!(done["state"], "installable", "status={}", done);
        // cancel when not downloading is rejected; reject when not installable is rejected
        assert!(mgr.cancel(&store).is_err());
        mgr.reject_native_verify(&store, "test").unwrap();
        assert!(mgr.reject_native_verify(&store, "again").is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_file_url_apk_works() {
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(d.path()).unwrap();
        let mgr = Arc::new(UpdateManager::new(store.root()));
        let apk_path = d.path().join("local-manual.apk");
        let bytes = b"local-manual-apk".to_vec();
        fs::write(&apk_path, &bytes).unwrap();
        let url = Url::from_file_path(&apk_path).unwrap().to_string();
        let m = manifest_json(crate::VERSION_CODE + 1, &url, bytes.len() as u64, &sha_hex(&bytes), vec![]);
        let s = mgr.check(&store, Some(m.to_string())).await.unwrap();
        assert_eq!(s["state"], "available");
        mgr.start_download(&store).await.unwrap();
        let done = wait_state(&mgr, &store, &["installable", "error"], 30000);
        assert_eq!(done["state"], "installable", "status={}", done);
        let file = store.root().join("updates").join(done["file_name"].as_str().unwrap());
        assert_eq!(fs::read(&file).unwrap(), bytes);
        // oversized local manifest rejected before reading
        let huge = format!("{{\"notes\":\"{}\"}}", "x".repeat(300_000));
        assert!(mgr.check(&store, Some(huge)).await.is_err());
        let _ = store.root();
    }
    #[test]
    fn v22_defaults_migrate_legacy_placeholders_but_preserve_custom_sources() {
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(d.path()).unwrap();
        let c = store.config();
        assert_eq!(c.registry_url, "https://raw.githubusercontent.com/Holin2020/qingzhou/main/extensions/registry.json");
        assert_eq!(c.update_url, "https://raw.githubusercontent.com/Holin2020/qingzhou/main/update.json");
        assert_eq!(c.registry_mirror_urls.len(), 2);
        assert_eq!(c.registry_mirror_urls[0], "https://cdn.jsdelivr.net/gh/Holin2020/qingzhou@main/extensions/registry.json");
        assert_eq!(c.update_mirror_urls.len(), 2);
        assert_eq!(c.update_mirror_urls[0], "https://cdn.jsdelivr.net/gh/Holin2020/qingzhou@main/update.json");
        assert!(c.update_mirror_prefixes.iter().any(|x| x.contains("gh-proxy.com")));
        // Simulate a pre-v22 on-disk config with the old placeholder defaults and empty mirror lists.
        drop(store);
        let cfg_path = d.path().join("config.json");
        let mut raw: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        raw["registry_url"] = json!(crate::extensions::LEGACY_REGISTRY_URL);
        raw["registry_mirror_urls"] = json!([]);
        raw["update_url"] = json!(crate::extensions::LEGACY_UPDATE_URL);
        raw["update_mirror_urls"] = json!([]);
        raw["sources_migrated_v22"] = json!(false);
        fs::write(&cfg_path, serde_json::to_string(&raw).unwrap()).unwrap();
        let migrated = Store::open(d.path()).unwrap().config();
        assert_eq!(migrated.registry_url, crate::extensions::DEFAULT_REGISTRY_URL);
        assert_eq!(migrated.update_url, crate::extensions::DEFAULT_UPDATE_URL);
        assert_eq!(migrated.registry_mirror_urls.len(), 2);
        assert_eq!(migrated.update_mirror_urls.len(), 2);
        // Custom URLs/mirrors must survive the migration untouched (including deliberately empty mirror lists).
        let d2 = tempfile::tempdir().unwrap();
        let s2 = Store::open(d2.path()).unwrap();
        drop(s2);
        let cfg2 = d2.path().join("config.json");
        let mut r2: Value = serde_json::from_str(&fs::read_to_string(&cfg2).unwrap()).unwrap();
        r2["registry_url"] = json!("https://custom.example/registry.json");
        r2["registry_mirror_urls"] = json!(["https://mirror.custom.example/registry.json"]);
        r2["update_url"] = json!("https://custom.example/update.json");
        r2["update_mirror_urls"] = json!([]);
        r2["sources_migrated_v22"] = json!(false);
        fs::write(&cfg2, serde_json::to_string(&r2).unwrap()).unwrap();
        let custom = Store::open(d2.path()).unwrap().config();
        assert_eq!(custom.registry_url, "https://custom.example/registry.json");
        assert_eq!(custom.registry_mirror_urls, vec!["https://mirror.custom.example/registry.json".to_string()]);
        assert_eq!(custom.update_url, "https://custom.example/update.json");
        assert!(custom.update_mirror_urls.is_empty());
        assert!(custom.sources_migrated_v22);
        // Reopen keeps custom config stable.
        let again = Store::open(d2.path()).unwrap().config();
        assert_eq!(again.update_url, "https://custom.example/update.json");
    }
}
