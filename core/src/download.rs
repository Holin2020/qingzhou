//! v36: download_file — HTTPS public URL -> streamed binary file in current workspace.
//! No content is written to sessions/audit; never executes/opens/installs the file.

use crate::store::Store;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use url::Url;

pub const DOWNLOAD_DEFAULT_BYTES: u64 = 20 * 1024 * 1024;
pub const DOWNLOAD_MAX_BYTES: u64 = 50 * 1024 * 1024;
pub const DOWNLOAD_TIMEOUT_DEFAULT_MS: u64 = 30_000;
pub const DOWNLOAD_TIMEOUT_MAX_MS: u64 = 120_000;
pub const BROWSER_DOWNLOAD_MAX_BYTES: u64 = 200 * 1024 * 1024;
const DOWNLOAD_MAX_REDIRECTS: usize = 5;
const DOWNLOAD_HEAD_BYTES: usize = 1024;

pub fn validate_download_url(raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    if raw.is_empty() { return Err("URL 不能为空".into()); }
    if raw.chars().count() > 2000 { return Err("URL 过长（上限 2000 字符）".into()); }
    let u = crate::tools::validate_public_url(raw)
        .map_err(|e| format!("URL 不允许：{}（仅允许公网 https，禁止回环/私网/链路本地/多播/文档段/本地域名）", e))?;
    if u.scheme() != "https" {
        return Err("URL 不允许：仅允许公网 https URL（拒绝明文 http/file/content 等）".into());
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("URL 不允许包含用户名或密码（userinfo）".into());
    }
    Ok(u)
}

pub fn sanitize_filename(name: &str) -> Option<String> {
    let raw = name.trim().trim_matches('"');
    if raw.is_empty() { return None; }
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut out = String::new();
    for ch in base.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let mut out = out.trim().trim_end_matches(['.', ' ']).to_string();
    while out.starts_with('.') { out.remove(0); }
    if out.is_empty() || out == "." || out == ".." { return None; }
    // Windows reserved device names (with or without extension).
    let stem = out.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9");
    if reserved { out = format!("_{}", out); }
    if out.chars().count() > 140 {
        let ext = out.rsplit_once('.').map(|(_, e)| e.to_string()).filter(|e| e.len() <= 16).unwrap_or_default();
        let stem_src = if ext.is_empty() { out.as_str() } else { out.rsplit_once('.').map(|(s, _)| s).unwrap_or(out.as_str()) };
        let keep = 140usize.saturating_sub(ext.len() + if ext.is_empty() { 0 } else { 1 });
        let head: String = stem_src.chars().take(keep).collect();
        out = if ext.is_empty() { head } else { format!("{}.{}", head, ext) };
    }
    let out = out.trim_end_matches(['.', ' ']).to_string();
    if out.is_empty() { None } else { Some(out) }
}

fn percent_decode(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h = (bytes[i + 1] as char).to_digit(16);
            let l = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (h, l) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

pub fn filename_from_content_disposition(cd: &str) -> Option<String> {
    // Prefer RFC 5987 filename*=charset'lang'percent-encoded.
    for part in cd.split(';').skip(1) {
        let p = part.trim();
        let low = p.to_ascii_lowercase();
        if low.starts_with("filename*=") {
            let v = p[10..].trim().trim_matches('"');
            let encoded = match v.split_once('\'') {
                Some((_cs, rest)) => match rest.split_once('\'') { Some((_lang, enc)) => enc, None => rest },
                None => v,
            };
            let dec = String::from_utf8_lossy(&percent_decode(encoded)).to_string();
            if let Some(n) = sanitize_filename(&dec) { return Some(n); }
        }
    }
    for part in cd.split(';').skip(1) {
        let p = part.trim();
        if p.get(..9).map(|x| x.eq_ignore_ascii_case("filename=")).unwrap_or(false) {
            let v = p.get(9..).unwrap_or("").trim().trim_matches('"');
            let dec = String::from_utf8_lossy(&percent_decode(v)).to_string();
            if let Some(n) = sanitize_filename(&dec) { return Some(n); }
        }
    }
    None
}

pub fn filename_from_url(u: &Url) -> Option<String> {
    let seg = u.path_segments()?.filter(|s| !s.is_empty()).last()?;
    let dec = String::from_utf8_lossy(&percent_decode(seg)).to_string();
    sanitize_filename(&dec)
}

pub fn select_filename(cd: Option<&str>, u: &Url) -> String {
    cd.and_then(filename_from_content_disposition)
        .or_else(|| filename_from_url(u))
        .unwrap_or_else(|| "download.bin".to_string())
}

fn sanitize_mime(raw: &str) -> Option<String> {
    let t = raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if t.is_empty() { return None; }
    if !t.contains('/') || t.len() > 120 { return None; }
    if !t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '+' | '.' | '_')) { return None; }
    Some(t)
}

pub fn sniff_mime(content_type: Option<&str>, head: &[u8]) -> String {
    if let Some(m) = content_type.and_then(sanitize_mime) {
        if m != "application/octet-stream" { return m; }
    }
    if head.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) { return "image/png".into(); }
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) { return "image/jpeg".into(); }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") { return "image/gif".into(); }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" { return "image/webp".into(); }
    if head.starts_with(b"%PDF-") { return "application/pdf".into(); }
    if head.starts_with(&[0x50, 0x4B, 0x03, 0x04]) || head.starts_with(&[0x50, 0x4B, 0x05, 0x06]) { return "application/zip".into(); }
    if head.starts_with(&[0x1F, 0x8B]) { return "application/gzip".into(); }
    if head.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) { return "application/x-7z-compressed".into(); }
    if head.starts_with(b"Rar!\x1a\x07") { return "application/vnd.rar".into(); }
    if head.starts_with(&[0x7F, 0x45, 0x4C, 0x46]) { return "application/x-elf".into(); }
    content_type.and_then(sanitize_mime).unwrap_or_else(|| "application/octet-stream".to_string())
}

fn with_suffix(name: &str, n: u32) -> String {
    if let Some((stem, ext)) = name.rsplit_once('.') {
        if !stem.is_empty() && ext.len() <= 16 { return format!("{}-{}.{}", stem, n, ext); }
    }
    format!("{}-{}", name, n)
}

fn with_suffix_path(raw: &str, n: u32) -> String {
    match raw.rsplit_once('/') {
        Some((dir, name)) => format!("{}/{}", dir, with_suffix(name, n)),
        None => with_suffix(raw, n),
    }
}

fn validate_workspace_rel(raw: &str) -> Result<String, String> {
    let p = raw.trim();
    if p.is_empty() { return Err("path 不能为空".into()); }
    if p.chars().count() > 300 { return Err("path 过长（上限 300 字符）".into()); }
    if p.contains('\0') || p.contains('\\') || p.contains(':') || p.starts_with('/') { return Err("path 不允许绝对路径、盘符、反斜杠或非法字符".into()); }
    if p.ends_with('/') { return Err("path 必须是文件路径，不能以 / 结尾".into()); }
    Ok(p.to_string())
}

/// v36 legacy helper kept for direct path selection tests; actual downloads use atomic no-replace commit.
fn choose_workspace_target(store: &Store, workspace_id: &str, explicit: Option<&str>, filename: &str) -> Result<(String, PathBuf), String> {
    let base = store.workspace_fs_base(workspace_id)?;
    let raw = match explicit {
        Some(p) => validate_workspace_rel(p)?,
        None => format!("downloads/{}", filename),
    };
    let target = crate::store::resolve_ws_strict(&base, &raw)?;
    if target.is_dir() { return Err(format!("目标路径是目录，不能作为文件保存：{}", raw)); }
    if !target.exists() { return Ok((raw, target)); }
    for n in 1..=500u32 {
        let cand = with_suffix_path(&raw, n);
        let p = crate::store::resolve_ws_strict(&base, &cand)?;
        if p.exists() { continue; }
        return Ok((cand, p));
    }
    Err("同名文件过多，请指定其它 path".into())
}

/// 128-bit CSPRNG hex for temp names (unpredictable, same directory as final target).
fn csp_rng_hex16() -> Result<String, String> {
    use ring::rand::SecureRandom;
    let rng = ring::rand::SystemRandom::new();
    let mut bytes = [0u8; 16];
    rng.fill(&mut bytes).map_err(|_| "系统随机数生成失败，无法安全创建临时文件".to_string())?;
    Ok(bytes.iter().map(|b| format!("{:02x}", b)).collect())
}

/// Create a brand-new temp file with create_new(true) and O_EXCL semantics.
fn create_temp_file(dir: &Path) -> Result<(PathBuf, std::fs::File), String> {
    for _ in 0..8 {
        let name = format!(".qzdl-{}.part", csp_rng_hex16()?);
        let path = dir.join(name);
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("创建临时文件失败：{}", e)),
        }
    }
    Err("创建临时文件失败：随机文件名冲突".into())
}

/// Write a stream into an already exclusively-created temp file, enforcing a hard byte cap
/// regardless of Content-Length/chunked encoding, and checking cancellation per chunk.
async fn write_stream_limited<S, B>(
    stream: S,
    file: tokio::fs::File,
    max_bytes: u64,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(u64, Vec<u8>), String>
where
    S: futures_util::Stream<Item = Result<B, String>>,
    B: AsRef<[u8]>,
{
    if let Some(c) = cancel { if c.load(Ordering::SeqCst) { return Err("已取消".into()); } }
    let mut file = file;
    let mut stream = Box::pin(stream);
    let mut total: u64 = 0;
    let mut head: Vec<u8> = Vec::with_capacity(DOWNLOAD_HEAD_BYTES);
    while let Some(item) = stream.next().await {
        if let Some(c) = cancel { if c.load(Ordering::SeqCst) { return Err("已取消".into()); } }
        let chunk = item?;
        let bytes = chunk.as_ref();
        let next = total.checked_add(bytes.len() as u64).ok_or_else(|| "下载大小溢出".to_string())?;
        if next > max_bytes {
            return Err(format!("文件超过大小上限（{} 字节 / {} MB），已中止并清理临时文件", max_bytes, max_bytes / 1024 / 1024));
        }
        if head.len() < DOWNLOAD_HEAD_BYTES {
            let take = (DOWNLOAD_HEAD_BYTES - head.len()).min(bytes.len());
            head.extend_from_slice(&bytes[..take]);
        }
        file.write_all(bytes).await.map_err(|e| format!("写入下载文件失败：{}", e))?;
        total = next;
    }
    file.flush().await.map_err(|e| format!("刷新下载文件失败：{}", e))?;
    file.sync_all().await.map_err(|e| format!("同步下载文件失败：{}", e))?;
    Ok((total, head))
}

struct TempGuard { path: PathBuf, committed: bool }
impl Drop for TempGuard {
    fn drop(&mut self) {
        if !self.committed { let _ = std::fs::remove_file(&self.path); }
    }
}

#[cfg(windows)]
fn movefile_noreplace(tmp: &Path, target: &Path) -> Option<Result<bool, String>> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(lp_existing_file_name: *const u16, lp_new_file_name: *const u16, dw_flags: u32) -> i32;
    }
    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }
    let old = wide(tmp);
    let new = wide(target);
    const MOVEFILE_WRITE_THROUGH: u32 = 8;
    let ok = unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if ok != 0 { return Some(Ok(true)); }
    let code = io::Error::last_os_error().raw_os_error().unwrap_or(0);
    if code == 80 || code == 183 { return Some(Ok(false)); } // ERROR_FILE_EXISTS / ERROR_ALREADY_EXISTS
    None
}

fn exclusive_copy_commit(tmp: &Path, target: &Path) -> Result<bool, String> {
    let mut dst = match OpenOptions::new().write(true).create_new(true).open(target) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e.to_string()),
    };
    let res = (|| -> io::Result<()> {
        let mut src = std::fs::File::open(tmp)?;
        io::copy(&mut src, &mut dst)?;
        dst.flush()?;
        dst.sync_all()?;
        Ok(())
    })();
    drop(dst);
    match res {
        Ok(()) => { let _ = std::fs::remove_file(tmp); Ok(true) }
        Err(e) => { let _ = std::fs::remove_file(target); Err(e.to_string()) }
    }
}

fn hard_link_commit(tmp: &Path, target: &Path) -> Result<bool, String> {
    match std::fs::hard_link(tmp, target) {
        Ok(()) => { let _ = std::fs::remove_file(tmp); Ok(true) }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) => {
            if std::fs::symlink_metadata(target).is_ok() { return Ok(false); }
            // Filesystems without hard links (some FAT/FUSE mounts): still never overwrite;
            // reserve the name exclusively and copy into it.
            exclusive_copy_commit(tmp, target)
        }
    }
}

/// Atomic no-replace commit: returns Ok(true) when tmp became target (tmp consumed),
/// Ok(false) when target already exists (tmp kept for caller's next suffix retry).
fn commit_no_replace(tmp: &Path, target: &Path) -> Result<bool, String> {
    #[cfg(windows)]
    {
        if let Some(r) = movefile_noreplace(tmp, target) { return r; }
    }
    let _ = (tmp, target);
    // Linux/Android (and Windows fallback): hard_link is atomic and fails with AlreadyExists
    // instead of replacing a concurrently created target. The helper only falls back to an
    // exclusive-create copy if the filesystem does not support hard links at all.
    hard_link_commit(tmp, target)
}

fn resolve_redirect_url(current: &Url, location: &str) -> Result<Url, String> {
    let next = current.join(location).map_err(|_| "重定向地址无效".to_string())?;
    validate_download_url(next.as_str()).map_err(|e| format!("重定向地址不允许：{}", e))
}

fn validate_browser_download_dir_lexical(raw: &str) -> Result<(), String> {
    let p = raw.trim();
    if p.is_empty() || p.len() > 1000 || p.contains('\0') { return Err("下载目录无效".into()); }
    if !p.starts_with('/') || p.contains('\\') { return Err("下载目录必须是 App 专属绝对路径".into()); }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.iter().skip(1).any(|c| c.is_empty() || *c == "." || *c == "..") {
        return Err("下载目录不允许 .. 或空路径段".into());
    }
    let required: &[&str] = &["Android", "data", "com.qingzhou.app", "files", "Download"];
    if parts.len() < required.len() + 1 || &parts[parts.len() - required.len()..] != required {
        return Err("下载目录必须限定在 App 专属外部 Download 目录（Android/data/com.qingzhou.app/files/Download）".into());
    }
    Ok(())
}

fn validate_browser_download_dir(raw: &str) -> Result<PathBuf, String> {
    validate_browser_download_dir_lexical(raw)?;
    let path = PathBuf::from(raw.trim());
    #[cfg(unix)]
    {
        std::fs::create_dir_all(&path).map_err(|e| format!("创建下载目录失败：{}", e))?;
        let canon = std::fs::canonicalize(&path).map_err(|e| format!("校验下载目录失败：{}", e))?;
        let s = canon.to_string_lossy();
        if !s.ends_with("/Android/data/com.qingzhou.app/files/Download") {
            return Err("下载目录解析后不在 App 专属 Download 目录内".into());
        }
        Ok(canon)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err("浏览器下载目录仅在 Android/Linux 设备上可用".into())
    }
}

enum SaveMode<'a> {
    Workspace { store: &'a Store, workspace_id: &'a str, explicit: Option<&'a str> },
    Directory { dir: &'a Path },
}

struct SavedFile { rel: String, path: PathBuf, bytes: u64, sha: String, mime: String, host: String }

/// Shared HTTPS downloader: validates every hop (https/public + pinned DNS), no proxy/cookies/auth,
/// hard streaming cap (also for chunked/unknown length), CSPRNG temp file with create_new, atomic no-replace commit.
async fn download_https_to(
    raw_url: &str,
    max_bytes: u64,
    timeout_ms: u64,
    cancel: Option<Arc<AtomicBool>>,
    mode: SaveMode<'_>,
) -> Result<SavedFile, String> {
    let mut url = validate_download_url(raw_url)?;
    for hop in 0..=DOWNLOAD_MAX_REDIRECTS {
        if let Some(c) = &cancel { if c.load(Ordering::SeqCst) { return Err("已取消".into()); } }
        let host = url.host_str().unwrap_or("").to_string();
        let port = url.port_or_known_default().unwrap_or(443);
        let addrs = crate::tools::resolve_and_check(&host, port).await.map_err(|e| format!("下载 URL 校验失败：{}", e))?;
        let pinned = crate::tools::choose_pinned_addr(&host, addrs).map_err(|e| format!("下载 URL 校验失败：{}", e))?;
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_millis(timeout_ms))
            .user_agent(format!("qingzhou/{}", crate::VERSION));
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if bare.parse::<std::net::IpAddr>().is_err() {
            builder = builder.resolve(&host, pinned);
        }
        let client = builder.build().map_err(|_| "下载客户端初始化失败".to_string())?;
        let resp = client.get(url.clone()).send().await.map_err(|e| {
            if e.is_timeout() { format!("下载请求超时（{}ms）", timeout_ms) } else { "下载请求失败（网络错误）".to_string() }
        })?;
        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            if hop == DOWNLOAD_MAX_REDIRECTS { return Err("重定向次数过多（最多 5 次）".into()); }
            let loc = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).ok_or_else(|| format!("HTTP {} 重定向缺少 Location", status))?;
            url = resolve_redirect_url(&url, loc)?;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("下载失败：HTTP {}", status));
        }
        let content_type = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
        let cd = resp.headers().get(reqwest::header::CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
        let cl = resp.headers().get(reqwest::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|s| s.trim().parse::<u64>().ok());
        if let Some(n) = cl {
            if n > max_bytes {
                return Err(format!("文件超过大小上限（Content-Length {} 字节 / 上限 {} 字节）；未写入文件", n, max_bytes));
            }
        }
        let filename = select_filename(cd.as_deref(), &url);
        let (base_label, base_target): (String, PathBuf) = match &mode {
            SaveMode::Workspace { store, workspace_id, explicit } => {
                let base = store.workspace_fs_base(workspace_id)?;
                let raw = match explicit {
                    Some(p) => validate_workspace_rel(p)?,
                    None => format!("downloads/{}", filename),
                };
                let target = crate::store::resolve_ws_strict(&base, &raw)?;
                if target.is_dir() { return Err(format!("目标路径是目录，不能作为文件保存：{}", raw)); }
                let parent = target.parent().ok_or_else(|| "目标路径没有父目录".to_string())?.to_path_buf();
                if parent != base { std::fs::create_dir_all(&parent).map_err(|e| format!("创建下载目录失败：{}", e))?; }
                let target2 = crate::store::resolve_ws_strict(&base, &raw)?;
                (raw, target2)
            }
            SaveMode::Directory { dir } => {
                if !dir.is_dir() { return Err("下载目标目录不存在".into()); }
                (filename.clone(), dir.join(&filename))
            }
        };
        let parent = base_target.parent().ok_or_else(|| "目标路径没有父目录".to_string())?.to_path_buf();
        let (tmp_path, tmp_std) = create_temp_file(&parent)?;
        let mut guard = TempGuard { path: tmp_path.clone(), committed: false };
        let mapped = resp.bytes_stream().map(|r| r.map_err(|e| {
            if e.is_timeout() { format!("下载读取超时（{}ms）", timeout_ms) } else { "读取下载数据失败（网络错误）".to_string() }
        }));
        let (bytes, head) = match write_stream_limited(mapped, tokio::fs::File::from_std(tmp_std), max_bytes, cancel.as_ref()).await {
            Ok(v) => v,
            Err(e) => { drop(guard); return Err(e); }
        };
        if bytes == 0 {
            drop(guard);
            return Err("下载内容为空（0 字节），已清理临时文件".into());
        }
        // Atomic no-replace commit loop: if another writer creates the target after our existence
        // check, commit_no_replace returns false and we retry the next suffix; existing files are never replaced.
        let mut committed: Option<(String, PathBuf)> = None;
        for n in 0..=500u32 {
            let (label, target) = if n == 0 {
                (base_label.clone(), base_target.clone())
            } else {
                match &mode {
                    SaveMode::Workspace { store, workspace_id, .. } => {
                        let base = store.workspace_fs_base(workspace_id)?;
                        let cand = with_suffix_path(&base_label, n);
                        let t = crate::store::resolve_ws_strict(&base, &cand)?;
                        (cand, t)
                    }
                    SaveMode::Directory { dir } => {
                        let nm = with_suffix(&base_label, n);
                        let t = dir.join(&nm);
                        (nm, t)
                    }
                }
            };
            if target.is_dir() { continue; }
            if commit_no_replace(&tmp_path, &target)? {
                guard.committed = true;
                committed = Some((label, target));
                break;
            }
        }
        let Some((rel, target)) = committed else {
            drop(guard);
            return Err("同名文件过多，无法保存且不会覆盖已有文件".into());
        };
        let sha = {
            let mut f = std::fs::File::open(&target).map_err(|e| format!("读取下载文件失败：{}", e))?;
            let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = f.read(&mut buf).map_err(|e| format!("读取下载文件失败：{}", e))?;
                if n == 0 { break; }
                ctx.update(&buf[..n]);
            }
            ctx.finish().as_ref().iter().map(|b| format!("{:02x}", b)).collect::<String>()
        };
        let mime = sniff_mime(content_type.as_deref(), &head);
        return Ok(SavedFile { rel, path: target, bytes, sha, mime, host: url.host_str().unwrap_or("(未知)").to_string() });
    }
    Err("重定向次数过多（最多 5 次）".into())
}

/// v36 approval target summary for download_file; URL query/fragment are hidden.
pub fn approval_target_summary(_store: &Store, _workspace_id: &str, name: &str, args: &Value) -> Option<String> {
    if name != "download_file" { return None; }
    let o = args.as_object()?;
    let raw_url = o.get("url").and_then(|v| v.as_str()).unwrap_or("").trim();
    let base = raw_url.split('#').next().unwrap_or(raw_url);
    let shown = match base.split_once('?') { Some((b, _)) => format!("{}?[查询参数已隐藏]", b), None => base.to_string() };
    let url = Url::parse(raw_url).ok();
    let fallback_name = url.as_ref().map(|u| select_filename(None, u)).unwrap_or_else(|| "download.bin".into());
    let explicit = o.get("path").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let path_shown = explicit.unwrap_or_else(|| format!("downloads/{}", fallback_name));
    let max_bytes = o.get("max_bytes").and_then(|v| v.as_u64()).unwrap_or(DOWNLOAD_DEFAULT_BYTES).min(DOWNLOAD_MAX_BYTES);
    Some(format!("下载目标：{}；保存到：{}；大小上限：{} MB；文件不会自动打开/执行/安装", shown.chars().take(220).collect::<String>(), path_shown.chars().take(120).collect::<String>(), max_bytes / 1024 / 1024))
}

pub async fn download_file(store: &Store, workspace_id: &str, args: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<String, String> {
    let o = args.as_object().ok_or_else(|| "参数必须是 JSON 对象".to_string())?;
    let raw_url = o.get("url").and_then(|v| v.as_str()).ok_or_else(|| "缺少字符串参数 url".to_string())?;
    let max_bytes = o.get("max_bytes").and_then(|v| v.as_u64()).unwrap_or(DOWNLOAD_DEFAULT_BYTES);
    if max_bytes == 0 || max_bytes > DOWNLOAD_MAX_BYTES {
        return Err(format!("max_bytes 必须在 1–{} 字节之间（硬上限 50 MB，默认 20 MB）", DOWNLOAD_MAX_BYTES));
    }
    let timeout_ms = o.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(DOWNLOAD_TIMEOUT_DEFAULT_MS);
    if !(5_000..=DOWNLOAD_TIMEOUT_MAX_MS).contains(&timeout_ms) {
        return Err(format!("timeout_ms 必须在 5000–{} 毫秒之间", DOWNLOAD_TIMEOUT_MAX_MS));
    }
    let explicit_path = o.get("path").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if let Some(p) = &explicit_path { let _ = validate_workspace_rel(p)?; }
    let saved = download_https_to(raw_url, max_bytes, timeout_ms, cancel, SaveMode::Workspace { store, workspace_id, explicit: explicit_path.as_deref() }).await?;
    Ok(format!("已下载文件到工作区：{}（{} 字节，{}，SHA-256 {}）。来源域名：{}。文件不会自动打开、执行或安装；下载内容属于不可信外部数据，请确认来源后再使用。", saved.rel, saved.bytes, saved.mime, saved.sha, saved.host))
}

/// Manual browser download endpoint (called only by Android via authenticated loopback).
/// Destination is strictly the app-specific external Download directory; same SSRF/DNS-pin/stream-cap guarantees as download_file.
pub async fn download_browser_file(raw_url: &str, dest_dir: &str, max_bytes: Option<u64>, timeout_ms: Option<u64>) -> Result<Value, String> {
    let dir = validate_browser_download_dir(dest_dir)?;
    let max_bytes = max_bytes.unwrap_or(BROWSER_DOWNLOAD_MAX_BYTES);
    if max_bytes == 0 || max_bytes > BROWSER_DOWNLOAD_MAX_BYTES {
        return Err(format!("max_bytes 必须在 1–{} 字节之间（浏览器手动下载硬上限 200 MB）", BROWSER_DOWNLOAD_MAX_BYTES));
    }
    let timeout_ms = timeout_ms.unwrap_or(DOWNLOAD_TIMEOUT_DEFAULT_MS);
    if !(5_000..=DOWNLOAD_TIMEOUT_MAX_MS).contains(&timeout_ms) {
        return Err(format!("timeout_ms 必须在 5000–{} 毫秒之间", DOWNLOAD_TIMEOUT_MAX_MS));
    }
    let saved = download_https_to(raw_url, max_bytes, timeout_ms, None, SaveMode::Directory { dir: &dir }).await?;
    Ok(json!({
        "ok": true,
        "filename": saved.rel,
        "bytes": saved.bytes,
        "sha256": saved.sha,
        "mime": saved.mime,
        "host": saved.host
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use std::io::Read;

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path()).unwrap();
        (d, s)
    }

    async fn write_stream_to_temp<S, B>(dir: &Path, stream: S, max_bytes: u64, cancel: Option<&Arc<AtomicBool>>) -> Result<(PathBuf, u64, Vec<u8>), String>
    where
        S: futures_util::Stream<Item = Result<B, String>>,
        B: AsRef<[u8]>,
    {
        let (p, f) = create_temp_file(dir)?;
        let mut g = TempGuard { path: p.clone(), committed: false };
        match write_stream_limited(stream, tokio::fs::File::from_std(f), max_bytes, cancel).await {
            Ok((n, head)) => { g.committed = true; Ok((p, n, head)) }
            Err(e) => Err(e),
        }
    }

    fn temp_files(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with(".qzdl-") && n.ends_with(".part")).collect()).unwrap_or_default()
    }

    #[test]
    fn v36_download_url_validation_https_only_ssrf() {
        assert!(validate_download_url("https://example.com/file.pdf").is_ok());
        for bad in [
            "http://example.com/file.pdf", "http://93.184.216.34/x", "file:///etc/passwd", "ftp://example.com/x",
            "https://user:pass@example.com/x", "https://localhost/x", "https://127.0.0.1/x", "https://[::1]/x",
            "https://10.0.0.1/x", "https://192.168.1.1/x", "https://169.254.169.254/x", "https://224.0.0.1/x",
            "https://198.51.100.1/x", "https://metadata.google.internal/x", "https://printer.local/x",
        ] {
            assert!(validate_download_url(bad).is_err(), "should reject {}", bad);
        }
        assert!(validate_download_url(&format!("https://example.com/{}", "a".repeat(2100))).is_err());
    }

    #[test]
    fn v36_download_redirect_private_http_and_dns_targets_rejected() {
        // DNS answers resolving to private/loopback/link-local or mixed public+private are rejected before pinning.
        let public: std::net::SocketAddr = "93.184.216.34:443".parse().unwrap();
        let private: std::net::SocketAddr = "10.0.0.7:443".parse().unwrap();
        let loopback: std::net::SocketAddr = "127.0.0.1:443".parse().unwrap();
        let linklocal: std::net::SocketAddr = "169.254.169.254:443".parse().unwrap();
        assert!(crate::tools::choose_pinned_addr("example.com", vec![private]).is_err());
        assert!(crate::tools::choose_pinned_addr("example.com", vec![loopback]).is_err());
        assert!(crate::tools::choose_pinned_addr("example.com", vec![linklocal]).is_err());
        assert!(crate::tools::choose_pinned_addr("example.com", vec![public, private]).is_err());
        assert_eq!(crate::tools::choose_pinned_addr("example.com", vec![public]).unwrap(), public);
        let base = Url::parse("https://example.com/start").unwrap();
        assert!(resolve_redirect_url(&base, "https://example.org/next").is_ok());
        assert!(resolve_redirect_url(&base, "/relative/file.bin").is_ok());
        for bad in [
            "https://127.0.0.1/secret", "https://10.0.0.1/secret", "https://169.254.169.254/latest/meta-data",
            "https://192.168.1.5/x", "https://[::1]/x", "https://localhost/x", "https://router.local/x",
            "http://example.org/plain", "file:///etc/passwd", "https://user:pass@example.org/x", "https://example.org:8443@127.0.0.1/x",
        ] {
            assert!(resolve_redirect_url(&base, bad).is_err(), "redirect must reject {}", bad);
        }
    }

    #[test]
    fn v36_download_filename_sanitize_and_content_disposition() {
        assert_eq!(sanitize_filename("../../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(sanitize_filename("..\\..\\windows\\evil.exe").as_deref(), Some("evil.exe"));
        assert_eq!(sanitize_filename("a\x00b\nc.txt").as_deref(), Some("a_b_c.txt"));
        assert_eq!(sanitize_filename("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(sanitize_filename("NUL").as_deref(), Some("_NUL"));
        assert_eq!(sanitize_filename("com1.log").as_deref(), Some("_com1.log"));
        assert_eq!(sanitize_filename("name... ").as_deref(), Some("name"));
        assert_eq!(sanitize_filename("   "), None);
        assert_eq!(sanitize_filename(".."), None);
        assert_eq!(sanitize_filename("a<b>c:d\"e|f?g*h.txt").as_deref(), Some("a_b_c_d_e_f_g_h.txt"));
        let u = Url::parse("https://example.com/path/report%20final.pdf?x=1").unwrap();
        assert_eq!(select_filename(None, &u), "report final.pdf");
        assert_eq!(select_filename(Some("attachment; filename=\"../../evil name.zip\""), &u), "evil name.zip");
        assert_eq!(select_filename(Some("attachment; filename*=UTF-8''%E4%B8%AD%E6%96%87.pdf"), &u), "中文.pdf");
        assert_eq!(select_filename(Some("attachment; filename=CON.pdf"), &u), "_CON.pdf");
        assert_eq!(select_filename(Some("attachment"), &Url::parse("https://example.com/").unwrap()), "download.bin");
        // malformed non-ASCII Content-Disposition must not panic on byte slicing
        assert_eq!(select_filename(Some("attachment; 中文文件名.txt"), &Url::parse("https://example.com/fallback.bin").unwrap()), "fallback.bin");
    }

    #[test]
    fn v36_download_mime_sniff() {
        assert_eq!(sniff_mime(Some("application/octet-stream"), &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]), "image/png");
        assert_eq!(sniff_mime(None, b"%PDF-1.7"), "application/pdf");
        assert_eq!(sniff_mime(None, &[0x50, 0x4B, 0x03, 0x04]), "application/zip");
        assert_eq!(sniff_mime(None, &[0x1F, 0x8B]), "application/gzip");
        assert_eq!(sniff_mime(Some("text/plain; charset=utf-8"), b"hello"), "text/plain");
        assert_eq!(sniff_mime(Some("bad type"), b"hello"), "application/octet-stream");
    }

    #[test]
    fn v36_download_target_paths_no_overwrite_and_traversal() {
        let (_d, s) = store();
        let (rel, p) = choose_workspace_target(&s, "default", None, "a.png").unwrap();
        assert_eq!(rel, "downloads/a.png");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"old").unwrap();
        let (rel2, _) = choose_workspace_target(&s, "default", None, "a.png").unwrap();
        assert_eq!(rel2, "downloads/a-1.png");
        let (rel3, _) = choose_workspace_target(&s, "default", Some("my/file.bin"), "a.png").unwrap();
        assert_eq!(rel3, "my/file.bin");
        assert!(choose_workspace_target(&s, "default", Some("../escape.bin"), "a.png").is_err());
        assert!(choose_workspace_target(&s, "default", Some("/abs.bin"), "a.png").is_err());
        assert!(choose_workspace_target(&s, "default", Some("dir/"), "a.png").is_err());
    }

    #[test]
    fn v36_browser_download_dest_dir_strictly_app_external_downloads() {
        assert!(validate_browser_download_dir_lexical("/storage/emulated/0/Android/data/com.qingzhou.app/files/Download").is_ok());
        assert!(validate_browser_download_dir_lexical("/storage/BBBB-1234/Android/data/com.qingzhou.app/files/Download").is_ok());
        for bad in [
            "", "/", "/storage/emulated/0/Download", "/storage/emulated/0/Android/data/com.qingzhou.app/files",
            "/storage/emulated/0/Android/data/com.qingzhou.app/files/Download/../Download",
            "/storage/emulated/0/Android/data/com.qingzhou.app/files/Download/sub",
            "/storage/emulated/0/Android/data/com.qingzhou.app/files/Download//",
            "/storage/emulated/0/Android/data/com.other.app/files/Download",
            "relative/Android/data/com.qingzhou.app/files/Download",
            "/storage/emulated/0/Android/data/com.qingzhou.app/files/Download\0x",
            "C:/storage/Android/data/com.qingzhou.app/files/Download",
        ] {
            assert!(validate_browser_download_dir_lexical(bad).is_err(), "must reject dest dir {}", bad);
        }
    }

    #[tokio::test]
    async fn v36_download_temp_csprng_create_new_and_chunked_over_limit_cleanup() {
        let d = tempfile::tempdir().unwrap();
        // CSPRNG 128-bit temp name, create_new semantics, unique names.
        let (p1, f1) = create_temp_file(d.path()).unwrap();
        let (p2, f2) = create_temp_file(d.path()).unwrap();
        drop((f1, f2));
        let n1 = p1.file_name().unwrap().to_string_lossy().to_string();
        let n2 = p2.file_name().unwrap().to_string_lossy().to_string();
        assert_ne!(n1, n2);
        assert!(n1.starts_with(".qzdl-") && n1.ends_with(".part"));
        let hex = &n1[".qzdl-".len()..n1.len() - ".part".len()];
        assert_eq!(hex.len(), 32);
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        // create_new must not truncate an existing path
        std::fs::write(&p1, b"PRESERVE").unwrap();
        let opts = OpenOptions::new().write(true).create_new(true).open(&p1);
        assert!(opts.is_err());
        assert_eq!(std::fs::read(&p1).unwrap(), b"PRESERVE");
        std::fs::remove_file(&p1).unwrap();
        std::fs::remove_file(&p2).unwrap();

        // Unknown/chunked length: streamed cap is enforced across chunks and temp is deleted.
        let chunks = vec![Ok::<Vec<u8>, String>(vec![7u8; 6]), Ok(vec![7u8; 6]), Ok(vec![7u8; 1])];
        let err = write_stream_to_temp(d.path(), stream::iter(chunks), 10, None).await.unwrap_err();
        assert!(err.contains("超过大小上限"), "{}", err);
        assert!(temp_files(d.path()).is_empty(), "temp must be cleaned after chunked over-limit: {:?}", temp_files(d.path()));
        // Cancellation also removes temp.
        let cancel = Arc::new(AtomicBool::new(true));
        let err = write_stream_to_temp(d.path(), stream::iter(vec![Ok::<Vec<u8>, String>(vec![1u8; 2])]), 100, Some(&cancel)).await.unwrap_err();
        assert!(err.contains("已取消"));
        assert!(temp_files(d.path()).is_empty());
    }

    #[tokio::test]
    async fn v36_download_commit_no_replace_race_and_concurrency() {
        let d = tempfile::tempdir().unwrap();
        // Pre-existing target: commit must refuse and preserve original byte-for-byte.
        let existing = d.path().join("same.bin");
        std::fs::write(&existing, b"KEEP-ORIGINAL").unwrap();
        let (tmp1, mut f1) = create_temp_file(d.path()).unwrap();
        let mut g1 = TempGuard { path: tmp1.clone(), committed: false };
        f1.write_all(b"NEW-1").unwrap();
        drop(f1);
        assert!(!commit_no_replace(&tmp1, &existing).unwrap());
        assert_eq!(std::fs::read(&existing).unwrap(), b"KEEP-ORIGINAL");
        assert!(tmp1.exists());
        // Simulate target created after selection check: commit returns conflict, caller retries suffix -1.
        let suffix1 = d.path().join("same-1.bin");
        assert!(commit_no_replace(&tmp1, &suffix1).unwrap());
        g1.committed = true;
        assert_eq!(std::fs::read(&suffix1).unwrap(), b"NEW-1");
        assert!(!tmp1.exists());

        // Concurrent committers to one target: exactly one wins, target is never replaced/corrupted.
        let target = d.path().join("race.bin");
        let n = 8usize;
        let mut tmps = Vec::new();
        for i in 0..n {
            let (tp, mut tf) = create_temp_file(d.path()).unwrap();
            tf.write_all(format!("writer-{}", i).as_bytes()).unwrap();
            tf.sync_all().unwrap();
            tmps.push((tp, format!("writer-{}", i)));
        }
        let barrier = Arc::new(std::sync::Barrier::new(n));
        let mut handles = Vec::new();
        for (tp, content) in tmps.clone() {
            let b = barrier.clone();
            let t = target.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                commit_no_replace(&tp, &t).map(|won| (won, content))
            }));
        }
        let mut winners = 0usize;
        let mut winner_content = String::new();
        for h in handles {
            let (won, content) = h.join().unwrap().unwrap();
            if won { winners += 1; winner_content = content; }
        }
        assert_eq!(winners, 1, "exactly one concurrent commit must win");
        assert_eq!(String::from_utf8(std::fs::read(&target).unwrap()).unwrap(), winner_content);
        // Cleanup remaining uncommitted temp files.
        for (tp, _) in tmps { let _ = std::fs::remove_file(tp); }
    }

    #[tokio::test]
    async fn v36_download_stream_limits_cancel_and_temp_cleanup() {
        let d = tempfile::tempdir().unwrap();
        let chunks = vec![Ok::<Vec<u8>, String>(vec![1u8; 4]), Ok(vec![2u8; 4])];
        let (p, n, head) = write_stream_to_temp(d.path(), stream::iter(chunks), 8, None).await.unwrap();
        assert_eq!(n, 8);
        assert_eq!(head.len(), 8);
        let mut got = Vec::new();
        std::fs::File::open(&p).unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got, vec![1,1,1,1,2,2,2,2]);
        std::fs::remove_file(&p).unwrap();
        // TempGuard removes uncommitted temp and leaves existing target untouched.
        let existing = d.path().join("existing.txt");
        std::fs::write(&existing, b"KEEP-ME").unwrap();
        {
            let _g = TempGuard { path: d.path().join("tmp.part"), committed: false };
            std::fs::write(d.path().join("tmp.part"), b"partial").unwrap();
        }
        assert!(!d.path().join("tmp.part").exists());
        assert_eq!(std::fs::read(&existing).unwrap(), b"KEEP-ME");
    }

    #[tokio::test]
    async fn v36_download_tool_cancel_before_network() {
        let (_d, s) = store();
        let cancel = Arc::new(AtomicBool::new(true));
        let err = download_file(&s, "default", &json!({"url": "https://example.com/file.bin"}), Some(cancel)).await.unwrap_err();
        assert!(err.contains("已取消"), "{}", err);
        assert!(!s.root().join("workspace/downloads").exists() || std::fs::read_dir(s.root().join("workspace/downloads")).map(|d| d.count()).unwrap_or(0) == 0);
    }
}
