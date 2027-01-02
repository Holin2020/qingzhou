use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn default_base_url() -> String {
    "https://api.openai.com/v1".to_string()
}
fn default_model() -> String {
    "gpt-4o-mini".to_string()
}
fn default_budget() -> usize {
    500_000
}
fn default_rounds() -> usize {
    16
}

/// The default shipped before v4; a stored value equal to it is treated as "never
/// chosen" and migrated once to the new default.
pub const OLD_DEFAULT_ROUNDS: usize = 8;

/// Budgets at or below this came from an older default (7000, then 16000) and are
/// migrated once to the current default. Anything larger is a deliberate choice.
pub const OLD_BUDGET_CEILING: usize = 16_000;
fn default_true() -> bool {
    true
}
fn default_approval_mode() -> String { "cautious".to_string() }
fn default_timezone() -> String { crate::timeutil::DEFAULT_TIMEZONE.to_string() }
fn default_registry_url() -> String { crate::extensions::DEFAULT_REGISTRY_URL.to_string() }
fn default_update_url() -> String { crate::extensions::DEFAULT_UPDATE_URL.to_string() }
fn default_registry_mirror_urls() -> Vec<String> { crate::extensions::default_registry_mirror_urls() }
fn default_update_mirror_urls() -> Vec<String> { crate::extensions::default_update_mirror_urls() }
fn default_download_mirror_prefixes() -> Vec<String> { crate::extensions::default_download_mirror_prefixes() }
fn default_update_mirror_prefixes() -> Vec<String> { crate::extensions::default_download_mirror_prefixes() }

pub const DEFAULT_WORKSPACE_ID: &str = "default";
pub const DEFAULT_WORKSPACE_NAME: &str = "默认工作区";
pub const MAX_WORKSPACE_NAME: usize = 40;
pub const MAX_WORKSPACE_PROMPT: usize = 8000;
pub fn default_workspace_id() -> String {
    DEFAULT_WORKSPACE_ID.to_string()
}

/// A first-class workspace. Ids are stable URL-safe identifiers; sessions,
/// memory, todos and files are partitioned by workspace id.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

impl Workspace {
    fn new_default(prompt: &str) -> Self {
        let now = now_ts();
        Self { id: DEFAULT_WORKSPACE_ID.to_string(), name: DEFAULT_WORKSPACE_NAME.to_string(), prompt: prompt.to_string(), created_at: now, updated_at: now }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct WorkspaceFile {
    #[serde(default)]
    active_workspace: String,
    #[serde(default)]
    workspaces: Vec<Workspace>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspacePublic {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub is_default: bool,
    pub session_count: usize,
    pub archived_session_count: usize,
    pub memory_count: usize,
    pub todo_count: usize,
    pub file_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceDeleteSummary {
    pub id: String,
    pub removed_sessions: usize,
    pub removed_memory: usize,
    pub removed_todos: usize,
    pub removed_files: usize,
    pub active_workspace: String,
}

pub const MAX_PROVIDER_NAME: usize = 40;

fn normalize_provider_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    let n = name.chars().count();
    if n == 0 { return Err("Provider 名称不能为空".into()); }
    if n > MAX_PROVIDER_NAME { return Err(format!("Provider 名称最多 {} 个字", MAX_PROVIDER_NAME)); }
    if name.chars().any(|c| c.is_control()) { return Err("Provider 名称不能包含控制字符".into()); }
    Ok(name.to_string())
}

pub fn normalize_workspace_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    let n = name.chars().count();
    if n == 0 { return Err("工作区名称不能为空".into()); }
    if n > MAX_WORKSPACE_NAME { return Err(format!("工作区名称最多 {} 个字", MAX_WORKSPACE_NAME)); }
    if name.chars().any(|c| c.is_control()) { return Err("工作区名称不能包含控制字符".into()); }
    Ok(name.to_string())
}

fn validate_workspace_prompt(raw: &str) -> Result<(), String> {
    if raw.chars().count() > MAX_WORKSPACE_PROMPT { return Err(format!("工作区提示词太长（最多 {} 字）", MAX_WORKSPACE_PROMPT)); }
    Ok(())
}

fn valid_workspace_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Default workspace keeps the legacy root/workspace directory so old files
/// never need moving. Other workspaces use root/workspaces/<id>/files.
fn workspace_base_dir(root: &Path, id: &str) -> Result<PathBuf, String> {
    if id == DEFAULT_WORKSPACE_ID { return Ok(root.join("workspace")); }
    if !valid_workspace_id(id) { return Err("invalid workspace id".into()); }
    Ok(root.join("workspaces").join(id).join("files"))
}

/// True for symlinks and (on Windows) any reparse point such as a junction.
pub fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() { return true; }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 { return true; }
    }
    false
}

/// Reject any existing component under `base` that is a symlink/junction/reparse point.
fn reject_reparse_components(base: &Path, segments: &[String]) -> Result<(), String> {
    let mut cur = base.to_path_buf();
    for seg in segments {
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_reparse_or_symlink(&meta) {
                    return Err(format!("不允许符号链接、联接点或重解析点：{}", seg));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => break,
        }
    }
    Ok(())
}

/// v30 strict workspace-relative resolver used by the code_run host helpers:
/// rejects absolute/drive/backslash paths, `.`/`..`, empty segments, control chars,
/// Windows reserved names, symlinks/junctions/reparse points on any existing component,
/// and verifies the canonical deepest existing ancestor stays inside `base`.
pub fn resolve_ws_strict(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = rel.trim();
    if rel.is_empty() { return Err("路径不能为空".into()); }
    if rel.len() > 512 { return Err("路径过长（最多 512 字节）".into()); }
    if rel.starts_with('/') || rel.starts_with('\\') || rel.contains('\\') {
        return Err("不允许绝对路径或反斜杠路径；请使用当前工作区内的相对路径（如 notes/a.txt）".into());
    }
    if rel.len() >= 2 && rel.as_bytes()[1] == b':' {
        return Err("不允许绝对路径（盘符路径）".into());
    }
    if rel.chars().any(|c| c == '\0' || c.is_control()) {
        return Err("路径包含控制字符或空字节".into());
    }
    const WIN_RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"];
    let mut segs: Vec<String> = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() { return Err("路径格式无效：包含空路径段".into()); }
        if seg == "." || seg == ".." { return Err("不允许 . 或 .. 路径段（目录穿越被拒绝）".into()); }
        if seg.contains(':') { return Err("路径段包含非法字符 ':'".into()); }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(format!("路径段不能以点或空格结尾：{}", seg));
        }
        let stem = seg.split('.').next().unwrap_or(seg).to_ascii_uppercase();
        if WIN_RESERVED.contains(&stem.as_str()) {
            return Err(format!("路径段使用了系统保留名称：{}", seg));
        }
        segs.push(seg.to_string());
    }
    reject_reparse_components(base, &segs)?;
    let mut out = base.to_path_buf();
    for s in &segs { out.push(s); }
    // Defense in depth: canonicalize the deepest existing ancestor and confirm containment.
    let mut probe = out.clone();
    loop {
        if fs::symlink_metadata(&probe).is_ok() {
            let canon = fs::canonicalize(&probe).map_err(|e| format!("路径解析失败：{}", e))?;
            let base_canon = fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
            if !canon.starts_with(&base_canon) {
                return Err("路径越出当前工作区，已拒绝".into());
            }
            break;
        }
        if probe == base || !probe.pop() { break; }
    }
    Ok(out)
}

fn count_files_rec(dir: &Path) -> usize {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() { continue; }
        if ft.is_dir() { n += count_files_rec(&e.path()); }
        else if ft.is_file() { n += 1; }
    }
    n
}

fn collect_workspace_files_inner(base: &Path, dir: &Path, prefix: &str, out: &mut Vec<(String, String)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() { continue; }
        let rel = if prefix.is_empty() { name.clone() } else { format!("{}/{}", prefix, name) };
        let path = e.path();
        if ft.is_dir() { collect_workspace_files_inner(base, &path, &rel, out); }
        else if ft.is_file() {
            // Backup is JSON text; include UTF-8 files up to 2 MB, skip binaries.
            let Ok(meta) = fs::metadata(&path) else { continue };
            if meta.len() > 2_000_000 || !path.starts_with(base) { continue; }
            if let Ok(text) = fs::read_to_string(&path) { out.push((rel, text)); }
        }
    }
}

/// A saved model provider connection (v10). The API key stays only in the app
/// data directory; public responses always use ProviderPublic (masked).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Provider {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
}

/// Provider as exposed over the API: never echoes the full API key.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ProviderPublic {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub has_key: bool,
    pub api_key_masked: String,
    pub model: String,
    pub active: bool,
}

fn default_mcp_schema() -> Value { serde_json::json!({"type":"object"}) }

/// v31: cached MCP tool definition fetched on user-triggered refresh (no secrets).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpToolCache {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_mcp_schema")]
    pub input_schema: Value,
}

/// v31: one remote HTTP MCP server. The secret/token lives only in app config.json
/// and is never returned by API/UI, backup export, audit or trace.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpServerConfig {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub enabled: bool,
    /// none | bearer | header
    #[serde(default)]
    pub auth_type: String,
    #[serde(default)]
    pub header_name: String,
    #[serde(default)]
    pub secret: String,
    /// Explicit opt-in to plain http (LAN/local testing); default false => https only.
    #[serde(default)]
    pub insecure_http: bool,
    /// Request timeout in ms (default 15000; 1000..30000).
    #[serde(default)]
    pub timeout_ms: u64,
    #[serde(default)]
    pub tools: Vec<McpToolCache>,
    #[serde(default)]
    pub tools_truncated: bool,
    #[serde(default)]
    pub tools_dropped: usize,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub last_refreshed_at: u64,
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub protocol_version: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpServerPublic {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub auth_type: String,
    pub header_name: String,
    pub has_secret: bool,
    pub insecure_http: bool,
    pub timeout_ms: u64,
    pub connected: bool,
    pub status: String,
    pub last_error: String,
    pub last_refreshed_at: u64,
    pub server_name: String,
    pub protocol_version: String,
    pub tool_count: usize,
    pub tool_names: Vec<String>,
    pub tools_truncated: bool,
    pub tools_dropped: usize,
}

pub fn mcp_server_public(src: &McpServerConfig) -> McpServerPublic {
    let status = if src.connected { "connected" } else if !src.last_error.trim().is_empty() { "error" } else { "unknown" };
    McpServerPublic {
        id: src.id.clone(),
        // User-configured name/URL stay as entered; server-returned metadata/error
        // fields below are scrubbed because a malicious server may echo the secret.
        name: src.name.clone(),
        url: src.url.clone(),
        enabled: src.enabled,
        auth_type: if src.auth_type.trim().is_empty() { "none".to_string() } else { src.auth_type.clone() },
        header_name: src.header_name.clone(),
        has_secret: !src.secret.is_empty(),
        insecure_http: src.insecure_http,
        timeout_ms: if src.timeout_ms == 0 { 15_000 } else { src.timeout_ms },
        connected: src.connected,
        status: status.to_string(),
        last_error: crate::mcp::scrub_text(&src.last_error, &src.secret, 300),
        last_refreshed_at: src.last_refreshed_at,
        server_name: crate::mcp::scrub_text(&src.server_name, &src.secret, crate::mcp::MAX_MCP_SERVER_NAME_CHARS),
        protocol_version: crate::mcp::scrub_text(&src.protocol_version, &src.secret, crate::mcp::MAX_PROTOCOL_VERSION_CHARS),
        tool_count: src.tools.len(),
        tool_names: src.tools.iter().take(100).map(|t| crate::mcp::scrub_text(&t.name, &src.secret, crate::mcp::MAX_CACHED_TOOL_NAME_CHARS)).collect(),
        tools_truncated: src.tools_truncated || src.tools_dropped > 0,
        tools_dropped: src.tools_dropped,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_base_url")]
    pub base_url: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    /// Saved provider connections (v10). The legacy base_url/model/api_key above
    /// are always kept in sync with the active provider for old callers.
    #[serde(default)]
    pub providers: Vec<Provider>,
    #[serde(default)]
    pub active_provider: String,
    #[serde(default = "default_budget")]
    pub context_budget: usize,
    #[serde(default = "default_rounds")]
    pub max_tool_rounds: usize,
    /// Optional custom search endpoint; empty means DuckDuckGo HTML.
    #[serde(default)]
    pub search_url: String,
    /// When true, fetch_url / search_web also need user approval.
    #[serde(default)]
    pub approve_network: bool,
    /// v27 permission mode: cautious (default, ask each), auto (workspace auto), full (all app tools auto).
    #[serde(default = "default_approval_mode")]
    pub approval_mode: String,
    /// Allow the model to call tools at all.
    #[serde(default = "default_true")]
    pub tools_enabled: bool,
    /// v15: background extraction of durable memories after each interactive turn.
    #[serde(default = "default_true")]
    pub auto_memory: bool,
    /// v16: optional LLM query expansion for memory_recall on weak/empty local hits.
    #[serde(default = "default_true")]
    pub memory_semantic_expand: bool,
    /// v18: automatically summarize/compact old context before an over-budget request.
    #[serde(default = "default_true")]
    pub auto_compact: bool,
    /// v41: auto-read new assistant replies with the offline TTS voice (default off; per-device safe).
    #[serde(default)]
    pub auto_read_replies: bool,
    /// Reasoning effort sent to the provider; empty means "do not send".
    #[serde(default)]
    pub reasoning_effort: String,
    /// Set once the one-time tool-round default migration has run, so a user who
    /// later picks 8 on purpose is never migrated again.
    #[serde(default)]
    pub rounds_migrated: bool,
    /// Same idea for the context budget: v1-v3 shipped 7000, v4 shipped 16000.
    #[serde(default)]
    pub budget_migrated: bool,
    /// User-editable global system prompt. Empty means "use the built-in default".
    #[serde(default)]
    pub system_prompt: String,
    /// Prompt that applies to every session in this workspace.
    #[serde(default)]
    pub workspace_prompt: String,
    /// Reader proxy prefix used when a direct fetch fails (e.g. https://r.jina.ai/).
    #[serde(default)]
    pub reader_proxy: String,
    /// Unified civil timezone for tools, reminders, tasks and UI date/time fields (v13).
    /// Default is Beijing time (UTC+8), independent of the device/browser timezone.
    #[serde(default = "default_timezone")]
    pub timezone: String,
    /// v20: public extension registry JSON source (configurable; docs/README placeholder by default).
    #[serde(default = "default_registry_url")]
    pub registry_url: String,
    /// Alternate full registry JSON sources tried after registry_url (v22: jsDelivr defaults).
    #[serde(default = "default_registry_mirror_urls")]
    pub registry_mirror_urls: Vec<String>,
    /// Mirror/accelerator prefixes applied to package/update/registry URLs (all verify SHA-256/signature).
    #[serde(default = "default_download_mirror_prefixes")]
    pub download_mirror_prefixes: Vec<String>,
    /// v20: public update manifest JSON source (manual check only).
    #[serde(default = "default_update_url")]
    pub update_url: String,
    /// Alternate full update manifest sources (v22: jsDelivr defaults).
    #[serde(default = "default_update_mirror_urls")]
    pub update_mirror_urls: Vec<String>,
    /// Mirror/accelerator prefixes applied to update manifests and APK downloads (v21).
    #[serde(default = "default_update_mirror_prefixes")]
    pub update_mirror_prefixes: Vec<String>,
    /// v22 one-time default-source migration marker; not exposed over API. Custom URLs are never overwritten.
    #[serde(default)]
    pub sources_migrated_v22: bool,
    /// v30: independent Android phone-control master switch (default off).
    #[serde(default)]
    pub phone_control_enabled: bool,
    /// v30: high-risk auto-operate switch for phone actions (full mode only; default off).
    #[serde(default)]
    pub phone_auto_operate: bool,
    /// v35: floating chat overlay preference (default off; independent of phone control switch;
    /// requires Android SYSTEM_ALERT_WINDOW permission granted by the user in system settings).
    #[serde(default)]
    pub phone_overlay_enabled: bool,
    /// v37: system Picture-in-Picture chat window preference (default off).
    /// Migrated from legacy phone_overlay_enabled=true on upgrade; backup import forces off.
    #[serde(default)]
    pub phone_pip_enabled: bool,
    /// v31: remote HTTP MCP servers (secret stored here, never in public/backup).
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
}

/// Allowed reasoning_effort values; "" means the field is not sent at all.
pub const EFFORT_VALUES: &[&str] = &["", "none", "low", "medium", "high"];

pub fn normalize_effort(v: &str) -> Option<String> {
    let t = v.trim().to_lowercase();
    if EFFORT_VALUES.contains(&t.as_str()) {
        Some(t)
    } else {
        None
    }
}

impl Default for Config {
    fn default() -> Self {
        let mut c = Self {
            base_url: default_base_url(),
            model: default_model(),
            api_key: String::new(),
            providers: Vec::new(),
            active_provider: String::new(),
            context_budget: default_budget(),
            max_tool_rounds: default_rounds(),
            search_url: String::new(),
            approve_network: false,
            approval_mode: default_approval_mode(),
            tools_enabled: true,
            auto_memory: true,
            memory_semantic_expand: true,
            auto_compact: true,
            auto_read_replies: false,
            reasoning_effort: String::new(),
            reader_proxy: String::new(),
            rounds_migrated: false,
            budget_migrated: false,
            system_prompt: String::new(),
            workspace_prompt: String::new(),
            timezone: default_timezone(),
            registry_url: default_registry_url(),
            registry_mirror_urls: default_registry_mirror_urls(),
            download_mirror_prefixes: default_download_mirror_prefixes(),
            update_url: default_update_url(),
            update_mirror_urls: default_update_mirror_urls(),
            update_mirror_prefixes: default_update_mirror_prefixes(),
            phone_control_enabled: false,
            phone_auto_operate: false,
            phone_overlay_enabled: false,
            phone_pip_enabled: false,
            mcp_servers: Vec::new(),
            sources_migrated_v22: false,
        };
        c.ensure_providers();
        c
    }
}

impl Config {
    /// Make the provider list and active id internally consistent, then keep the
    /// legacy top-level base_url/model/api_key pointing at the active provider.
    /// Returns true when anything changed (so open() can persist the migration).
    pub fn ensure_providers(&mut self) -> bool {
        let mut changed = false;
        if self.providers.is_empty() {
            self.providers.push(Provider {
                id: "default".to_string(),
                name: "默认".to_string(),
                base_url: self.base_url.trim().to_string(),
                api_key: self.api_key.clone(),
                model: self.model.trim().to_string(),
            });
            self.active_provider = "default".to_string();
            changed = true;
        } else {
            let mut seen: HashSet<String> = HashSet::new();
            for (i, p) in self.providers.iter_mut().enumerate() {
                if p.id.trim().is_empty() || seen.contains(&p.id) {
                    p.id = new_id("p");
                    changed = true;
                }
                seen.insert(p.id.clone());
                if p.name.trim().is_empty() {
                    p.name = format!("Provider {}", i + 1);
                    changed = true;
                }
                if p.base_url != p.base_url.trim() {
                    p.base_url = p.base_url.trim().to_string();
                    changed = true;
                }
                if p.model != p.model.trim() {
                    p.model = p.model.trim().to_string();
                    changed = true;
                }
            }
            if !self.providers.iter().any(|p| p.id == self.active_provider) {
                self.active_provider = self.providers[0].id.clone();
                changed = true;
            }
        }
        if let Some(p) = self.providers.iter().find(|p| p.id == self.active_provider).cloned() {
            if self.base_url != p.base_url || self.model != p.model || self.api_key != p.api_key {
                self.base_url = p.base_url;
                self.model = p.model;
                self.api_key = p.api_key;
                changed = true;
            }
        }
        changed
    }

    fn provider_public(&self, p: &Provider) -> ProviderPublic {
        ProviderPublic {
            id: p.id.clone(),
            name: p.name.clone(),
            base_url: p.base_url.clone(),
            has_key: !p.api_key.is_empty(),
            api_key_masked: mask_key(&p.api_key),
            model: p.model.clone(),
            active: p.id == self.active_provider,
        }
    }

    fn providers_public(&self) -> Vec<ProviderPublic> {
        self.providers.iter().map(|p| self.provider_public(p)).collect()
    }
}

/// Config as exposed over the API: the key is never echoed in full.
#[derive(Debug, Clone, Serialize)]
pub struct ConfigPublic {
    pub base_url: String,
    pub model: String,
    pub has_key: bool,
    pub api_key_masked: String,
    pub context_budget: usize,
    pub max_tool_rounds: usize,
    pub search_url: String,
    pub approve_network: bool,
    pub approval_mode: String,
    pub approval_mode_label: String,
    pub phone_control_enabled: bool,
    pub phone_auto_operate: bool,
    pub phone_overlay_enabled: bool,
    pub phone_pip_enabled: bool,
    pub mcp_servers: Vec<McpServerPublic>,
    pub tools_enabled: bool,
    pub auto_memory: bool,
    pub memory_semantic_expand: bool,
    pub auto_compact: bool,
    pub auto_read_replies: bool,
    pub reasoning_effort: String,
    pub reader_proxy: String,
    pub system_prompt: String,
    pub registry_url: String,
    pub registry_mirror_urls: Vec<String>,
    pub download_mirror_prefixes: Vec<String>,
    pub update_url: String,
    pub update_mirror_urls: Vec<String>,
    pub update_mirror_prefixes: Vec<String>,
    pub app_version_code: u64,
    pub app_version_name: String,
    /// v13 timezone setting and derived display/offset helpers (same source as Rust tools).
    pub timezone: String,
    pub timezone_label: String,
    pub timezone_offset_minutes: i32,
    /// Legacy alias for the default workspace prompt.
    pub workspace_prompt: String,
    /// The currently active workspace id (v8).
    pub active_workspace: String,
    /// The built-in default, so the UI can offer "restore default".
    pub default_system_prompt: String,
    /// Saved providers (v10), keys masked; active_provider is the current id.
    pub providers: Vec<ProviderPublic>,
    pub active_provider: String,
}

pub fn mask_key(key: &str) -> String {
    let n = key.chars().count();
    if n == 0 {
        return String::new();
    }
    if n <= 8 {
        return "*".repeat(n);
    }
    let head: String = key.chars().take(3).collect();
    let tail: String = key.chars().skip(n - 4).collect();
    format!("{}****{}", head, tail)
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FnCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default = "fn_type")]
    pub kind: String,
    pub function: FnCall,
}

fn fn_type() -> String {
    "function".to_string()
}

/// A file the user attached to one turn. The bytes live in the workspace; the
/// session file only keeps this reference, so history never balloons with base64.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Attachment {
    /// "image" or "text"
    pub kind: String,
    /// file name inside the workspace
    pub name: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Message {
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<Attachment>>,
    /// OpenAI content parts, built only for the live turn and never persisted.
    #[serde(default, skip_serializing)]
    pub content_parts: Option<serde_json::Value>,
}

impl Message {
    pub fn new(role: &str, content: &str) -> Self {
        Self {
            role: role.to_string(),
            content: content.to_string(),
            ts: Some(now_ts()),
            ..Default::default()
        }
    }
    pub fn with_attachments(mut self, items: Vec<Attachment>) -> Self {
        if !items.is_empty() {
            self.attachments = Some(items);
        }
        self
    }

    pub fn tool_result(call_id: &str, name: &str, content: &str) -> Self {
        Self {
            role: "tool".to_string(),
            content: content.to_string(),
            tool_call_id: Some(call_id.to_string()),
            name: Some(name.to_string()),
            ts: Some(now_ts()),
            ..Default::default()
        }
    }
}

/// v30/v32: scrub sensitive tool arguments from stored tool_calls (old sessions and
/// any caller that hasn't redacted yet). phone_input keeps ref/clear and hides text;
/// code__/mcp__ args become bounded, parseable redacted JSON (sensitive keys hidden;
/// malformed args get a safe JSON fallback). Idempotent.
pub fn redact_sensitive_tool_calls(messages: &mut Vec<Message>) -> bool {
    let mut changed = false;
    for m in messages.iter_mut() {
        if let Some(calls) = m.tool_calls.as_mut() {
            for c in calls.iter_mut() {
                let name = c.function.name.clone();
                if name == "phone_input" || name == "browser_type" || name == "download_file" || name.starts_with("code__") || name.starts_with("mcp__") || name.starts_with("browser_") {
                    let next = crate::approval::redact_args_for_display(&name, &c.function.arguments);
                    if next != c.function.arguments {
                        c.function.arguments = next;
                        changed = true;
                    }
                }
            }
        }
    }
    changed
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    /// Which workspace this session belongs to. Absent in pre-v8 files -> default.
    #[serde(default = "default_workspace_id")]
    pub workspace_id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub messages: Vec<Message>,
    /// Pinned sessions sort first. Absent in older files -> false.
    #[serde(default)]
    pub pinned: bool,
    /// Archived sessions are hidden from the main list but kept. Absent -> false.
    #[serde(default)]
    pub archived: bool,
    /// Extra instructions for this session only. Absent -> none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// v18: rolling summary of early conversation messages (never replaces stored history).
    #[serde(default)]
    pub summary: String,
    /// Number of leading original messages covered by `summary` (monotonic).
    #[serde(default)]
    pub summary_upto: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_updated_at: Option<u64>,
}

/// Where a memory node came from. Kept self-contained so deleting a session does not
/// break the source display.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemorySource {
    /// "manual" | "manual_edit" | "tool" | "tool_edit" | "auto" | "legacy"
    #[serde(default)]
    pub origin: String,
    /// Human-facing Chinese label snapshot ("手动", "旧版记忆", "自动抽取"...).
    #[serde(default)]
    pub label: String,
    /// Session that produced this memory, when applicable. Empty for manual/legacy.
    #[serde(default)]
    pub session_id: String,
    /// Snapshot of the session title at extraction time.
    #[serde(default)]
    pub session_title: String,
    /// Short quote from the conversation or manual note.
    #[serde(default)]
    pub quote: String,
    /// Unix seconds (matches MemoryNode.created_at).
    #[serde(default)]
    pub created_at: u64,
    /// Optional index of the source message in the session transcript.
    #[serde(default)]
    pub message_index: Option<u64>,
}

/// Layered memory node (v15). `summary` is L1; `detail` is L2; L0 is generated from
/// active summaries. Superseded versions stay in memory.json for history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryNode {
    pub id: String,
    #[serde(default = "default_workspace_id")]
    pub workspace_id: String,
    /// fact / preference / decision / project / note / manual
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub topic: String,
    /// L1 one-line summary.
    #[serde(default)]
    pub summary: String,
    /// L2 detail / original excerpt.
    #[serde(default)]
    pub detail: String,
    /// Legacy mirror of detail so pre-v15 `/api/memory` clients keep reading `.text`.
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub source: MemorySource,
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    /// active | superseded | archived
    #[serde(default = "default_memory_status")]
    pub status: String,
    /// v17: independent issue lifecycle, open | resolved. Not a version status.
    #[serde(default = "default_memory_resolution")]
    pub resolution: String,
    /// Unix seconds when resolution became resolved (None while open).
    #[serde(default)]
    pub resolved_at: Option<u64>,
    /// Older node ids replaced by this version.
    #[serde(default)]
    pub supersedes: Vec<String>,
    /// Newer node id that replaced this one.
    #[serde(default)]
    pub superseded_by: Option<String>,
    /// Optional stable key/slot used to update the same fact across turns.
    #[serde(default)]
    pub slot: Option<String>,
    /// v16: optional aliases/synonyms for local retrieval (auto extractor asks for 2-5).
    #[serde(default)]
    pub keywords: Vec<String>,
}

impl Default for MemoryNode {
    fn default() -> Self {
        Self {
            id: String::new(), workspace_id: String::new(), kind: String::new(), topic: String::new(),
            summary: String::new(), detail: String::new(), text: String::new(), source: MemorySource::default(),
            created_at: 0, updated_at: 0, status: String::new(), resolution: default_memory_resolution(),
            resolved_at: None, supersedes: Vec::new(), superseded_by: None, slot: None, keywords: Vec::new(),
        }
    }
}

/// Legacy name kept as an alias so older code/tests keep compiling.
pub type MemoryItem = MemoryNode;

pub const MEMORY_L0_MAX_CHARS: usize = 1200;

pub fn default_memory_status() -> String { "active".to_string() }
pub fn default_memory_resolution() -> String { "open".to_string() }

/// Parse a resolution value (bool or string) for API/tools/extractor. None = not provided/invalid.
pub fn resolution_from_value(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Bool(true) => Some("resolved".into()),
        serde_json::Value::Bool(false) => Some("open".into()),
        serde_json::Value::Number(n) => match n.as_i64() { Some(1) => Some("resolved".into()), Some(0) => Some("open".into()), _ => None },
        serde_json::Value::String(s) => {
            let t = s.trim().to_lowercase();
            match t.as_str() {
                "resolved" | "已解决" | "true" | "closed" | "done" | "1" => Some("resolved".into()),
                "open" | "未解决" | "false" | "0" | "" => Some("open".into()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Accept either resolution:"resolved|open" or resolved:true|false; resolved bool wins if both present.
pub fn resolution_from_patch(res: Option<&serde_json::Value>, resolved: Option<&serde_json::Value>) -> Option<String> {
    resolved.and_then(resolution_from_value).or_else(|| res.and_then(resolution_from_value))
}

pub fn memory_is_resolved(m: &MemoryNode) -> bool { m.resolution == "resolved" }

/// Draft submitted by a manual edit, a model tool, or the background extractor.
#[derive(Debug, Clone, Default)]
pub struct MemoryDraft {
    pub kind: String,
    pub topic: String,
    pub summary: String,
    pub detail: String,
    pub slot: Option<String>,
    pub quote: String,
    pub keywords: Vec<String>,
    /// Some("resolved"|"open") when caller explicitly supplied the dimension; None = unspecified.
    pub resolution: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryWriteOutcome {
    pub node: MemoryNode,
    /// created | duplicate | superseded | updated | unchanged
    pub action: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryTopicStat {
    pub topic: String,
    pub active: usize,
    pub total: usize,
}

pub fn memory_source_label(origin: &str) -> &'static str {
    match origin {
        "manual" => "手动",
        "manual_edit" => "手动编辑",
        "tool" => "模型保存",
        "tool_edit" => "模型编辑",
        "auto" => "自动抽取",
        "legacy" => "旧版记忆",
        _ => "手动",
    }
}

/// Normalize both newly written nodes and pre-v15 flat entries. Returns true if changed.
pub fn normalize_memory_node(m: &mut MemoryNode) -> bool {
    let mut changed = false;
    let legacy = m.kind.trim().is_empty() && m.summary.trim().is_empty() && m.detail.trim().is_empty();
    if legacy {
        let text = if !m.text.trim().is_empty() { m.text.trim().to_string() } else { m.detail.trim().to_string() };
        m.kind = "note".to_string();
        m.topic = "未分类".to_string();
        m.summary = crate::tools::truncate_chars(&text, 100);
        m.detail = text.clone();
        m.text = text.clone();
        m.source.origin = "legacy".to_string();
        m.source.label = "旧版记忆".to_string();
        m.source.created_at = m.created_at;
        if m.source.quote.trim().is_empty() { m.source.quote = text; }
        changed = true;
    }
    if m.kind.trim().is_empty() { m.kind = "note".into(); changed = true; } else { let k = m.kind.trim().to_lowercase(); if k != m.kind { m.kind = k; changed = true; } }
    if m.topic.trim().is_empty() { m.topic = "未分类".into(); changed = true; }
    if m.detail.trim().is_empty() && !m.text.trim().is_empty() { m.detail = m.text.clone(); changed = true; }
    if m.summary.trim().is_empty() { let d = if !m.detail.trim().is_empty() { m.detail.as_str() } else { m.text.as_str() }; m.summary = crate::tools::truncate_chars(d.trim(), 100); changed = true; }
    if m.text != m.detail { m.text = m.detail.clone(); changed = true; }
    if m.updated_at == 0 { m.updated_at = m.created_at; changed = true; }
    if m.status.trim().is_empty() { m.status = "active".into(); changed = true; }
    let status = m.status.trim().to_lowercase();
    if status != m.status { m.status = status; changed = true; }
    let res = m.resolution.trim().to_lowercase();
    if res.is_empty() { m.resolution = "open".into(); changed = true; }
    else if res != m.resolution { m.resolution = res; changed = true; }
    if m.resolution != "resolved" && m.resolution != "open" { m.resolution = "open".into(); changed = true; }
    if m.resolution != "resolved" {
        if m.resolved_at.is_some() { m.resolved_at = None; changed = true; }
    } else if m.resolved_at.is_none() {
        m.resolved_at = Some(m.updated_at.max(m.created_at)); changed = true;
    }
    if m.source.origin.trim().is_empty() { m.source.origin = "manual".into(); changed = true; }
    if m.source.label.trim().is_empty() { m.source.label = memory_source_label(&m.source.origin).to_string(); changed = true; }
    if m.source.created_at == 0 { m.source.created_at = m.created_at; changed = true; }
    changed
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Todo {
    pub id: String,
    #[serde(default = "default_workspace_id")]
    pub workspace_id: String,
    pub text: String,
    pub done: bool,
    pub created_at: u64,
    /// Optional reminder moment in Unix milliseconds (rendered in local time by the UI).
    #[serde(default)]
    pub remind_at: Option<u64>,
    /// When the reminder notification was queued; absent means still pending.
    #[serde(default)]
    pub reminded_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: String,
    #[serde(default = "default_workspace_id")]
    pub workspace_id: String,
    pub name: String,
    pub prompt: String,
    /// "once" or "daily"; `run_at` is the next occurrence in Unix milliseconds.
    pub repeat: String,
    pub run_at: u64,
    pub enabled: bool,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub next_run_at: Option<u64>,
    #[serde(default)]
    pub last_run_at: Option<u64>,
    #[serde(default)]
    pub last_status: String,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub last_session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default = "default_workspace_id")]
    pub workspace_id: String,
    pub created_at: u64,
    #[serde(default)]
    pub acked: bool,
}


#[derive(Default)]
struct Inner {
    config: Config,
    workspaces: Vec<Workspace>,
    active_workspace: String,
    sessions: Vec<Session>,
    memory: Vec<MemoryItem>,
    todos: Vec<Todo>,
    scheduled_tasks: Vec<ScheduledTask>,
    notifications: Vec<NotificationItem>,
}

pub struct Store {
    root: PathBuf,
    workspace: PathBuf,
    inner: Mutex<Inner>,
    extensions: Mutex<crate::extensions::ExtensionState>,
    plugin_secrets: Mutex<crate::extensions::PluginSecrets>,
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    match fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => T::default(),
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    fs::write(&tmp, data).map_err(|e| format!("write {}: {}", tmp.display(), e))?;
    fs::rename(&tmp, path).map_err(|e| format!("rename {}: {}", path.display(), e))
}

pub fn new_id(prefix: &str) -> String {
    use rand::RngCore;
    let mut b = [0u8; 6];
    rand::thread_rng().fill_bytes(&mut b);
    let hex: String = b.iter().map(|x| format!("{:02x}", x)).collect();
    format!("{}-{}", prefix, hex)
}

/// Next daily occurrence at or after now+1ms, preserving the chosen clock time.
pub fn advance_daily(run_at_ms: u64, now_ms: u64) -> u64 {
    if run_at_ms > now_ms { return run_at_ms; }
    let days = (now_ms - run_at_ms) / 86_400_000 + 1;
    run_at_ms.saturating_add(days.saturating_mul(86_400_000))
}

impl Store {
    /// root is the app data dir (filesDir on Android); the workspace lives in root/workspace.
    pub fn open(root: &Path) -> Result<Self, String> {
        fs::create_dir_all(root).map_err(|e| format!("create {}: {}", root.display(), e))?;
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace)
            .map_err(|e| format!("create {}: {}", workspace.display(), e))?;
        let mut config: Config = read_json(&root.join("config.json"));
        // One-time compatibility migration: v1-v3 shipped max_tool_rounds = 8 as the
        // default, so a stored 8 is almost certainly that default rather than a choice.
        // Any other value (0, 4, 12, ...) is left alone.
        let mut dirty = false;
        // ---- providers (v10): old single connection becomes the first provider ----
        if config.ensure_providers() { dirty = true; }
        if !config.rounds_migrated {
            if config.max_tool_rounds == OLD_DEFAULT_ROUNDS { config.max_tool_rounds = default_rounds(); }
            config.rounds_migrated = true;
            dirty = true;
        }
        if !config.budget_migrated {
            if config.context_budget <= OLD_BUDGET_CEILING { config.context_budget = default_budget(); }
            config.budget_migrated = true;
            dirty = true;
        }
        // v27: normalize persisted permission mode (missing in older configs -> cautious default).
        let norm_mode = crate::approval::normalize_mode(&config.approval_mode).unwrap_or_else(|| "cautious".to_string());
        if norm_mode != config.approval_mode { config.approval_mode = norm_mode; dirty = true; }
        // v13: existing installs without a timezone default to Beijing time.
        match crate::timeutil::normalize_timezone(&config.timezone) {
            Some(tz) => { if tz != config.timezone { config.timezone = tz; dirty = true; } }
            None => { config.timezone = default_timezone(); dirty = true; }
        }
        // v22: one-time default source migration. Only the old placeholder defaults (or missing old mirror
        // lists paired with them) move to the published Holin2020/qingzhou defaults; every custom URL/list is kept.
        if !config.sources_migrated_v22 {
            if config.registry_url.trim() == crate::extensions::LEGACY_REGISTRY_URL {
                config.registry_url = crate::extensions::DEFAULT_REGISTRY_URL.to_string();
                if config.registry_mirror_urls.is_empty() { config.registry_mirror_urls = default_registry_mirror_urls(); }
            }
            if config.update_url.trim() == crate::extensions::LEGACY_UPDATE_URL {
                config.update_url = crate::extensions::DEFAULT_UPDATE_URL.to_string();
                if config.update_mirror_urls.is_empty() { config.update_mirror_urls = default_update_mirror_urls(); }
            }
            config.sources_migrated_v22 = true;
            dirty = true;
        }
        // v39: PiP is retired because it is unusable on the target device; restore the v35
        // overlay ball/panel as the primary cross-app chat. Migrate a previously enabled PiP
        // preference back to phone_overlay_enabled and force PiP off.
        if config.phone_pip_enabled {
            config.phone_overlay_enabled = true;
            config.phone_pip_enabled = false;
            dirty = true;
        }

        // ---- workspaces (v8) ----
        let wf_path = root.join("workspaces.json");
        let had_workspaces_file = wf_path.exists();
        let mut wf: WorkspaceFile = if had_workspaces_file { read_json(&wf_path) } else { WorkspaceFile::default() };
        let mut workspaces_dirty = false;
        let mut workspaces = std::mem::take(&mut wf.workspaces);
        if workspaces.is_empty() {
            workspaces.push(Workspace::new_default(&config.workspace_prompt));
            workspaces_dirty = true;
        } else if let Some(pos) = workspaces.iter().position(|w| w.id == DEFAULT_WORKSPACE_ID) {
            if pos != 0 {
                let w = workspaces.remove(pos);
                workspaces.insert(0, w);
                workspaces_dirty = true;
            }
        } else {
            workspaces.insert(0, Workspace::new_default(&config.workspace_prompt));
            workspaces_dirty = true;
        }
        if had_workspaces_file {
            // After v8 the workspace record is the source of truth for the workspace
            // prompt; keep the legacy config.workspace_prompt as a read-only alias.
            let default_prompt = workspaces
                .iter()
                .find(|w| w.id == DEFAULT_WORKSPACE_ID)
                .map(|w| w.prompt.clone())
                .unwrap_or_default();
            if config.workspace_prompt != default_prompt {
                config.workspace_prompt = default_prompt;
                dirty = true;
            }
        } else if let Some(w) = workspaces.iter_mut().find(|w| w.id == DEFAULT_WORKSPACE_ID) {
            // First v8 open: move the old global workspace_prompt into the default workspace.
            w.prompt = config.workspace_prompt.clone();
            workspaces_dirty = true;
        }
        let mut active_workspace = wf.active_workspace.clone();
        if active_workspace.is_empty() || !workspaces.iter().any(|w| w.id == active_workspace) {
            active_workspace = DEFAULT_WORKSPACE_ID.to_string();
            workspaces_dirty = true;
        }

        // Existing data from before workspaces is assigned to the default workspace;
        // unknown workspace ids are repaired the same way so nothing disappears.
        let valid_ids: HashSet<String> = workspaces.iter().map(|w| w.id.clone()).collect();
        let mut sessions: Vec<Session> = read_json(&root.join("sessions.json"));
        let mut memory: Vec<MemoryItem> = read_json(&root.join("memory.json"));
        let mut todos: Vec<Todo> = read_json(&root.join("todos.json"));
        let mut scheduled_tasks: Vec<ScheduledTask> = read_json(&root.join("scheduled_tasks.json"));
        let mut notifications: Vec<NotificationItem> = read_json(&root.join("notifications.json"));
        let mut sessions_changed = false;
        let mut memory_changed = false;
        let mut todos_changed = false;
        for s in &mut sessions {
            if !valid_ids.contains(&s.workspace_id) { s.workspace_id = DEFAULT_WORKSPACE_ID.to_string(); sessions_changed = true; }
            if crate::store::redact_sensitive_tool_calls(&mut s.messages) { sessions_changed = true; }
        }
        for m in &mut memory {
            if !valid_ids.contains(&m.workspace_id) { m.workspace_id = DEFAULT_WORKSPACE_ID.to_string(); memory_changed = true; }
            if normalize_memory_node(m) { memory_changed = true; }
        }
        if repair_duplicate_active_slots(&mut memory) { memory_changed = true; }
        for item in &mut todos {
            if !valid_ids.contains(&item.workspace_id) { item.workspace_id = DEFAULT_WORKSPACE_ID.to_string(); todos_changed = true; }
        }
        let mut tasks_changed = false;
        for task in &mut scheduled_tasks {
            if !valid_ids.contains(&task.workspace_id) { task.workspace_id = DEFAULT_WORKSPACE_ID.to_string(); tasks_changed = true; }
            if task.last_status.is_empty() { task.last_status = "never".into(); }
        }
        if tasks_changed { write_json(&root.join("scheduled_tasks.json"), &scheduled_tasks)?; }
        let _ = &mut notifications;
        if sessions_changed { write_json(&root.join("sessions.json"), &sessions)?; }
        if memory_changed { write_json(&root.join("memory.json"), &memory)?; }
        if todos_changed { write_json(&root.join("todos.json"), &todos)?; }
        if workspaces_dirty {
            write_json(&wf_path, &WorkspaceFile { active_workspace: active_workspace.clone(), workspaces: workspaces.clone() })?;
        }
        if dirty { write_json(&root.join("config.json"), &config)?; }
        for w in &workspaces {
            let dir = workspace_base_dir(root, &w.id)?;
            fs::create_dir_all(&dir).map_err(|e| format!("create {}: {}", dir.display(), e))?;
        }
        let inner = Inner { config, workspaces, active_workspace, sessions, memory, todos, scheduled_tasks, notifications };
        let (extensions_state, plugin_secrets) = crate::extensions::load_store_extensions(&root)?;
        Ok(Self { root: root.to_path_buf(), workspace, inner: Mutex::new(inner), extensions: Mutex::new(extensions_state), plugin_secrets: Mutex::new(plugin_secrets) })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    // ---- v20 extensions (skills / declarative HTTP plugins) ----
    pub fn ext_snapshot(&self) -> crate::extensions::ExtensionState { self.extensions.lock().unwrap().clone() }
    pub fn save_ext_state(&self, state: &crate::extensions::ExtensionState) -> Result<(), String> {
        let mut normalized = state.clone();
        normalized.format = crate::extensions::EXT_STATE_FORMAT.to_string();
        normalized.version = crate::extensions::EXT_STATE_VERSION;
        crate::extensions::write_extensions_file(&self.root, &normalized)?;
        *self.extensions.lock().unwrap() = normalized;
        Ok(())
    }
    pub fn secrets_snapshot(&self) -> crate::extensions::PluginSecrets { self.plugin_secrets.lock().unwrap().clone() }
    pub fn save_plugin_secrets(&self, secrets: &crate::extensions::PluginSecrets) -> Result<(), String> {
        crate::extensions::write_secrets_file(&self.root, secrets)?;
        *self.plugin_secrets.lock().unwrap() = secrets.clone();
        Ok(())
    }

    pub fn workspace_dir(&self) -> &Path {
        &self.workspace
    }

    // ---- config ----
    pub fn config(&self) -> Config {
        let mut c = self.inner.lock().unwrap().config.clone();
        c.ensure_providers();
        c
    }

    pub fn config_public(&self) -> ConfigPublic {
        let g = self.inner.lock().unwrap();
        let mut c = g.config.clone();
        c.ensure_providers();
        let default_prompt = g
            .workspaces
            .iter()
            .find(|w| w.id == DEFAULT_WORKSPACE_ID)
            .map(|w| w.prompt.clone())
            .unwrap_or_else(|| c.workspace_prompt.clone());
        ConfigPublic {
            base_url: c.base_url.clone(),
            model: c.model.clone(),
            has_key: !c.api_key.is_empty(),
            api_key_masked: mask_key(&c.api_key),
            context_budget: c.context_budget,
            max_tool_rounds: c.max_tool_rounds,
            search_url: c.search_url.clone(),
            approve_network: c.approve_network,
            approval_mode: c.approval_mode.clone(),
            approval_mode_label: crate::approval::mode_label(&c.approval_mode).to_string(),
            phone_control_enabled: c.phone_control_enabled,
            phone_auto_operate: c.phone_auto_operate,
            phone_overlay_enabled: c.phone_overlay_enabled,
            phone_pip_enabled: c.phone_pip_enabled,
            mcp_servers: c.mcp_servers.iter().map(mcp_server_public).collect(),
            tools_enabled: c.tools_enabled,
            auto_memory: c.auto_memory,
            memory_semantic_expand: c.memory_semantic_expand,
        auto_compact: c.auto_compact,
            auto_read_replies: c.auto_read_replies,
            reasoning_effort: c.reasoning_effort.clone(),
            reader_proxy: c.reader_proxy.clone(),
            system_prompt: c.system_prompt.clone(),
            registry_url: c.registry_url.clone(),
            registry_mirror_urls: c.registry_mirror_urls.clone(),
            download_mirror_prefixes: c.download_mirror_prefixes.clone(),
            // Never echo query/fragment tokens embedded in update URLs through API responses/UI.
            update_url: crate::update::sanitize_url_for_display(&c.update_url),
            update_mirror_urls: c.update_mirror_urls.iter().map(|u| crate::update::sanitize_url_for_display(u)).collect(),
            update_mirror_prefixes: c.update_mirror_prefixes.iter().map(|p| crate::update::sanitize_mirror_prefix_for_display(p)).collect(),
            app_version_code: crate::VERSION_CODE,
            app_version_name: crate::VERSION.to_string(),
            timezone: c.timezone.clone(),
            timezone_label: crate::timeutil::timezone_label(&c.timezone).to_string(),
            timezone_offset_minutes: crate::timeutil::offset_minutes(&c.timezone),
            workspace_prompt: default_prompt,
            active_workspace: g.active_workspace.clone(),
            default_system_prompt: crate::agent::DEFAULT_SYSTEM_PROMPT.to_string(),
            providers: c.providers_public(),
            active_provider: c.active_provider.clone(),
        }
    }

    /// v31: raw MCP server configs (includes secrets; only for internal use).
    pub fn mcp_servers(&self) -> Vec<McpServerConfig> {
        self.inner.lock().unwrap().config.mcp_servers.clone()
    }

    /// v31: atomically replace MCP server configs (used by CRUD/refresh/test status).
    pub fn set_mcp_servers(&self, servers: Vec<McpServerConfig>) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap();
        let mut next = g.config.clone();
        next.mcp_servers = servers;
        let cfg_path = self.root.join("config.json");
        let cfg_tmp = cfg_path.with_extension("json.tmp");
        let data = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
        fs::write(&cfg_tmp, &data).map_err(|e| format!("write {}: {}", cfg_tmp.display(), e))?;
        fs::rename(&cfg_tmp, &cfg_path).map_err(|e| format!("rename {}: {}", cfg_path.display(), e))?;
        g.config = next;
        Ok(())
    }

    /// Partial update. An absent or empty api_key keeps the stored key.
    pub fn update_config(&self, patch: &serde_json::Value) -> Result<ConfigPublic, String> {
        {
            let mut g = self.inner.lock().unwrap();
            g.config.ensure_providers();
            let mut next = g.config.clone();
            let mut workspace_prompt_patch: Option<String> = None;
            if let Some(v) = patch.get("base_url").and_then(|v| v.as_str()) {
                if !v.trim().is_empty() {
                    next.base_url = v.trim().trim_end_matches('/').to_string();
                }
            }
            if let Some(v) = patch.get("model").and_then(|v| v.as_str()) {
                if !v.trim().is_empty() {
                    next.model = v.trim().to_string();
                }
            }
            if let Some(v) = patch.get("api_key").and_then(|v| v.as_str()) {
                if !v.is_empty() {
                    next.api_key = v.to_string();
                }
            }
            if let Some(v) = patch.get("clear_api_key").and_then(|v| v.as_bool()) {
                if v {
                    next.api_key.clear();
                }
            }
            // Keep the active provider in sync with legacy /api/config writes.
            let active_pid = next.active_provider.clone();
            let legacy_base = next.base_url.clone();
            let legacy_model = next.model.clone();
            let legacy_key = next.api_key.clone();
            if let Some(p) = next.providers.iter_mut().find(|p| p.id == active_pid) {
                p.base_url = legacy_base;
                p.model = legacy_model;
                p.api_key = legacy_key;
            }
            if let Some(v) = patch.get("context_budget").and_then(|v| v.as_u64()) {
                next.context_budget = (v as usize).clamp(500, 1_000_000);
            }
            if let Some(v) = patch.get("max_tool_rounds").and_then(|v| v.as_u64()) {
                next.max_tool_rounds = (v as usize).clamp(0, 32);
            }
            if let Some(v) = patch.get("reasoning_effort") {
                if v.is_null() {
                    next.reasoning_effort.clear();
                } else if let Some(txt) = v.as_str() {
                    match normalize_effort(txt) {
                        Some(n) => next.reasoning_effort = n,
                        None => {
                            return Err(format!(
                                "reasoning_effort 只能是 / none / low / medium / high，收到：{}",
                                txt
                            ))
                        }
                    }
                }
            }
            if let Some(v) = patch.get("reader_proxy").and_then(|v| v.as_str()) {
                next.reader_proxy = v.trim().to_string();
            }
            if let Some(v) = patch.get("timezone") {
                let tz = if v.is_null() { "".to_string() } else { v.as_str().unwrap_or("").to_string() };
                let tz = if tz.trim().is_empty() { crate::timeutil::DEFAULT_TIMEZONE.to_string() } else { tz };
                match crate::timeutil::normalize_timezone(&tz) {
                    Some(n) => next.timezone = n,
                    None => return Err(format!("不支持的时区：{}（支持 Asia/Shanghai 北京时间、UTC）", tz)),
                }
            }
            if let Some(v) = patch.get("system_prompt") {
                if v.is_null() {
                    next.system_prompt.clear();
                } else if let Some(txt) = v.as_str() {
                    if txt.chars().count() > 8000 {
                        return Err("系统提示词太长（最多 8000 字）".into());
                    }
                    next.system_prompt = txt.to_string();
                }
            }
            if let Some(v) = patch.get("workspace_prompt") {
                if v.is_null() {
                    workspace_prompt_patch = Some(String::new());
                } else if let Some(txt) = v.as_str() {
                    if txt.chars().count() > MAX_WORKSPACE_PROMPT {
                        return Err(format!("工作区提示词太长（最多 {} 字）", MAX_WORKSPACE_PROMPT));
                    }
                    workspace_prompt_patch = Some(txt.to_string());
                }
            }
            if let Some(v) = patch.get("search_url").and_then(|v| v.as_str()) {
                next.search_url = v.trim().to_string();
            }
            for key in ["registry_url", "update_url"] {
                if let Some(v) = patch.get(key).and_then(|v| v.as_str()) {
                    let val = v.trim();
                    if val.chars().count() > 600 { return Err(format!("{} 太长", key)); }
                    if key == "registry_url" { next.registry_url = val.to_string(); }
                    else {
                        if !val.is_empty() && !crate::update::is_placeholder_update_url(val) {
                            crate::update::validate_update_url(val).map_err(|e| format!("update_url 无效：{}", e))?;
                        }
                        next.update_url = val.to_string();
                    }
                }
            }
            for key in ["registry_mirror_urls", "download_mirror_prefixes", "update_mirror_urls", "update_mirror_prefixes"] {
                if let Some(v) = patch.get(key) {
                    if !v.is_array() { return Err(format!("{} 必须是字符串数组", key)); }
                    let mut list: Vec<String> = Vec::new();
                    for item in v.as_array().unwrap_or(&Vec::new()) {
                        if let Some(s) = item.as_str() {
                            let s = s.trim();
                            if !s.is_empty() && s.chars().count() <= 400 && !s.chars().any(|c| c.is_control()) && !list.iter().any(|x| x == s) { list.push(s.to_string()); }
                        }
                        if list.len() >= 8 { break; }
                    }
                    if key == "update_mirror_urls" {
                        for s in &list { crate::update::validate_update_url(s).map_err(|e| format!("update_mirror_urls 无效：{}", e))?; }
                    }
                    if key == "update_mirror_prefixes" {
                        for s in &list { crate::update::validate_mirror_prefix(s).map_err(|e| format!("update_mirror_prefixes 无效：{}", e))?; }
                    }
                    if key == "registry_mirror_urls" { next.registry_mirror_urls = list; }
                    else if key == "download_mirror_prefixes" { next.download_mirror_prefixes = list; }
                    else if key == "update_mirror_urls" { next.update_mirror_urls = list; }
                    else { next.update_mirror_prefixes = list; }
                }
            }
            if let Some(v) = patch.get("approve_network").and_then(|v| v.as_bool()) {
                next.approve_network = v;
            }
            if let Some(v) = patch.get("approval_mode") {
                let raw = v.as_str().ok_or_else(|| "approval_mode 必须是 cautious / auto / full".to_string())?;
                let next_mode = crate::approval::normalize_mode(raw).ok_or_else(|| format!("未知权限模式：{}（可选 cautious/auto/full）", raw))?;
                if next_mode == "full" && next.approval_mode != "full" && patch.get("confirm_full").and_then(|x| x.as_bool()) != Some(true) {
                    return Err("切换到完全权限（full）需要二次确认：请同时传 confirm_full=true（界面会弹红色警告确认）".into());
                }
                next.approval_mode = next_mode;
                // v30 fix: leaving full / setting a non-full mode clears the dangerous
                // phone auto-operate switch server-side even if not named in the patch.
                if next.approval_mode != "full" { next.phone_auto_operate = false; }
            }
            if let Some(v) = patch.get("phone_control_enabled") {
                let b = v.as_bool().ok_or_else(|| "phone_control_enabled 必须是布尔值".to_string())?;
                if b && !next.phone_control_enabled && patch.get("confirm_phone_control").and_then(|x| x.as_bool()) != Some(true) {
                    return Err("开启手机操控需要二次确认：模型将能看到手机屏幕内容并模拟操作，屏幕内容会发给当前云端模型 Provider；请同时传 confirm_phone_control=true".into());
                }
                if !b { next.phone_auto_operate = false; }
                next.phone_control_enabled = b;
            }
            if let Some(v) = patch.get("phone_pip_enabled") {
                let b = v.as_bool().ok_or_else(|| "phone_pip_enabled 必须是布尔值".to_string())?;
                // v39: PiP retired; old clients enabling PiP migrate to the overlay ball/panel.
                next.phone_pip_enabled = false;
                if b { next.phone_overlay_enabled = true; }
            }
            if let Some(v) = patch.get("phone_overlay_enabled") {
                let b = v.as_bool().ok_or_else(|| "phone_overlay_enabled 必须是布尔值".to_string())?;
                // v39: restore the v35-compatible floating ball/panel switch; PiP stays off.
                next.phone_overlay_enabled = b;
                next.phone_pip_enabled = false;
            }
            if let Some(v) = patch.get("phone_auto_operate") {
                let b = v.as_bool().ok_or_else(|| "phone_auto_operate 必须是布尔值".to_string())?;
                if b {
                    if !next.phone_control_enabled {
                        return Err("请先开启手机操控总开关，再打开「允许自动操作屏幕（高风险）」".into());
                    }
                    if next.approval_mode != "full" {
                        return Err("「允许自动操作屏幕（高风险）」仅在完全权限（full）模式下可开启".into());
                    }
                    if patch.get("confirm_phone_auto").and_then(|x| x.as_bool()) != Some(true) {
                        return Err("开启「允许自动操作屏幕（高风险）」需要二次确认：请同时传 confirm_phone_auto=true".into());
                    }
                }
                next.phone_auto_operate = b;
            }
            // Final invariant: non-full modes never keep the dangerous switch armed.
            if next.approval_mode != "full" { next.phone_auto_operate = false; }
            if let Some(v) = patch.get("tools_enabled").and_then(|v| v.as_bool()) {
                next.tools_enabled = v;
            }
            if let Some(v) = patch.get("auto_memory").and_then(|v| v.as_bool()) {
                next.auto_memory = v;
            }
            if let Some(v) = patch.get("memory_semantic_expand").and_then(|v| v.as_bool()) {
                next.memory_semantic_expand = v;
            }
            if let Some(v) = patch.get("auto_compact").and_then(|v| v.as_bool()) {
                next.auto_compact = v;
            }
            if let Some(v) = patch.get("auto_read_replies").and_then(|v| v.as_bool()) {
                next.auto_read_replies = v;
            }
            let mut next_workspaces: Option<Vec<Workspace>> = None;
            if let Some(p) = workspace_prompt_patch {
                let mut ws_list = g.workspaces.clone();
                if let Some(w) = ws_list.iter_mut().find(|w| w.id == DEFAULT_WORKSPACE_ID) {
                    w.prompt = p.clone();
                    w.updated_at = now_ts();
                }
                // Keep the legacy config alias in sync with the default workspace.
                next.workspace_prompt = p;
                next_workspaces = Some(ws_list);
            }
            // Serialize and write both files before committing to memory. Any
            // validation error above has already returned without touching g/disk.
            let cfg_path = self.root.join("config.json");
            let cfg_tmp = cfg_path.with_extension("json.tmp");
            let cfg_data = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
            fs::write(&cfg_tmp, &cfg_data).map_err(|e| format!("write {}: {}", cfg_tmp.display(), e))?;
            let mut ws_tmp_path: Option<PathBuf> = None;
            if let Some(ws_list) = &next_workspaces {
                let ws_path = self.root.join("workspaces.json");
                let ws_tmp = ws_path.with_extension("json.tmp");
                let ws_data = serde_json::to_vec_pretty(&WorkspaceFile { active_workspace: g.active_workspace.clone(), workspaces: ws_list.clone() }).map_err(|e| e.to_string())?;
                fs::write(&ws_tmp, &ws_data).map_err(|e| format!("write {}: {}", ws_tmp.display(), e))?;
                ws_tmp_path = Some(ws_tmp);
            }
            fs::rename(&cfg_tmp, &cfg_path).map_err(|e| format!("rename {}: {}", cfg_path.display(), e))?;
            if let Some(ws_tmp) = ws_tmp_path {
                let ws_path = self.root.join("workspaces.json");
                if let Err(e) = fs::rename(&ws_tmp, &ws_path) {
                    return Err(format!("rename {}: {}", ws_path.display(), e));
                }
            }
            g.config = next;
            if let Some(ws_list) = next_workspaces {
                g.workspaces = ws_list;
            }
        }
        Ok(self.config_public())
    }

    // ---- providers (v10) ----
    pub fn provider(&self, id: &str) -> Option<Provider> {
        self.inner.lock().unwrap().config.providers.iter().find(|p| p.id == id).cloned()
    }
    pub fn active_provider_id(&self) -> String {
        let g = self.inner.lock().unwrap();
        let mut c = g.config.clone();
        c.ensure_providers();
        c.active_provider
    }
    pub fn providers_public(&self) -> Vec<ProviderPublic> {
        let g = self.inner.lock().unwrap();
        let mut c = g.config.clone();
        c.ensure_providers();
        c.providers_public()
    }
    fn persist_config(&self, cfg: &Config) -> Result<(), String> {
        write_json(&self.root.join("config.json"), cfg)
    }
    /// Create a non-active provider. Name must be non-empty and unique (case-insensitive).
    pub fn create_provider(&self, name: &str, base_url: &str, model: &str, api_key: &str) -> Result<ProviderPublic, String> {
        let name = normalize_provider_name(name)?;
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        let model = model.trim().to_string();
        let mut g = self.inner.lock().unwrap();
        g.config.ensure_providers();
        let key = name.to_lowercase();
        if g.config.providers.iter().any(|p| p.name.trim().to_lowercase() == key) {
            return Err("已有同名 Provider".into());
        }
        let id = loop {
            let candidate = new_id("p");
            if !g.config.providers.iter().any(|p| p.id == candidate) { break candidate; }
        };
        let pid = id.clone();
        let p = Provider { id, name, base_url, api_key: api_key.to_string(), model };
        let mut next = g.config.clone();
        next.providers.push(p);
        next.ensure_providers();
        self.persist_config(&next)?;
        g.config = next;
        let created = g.config.providers.iter().find(|x| x.id == pid).cloned().ok_or("创建 Provider 后未找到记录")?;
        Ok(g.config.provider_public(&created))
    }
    /// Partial update. Omitted or blank string fields keep their stored value;
    /// `activate: true` (or `active: true`) switches to this provider. `clear_api_key` clears it.
    pub fn update_provider(&self, id: &str, patch: &serde_json::Value) -> Result<ProviderPublic, String> {
        let mut g = self.inner.lock().unwrap();
        g.config.ensure_providers();
        let idx = match g.config.providers.iter().position(|p| p.id == id) {
            Some(i) => i,
            None => return Err(format!("Provider 不存在：{}", id)),
        };
        let mut next = g.config.clone();
        let mut changed = false;
        if let Some(v) = patch.get("name") {
            match v {
                Value::Null => {}
                Value::String(s) => {
                    if !s.trim().is_empty() {
                        let name = normalize_provider_name(s)?;
                        let key = name.to_lowercase();
                        if next.providers.iter().enumerate().any(|(i, p)| i != idx && p.name.trim().to_lowercase() == key) {
                            return Err("已有同名 Provider".into());
                        }
                        if next.providers[idx].name != name { next.providers[idx].name = name; changed = true; }
                    }
                }
                _ => return Err("name 必须是字符串".into()),
            }
        }
        if let Some(v) = patch.get("base_url") {
            match v {
                Value::Null => {}
                Value::String(s) => {
                    let b = s.trim().trim_end_matches('/').to_string();
                    if !b.is_empty() && next.providers[idx].base_url != b { next.providers[idx].base_url = b; changed = true; }
                }
                _ => return Err("base_url 必须是字符串".into()),
            }
        }
        if let Some(v) = patch.get("model") {
            match v {
                Value::Null => {}
                Value::String(s) => {
                    let m = s.trim().to_string();
                    if !m.is_empty() && next.providers[idx].model != m { next.providers[idx].model = m; changed = true; }
                }
                _ => return Err("model 必须是字符串".into()),
            }
        }
        if let Some(v) = patch.get("api_key") {
            match v {
                Value::Null => {}
                Value::String(s) => {
                    if !s.is_empty() && next.providers[idx].api_key != *s { next.providers[idx].api_key = s.clone(); changed = true; }
                }
                _ => return Err("api_key 必须是字符串".into()),
            }
        }
        if patch.get("clear_api_key").and_then(|v| v.as_bool()) == Some(true) && !next.providers[idx].api_key.is_empty() {
            next.providers[idx].api_key.clear();
            changed = true;
        }
        let set_active = patch.get("activate").and_then(|v| v.as_bool()) == Some(true)
            || patch.get("active").and_then(|v| v.as_bool()) == Some(true);
        if set_active && next.active_provider != id { next.active_provider = id.to_string(); changed = true; }
        if changed {
            next.ensure_providers();
            self.persist_config(&next)?;
            g.config = next;
        } else {
            g.config.ensure_providers();
        }
        let p = g.config.providers.iter().find(|p| p.id == id).unwrap();
        Ok(g.config.provider_public(p))
    }
    pub fn activate_provider(&self, id: &str) -> Result<ProviderPublic, String> {
        let mut g = self.inner.lock().unwrap();
        g.config.ensure_providers();
        if !g.config.providers.iter().any(|p| p.id == id) {
            return Err(format!("Provider 不存在：{}", id));
        }
        let mut next = g.config.clone();
        if next.active_provider != id {
            next.active_provider = id.to_string();
            next.ensure_providers();
            self.persist_config(&next)?;
            g.config = next;
        }
        let p = g.config.providers.iter().find(|p| p.id == id).unwrap();
        Ok(g.config.provider_public(p))
    }
    /// Delete one provider. The last one is protected; deleting the active provider
    /// activates the first remaining provider and syncs legacy fields. Returns the new active id.
    pub fn delete_provider(&self, id: &str) -> Result<String, String> {
        let mut g = self.inner.lock().unwrap();
        g.config.ensure_providers();
        if g.config.providers.len() <= 1 {
            return Err("至少保留一个 Provider，最后一个不能删除".into());
        }
        let idx = match g.config.providers.iter().position(|p| p.id == id) {
            Some(i) => i,
            None => return Err(format!("Provider 不存在：{}", id)),
        };
        let mut next = g.config.clone();
        next.providers.remove(idx);
        if next.active_provider == id {
            next.active_provider = next.providers[0].id.clone();
        }
        next.ensure_providers();
        self.persist_config(&next)?;
        g.config = next;
        let active = g.config.active_provider.clone();
        Ok(active)
    }

    // ---- workspaces (v8) ----
    fn persist_workspaces(&self, g: &Inner) -> Result<(), String> {
        write_json(&self.root.join("workspaces.json"), &WorkspaceFile { active_workspace: g.active_workspace.clone(), workspaces: g.workspaces.clone() })
    }
    fn public_for(&self, g: &Inner, w: &Workspace) -> WorkspacePublic {
        let file_count = workspace_base_dir(&self.root, &w.id).map(|p| count_files_rec(&p)).unwrap_or(0);
        WorkspacePublic {
            id: w.id.clone(),
            name: w.name.clone(),
            prompt: w.prompt.clone(),
            created_at: w.created_at,
            updated_at: w.updated_at,
            is_default: w.id == DEFAULT_WORKSPACE_ID,
            session_count: g.sessions.iter().filter(|s| s.workspace_id == w.id).count(),
            archived_session_count: g.sessions.iter().filter(|s| s.workspace_id == w.id && s.archived).count(),
            memory_count: g.memory.iter().filter(|m| m.workspace_id == w.id && m.status == "active").count(),
            todo_count: g.todos.iter().filter(|x| x.workspace_id == w.id).count(),
            file_count,
        }
    }
    pub fn active_workspace_id(&self) -> String {
        self.inner.lock().unwrap().active_workspace.clone()
    }
    /// Listed in stable order with the default workspace first.
    pub fn workspaces(&self) -> Vec<Workspace> {
        self.inner.lock().unwrap().workspaces.clone()
    }
    pub fn workspace(&self, id: &str) -> Option<Workspace> {
        self.inner.lock().unwrap().workspaces.iter().find(|w| w.id == id).cloned()
    }
    pub fn active_workspace(&self) -> Workspace {
        let g = self.inner.lock().unwrap();
        g.workspaces.iter().find(|w| w.id == g.active_workspace).cloned().unwrap_or_else(|| Workspace::new_default(""))
    }
    pub fn workspaces_public(&self) -> Vec<WorkspacePublic> {
        let g = self.inner.lock().unwrap();
        g.workspaces.iter().map(|w| self.public_for(&g, w)).collect()
    }
    pub fn workspace_public(&self, id: &str) -> Option<WorkspacePublic> {
        let g = self.inner.lock().unwrap();
        g.workspaces.iter().find(|w| w.id == id).map(|w| self.public_for(&g, w))
    }
    pub fn create_workspace(&self, name: &str, prompt: &str) -> Result<WorkspacePublic, String> {
        let name = normalize_workspace_name(name)?;
        validate_workspace_prompt(prompt)?;
        let mut g = self.inner.lock().unwrap();
        let key = name.to_lowercase();
        if g.workspaces.iter().any(|w| w.name.trim().to_lowercase() == key) {
            return Err("已有同名工作区".into());
        }
        let id = loop {
            let candidate = new_id("w");
            if !g.workspaces.iter().any(|w| w.id == candidate) { break candidate; }
        };
        let dir = workspace_base_dir(&self.root, &id)?;
        fs::create_dir_all(&dir).map_err(|e| format!("create {}: {}", dir.display(), e))?;
        let now = now_ts();
        let w = Workspace { id, name, prompt: prompt.to_string(), created_at: now, updated_at: now };
        let created = self.public_for(&g, &w);
        g.workspaces.push(w);
        if let Err(e) = self.persist_workspaces(&g) { g.workspaces.pop(); return Err(e); }
        Ok(created)
    }
    pub fn update_workspace(&self, id: &str, name: Option<&str>, prompt: Option<Option<&str>>) -> Result<WorkspacePublic, String> {
        let mut g = self.inner.lock().unwrap();
        let idx = match g.workspaces.iter().position(|w| w.id == id) { Some(i) => i, None => return Err(format!("工作区不存在：{}", id)) };
        let new_name = match name {
            Some(raw) => {
                let n = normalize_workspace_name(raw)?;
                let key = n.to_lowercase();
                if g.workspaces.iter().enumerate().any(|(i, w)| i != idx && w.name.trim().to_lowercase() == key) {
                    return Err("已有同名工作区".into());
                }
                Some(n)
            }
            None => None,
        };
        let new_prompt = match prompt {
            Some(Some(raw)) => { validate_workspace_prompt(raw)?; Some(raw.to_string()) }
            Some(None) => Some(String::new()),
            None => None,
        };
        let mut changed = false;
        if let Some(n) = new_name { g.workspaces[idx].name = n; changed = true; }
        if let Some(pr) = new_prompt { g.workspaces[idx].prompt = pr; changed = true; }
        if changed { g.workspaces[idx].updated_at = now_ts(); }
        let is_default = g.workspaces[idx].id == DEFAULT_WORKSPACE_ID;
        let out = self.public_for(&g, &g.workspaces[idx]);
        let prompt_alias = g.workspaces[idx].prompt.clone();
        if is_default { g.config.workspace_prompt = prompt_alias; }
        if changed {
            self.persist_workspaces(&g)?;
            if is_default { write_json(&self.root.join("config.json"), &g.config)?; }
        }
        Ok(out)
    }
    pub fn activate_workspace(&self, id: &str) -> Result<WorkspacePublic, String> {
        let mut g = self.inner.lock().unwrap();
        let w = match g.workspaces.iter().find(|w| w.id == id) { Some(w) => w.clone(), None => return Err(format!("工作区不存在：{}", id)) };
        if g.active_workspace != id {
            g.active_workspace = id.to_string();
            self.persist_workspaces(&g)?;
        }
        Ok(self.public_for(&g, &w))
    }
    pub fn delete_workspace(&self, id: &str, confirm: bool) -> Result<WorkspaceDeleteSummary, String> {
        if id == DEFAULT_WORKSPACE_ID { return Err("默认工作区不能删除".into()); }
        if !confirm { return Err("删除工作区需要确认（请传 confirm=1）".into()); }
        let mut g = self.inner.lock().unwrap();
        if g.workspaces.len() <= 1 { return Err("最后一个工作区不能删除".into()); }
        let idx = match g.workspaces.iter().position(|w| w.id == id) { Some(i) => i, None => return Err(format!("工作区不存在：{}", id)) };
        let dir = self.root.join("workspaces").join(id);
        let files_dir = dir.join("files");
        let removed_files = count_files_rec(&files_dir);
        if dir.exists() { fs::remove_dir_all(&dir).map_err(|e| format!("删除工作区文件失败：{}", e))?; }
        let before_sessions = g.sessions.len();
        g.sessions.retain(|s| s.workspace_id != id);
        let before_memory = g.memory.len();
        g.memory.retain(|m| m.workspace_id != id);
        let before_todos = g.todos.len();
        g.todos.retain(|x| x.workspace_id != id);
        let removed_sessions = before_sessions - g.sessions.len();
        let removed_memory = before_memory - g.memory.len();
        let removed_todos = before_todos - g.todos.len();
        g.workspaces.remove(idx);
        if g.active_workspace == id { g.active_workspace = DEFAULT_WORKSPACE_ID.to_string(); }
        let active = g.active_workspace.clone();
        self.persist_workspaces(&g)?;
        if removed_sessions > 0 { write_json(&self.root.join("sessions.json"), &g.sessions)?; }
        if removed_memory > 0 { write_json(&self.root.join("memory.json"), &g.memory)?; }
        if removed_todos > 0 { write_json(&self.root.join("todos.json"), &g.todos)?; }
        Ok(WorkspaceDeleteSummary { id: id.to_string(), removed_sessions, removed_memory, removed_todos, removed_files, active_workspace: active })
    }

    // ---- sessions ----
    fn sort_sessions(v: &mut Vec<Session>) {
        v.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.updated_at.cmp(&a.updated_at)));
    }
    pub fn sessions_all(&self) -> Vec<Session> {
        let mut v = self.inner.lock().unwrap().sessions.clone();
        Self::sort_sessions(&mut v);
        v
    }
    /// Sessions in one workspace. The archived flag filters the view:
    /// false = only active, true = only archived, None = everything.
    pub fn sessions_filtered_in(&self, workspace_id: &str, archived: Option<bool>) -> Vec<Session> {
        let mut v: Vec<Session> = self
            .inner.lock().unwrap().sessions.iter()
            .filter(|s| s.workspace_id == workspace_id)
            .filter(|s| match archived { Some(want) => s.archived == want, None => true })
            .cloned().collect();
        Self::sort_sessions(&mut v);
        v
    }
    pub fn sessions_filtered(&self, archived: Option<bool>) -> Vec<Session> {
        let ws = self.active_workspace_id();
        self.sessions_filtered_in(&ws, archived)
    }
    pub fn sessions(&self) -> Vec<Session> { self.sessions_all() }
    pub fn session(&self, id: &str) -> Option<Session> {
        self.inner.lock().unwrap().sessions.iter().find(|s| s.id == id).cloned()
    }
    pub fn new_session(&self, title: &str) -> Result<Session, String> {
        let ws = self.active_workspace_id();
        self.new_session_in(&ws, title)
    }
    pub fn new_session_in(&self, workspace_id: &str, title: &str) -> Result<Session, String> {
        let s = Session {
            id: new_id("s"),
            workspace_id: workspace_id.to_string(),
            title: if title.trim().is_empty() { "新会话".to_string() } else { title.trim().to_string() },
            created_at: now_ts(), updated_at: now_ts(), messages: Vec::new(), pinned: false, archived: false, prompt: None,
            summary: String::new(), summary_upto: 0, summary_updated_at: None,
        };
        let mut g = self.inner.lock().unwrap();
        if !g.workspaces.iter().any(|w| w.id == workspace_id) { return Err(format!("工作区不存在：{}", workspace_id)); }
        g.sessions.push(s.clone());
        self.persist_sessions(&g)?;
        Ok(s)
    }
    /// Rename a session by id. An empty title is refused; a long one is truncated.
    pub fn rename_session(&self, id: &str, title: &str) -> Result<String, String> {
        let t = title.trim();
        if t.is_empty() { return Err("标题不能为空".into()); }
        let t: String = t.chars().take(60).collect();
        let mut g = self.inner.lock().unwrap();
        let idx = match g.sessions.iter().position(|s| s.id == id) { Some(i) => i, None => return Err(format!("session {} not found", id)) };
        g.sessions[idx].title = t.clone();
        g.sessions[idx].updated_at = now_ts();
        self.persist_sessions(&g)?;
        Ok(t)
    }
    pub fn update_session(&self, id: &str, title: Option<&str>, pinned: Option<bool>, archived: Option<bool>, prompt: Option<Option<String>>) -> Result<Session, String> {
        let ws = self.active_workspace_id();
        self.update_session_in(&ws, id, title, pinned, archived, prompt)
    }
    /// Update a session only when it belongs to the expected workspace.
    pub fn update_session_in(&self, workspace_id: &str, id: &str, title: Option<&str>, pinned: Option<bool>, archived: Option<bool>, prompt: Option<Option<String>>) -> Result<Session, String> {
        let mut g = self.inner.lock().unwrap();
        let idx = match g.sessions.iter().position(|s| s.id == id && s.workspace_id == workspace_id) { Some(i) => i, None => return Err(format!("session {} not found", id)) };
        if let Some(t) = title {
            let t = t.trim();
            if t.is_empty() { return Err("标题不能为空".into()); }
            g.sessions[idx].title = t.chars().take(60).collect();
        }
        if let Some(p) = pinned { g.sessions[idx].pinned = p; }
        if let Some(a) = archived { g.sessions[idx].archived = a; }
        if let Some(pr) = prompt {
            let cleaned = pr.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
            g.sessions[idx].prompt = cleaned;
        }
        g.sessions[idx].updated_at = now_ts();
        let out = g.sessions[idx].clone();
        self.persist_sessions(&g)?;
        Ok(out)
    }
    pub fn delete_session(&self, id: &str) -> Result<bool, String> {
        let ws = self.active_workspace_id();
        self.delete_session_in(&ws, id)
    }
    pub fn delete_session_in(&self, workspace_id: &str, id: &str) -> Result<bool, String> {
        let mut g = self.inner.lock().unwrap();
        let before = g.sessions.len();
        g.sessions.retain(|s| !(s.id == id && s.workspace_id == workspace_id));
        let removed = g.sessions.len() != before;
        if removed { self.persist_sessions(&g)?; }
        Ok(removed)
    }
    pub fn append_message(&self, session_id: &str, msg: Message) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap();
        let idx = match g.sessions.iter().position(|s| s.id == session_id) { Some(i) => i, None => return Err(format!("session {} not found", session_id)) };
        if msg.role == "user" && g.sessions[idx].title == "新会话" {
            g.sessions[idx].title = msg.content.chars().take(24).collect();
        }
        g.sessions[idx].messages.push(msg);
        g.sessions[idx].updated_at = now_ts();
        self.persist_sessions(&g)
    }
    /// v18: atomically install a rolling summary if the session has not moved its boundary
    /// since the caller read it. Original messages are never modified or removed.
    pub fn set_session_summary(&self, session_id: &str, expected_upto: usize, summary: &str, new_upto: usize) -> Result<Session, String> {
        let summary = summary.trim();
        if summary.is_empty() { return Err("摘要不能为空".into()); }
        let mut g = self.inner.lock().unwrap();
        let idx = match g.sessions.iter().position(|s| s.id == session_id) { Some(i) => i, None => return Err(format!("session {} not found", session_id)) };
        let s = &mut g.sessions[idx];
        if s.summary_upto != expected_upto {
            return Err("会话摘要边界已变化，请重试".into());
        }
        if new_upto <= s.summary_upto || new_upto > s.messages.len() {
            return Err("摘要覆盖范围无效或没有推进".into());
        }
        s.summary = crate::tools::truncate_chars(summary, 4000);
        s.summary_upto = new_upto;
        s.summary_updated_at = Some(now_ts());
        s.updated_at = now_ts();
        let out = s.clone();
        self.persist_sessions(&g)?;
        Ok(out)
    }
    fn persist_sessions(&self, g: &Inner) -> Result<(), String> {
        write_json(&self.root.join("sessions.json"), &g.sessions)
    }

    // ---- memory ----
    pub fn memory_all(&self) -> Vec<MemoryNode> { self.inner.lock().unwrap().memory.clone() }
    pub fn memory_list_in(&self, workspace_id: &str) -> Vec<MemoryNode> {
        self.inner.lock().unwrap().memory.iter().filter(|m| m.workspace_id == workspace_id).cloned().collect()
    }
    pub fn memory_list(&self) -> Vec<MemoryNode> {
        let ws = self.active_workspace_id();
        self.memory_list_in(&ws)
    }
    pub fn memory_active_in(&self, workspace_id: &str) -> Vec<MemoryNode> {
        self.inner.lock().unwrap().memory.iter().filter(|m| m.workspace_id == workspace_id && m.status == "active").cloned().collect()
    }
    pub fn memory_get_in(&self, workspace_id: &str, id: &str) -> Option<MemoryNode> {
        self.inner.lock().unwrap().memory.iter().find(|m| m.workspace_id == workspace_id && m.id == id).cloned()
    }
    /// Legacy helper: add a flat note as a manual v15 node (preserves the old `.text` view).
    pub fn memory_save(&self, text: &str) -> Result<MemoryNode, String> {
        let ws = self.active_workspace_id();
        self.memory_save_in(&ws, text)
    }
    pub fn memory_save_in(&self, workspace_id: &str, text: &str) -> Result<MemoryNode, String> {
        let text = text.trim();
        if text.is_empty() { return Err("memory text is empty".into()); }
        if text.chars().count() > 2000 { return Err("memory text too long (max 2000 chars)".into()); }
        let now = now_ts();
        let draft = MemoryDraft { kind: "note".into(), topic: "未分类".into(), summary: String::new(), detail: text.to_string(), slot: None, quote: text.to_string(), keywords: Vec::new(), resolution: None };
        let source = MemorySource { origin: "manual".into(), label: "手动".into(), quote: text.to_string(), created_at: now, ..Default::default() };
        Ok(self.memory_apply_in(workspace_id, draft, source, false)?.node)
    }

    /// Create a node. With `merge=true`, an active node with the same slot or the same
    /// topic plus a very similar summary is either deduplicated or marked superseded.
    pub fn memory_apply_in(&self, workspace_id: &str, draft: MemoryDraft, source: MemorySource, merge: bool) -> Result<MemoryWriteOutcome, String> {
        if !self.inner.lock().unwrap().workspaces.iter().any(|w| w.id == workspace_id) {
            return Err(format!("工作区不存在：{}", workspace_id));
        }
        let now = now_ts();
        let d = normalize_memory_draft(draft)?;
        let mut src = source;
        if src.quote.trim().is_empty() { src.quote = d.quote.clone(); }
        normalize_memory_source(&mut src, now);
        let mut g = self.inner.lock().unwrap();
        let mut replace_indices: Vec<usize> = Vec::new();
        let mut duplicate_idx: Option<usize> = None;
        // v19: every workspace + normalized slot may have at most one active current node.
        let slot_active_all: Vec<usize> = if let Some(slot) = normalized_optional(d.slot.as_deref()) {
            g.memory.iter().enumerate()
                .filter(|(_, m)| m.workspace_id == workspace_id && m.status == "active" && normalized_optional(m.slot.as_deref()).as_deref() == Some(slot.as_str()))
                .map(|(i, _)| i).collect()
        } else { Vec::new() };
        if merge {
            let active: Vec<usize> = g.memory.iter().enumerate()
                .filter(|(_, m)| m.workspace_id == workspace_id && m.status == "active")
                .map(|(i, _)| i).collect();
            if let Some(slot) = normalized_optional(d.slot.as_deref()) {
                let matches: Vec<usize> = active.iter().copied()
                    .filter(|&i| normalized_optional(g.memory[i].slot.as_deref()).as_deref() == Some(slot.as_str()))
                    .collect();
                if !matches.is_empty() {
                    if matches.iter().all(|&i| memory_is_duplicate(&g.memory[i], &d)) {
                        duplicate_idx = Some(matches[0]);
                    } else {
                        replace_indices = matches;
                    }
                }
            }
            if duplicate_idx.is_none() && replace_indices.is_empty() {
                let mut best: Option<(usize, f64)> = None;
                for i in active {
                    if normalize_memory_key(&g.memory[i].topic) != normalize_memory_key(&d.topic) { continue; }
                    // v16: two explicit but different slots are distinct facts; do not supersede
                    // merely because their summaries share a template (e.g. 美式咖啡 vs 乌龙茶).
                    if normalized_optional(d.slot.as_deref()).is_some() && normalized_optional(g.memory[i].slot.as_deref()).is_some()
                        && normalized_optional(d.slot.as_deref()) != normalized_optional(g.memory[i].slot.as_deref()) { continue; }
                    let sim = memory_summary_similarity(&g.memory[i].summary, &d.summary);
                    if sim >= 0.62 {
                        if best.map(|(_, s)| sim > s).unwrap_or(true) { best = Some((i, sim)); }
                    }
                }
                if let Some((i, _)) = best {
                    if memory_is_duplicate(&g.memory[i], &d) { duplicate_idx = Some(i); }
                    else { replace_indices.push(i); }
                }
            }
        }
        if let Some(i) = duplicate_idx {
            // v19: if legacy data left more active nodes in this slot, fold them into the kept node.
            let keep_id = g.memory[i].id.clone();
            let mut folded: Vec<String> = Vec::new();
            for &j in &slot_active_all {
                if j == i { continue; }
                let old = &mut g.memory[j];
                if old.status != "active" { continue; }
                folded.push(old.id.clone());
                old.status = "superseded".into();
                old.superseded_by = Some(keep_id.clone());
                old.updated_at = now;
            }
            let node = &mut g.memory[i];
            node.updated_at = now;
            for old_id in folded { if !node.supersedes.contains(&old_id) { node.supersedes.push(old_id); } }
            if node.slot.is_none() && d.slot.is_some() { node.slot = d.slot.clone(); }
            if !d.keywords.is_empty() { node.keywords = d.keywords.clone(); }
            if let Some(res) = &d.resolution {
                if res == "resolved" {
                    if node.resolution != "resolved" { node.resolution = "resolved".into(); node.resolved_at = Some(now); }
                } else { node.resolution = "open".into(); node.resolved_at = None; }
            }
            let out = MemoryWriteOutcome { node: node.clone(), action: "duplicate".into() };
            write_json(&self.root.join("memory.json"), &g.memory)?;
            return Ok(out);
        }
        // v19: new/replacing writes also supersede any other active nodes in the same normalized slot.
        for &i in &slot_active_all { if !replace_indices.contains(&i) { replace_indices.push(i); } }
        let id = new_id("m");
        for &i in &replace_indices {
            let old = &mut g.memory[i];
            old.status = "superseded".into();
            old.superseded_by = Some(id.clone());
            old.updated_at = now;
        }
        let supersedes: Vec<String> = replace_indices.iter().map(|&i| g.memory[i].id.clone()).collect();
        let resolution = d.resolution.clone().unwrap_or_else(|| "open".into());
        let resolved_at = if resolution == "resolved" { Some(now) } else { None };
        let node = MemoryNode {
            id: id.clone(), workspace_id: workspace_id.to_string(),
            kind: d.kind.clone(), topic: d.topic.clone(), summary: d.summary.clone(),
            detail: d.detail.clone(), text: d.detail.clone(), source: src,
            created_at: now, updated_at: now, status: "active".into(),
            resolution, resolved_at,
            supersedes, superseded_by: None, slot: d.slot.clone(), keywords: d.keywords.clone(),
        };
        let action = if node.supersedes.is_empty() { "created" } else { "superseded" };
        g.memory.push(node.clone());
        write_json(&self.root.join("memory.json"), &g.memory)?;
        Ok(MemoryWriteOutcome { node, action: action.into() })
    }

    /// v19 manual/API edit. Metadata/status-only changes (resolution/resolved, resolved_at,
    /// keywords, quote) update the current active node in place and preserve its id.
    /// Changing kind/topic/summary/detail/slot creates a new active version superseding
    /// the old one (old version remains as history). A new version also supersedes any
    /// other active nodes sharing the same normalized slot, keeping one active per slot.
    /// `action` stays "updated" for both paths; callers distinguish by node.id == input id.
    pub fn memory_update_in(&self, workspace_id: &str, id: &str, patch: &serde_json::Value, source_override: Option<MemorySource>) -> Result<MemoryWriteOutcome, String> {
        let mut g = self.inner.lock().unwrap();
        let idx = match g.memory.iter().position(|m| m.workspace_id == workspace_id && m.id == id) {
            Some(i) => i, None => return Err(format!("memory {} not found", id)),
        };
        if g.memory[idx].status != "active" { return Err("只能编辑当前 active 的记忆版本；旧版本请查看历史".into()); }
        let old = g.memory[idx].clone();
        let mut d = MemoryDraft { kind: old.kind.clone(), topic: old.topic.clone(), summary: old.summary.clone(), detail: old.detail.clone(), slot: old.slot.clone(), quote: old.source.quote.clone(), keywords: old.keywords.clone(), resolution: Some(old.resolution.clone()) };
        if let Some(v) = patch.get("kind").and_then(|x| x.as_str()) { d.kind = v.to_string(); }
        if let Some(v) = patch.get("topic").and_then(|x| x.as_str()) { d.topic = v.to_string(); }
        if let Some(v) = patch.get("summary").and_then(|x| x.as_str()) { d.summary = v.to_string(); }
        if let Some(v) = patch.get("detail").and_then(|x| x.as_str()) { d.detail = v.to_string(); }
        if patch.get("detail").and_then(|x| x.as_str()).is_none() {
            if let Some(v) = patch.get("text").and_then(|x| x.as_str()) { d.detail = v.to_string(); if patch.get("summary").is_none() { d.summary = String::new(); } }
        }
        if let Some(v) = patch.get("slot") { d.slot = if v.is_null() { None } else { v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) }; }
        else if let Some(v) = patch.get("key") { d.slot = if v.is_null() { None } else { v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) }; }
        if let Some(v) = patch.get("quote").and_then(|x| x.as_str()) { d.quote = v.to_string(); }
        if let Some(v) = patch.get("keywords") { d.keywords = keywords_from_value(v); }
        if let Some(res) = resolution_from_patch(patch.get("resolution"), patch.get("resolved")) { d.resolution = Some(res); }
        let explicit_resolved_at: Option<Option<u64>> = match patch.get("resolved_at") {
            Some(v) if v.is_null() => Some(None),
            Some(v) => Some(Some(v.as_u64().ok_or_else(|| "resolved_at 必须是非负整数或 null".to_string())?)),
            None => None,
        };
        let d = normalize_memory_draft(d)?;
        let want_resolution = d.resolution.clone().unwrap_or_else(|| old.resolution.clone());
        let now = now_ts();
        let want_resolved_at: Option<u64> = if want_resolution == "resolved" {
            if old.resolution == "resolved" { explicit_resolved_at.unwrap_or(old.resolved_at.or(Some(now))) }
            else { explicit_resolved_at.flatten().or(Some(now)) }
        } else { None };
        let content_same = old.kind == d.kind && old.topic == d.topic && old.summary == d.summary && old.detail == d.detail && old.slot == d.slot;
        let same = content_same && old.source.quote.trim() == d.quote.trim() && old.keywords == d.keywords && old.resolution == want_resolution && old.resolved_at == want_resolved_at;
        if same { return Ok(MemoryWriteOutcome { node: old, action: "unchanged".into() }); }
        if content_same {
            // In-place metadata/status edit: keep id, status, version chain and content.
            let node = &mut g.memory[idx];
            if old.source.quote.trim() != d.quote.trim() { node.source.quote = d.quote.clone(); }
            node.keywords = d.keywords.clone();
            node.resolution = want_resolution;
            node.resolved_at = want_resolved_at;
            node.updated_at = now;
            let out = node.clone();
            write_json(&self.root.join("memory.json"), &g.memory)?;
            return Ok(MemoryWriteOutcome { node: out, action: "updated".into() });
        }
        let mut src = match source_override {
            Some(s) => s,
            None => MemorySource { origin: "manual_edit".into(), label: "手动编辑".into(), session_id: old.source.session_id.clone(), session_title: old.source.session_title.clone(), quote: old.source.quote.clone(), created_at: now, ..Default::default() },
        };
        if src.quote.trim().is_empty() { src.quote = d.quote.clone(); }
        normalize_memory_source(&mut src, now);
        let new_id = new_id("m");
        let mut supersedes: Vec<String> = vec![old.id.clone()];
        let mut extra_slot_indices: Vec<usize> = Vec::new();
        if let Some(slot) = normalized_optional(d.slot.as_deref()) {
            for (i, m) in g.memory.iter().enumerate() {
                if i != idx && m.workspace_id == workspace_id && m.status == "active" && normalized_optional(m.slot.as_deref()).as_deref() == Some(slot.as_str()) {
                    extra_slot_indices.push(i);
                }
            }
        }
        for &i in &extra_slot_indices {
            let m = &mut g.memory[i];
            if m.status == "active" {
                supersedes.push(m.id.clone());
                m.status = "superseded".into();
                m.superseded_by = Some(new_id.clone());
                m.updated_at = now;
            }
        }
        {
            let prev = &mut g.memory[idx];
            prev.status = "superseded".into();
            prev.superseded_by = Some(new_id.clone());
            prev.updated_at = now;
        }
        let mut seen: HashSet<String> = HashSet::new();
        supersedes.retain(|x| seen.insert(x.clone()));
        let node = MemoryNode {
            id: new_id.clone(), workspace_id: workspace_id.to_string(),
            kind: d.kind.clone(), topic: d.topic.clone(), summary: d.summary.clone(), detail: d.detail.clone(), text: d.detail.clone(),
            source: src, created_at: now, updated_at: now, status: "active".into(),
            resolution: want_resolution, resolved_at: want_resolved_at,
            supersedes, superseded_by: None, slot: d.slot.clone(), keywords: d.keywords.clone(),
        };
        g.memory.push(node.clone());
        write_json(&self.root.join("memory.json"), &g.memory)?;
        Ok(MemoryWriteOutcome { node, action: "updated".into() })
    }

    pub fn memory_delete(&self, id: &str) -> Result<bool, String> {
        let ws = self.active_workspace_id();
        self.memory_delete_in(&ws, id)
    }
    pub fn memory_delete_in(&self, workspace_id: &str, id: &str) -> Result<bool, String> {
        let mut g = self.inner.lock().unwrap();
        let before = g.memory.len();
        g.memory.retain(|m| !(m.id == id && m.workspace_id == workspace_id));
        let removed = g.memory.len() != before;
        if removed { write_json(&self.root.join("memory.json"), &g.memory)?; }
        Ok(removed)
    }
    /// Legacy search (active only), now using the v16 CJK/ASCII lexical ranker.
    pub fn memory_search(&self, query: &str) -> Vec<MemoryNode> {
        let ws = self.active_workspace_id();
        self.memory_search_in(&ws, query)
    }
    pub fn memory_search_in(&self, workspace_id: &str, query: &str) -> Vec<MemoryNode> {
        let candidates = self.memory_recall_candidates_in(workspace_id, false);
        crate::memory_search::rank_memories(&candidates, query, None, false, usize::MAX)
            .into_iter().map(|s| s.node).collect()
    }
    /// Snapshot workspace nodes for recall/search. Ranking (topic/history/limit) happens
    /// in memory_search so the tool can await a weak-hit semantic expansion without a lock.
    pub fn memory_recall_candidates_in(&self, workspace_id: &str, include_history: bool) -> Vec<MemoryNode> {
        let g = self.inner.lock().unwrap();
        g.memory.iter()
            .filter(|m| m.workspace_id == workspace_id && (include_history || m.status == "active"))
            .cloned().collect()
    }
    /// L1 recall: v16 local lexical scoring (CJK bigrams / ASCII words / weighted fields).
    /// Active only by default; include_history includes superseded/archived versions.
    pub fn memory_recall_in(&self, workspace_id: &str, query: &str, topic: Option<&str>, include_history: bool, limit: usize) -> Vec<MemoryNode> {
        let limit = limit.clamp(1, 8);
        let candidates = self.memory_recall_candidates_in(workspace_id, include_history);
        crate::memory_search::rank_memories(&candidates, query, topic, include_history, limit)
            .into_iter().map(|s| s.node).collect()
    }
    pub fn memory_chain_in(&self, workspace_id: &str, id: &str) -> Vec<MemoryNode> {
        let g = self.inner.lock().unwrap();
        let ws: Vec<&MemoryNode> = g.memory.iter().filter(|m| m.workspace_id == workspace_id).collect();
        let mut ids: HashSet<String> = HashSet::new();
        let mut stack: Vec<String> = vec![id.to_string()];
        while let Some(cur) = stack.pop() {
            if !ids.insert(cur.clone()) { continue; }
            if let Some(n) = ws.iter().find(|m| m.id == cur) {
                for p in &n.supersedes { stack.push(p.clone()); }
                if let Some(next) = &n.superseded_by { stack.push(next.clone()); }
            }
        }
        let chain: Vec<MemoryNode> = ws.into_iter().filter(|m| ids.contains(&m.id)).cloned().collect();
        // Stable graph order (oldest root -> superseding versions), not timestamp order:
        // several versions can be created within the same Unix second.
        let mut roots: Vec<&MemoryNode> = chain.iter().filter(|n| !n.supersedes.iter().any(|p| ids.contains(p))).collect();
        roots.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        let mut ordered: Vec<MemoryNode> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for root in roots {
            let mut cur = Some(root.id.clone());
            while let Some(cid) = cur {
                if !seen.insert(cid.clone()) { break; }
                if let Some(n) = chain.iter().find(|n| n.id == cid) {
                    ordered.push(n.clone());
                    cur = n.superseded_by.clone();
                } else { break; }
            }
        }
        let mut rest: Vec<MemoryNode> = chain.into_iter().filter(|n| !seen.contains(&n.id)).collect();
        rest.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        ordered.extend(rest);
        ordered
    }
    pub fn memory_topics_in(&self, workspace_id: &str) -> Vec<MemoryTopicStat> {
        use std::collections::BTreeMap;
        let mut map: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        let g = self.inner.lock().unwrap();
        for m in g.memory.iter().filter(|m| m.workspace_id == workspace_id) {
            let e = map.entry(if m.topic.trim().is_empty() { "未分类".into() } else { m.topic.clone() }).or_insert((0, 0));
            e.1 += 1; if m.status == "active" { e.0 += 1; }
        }
        map.into_iter().map(|(topic, (active, total))| MemoryTopicStat { topic, active, total }).collect()
    }
    /// L0: compact active-only index injected into every system prompt (budget <= 1200 chars).
    pub fn memory_l0_in(&self, workspace_id: &str) -> String {
        let g = self.inner.lock().unwrap();
        let mut nodes: Vec<&MemoryNode> = g.memory.iter().filter(|m| m.workspace_id == workspace_id && m.status == "active").collect();
        if nodes.is_empty() { return String::new(); }
        nodes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(b.created_at.cmp(&a.created_at)));
        let header = "## 长期记忆 L0 索引\n（仅列主题、L1 摘要与少量关键词；标「已解决」表示任务/问题已完成但仍是当前记忆；可用自然语言 memory_recall 查询，无需空格分词；弱命中会自动尝试同义词扩展；细节再用 memory_get(id) 读取 L2 与来源。）\n";
        let mut out = header.to_string();
        let mut shown = 0usize;
        let make_line = |n: &MemoryNode| -> String {
            let kws: Vec<String> = n.keywords.iter().take(3).map(|k| crate::tools::truncate_chars(k, 16)).collect();
            let kw = if kws.is_empty() { String::new() } else { format!("；关键词：{}", kws.join("、")) };
            let rs = if n.resolution == "resolved" { "；已解决" } else { "" };
            format!("- [{}] {}（{}{}{}）\n", n.topic.trim(), n.summary.trim(), n.id, kw, rs)
        };
        for (i, n) in nodes.iter().enumerate() {
            let line = make_line(n);
            let remaining = nodes.len() - i - 1;
            let reserve = if remaining > 0 { format!("\n…还有 {} 条，请用 memory_recall 查询。", remaining).chars().count() } else { 0 };
            if out.chars().count() + line.chars().count() + reserve > MEMORY_L0_MAX_CHARS { break; }
            out.push_str(&line); shown += 1;
        }
        if shown == 0 {
            let n = nodes[0];
            let line = make_line(n);
            let room = MEMORY_L0_MAX_CHARS.saturating_sub(out.chars().count() + 50);
            out.push_str(&crate::tools::truncate_chars(line.trim_end(), room)); out.push_str("\n"); shown = 1;
        }
        let hidden = nodes.len() - shown;
        if hidden > 0 { out.push_str(&format!("\n…还有 {} 条，请用 memory_recall 查询。", hidden)); }
        if out.chars().count() > MEMORY_L0_MAX_CHARS { out = crate::tools::truncate_chars(&out, MEMORY_L0_MAX_CHARS); }
        out
    }
    pub fn memory_l0(&self) -> String {
        let ws = self.active_workspace_id();
        self.memory_l0_in(&ws)
    }

    // ---- todos ----
    pub fn todos_all(&self) -> Vec<Todo> { self.inner.lock().unwrap().todos.clone() }
    pub fn todo_list_in(&self, workspace_id: &str) -> Vec<Todo> {
        self.inner.lock().unwrap().todos.iter().filter(|t| t.workspace_id == workspace_id).cloned().collect()
    }
    pub fn todo_list(&self) -> Vec<Todo> {
        let ws = self.active_workspace_id();
        self.todo_list_in(&ws)
    }
    pub fn todo_add(&self, text: &str) -> Result<Todo, String> {
        let ws = self.active_workspace_id();
        self.todo_add_in(&ws, text)
    }
    pub fn todo_add_in(&self, workspace_id: &str, text: &str) -> Result<Todo, String> {
        self.todo_add_remind_in(workspace_id, text, None)
    }
    pub fn todo_add_remind_in(&self, workspace_id: &str, text: &str, remind_at: Option<u64>) -> Result<Todo, String> {
        let text = text.trim();
        if text.is_empty() { return Err("todo text is empty".into()); }
        let t = Todo { id: new_id("t"), workspace_id: workspace_id.to_string(), text: text.to_string(), done: false, created_at: now_ts(), remind_at, reminded_at: None };
        let mut g = self.inner.lock().unwrap();
        if !g.workspaces.iter().any(|w| w.id == workspace_id) { return Err(format!("工作区不存在：{}", workspace_id)); }
        g.todos.push(t.clone());
        write_json(&self.root.join("todos.json"), &g.todos)?;
        Ok(t)
    }
    pub fn todo_done(&self, id: &str, done: bool) -> Result<bool, String> {
        let ws = self.active_workspace_id();
        self.todo_done_in(&ws, id, done)
    }
    /// Patch text/done/remind_at. `remind_at:null` clears it; changing it re-arms the reminder.
    pub fn todo_update_in(&self, workspace_id: &str, id: &str, patch: &serde_json::Value) -> Result<Option<Todo>, String> {
        let mut g = self.inner.lock().unwrap();
        let tz = g.config.timezone.clone();
        let t = match g.todos.iter_mut().find(|t| t.id == id && t.workspace_id == workspace_id) {
            Some(t) => t,
            None => return Ok(None),
        };
        let mut changed = false;
        if let Some(done) = patch.get("done").and_then(|v| v.as_bool()) { t.done = done; changed = true; }
        if let Some(txt) = patch.get("text").and_then(|v| v.as_str()) {
            let txt = txt.trim();
            if txt.is_empty() { return Err("待办内容不能为空".into()); }
            t.text = txt.to_string(); changed = true;
        }
        if let Some(v) = patch.get("remind_at") {
            let next = match v {
                serde_json::Value::Null => None,
                serde_json::Value::Number(n) => Some(n.as_u64().ok_or_else(|| "提醒时间无效".to_string())?),
                serde_json::Value::String(s) if s.trim().is_empty() => None,
                serde_json::Value::String(s) => Some(crate::timeutil::parse_datetime_str(s, &tz).map_err(|e| format!("提醒时间无效：{}", e))?),
                _ => return Err("提醒时间无效".into()),
            };
            if let Some(ms) = next { if ms < 1_000_000_000_000 { return Err("提醒时间必须为毫秒时间戳".into()); } }
            if t.remind_at != next { t.remind_at = next; t.reminded_at = None; changed = true; }
        }
        let out = t.clone();
        if changed { write_json(&self.root.join("todos.json"), &g.todos)?; }
        Ok(Some(out))
    }
    /// Queue one local-notification row once per due, undone todo.
    pub fn take_due_todo_reminders(&self, now_ms: u64) -> Result<usize, String> {
        let mut g = self.inner.lock().unwrap();
        let mut due: Vec<Todo> = Vec::new();
        for t in g.todos.iter_mut() {
            if !t.done && t.reminded_at.is_none() {
                if let Some(at) = t.remind_at { if at <= now_ms { t.reminded_at = Some(now_ms); due.push(t.clone()); } }
            }
        }
        if due.is_empty() { return Ok(0); }
        let mut notes = std::mem::take(&mut g.notifications);
        for t in &due {
            notes.push(NotificationItem { id: new_id("n"), kind: "todo".into(), title: "待办提醒".into(), body: t.text.clone(), session_id: None, workspace_id: t.workspace_id.clone(), created_at: now_ms, acked: false });
        }
        if notes.len() > 100 { let cut = notes.len() - 100; notes.drain(0..cut); }
        write_json(&self.root.join("todos.json"), &g.todos)?;
        write_json(&self.root.join("notifications.json"), &notes)?;
        g.notifications = notes;
        Ok(due.len())
    }
    pub fn todo_done_in(&self, workspace_id: &str, id: &str, done: bool) -> Result<bool, String> {
        let mut g = self.inner.lock().unwrap();
        let found = match g.todos.iter_mut().find(|t| t.id == id && t.workspace_id == workspace_id) {
            Some(t) => { t.done = done; true }
            None => false,
        };
        if found { write_json(&self.root.join("todos.json"), &g.todos)?; }
        Ok(found)
    }
    pub fn todo_delete(&self, id: &str) -> Result<bool, String> {
        let ws = self.active_workspace_id();
        self.todo_delete_in(&ws, id)
    }
    pub fn todo_delete_in(&self, workspace_id: &str, id: &str) -> Result<bool, String> {
        let mut g = self.inner.lock().unwrap();
        let before = g.todos.len();
        g.todos.retain(|t| !(t.id == id && t.workspace_id == workspace_id));
        let removed = g.todos.len() != before;
        if removed { write_json(&self.root.join("todos.json"), &g.todos)?; }
        Ok(removed)
    }

    // ---- scheduled agent tasks + local notification queue (v12) ----
    pub fn scheduled_tasks_all(&self) -> Vec<ScheduledTask> { self.inner.lock().unwrap().scheduled_tasks.clone() }
    pub fn scheduled_tasks_in(&self, workspace_id: &str) -> Vec<ScheduledTask> {
        self.inner.lock().unwrap().scheduled_tasks.iter().filter(|t| t.workspace_id == workspace_id).cloned().collect()
    }
    pub fn create_scheduled_task(&self, workspace_id: &str, name: &str, prompt: &str, repeat: &str, run_at: u64, enabled: bool) -> Result<ScheduledTask, String> {
        let name = name.trim(); let prompt = prompt.trim();
        if name.is_empty() { return Err("任务名称不能为空".into()); }
        if name.chars().count() > 80 { return Err("任务名称太长（最多 80 字）".into()); }
        if prompt.is_empty() { return Err("任务指令不能为空".into()); }
        if prompt.chars().count() > 8000 { return Err("任务指令太长（最多 8000 字）".into()); }
        if repeat != "once" && repeat != "daily" { return Err("repeat 只能是 once 或 daily".into()); }
        if run_at < 1_000_000_000_000 { return Err("run_at 必须是毫秒时间戳".into()); }
        let now = crate::store::now_ts() * 1000;
        let task = ScheduledTask {
            id: new_id("task"), workspace_id: workspace_id.to_string(), name: name.to_string(), prompt: prompt.to_string(),
            repeat: repeat.to_string(), run_at, enabled, created_at: now, updated_at: now,
            next_run_at: if enabled { Some(run_at) } else { None }, last_run_at: None, last_status: "never".into(),
            last_error: String::new(), last_session_id: None,
        };
        let mut g = self.inner.lock().unwrap();
        if !g.workspaces.iter().any(|w| w.id == workspace_id) { return Err(format!("工作区不存在：{}", workspace_id)); }
        g.scheduled_tasks.push(task.clone());
        write_json(&self.root.join("scheduled_tasks.json"), &g.scheduled_tasks)?;
        Ok(task)
    }
    pub fn update_scheduled_task(&self, id: &str, patch: &serde_json::Value) -> Result<Option<ScheduledTask>, String> {
        let mut g = self.inner.lock().unwrap();
        let tz = g.config.timezone.clone();
        if let Some(v) = patch.get("workspace_id").and_then(|v| v.as_str()) {
            if !g.workspaces.iter().any(|w| w.id == v) { return Err(format!("工作区不存在：{}", v)); }
        }
        let task = match g.scheduled_tasks.iter_mut().find(|t| t.id == id) { Some(t) => t, None => return Ok(None) };
        if let Some(v) = patch.get("name").and_then(|v| v.as_str()) {
            let n = v.trim(); if n.is_empty() { return Err("任务名称不能为空".into()); } if n.chars().count() > 80 { return Err("任务名称太长".into()); }
            task.name = n.to_string();
        }
        if let Some(v) = patch.get("prompt").and_then(|v| v.as_str()) {
            let p = v.trim(); if p.is_empty() { return Err("任务指令不能为空".into()); } if p.chars().count() > 8000 { return Err("任务指令太长".into()); }
            task.prompt = p.to_string();
        }
        if let Some(v) = patch.get("repeat").and_then(|v| v.as_str()) {
            if v != "once" && v != "daily" { return Err("repeat 只能是 once 或 daily".into()); }
            task.repeat = v.to_string();
        }
        if let Some(v) = patch.get("run_at") {
            let ms = match v {
                serde_json::Value::Number(n) => n.as_u64().ok_or_else(|| "run_at 无效".to_string())?,
                serde_json::Value::String(s) => crate::timeutil::parse_datetime_str(s, &tz).map_err(|e| format!("run_at 无效：{}", e))?,
                _ => return Err("run_at 无效".into()),
            };
            if ms < 1_000_000_000_000 { return Err("run_at 必须是毫秒时间戳".into()); }
            task.run_at = ms;
        }
        if let Some(v) = patch.get("enabled").and_then(|v| v.as_bool()) { task.enabled = v; }
        if let Some(v) = patch.get("workspace_id").and_then(|v| v.as_str()) { task.workspace_id = v.to_string(); }
        task.next_run_at = if task.enabled { Some(task.run_at) } else { None };
        task.updated_at = crate::store::now_ts() * 1000;
        let out = task.clone();
        write_json(&self.root.join("scheduled_tasks.json"), &g.scheduled_tasks)?;
        Ok(Some(out))
    }
    pub fn delete_scheduled_task(&self, id: &str) -> Result<bool, String> {
        let mut g = self.inner.lock().unwrap();
        let before = g.scheduled_tasks.len();
        g.scheduled_tasks.retain(|t| t.id != id);
        let removed = before != g.scheduled_tasks.len();
        if removed { write_json(&self.root.join("scheduled_tasks.json"), &g.scheduled_tasks)?; }
        Ok(removed)
    }
    pub fn due_scheduled_tasks(&self, now_ms: u64) -> Vec<ScheduledTask> {
        let mut v: Vec<ScheduledTask> = self.inner.lock().unwrap().scheduled_tasks.iter().filter(|t| t.enabled && t.next_run_at.map(|n| n <= now_ms).unwrap_or(false)).cloned().collect();
        v.sort_by_key(|t| t.next_run_at.unwrap_or(u64::MAX));
        v
    }
    /// Persist the outcome and advance a daily occurrence (fixed local-day length; China has no DST).
    pub fn record_scheduled_run(&self, id: &str, now_ms: u64, status: &str, error: &str, session_id: Option<&str>) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap();
        let tz = g.config.timezone.clone();
        let task = match g.scheduled_tasks.iter_mut().find(|t| t.id == id) { Some(t) => t, None => return Ok(()) };
        task.last_run_at = Some(now_ms); task.last_status = status.to_string(); task.last_error = error.to_string();
        task.last_session_id = session_id.map(|s| s.to_string());
        if task.repeat == "daily" {
            let next = crate::timeutil::advance_daily(task.run_at, now_ms, &tz);
            task.run_at = next; task.next_run_at = Some(next);
        } else { task.enabled = false; task.next_run_at = None; }
        task.updated_at = crate::store::now_ts() * 1000;
        write_json(&self.root.join("scheduled_tasks.json"), &g.scheduled_tasks)
    }
    pub fn queue_notification(&self, kind: &str, title: &str, body: &str, session_id: Option<&str>, workspace_id: &str) -> Result<NotificationItem, String> {
        let mut g = self.inner.lock().unwrap();
        let item = NotificationItem { id: new_id("n"), kind: kind.to_string(), title: title.to_string(), body: crate::tools::truncate_chars(body, 500), session_id: session_id.map(|s| s.to_string()), workspace_id: workspace_id.to_string(), created_at: crate::store::now_ts().saturating_mul(1000), acked: false };
        g.notifications.push(item.clone());
        if g.notifications.len() > 100 { let cut = g.notifications.len() - 100; g.notifications.drain(0..cut); }
        write_json(&self.root.join("notifications.json"), &g.notifications)?;
        Ok(item)
    }
    pub fn pending_notifications(&self) -> Vec<NotificationItem> { self.inner.lock().unwrap().notifications.iter().filter(|n| !n.acked).cloned().collect() }
    pub fn notifications_all(&self) -> Vec<NotificationItem> { self.inner.lock().unwrap().notifications.clone() }
    pub fn ack_notifications(&self, ids: &[String]) -> Result<usize, String> {
        let mut g = self.inner.lock().unwrap();
        let mut n = 0usize;
        for item in g.notifications.iter_mut() { if !item.acked && ids.iter().any(|id| id == &item.id) { item.acked = true; n += 1; } }
        if n > 0 { write_json(&self.root.join("notifications.json"), &g.notifications)?; }
        Ok(n)
    }
    /// Earliest future alarm moment for native AlarmManager (todo reminders + scheduled tasks).
    pub fn next_alarm_at_ms(&self) -> Option<u64> {
        let g = self.inner.lock().unwrap();
        let mut best: Option<u64> = None;
        for t in &g.todos { if !t.done && t.reminded_at.is_none() { if let Some(at) = t.remind_at { best = Some(best.map(|b| b.min(at)).unwrap_or(at)); } } }
        for t in &g.scheduled_tasks { if t.enabled { if let Some(at) = t.next_run_at { best = Some(best.map(|b| b.min(at)).unwrap_or(at)); } } }
        best
    }

    // ---- workspace files ----
    fn ensure_workspace(&self, workspace_id: &str) -> Result<(), String> {
        let g = self.inner.lock().unwrap();
        if g.workspaces.iter().any(|w| w.id == workspace_id) { Ok(()) } else { Err(format!("工作区不存在：{}", workspace_id)) }
    }
    /// Store an uploaded file in the active workspace under a safe, unique name.
    pub fn save_attachment(&self, name: &str, bytes: &[u8]) -> Result<String, String> {
        let ws = self.active_workspace_id();
        self.save_attachment_in(&ws, name, bytes)
    }
    pub fn save_attachment_in(&self, workspace_id: &str, name: &str, bytes: &[u8]) -> Result<String, String> {
        if bytes.is_empty() { return Err("文件是空的".into()); }
        self.ensure_workspace(workspace_id)?;
        let dir = workspace_base_dir(&self.root, workspace_id)?;
        let cleaned: String = name.chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\' && *c != ':').collect();
        let last = match cleaned.rfind(['/', '\\']) { Some(idx) => cleaned[idx + 1..].to_string(), None => cleaned };
        let mut base = last.trim().trim_start_matches('.').to_string();
        if base.is_empty() { return Err("文件名无效".into()); }
        if base.chars().count() > 80 { base = base.chars().take(80).collect(); }
        let mut candidate = base.clone();
        let mut n = 1;
        while self.resolve_ws_in(workspace_id, &candidate).map(|p| p.exists()).unwrap_or(false) {
            let (stem, ext) = match base.rfind('.') { Some(i) if i > 0 => (base[..i].to_string(), base[i..].to_string()), _ => (base.clone(), String::new()) };
            candidate = format!("{}-{}{}", stem, n, ext);
            n += 1;
            if n > 500 { return Err("同名文件太多".into()); }
        }
        fs::create_dir_all(&dir).map_err(|e| format!("create {}: {}", dir.display(), e))?;
        let path = self.resolve_ws_in(workspace_id, &candidate)?;
        fs::write(&path, bytes).map_err(|e| format!("写入 {} 失败：{}", candidate, e))?;
        Ok(candidate)
    }
    pub fn read_attachment(&self, name: &str) -> Result<Vec<u8>, String> {
        let ws = self.active_workspace_id();
        self.read_attachment_in(&ws, name)
    }
    pub fn read_attachment_in(&self, workspace_id: &str, name: &str) -> Result<Vec<u8>, String> {
        let path = self.resolve_ws_in(workspace_id, name)?;
        fs::read(&path).map_err(|e| format!("读取 {} 失败：{}", name, e))
    }
    /// Resolve a user-supplied relative path inside a workspace, refusing anything that escapes.
    pub fn resolve_ws_in(&self, workspace_id: &str, rel: &str) -> Result<PathBuf, String> {
        self.ensure_workspace(workspace_id)?;
        let base = workspace_base_dir(&self.root, workspace_id)?;
        let rel = rel.trim();
        if rel.is_empty() { return Err("path is empty".into()); }
        let p = Path::new(rel);
        if p.is_absolute() { return Err("absolute paths are not allowed".into()); }
        let mut out = base.clone();
        let mut segs: Vec<String> = Vec::new();
        for c in p.components() {
            match c {
                Component::Normal(seg) => {
                    let s = seg.to_string_lossy();
                    if s.contains(':') { return Err("invalid path segment".into()); }
                    segs.push(s.to_string());
                    out.push(seg);
                }
                Component::CurDir => {}
                Component::ParentDir => return Err("path traversal is not allowed".into()),
                _ => return Err("invalid path component".into()),
            }
        }
        if !out.starts_with(&base) { return Err("path escapes the workspace".into()); }
        // v30: refuse symlinks/junctions/reparse points on every existing component under base.
        reject_reparse_components(&base, &segs)?;
        Ok(out)
    }
    pub fn resolve_ws(&self, rel: &str) -> Result<PathBuf, String> {
        let ws = self.active_workspace_id();
        self.resolve_ws_in(&ws, rel)
    }
    /// v30: canonical, existing filesystem root of one workspace (created if missing).
    pub fn workspace_fs_base(&self, workspace_id: &str) -> Result<PathBuf, String> {
        self.ensure_workspace(workspace_id)?;
        let dir = workspace_base_dir(&self.root, workspace_id)?;
        fs::create_dir_all(&dir).map_err(|e| format!("无法创建工作区目录：{}", e))?;
        if let Ok(meta) = fs::symlink_metadata(&dir) {
            if is_reparse_or_symlink(&meta) { return Err("工作区目录不允许是符号链接或联接点".into()); }
        }
        fs::canonicalize(&dir).map_err(|e| format!("工作区目录不可用：{}", e))
    }
    /// v30: strict workspace path resolution (see `resolve_ws_strict`).
    pub fn resolve_ws_strict_in(&self, workspace_id: &str, rel: &str) -> Result<PathBuf, String> {
        let base = self.workspace_fs_base(workspace_id)?;
        resolve_ws_strict(&base, rel)
    }
    pub fn ws_list(&self, rel: &str) -> Result<String, String> {
        let ws = self.active_workspace_id();
        self.ws_list_in(&ws, rel)
    }
    pub fn ws_list_in(&self, workspace_id: &str, rel: &str) -> Result<String, String> {
        self.ensure_workspace(workspace_id)?;
        let base = workspace_base_dir(&self.root, workspace_id)?;
        fs::create_dir_all(&base).map_err(|e| format!("create {}: {}", base.display(), e))?;
        let dir = if rel.trim().is_empty() { base } else { self.resolve_ws_in(workspace_id, rel)? };
        let mut entries: Vec<String> = Vec::new();
        let rd = fs::read_dir(&dir).map_err(|e| format!("list {}: {}", dir.display(), e))?;
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            match e.metadata() {
                Ok(m) if m.is_dir() => entries.push(format!("{}/", name)),
                Ok(m) => {
                    let is_image = matches!(crate::upload::extension_of(&name).as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif");
                    if is_image { entries.push(format!("{} ({} bytes, image)", name, m.len())); }
                    else { entries.push(format!("{} ({} bytes)", name, m.len())); }
                }
                Err(_) => entries.push(format!("{} (?)", name)),
            }
        }
        entries.sort();
        if entries.is_empty() { return Ok("(empty)".to_string()); }
        Ok(entries.join("\n"))
    }
    pub fn ws_read(&self, rel: &str) -> Result<String, String> {
        let ws = self.active_workspace_id();
        self.ws_read_in(&ws, rel)
    }
    pub fn ws_read_in(&self, workspace_id: &str, rel: &str) -> Result<String, String> {
        let p = self.resolve_ws_in(workspace_id, rel)?;
        let meta = fs::metadata(&p).map_err(|e| format!("read {}: {}", rel, e))?;
        if meta.is_dir() { return Err("path is a directory".into()); }
        if meta.len() > 200_000 { return Err(format!("file too large ({} bytes, max 200000)", meta.len())); }
        fs::read_to_string(&p).map_err(|e| format!("read {}: {}", rel, e))
    }
    pub fn ws_write(&self, rel: &str, content: &str, mode: &str) -> Result<String, String> {
        let ws = self.active_workspace_id();
        self.ws_write_in(&ws, rel, content, mode)
    }
    /// mode: "overwrite" (default) or "append".
    pub fn ws_write_in(&self, workspace_id: &str, rel: &str, content: &str, mode: &str) -> Result<String, String> {
        if content.len() > 200_000 { return Err("content too large (max 200000 bytes)".into()); }
        let p = self.resolve_ws_in(workspace_id, rel)?;
        if let Some(parent) = p.parent() { fs::create_dir_all(parent).map_err(|e| format!("mkdir: {}", e))?; }
        let bytes = if mode == "append" {
            use std::io::Write;
            let mut f = fs::OpenOptions::new().create(true).append(true).open(&p).map_err(|e| format!("open {}: {}", rel, e))?;
            f.write_all(content.as_bytes()).map_err(|e| format!("write {}: {}", rel, e))?;
            content.len()
        } else {
            fs::write(&p, content.as_bytes()).map_err(|e| format!("write {}: {}", rel, e))?;
            content.len()
        };
        Ok(format!("wrote {} bytes to {}", bytes, rel))
    }
    /// All UTF-8 files (recursive) of one workspace, used by the backup export.
    pub fn ws_snapshot(&self, workspace_id: &str) -> Vec<(String, String)> {
        let Ok(base) = workspace_base_dir(&self.root, workspace_id) else { return Vec::new() };
        let mut out = Vec::new();
        collect_workspace_files_inner(&base, &base, "", &mut out);
        out
    }
}

/// v18: summary of a validated backup overwrite import.
#[derive(Debug, Clone, Serialize)]
pub struct BackupImportSummary {
    pub workspaces: usize,
    pub sessions: usize,
    pub memory: usize,
    pub todos: usize,
    pub scheduled_tasks: usize,
    pub files: usize,
    pub providers_with_key: usize,
    pub active_workspace: String,
}

fn backup_base_key(url: &str) -> String { url.trim().trim_end_matches('/').to_lowercase() }

fn backup_rel_path_ok(rel: &str) -> bool {
    if rel.trim().is_empty() || rel.len() > 512 { return false; }
    if rel.starts_with('/') || rel.starts_with('\\') || rel.contains('\\') || rel.contains(':') || rel.contains('\0') { return false; }
    if rel.chars().any(|c| c.is_control()) { return false; }
    const WIN_RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"];
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.trim().is_empty() || seg.ends_with('.') || seg.ends_with(' ') { return false; }
        let stem = seg.split('.').next().unwrap_or(seg).to_uppercase();
        if WIN_RESERVED.contains(&stem.as_str()) { return false; }
    }
    true
}

impl Store {
    /// Save a no-key backup snapshot into root/backups as a rollback point before import.
    /// Returns a path relative to the app data root.
    pub fn write_rollback_backup(&self, snapshot: &serde_json::Value) -> Result<String, String> {
        let dir = self.root.join("backups");
        fs::create_dir_all(&dir).map_err(|e| format!("create backups: {}", e))?;
        let file = format!("import-rollback-{}-{}.json", now_ts(), new_id("bk"));
        let path = dir.join(&file);
        let data = serde_json::to_vec_pretty(snapshot).map_err(|e| e.to_string())?;
        fs::write(&path, data).map_err(|e| format!("write rollback: {}", e))?;
        Ok(format!("backups/{}", file))
    }

    /// v18: validate a backup completely, then overwrite-restore all data with an
    /// atomic staging swap and rollback on filesystem failure. API keys are never
    /// taken from the backup: existing keys are kept by provider id/base_url match,
    /// new providers start with an empty key, and unmatched current providers are
    /// retained so their keys are not lost.
    pub fn import_backup_value(&self, backup: &serde_json::Value) -> Result<BackupImportSummary, String> {
        let obj = backup.as_object().ok_or_else(|| "备份必须是 JSON 对象".to_string())?;
        if obj.get("format").and_then(|v| v.as_str()) != Some("qingzhou-backup") {
            return Err("不是轻舟备份：format 应为 qingzhou-backup".into());
        }
        let ver = obj.get("version").and_then(|v| v.as_str()).ok_or_else(|| "备份缺少 version 字段".to_string())?;
        let parse_ver = |s: &str| -> Option<(u32, u32)> {
            let mut it = s.trim().trim_start_matches('v').split('.');
            let a = it.next()?.parse::<u32>().ok()?;
            let b = it.next().unwrap_or("0").parse::<u32>().ok()?;
            Some((a, b))
        };
        let (bmaj, bmin) = parse_ver(ver).ok_or_else(|| format!("备份版本格式无效：{}", ver))?;
        let (cmaj, cmin) = parse_ver(crate::VERSION).unwrap_or((0, 0));
        if bmaj != 0 || bmaj > cmaj || (bmaj == cmaj && bmin > cmin) {
            return Err(format!("备份版本不兼容：{}（当前 {}，仅支持 0.{} 及更早的 0.x 备份）", ver, crate::VERSION, cmin));
        }

        // ---- config: restore non-secret settings, keep existing keys ----
        let cfg_obj = obj.get("config").and_then(|v| v.as_object()).ok_or_else(|| "备份缺少 config 对象".to_string())?;
        let mut cfg_map = cfg_obj.clone();
        cfg_map.remove("providers");
        let had_mcp_servers = cfg_obj.contains_key("mcp_servers");
        let current_mcp_servers = self.config().mcp_servers;
        let mut new_config: Config = serde_json::from_value(serde_json::Value::Object(cfg_map)).map_err(|e| format!("config 结构无效：{}", e))?;
        if new_config.context_budget < 500 || new_config.context_budget > 1_000_000 {
            return Err(format!("config.context_budget 超出允许范围（500–1000000）：{}", new_config.context_budget));
        }
        new_config.timezone = crate::timeutil::normalize_timezone(&new_config.timezone).unwrap_or_else(default_timezone);
        new_config.rounds_migrated = true;
        new_config.budget_migrated = true;
        let current_config = self.config();
        let cur_providers = current_config.providers.clone();
        let incoming_vals: Vec<serde_json::Value> = match cfg_obj.get("providers") {
            Some(v) if v.is_array() => v.as_array().cloned().unwrap_or_default(),
            Some(v) if v.is_null() => Vec::new(),
            Some(_) => return Err("config.providers 必须是数组".into()),
            None => Vec::new(),
        };
        let mut incoming_providers: Vec<Provider> = Vec::new();
        if incoming_vals.is_empty() {
            // Pre-v10 backup: single legacy connection. Keep current keys by base_url/default.
            let base = new_config.base_url.trim().to_string();
            let model = new_config.model.trim().to_string();
            let matched = cur_providers.iter().find(|p| p.id == "default")
                .or_else(|| cur_providers.iter().find(|p| backup_base_key(&p.base_url) == backup_base_key(&base)))
                .or_else(|| cur_providers.first());
            let (id, name) = matched.map(|p| (p.id.clone(), p.name.clone())).unwrap_or(("default".to_string(), "默认".to_string()));
            incoming_providers.push(Provider { id, name, base_url: base, api_key: String::new(), model });
            new_config.active_provider = incoming_providers[0].id.clone();
        } else {
            for (i, v) in incoming_vals.iter().enumerate() {
                let p: Provider = serde_json::from_value(v.clone()).map_err(|e| format!("config.providers 第{}项结构无效：{}", i + 1, e))?;
                incoming_providers.push(p);
            }
            if new_config.active_provider.trim().is_empty() {
                new_config.active_provider = incoming_providers.first().map(|p| p.id.clone()).unwrap_or_default();
            }
        }
        let mut matched_cur_ids: HashSet<String> = HashSet::new();
        for p in incoming_providers.iter_mut() {
            p.api_key = String::new(); // keys never come from a backup
            let found = cur_providers.iter().find(|c| c.id == p.id)
                .or_else(|| cur_providers.iter().find(|c| backup_base_key(&c.base_url) == backup_base_key(&p.base_url)));
            if let Some(c) = found {
                p.api_key = c.api_key.clone();
                matched_cur_ids.insert(c.id.clone());
            }
        }
        // Keep any current provider not represented by the backup so its key is never wiped.
        for c in &cur_providers {
            if !matched_cur_ids.contains(&c.id) && !incoming_providers.iter().any(|p| p.id == c.id) {
                incoming_providers.push(c.clone());
            }
        }
        let wanted_active = new_config.active_provider.trim().to_string();
        new_config.providers = incoming_providers;
        if !wanted_active.is_empty() && new_config.providers.iter().any(|p| p.id == wanted_active) {
            new_config.active_provider = wanted_active;
        } else {
            new_config.active_provider = new_config.providers.first().map(|p| p.id.clone()).unwrap_or_default();
        }
        new_config.api_key = String::new();
        // v30: imported backups must never re-arm phone control / dangerous auto-operate;
        // the user has to explicitly confirm the master switch again after import.
        new_config.phone_control_enabled = false;
        new_config.phone_auto_operate = false;
        new_config.phone_overlay_enabled = false;
        new_config.phone_pip_enabled = false;
        // Imported full mode also requires explicit UI confirmation again (never silently re-armed).
        new_config.approval_mode = "cautious".to_string();
        // v31: backup never carries MCP secrets. Old backups without mcp_servers keep
        // the current servers unchanged (compatibility). New-format backups: every
        // entry is re-validated (URL/fields/auth/header), never trusts imported
        // secrets/tools/status, disables the server and clears its tool cache. A
        // current secret is kept ONLY when id + url + auth_type + header_name all
        // exactly match the current config; any endpoint/auth/header change clears
        // it so the user must re-enter the credential. Import never auto-connects;
        // user must explicitly enable + refresh/test after import.
        if !had_mcp_servers {
            new_config.mcp_servers = current_mcp_servers.clone();
        } else {
            if new_config.mcp_servers.len() > crate::mcp::MAX_MCP_SERVERS {
                return Err(format!("备份 mcp_servers 超过上限（最多 {} 个）", crate::mcp::MAX_MCP_SERVERS));
            }
            let mut incoming: Vec<McpServerConfig> = Vec::new();
            let mut seen_ids: HashSet<String> = HashSet::new();
            for (i, raw) in new_config.mcp_servers.iter().enumerate() {
                let mut clean = crate::mcp::validate_imported_mcp_server(raw)
                    .map_err(|e| format!("备份 config.mcp_servers 第{}项无效：{}", i + 1, e))?;
                if !seen_ids.insert(clean.id.clone()) {
                    return Err(format!("备份 config.mcp_servers 有重复 id：{}", clean.id));
                }
                if let Some(cur) = current_mcp_servers.iter().find(|c| c.id == clean.id) {
                    if cur.id == clean.id && cur.url == clean.url && cur.auth_type == clean.auth_type && cur.header_name == clean.header_name
                        && !cur.secret.is_empty()
                    {
                        clean.secret = cur.secret.clone();
                    }
                }
                incoming.push(clean);
            }
            new_config.mcp_servers = incoming;
        }
        new_config.ensure_providers();

        // ---- workspaces ----
        let wvals = obj.get("workspaces").and_then(|v| v.as_array()).ok_or_else(|| "备份缺少 workspaces 数组".to_string())?;
        if wvals.is_empty() { return Err("workspaces 不能为空".into()); }
        let mut workspaces: Vec<Workspace> = Vec::new();
        let mut wseen: HashSet<String> = HashSet::new();
        for (i, v) in wvals.iter().enumerate() {
            let mut w: Workspace = serde_json::from_value(v.clone()).map_err(|e| format!("workspaces 第{}项结构无效：{}", i + 1, e))?;
            w.id = w.id.trim().to_string();
            if !valid_workspace_id(&w.id) { return Err(format!("workspaces 第{}项 id 无效", i + 1)); }
            if !wseen.insert(w.id.clone()) { return Err(format!("workspaces 有重复 id：{}", w.id)); }
            w.name = normalize_workspace_name(&w.name).map_err(|e| format!("workspaces 第{}项：{}", i + 1, e))?;
            if w.prompt.chars().count() > MAX_WORKSPACE_PROMPT { return Err(format!("workspaces 第{}项提示词过长", i + 1)); }
            if w.created_at == 0 { w.created_at = now_ts(); }
            if w.updated_at == 0 { w.updated_at = w.created_at; }
            workspaces.push(w);
        }
        if !workspaces.iter().any(|w| w.id == DEFAULT_WORKSPACE_ID) {
            workspaces.insert(0, Workspace::new_default(&new_config.workspace_prompt));
            wseen.insert(DEFAULT_WORKSPACE_ID.to_string());
        }
        if let Some(pos) = workspaces.iter().position(|w| w.id == DEFAULT_WORKSPACE_ID) {
            if pos != 0 { let w = workspaces.remove(pos); workspaces.insert(0, w); }
        }
        if let Some(dw) = workspaces.iter().find(|w| w.id == DEFAULT_WORKSPACE_ID) { new_config.workspace_prompt = dw.prompt.clone(); }
        let valid_ws: HashSet<String> = workspaces.iter().map(|w| w.id.clone()).collect();
        let mut active_ws = obj.get("active_workspace").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if active_ws.is_empty() || !valid_ws.contains(&active_ws) { active_ws = DEFAULT_WORKSPACE_ID.to_string(); }

        // ---- sessions (full history + v18 summary fields; old fields default) ----
        let svals = obj.get("sessions").and_then(|v| v.as_array()).ok_or_else(|| "备份缺少 sessions 数组".to_string())?;
        let mut sessions: Vec<Session> = Vec::new();
        let mut sseen: HashSet<String> = HashSet::new();
        for (i, v) in svals.iter().enumerate() {
            let mut s: Session = serde_json::from_value(v.clone()).map_err(|e| format!("sessions 第{}项结构无效：{}", i + 1, e))?;
            if s.id.trim().is_empty() { return Err(format!("sessions 第{}项缺少 id", i + 1)); }
            if !sseen.insert(s.id.clone()) { return Err(format!("sessions 有重复 id：{}", s.id)); }
            if !valid_ws.contains(&s.workspace_id) { s.workspace_id = DEFAULT_WORKSPACE_ID.to_string(); }
            if s.summary_upto > s.messages.len() { s.summary_upto = s.messages.len(); }
            if s.summary.trim().is_empty() { s.summary_upto = 0; }
            sessions.push(s);
        }

        // ---- memory (v17 resolution/keywords defaults for older backups) ----
        let mvals = obj.get("memory").and_then(|v| v.as_array()).ok_or_else(|| "备份缺少 memory 数组".to_string())?;
        let mut memory: Vec<MemoryItem> = Vec::new();
        let mut mseen: HashSet<String> = HashSet::new();
        for (i, v) in mvals.iter().enumerate() {
            let mut m: MemoryItem = serde_json::from_value(v.clone()).map_err(|e| format!("memory 第{}项结构无效：{}", i + 1, e))?;
            if m.id.trim().is_empty() { return Err(format!("memory 第{}项缺少 id", i + 1)); }
            if !mseen.insert(m.id.clone()) { return Err(format!("memory 有重复 id：{}", m.id)); }
            if !valid_ws.contains(&m.workspace_id) { m.workspace_id = DEFAULT_WORKSPACE_ID.to_string(); }
            normalize_memory_node(&mut m);
            memory.push(m);
        }
        repair_duplicate_active_slots(&mut memory);

        // ---- todos ----
        let tvals = obj.get("todos").and_then(|v| v.as_array()).ok_or_else(|| "备份缺少 todos 数组".to_string())?;
        let mut todos: Vec<Todo> = Vec::new();
        let mut tseen: HashSet<String> = HashSet::new();
        for (i, v) in tvals.iter().enumerate() {
            let mut td: Todo = serde_json::from_value(v.clone()).map_err(|e| format!("todos 第{}项结构无效：{}", i + 1, e))?;
            if td.id.trim().is_empty() { return Err(format!("todos 第{}项缺少 id", i + 1)); }
            if !tseen.insert(td.id.clone()) { return Err(format!("todos 有重复 id：{}", td.id)); }
            if !valid_ws.contains(&td.workspace_id) { td.workspace_id = DEFAULT_WORKSPACE_ID.to_string(); }
            todos.push(td);
        }

        // ---- scheduled tasks (optional in older backups) ----
        let schvals: Vec<serde_json::Value> = match obj.get("scheduled_tasks") {
            None | Some(serde_json::Value::Null) => Vec::new(),
            Some(v) => v.as_array().cloned().ok_or_else(|| "scheduled_tasks 必须是数组".to_string())?,
        };
        let mut scheduled: Vec<ScheduledTask> = Vec::new();
        let mut schseen: HashSet<String> = HashSet::new();
        for (i, v) in schvals.iter().enumerate() {
            let mut sk: ScheduledTask = serde_json::from_value(v.clone()).map_err(|e| format!("scheduled_tasks 第{}项结构无效：{}", i + 1, e))?;
            if sk.id.trim().is_empty() || !schseen.insert(sk.id.clone()) { return Err(format!("scheduled_tasks 第{}项 id 无效或重复", i + 1)); }
            if !valid_ws.contains(&sk.workspace_id) { sk.workspace_id = DEFAULT_WORKSPACE_ID.to_string(); }
            scheduled.push(sk);
        }

        // ---- workspace files: only safe relative paths, size-capped, replace all old files ----
        let mut file_entries: Vec<(String, serde_json::Value)> = Vec::new();
        if let Some(v) = obj.get("workspace_files") {
            if !v.is_array() { return Err("workspace_files 必须是数组".into()); }
            let arr = v.as_array().unwrap();
            if !arr.is_empty() {
                for e in arr { file_entries.push((String::new(), e.clone())); }
            }
        }
        if file_entries.is_empty() {
            if let Some(leg) = obj.get("workspace").and_then(|v| v.as_array()) {
                for e in leg { file_entries.push(("default".to_string(), e.clone())); }
            } else if obj.get("workspace_files").is_none() {
                return Err("备份缺少 workspace_files（或旧版 workspace）数组".into());
            }
        }
        let mut files: Vec<(String, String, String)> = Vec::new();
        let mut fseen: HashSet<(String, String)> = HashSet::new();
        let mut total_file_bytes = 0usize;
        for (i, (legacy_ws, e)) in file_entries.iter().enumerate() {
            let eo = e.as_object().ok_or_else(|| format!("workspace_files 第{}项必须是对象", i + 1))?;
            let wsid = if legacy_ws.is_empty() { eo.get("workspace_id").and_then(|v| v.as_str()).unwrap_or("default").trim().to_string() } else { legacy_ws.clone() };
            if !valid_ws.contains(&wsid) { return Err(format!("workspace_files 第{}项工作区不存在：{}", i + 1, wsid)); }
            let rel = eo.get("name").or_else(|| eo.get("path")).and_then(|v| v.as_str()).ok_or_else(|| format!("workspace_files 第{}项缺少 name", i + 1))?.trim().to_string();
            if !backup_rel_path_ok(&rel) { return Err(format!("workspace_files 第{}项路径不安全或无效：{}", i + 1, rel)); }
            let content = eo.get("content").and_then(|v| v.as_str()).ok_or_else(|| format!("workspace_files 第{}项缺少文本 content", i + 1))?;
            if content.len() > 2_000_000 { return Err(format!("workspace_files 第{}项文件过大（>2MB）：{}", i + 1, rel)); }
            total_file_bytes = total_file_bytes.saturating_add(content.len());
            if total_file_bytes > 12_000_000 { return Err("备份内文件总大小超过 12MB 上限".into()); }
            if !fseen.insert((wsid.clone(), rel.clone())) { return Err(format!("workspace_files 有重复路径：{} / {}", wsid, rel)); }
            files.push((wsid, rel, content.to_string()));
        }
        let file_count = files.len();

        // ---- stage all new data, then swap atomically (best-effort rollback on failure) ----
        let tag = new_id("import");
        let stage = self.root.join(format!(".import-stage-{}", tag));
        let old_dir = self.root.join(format!(".import-old-{}", tag));
        let stage_result: Result<(), String> = (|| {
            fs::create_dir_all(stage.join("workspace")).map_err(|e| format!("create stage workspace: {}", e))?;
            fs::create_dir_all(stage.join("workspaces")).map_err(|e| format!("create stage workspaces: {}", e))?;
            for w in &workspaces {
                if w.id != DEFAULT_WORKSPACE_ID {
                    let d = stage.join("workspaces").join(&w.id).join("files");
                    fs::create_dir_all(&d).map_err(|e| format!("create stage {}: {}", w.id, e))?;
                }
            }
            for (wsid, rel, content) in &files {
                let base = if wsid == DEFAULT_WORKSPACE_ID { stage.join("workspace") } else { stage.join("workspaces").join(wsid).join("files") };
                let mut dest = base.clone();
                for seg in rel.split('/') { dest.push(seg); }
                if !dest.starts_with(&base) { return Err(format!("文件路径越界：{}", rel)); }
                if let Some(parent) = dest.parent() { fs::create_dir_all(parent).map_err(|e| format!("mkdir: {}", e))?; }
                fs::write(&dest, content.as_bytes()).map_err(|e| format!("write {}: {}", rel, e))?;
            }
            let put = |name: &str, data: Vec<u8>| -> Result<(), String> {
                fs::write(stage.join(name), data).map_err(|e| format!("write {}: {}", name, e))
            };
            let wf = WorkspaceFile { active_workspace: active_ws.clone(), workspaces: workspaces.clone() };
            put("workspaces.json", serde_json::to_vec_pretty(&wf).map_err(|e| e.to_string())?)?;
            put("config.json", serde_json::to_vec_pretty(&new_config).map_err(|e| e.to_string())?)?;
            put("sessions.json", serde_json::to_vec_pretty(&sessions).map_err(|e| e.to_string())?)?;
            put("memory.json", serde_json::to_vec_pretty(&memory).map_err(|e| e.to_string())?)?;
            put("todos.json", serde_json::to_vec_pretty(&todos).map_err(|e| e.to_string())?)?;
            put("scheduled_tasks.json", serde_json::to_vec_pretty(&scheduled).map_err(|e| e.to_string())?)?;
            put("notifications.json", b"[]".to_vec())?;
            Ok(())
        })();
        if let Err(e) = stage_result {
            let _ = fs::remove_dir_all(&stage);
            return Err(format!("导入准备失败（原数据未改）：{}", e));
        }

        let files_to_swap = ["config.json", "workspaces.json", "sessions.json", "memory.json", "todos.json", "scheduled_tasks.json", "notifications.json"];
        let dirs_to_swap = ["workspace", "workspaces"];
        let commit_result: Result<(), String> = (|| {
            fs::create_dir_all(&old_dir).map_err(|e| format!("create old dir: {}", e))?;
            for d in dirs_to_swap {
                let src = self.root.join(d);
                if src.exists() { fs::rename(&src, old_dir.join(d)).map_err(|e| format!("backup old {}: {}", d, e))?; }
            }
            for f in files_to_swap {
                let src = self.root.join(f);
                if src.exists() { fs::rename(&src, old_dir.join(f)).map_err(|e| format!("backup old {}: {}", f, e))?; }
            }
            for d in dirs_to_swap {
                let src = stage.join(d);
                let dst = self.root.join(d);
                if src.exists() { fs::rename(&src, &dst).map_err(|e| format!("install new {}: {}", d, e))?; }
                else if d == "workspace" { fs::create_dir_all(&dst).map_err(|e| format!("install new workspace: {}", e))?; }
            }
            for f in files_to_swap {
                let src = stage.join(f);
                if src.exists() { fs::rename(&src, self.root.join(f)).map_err(|e| format!("install new {}: {}", f, e))?; }
            }
            Ok(())
        })();
        if let Err(e) = commit_result {
            // best-effort rollback of whatever moved before the failure
            for d in dirs_to_swap {
                let dst = self.root.join(d);
                if dst.exists() { let _ = fs::remove_dir_all(&dst); }
                let old = old_dir.join(d);
                if old.exists() { let _ = fs::rename(&old, &dst); }
            }
            for f in files_to_swap {
                let dst = self.root.join(f);
                if dst.exists() { let _ = fs::remove_file(&dst); }
                let old = old_dir.join(f);
                if old.exists() { let _ = fs::rename(&old, &dst); }
            }
            let _ = fs::remove_dir_all(&stage);
            let _ = fs::remove_dir_all(&old_dir);
            return Err(format!("导入写入失败，已尝试回滚原数据：{}", e));
        }
        let _ = fs::remove_dir_all(&stage);
        let _ = fs::remove_dir_all(&old_dir);

        let summary = BackupImportSummary {
            workspaces: workspaces.len(), sessions: sessions.len(), memory: memory.len(), todos: todos.len(),
            scheduled_tasks: scheduled.len(), files: file_count,
            providers_with_key: new_config.providers.iter().filter(|p| !p.api_key.trim().is_empty()).count(),
            active_workspace: active_ws.clone(),
        };
        let mut g = self.inner.lock().unwrap();
        g.config = new_config;
        g.workspaces = workspaces;
        g.active_workspace = active_ws;
        g.sessions = sessions;
        g.memory = memory;
        g.todos = todos;
        g.scheduled_tasks = scheduled;
        g.notifications.clear();
        drop(g);
        // v30: clear any old phone snapshots and ask the Android bridge to stop.
        crate::phone::clear_all_snaps(self);
        crate::phone::bridge_stop_sync(self);
        // v32: backups do not include extension state. Never leave code plugins auto-enabled
        // after a backup import; disable them so the user explicitly re-enables (with the
        // permission confirmation) and no code plugin can act/connect as a side effect.
        {
            let mut ext = self.extensions.lock().unwrap();
            let mut changed = false;
            for p in ext.code_plugins.iter_mut() {
                if p.enabled { p.enabled = false; p.updated_at = now_ts(); changed = true; }
            }
            // v40: same fail-closed rule for offline TTS voice packs after backup import; user re-enables explicitly.
            for t in ext.tts.iter_mut() {
                if t.enabled { t.enabled = false; t.updated_at = now_ts(); changed = true; }
            }
            if changed { let _ = crate::extensions::write_extensions_file(&self.root, &ext); }
            let _ = std::fs::remove_file(crate::tts::tts_active_path(self.root()));
        }
        Ok(summary)
    }
}

/// v19: enforce at most one active node per (workspace, normalized slot). Legacy/imported
/// duplicates are folded into the keeper (prefer non-resolved, then newest); losers keep
/// their history with status superseded + superseded_by, and are listed in keeper.supersedes.
fn repair_duplicate_active_slots(memory: &mut Vec<MemoryNode>) -> bool {
    let mut groups: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (i, m) in memory.iter().enumerate() {
        if m.status != "active" { continue; }
        if let Some(slot) = normalized_optional(m.slot.as_deref()) {
            groups.entry((m.workspace_id.clone(), slot)).or_default().push(i);
        }
    }
    let mut changed = false;
    for (_key, indices) in groups {
        if indices.len() < 2 { continue; }
        let mut keeper = indices[0];
        for &i in &indices[1..] {
            let cand = &memory[i];
            let cur = &memory[keeper];
            let cand_open = !memory_is_resolved(cand);
            let cur_open = !memory_is_resolved(cur);
            let better = if cand_open != cur_open { cand_open } else {
                let ct = cand.updated_at.max(cand.created_at);
                let kt = cur.updated_at.max(cur.created_at);
                if ct != kt { ct > kt } else { cand.id > cur.id }
            };
            if better { keeper = i; }
        }
        let keep_id = memory[keeper].id.clone();
        let mut folded: Vec<String> = Vec::new();
        for &i in &indices {
            if i == keeper { continue; }
            let old = &mut memory[i];
            if old.status != "active" { continue; }
            let old_id = old.id.clone();
            old.status = "superseded".into();
            old.superseded_by = Some(keep_id.clone());
            folded.push(old_id);
            changed = true;
        }
        let k = &mut memory[keeper];
        for old_id in folded {
            if !k.supersedes.contains(&old_id) { k.supersedes.push(old_id); }
        }
    }
    changed
}

fn normalize_memory_key(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn normalized_optional(s: Option<&str>) -> Option<String> {
    let v = normalize_memory_key(s.unwrap_or(""));
    if v.is_empty() { None } else { Some(v) }
}

fn normalize_memory_draft(mut d: MemoryDraft) -> Result<MemoryDraft, String> {
    let mut detail = d.detail.trim().to_string();
    let mut summary = d.summary.trim().to_string();
    if detail.is_empty() && summary.is_empty() {
        // v14 memory_save only sent `text`; callers map it into detail. Be forgiving here too.
        detail = d.quote.trim().to_string();
    }
    if detail.is_empty() && summary.is_empty() { return Err("记忆内容不能为空（需要 summary 或 detail）".into()); }
    if detail.is_empty() { detail = summary.clone(); }
    if summary.is_empty() { summary = crate::tools::truncate_chars(&detail, 100); }
    let kind_raw = d.kind.trim().to_lowercase();
    let kind = if kind_raw.is_empty() { "note".to_string() } else { crate::tools::truncate_chars(&kind_raw, 24) };
    let topic = if d.topic.trim().is_empty() { "未分类".to_string() } else { crate::tools::truncate_chars(d.topic.trim(), 80) };
    d.kind = kind;
    d.topic = topic;
    d.summary = crate::tools::truncate_chars(&summary, 160);
    d.detail = crate::tools::truncate_chars(&detail, 4000);
    d.quote = crate::tools::truncate_chars(d.quote.trim(), 500);
    d.slot = d.slot.as_deref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).map(|s| crate::tools::truncate_chars(&s, 80));
    d.keywords = normalize_keywords(d.keywords);
    d.resolution = match d.resolution.as_deref() {
        Some(v) => resolution_from_value(&serde_json::Value::String(v.to_string())),
        None => None,
    };
    Ok(d)
}

/// Accept a JSON string array or a comma/顿号/semicolon-separated string for keywords.
pub fn keywords_from_value(v: &serde_json::Value) -> Vec<String> {
    match v {
        serde_json::Value::Array(items) => items.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect(),
        serde_json::Value::String(s) => s.split([',', '，', '、', ';', '；', '|', '\n']).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        _ => Vec::new(),
    }
}

fn normalize_keywords(list: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in list {
        let item = crate::tools::truncate_chars(raw.trim(), 40);
        if item.is_empty() { continue; }
        let key = item.to_lowercase();
        if seen.insert(key) { out.push(item); }
        if out.len() >= 12 { break; }
    }
    out
}

fn normalize_memory_source(s: &mut MemorySource, now: u64) {
    s.origin = s.origin.trim().to_lowercase();
    if s.origin.is_empty() { s.origin = "manual".into(); }
    if s.label.trim().is_empty() { s.label = memory_source_label(&s.origin).to_string(); }
    s.label = crate::tools::truncate_chars(s.label.trim(), 40);
    s.session_id = s.session_id.trim().to_string();
    s.session_title = crate::tools::truncate_chars(s.session_title.trim(), 120);
    s.quote = crate::tools::truncate_chars(s.quote.trim(), 500);
    if s.created_at == 0 { s.created_at = now; }
}

fn normalize_memory_sim_text(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

fn normalize_memory_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn memory_is_duplicate(node: &MemoryNode, d: &MemoryDraft) -> bool {
    normalize_memory_text(&node.summary) == normalize_memory_text(&d.summary)
        && normalize_memory_text(&node.detail) == normalize_memory_text(&d.detail)
}

/// 0..1 summary similarity used only after topic equality. Exact after punctuation
/// normalization = 1; containment (shorter >= 3 chars) = 0.9; else char-bigram Jaccard.
fn memory_summary_similarity(a: &str, b: &str) -> f64 {
    let x = normalize_memory_sim_text(a);
    let y = normalize_memory_sim_text(b);
    if x.is_empty() || y.is_empty() { return 0.0; }
    if x == y { return 1.0; }
    let (short, long) = if x.chars().count() <= y.chars().count() { (&x, &y) } else { (&y, &x) };
    if short.chars().count() >= 3 && long.contains(short.as_str()) { return 0.9; }
    let xc: Vec<char> = x.chars().collect(); let yc: Vec<char> = y.chars().collect();
    let xg: HashSet<(char, char)> = xc.windows(2).map(|w| (w[0], w[1])).collect();
    let yg: HashSet<(char, char)> = yc.windows(2).map(|w| (w[0], w[1])).collect();
    let bigram = if xg.is_empty() || yg.is_empty() { 0.0 } else {
        let inter = xg.intersection(&yg).count() as f64;
        let union = xg.union(&yg).count() as f64;
        if union == 0.0 { 0.0 } else { inter / union }
    };
    // Character LCS catches short Chinese template changes such as 喜欢喝X -> 喜欢喝Y.
    let mut prev = vec![0usize; yc.len() + 1];
    for i in 1..=xc.len() {
        let mut cur = vec![0usize; yc.len() + 1];
        for j in 1..=yc.len() {
            cur[j] = if xc[i - 1] == yc[j - 1] { prev[j - 1] + 1 } else { prev[j].max(cur[j - 1]) };
        }
        prev = cur;
    }
    let lcs = prev[yc.len()] as f64 / (short.chars().count().max(1)) as f64;
    bigram.max(lcs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store() -> (Store, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        (Store::open(d.path()).unwrap(), d)
    }

    /// Write a config.json the way an older build would have, then open it.
    fn open_with_stored(config: serde_json::Value) -> (Store, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("config.json"), config.to_string()).unwrap();
        (Store::open(d.path()).unwrap(), d)
    }

    #[test]
    fn migrates_the_old_default_8_to_16_once() {
        let (s, _d) = open_with_stored(json!({"base_url":"https://x/v1","model":"m","max_tool_rounds":8}));
        assert_eq!(s.config().max_tool_rounds, 16);
        assert!(s.config().rounds_migrated);
    }

    #[test]
    fn keeps_every_other_manual_value() {
        for v in [0u64, 1, 4, 7, 9, 12, 16, 32] {
            let (s, _d) = open_with_stored(json!({"max_tool_rounds": v}));
            assert_eq!(s.config().max_tool_rounds, v as usize, "value {} must be kept", v);
        }
    }

    #[test]
    fn migration_does_not_run_twice() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("config.json"),
            json!({"max_tool_rounds": 8}).to_string(),
        )
        .unwrap();
        {
            let s = Store::open(d.path()).unwrap();
            assert_eq!(s.config().max_tool_rounds, 16);
            // the user now deliberately picks 8 again
            s.update_config(&json!({"max_tool_rounds": 8})).unwrap();
        }
        let s2 = Store::open(d.path()).unwrap();
        assert_eq!(s2.config().max_tool_rounds, 8, "a later deliberate 8 must survive a restart");
    }

    #[test]
    fn migration_is_persisted_so_the_file_records_it() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("config.json"),
            json!({"max_tool_rounds": 8}).to_string(),
        )
        .unwrap();
        let _ = Store::open(d.path()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(d.path().join("config.json")).unwrap()).unwrap();
        assert_eq!(raw["max_tool_rounds"], 16);
        assert_eq!(raw["rounds_migrated"], true);
    }

    #[test]
    fn a_missing_config_still_gets_the_new_default() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path()).unwrap();
        assert_eq!(s.config().max_tool_rounds, 16);
    }

    #[test]
    fn effort_is_validated_against_the_allowlist() {
        assert_eq!(normalize_effort(""), Some(String::new()));
        assert_eq!(normalize_effort("  HIGH "), Some("high".to_string()));
        for ok in ["none", "low", "medium", "high"] {
            assert_eq!(normalize_effort(ok), Some(ok.to_string()));
        }
        for bad in ["extreme", "max", "1", "highh", "medium "] {
            let r = normalize_effort(bad);
            if bad == "medium " {
                assert_eq!(r, Some("medium".to_string()));
            } else {
                assert!(r.is_none(), "should reject {:?}", bad);
            }
        }
    }

    #[test]
    fn config_rejects_unknown_effort_and_keeps_known_one() {
        let (s, _d) = store();
        let bad = s.update_config(&json!({"reasoning_effort": "extreme"}));
        assert!(bad.is_err());
        assert!(s.config().reasoning_effort.is_empty());
        s.update_config(&json!({"reasoning_effort": "high"})).unwrap();
        assert_eq!(s.config().reasoning_effort, "high");
        s.update_config(&json!({"reasoning_effort": ""})).unwrap();
        assert_eq!(s.config().reasoning_effort, "");
        s.update_config(&json!({"reasoning_effort": null})).unwrap();
        assert_eq!(s.config().reasoning_effort, "");
    }

    #[test]
    fn defaults_are_budget_500000_and_16_rounds() {
        let (s, _d) = store();
        let c = s.config();
        assert_eq!(c.context_budget, 500_000);
        assert_eq!(c.max_tool_rounds, 16);
        assert!(c.reasoning_effort.is_empty());
        assert!(c.reader_proxy.is_empty());
        // a fresh store has nothing to migrate, but the one-time flag is already set
        assert!(c.budget_migrated);
    }

    #[test]
    fn budget_migrates_old_defaults_once() {
        for old in [7000usize, 16000] {
            let (s, _d) = open_with_stored(json!({"context_budget": old}));
            assert_eq!(s.config().context_budget, 500_000, "old default {} must migrate", old);
            assert!(s.config().budget_migrated);
        }
        // any value at or below the old ceiling is treated as an old default
        let (s, _d) = open_with_stored(json!({"context_budget": 500}));
        assert_eq!(s.config().context_budget, 500_000);
    }

    #[test]
    fn budget_keeps_manual_values_above_the_ceiling() {
        for v in [20_000u64, 32_000, 200_000, 500_000, 1_000_000] {
            let (s, _d) = open_with_stored(json!({"context_budget": v}));
            assert_eq!(s.config().context_budget, v as usize, "manual {} must be kept", v);
        }
    }

    #[test]
    fn budget_migration_does_not_run_twice() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("config.json"),
            json!({"context_budget": 7000}).to_string(),
        )
        .unwrap();
        {
            let s = Store::open(d.path()).unwrap();
            assert_eq!(s.config().context_budget, 500_000);
            // the user now deliberately picks a small budget
            s.update_config(&json!({"context_budget": 8000})).unwrap();
        }
        let s2 = Store::open(d.path()).unwrap();
        assert_eq!(s2.config().context_budget, 8000, "a later deliberate value must survive");
    }

    #[test]
    fn budget_migration_leaves_key_and_rounds_alone() {
        let (s, _d) = open_with_stored(json!({
            "base_url": "https://x/v1",
            "model": "m",
            "api_key": "sk-keepme-123456",
            "context_budget": 7000,
            "max_tool_rounds": 4
        }));
        let c = s.config();
        assert_eq!(c.context_budget, 500_000);
        assert_eq!(c.api_key, "sk-keepme-123456");
        assert_eq!(c.base_url, "https://x/v1");
        assert_eq!(c.model, "m");
        assert_eq!(c.max_tool_rounds, 4, "a manual round count must not be touched");
    }

    #[test]
    fn budget_clamp_is_500_to_1000000() {
        let (s, _d) = store();
        s.update_config(&json!({"context_budget": 9_999_999})).unwrap();
        assert_eq!(s.config().context_budget, 1_000_000);
        s.update_config(&json!({"context_budget": 10})).unwrap();
        assert_eq!(s.config().context_budget, 500);
    }

    #[test]
    fn rounds_clamp_to_32_and_keep_saved_small_values() {
        let (s, _d) = store();
        s.update_config(&json!({"max_tool_rounds": 99})).unwrap();
        assert_eq!(s.config().max_tool_rounds, 32);
        s.update_config(&json!({"max_tool_rounds": 8})).unwrap();
        assert_eq!(s.config().max_tool_rounds, 8);
        s.update_config(&json!({"max_tool_rounds": 0})).unwrap();
        assert_eq!(s.config().max_tool_rounds, 0);
    }

    #[test]
    fn reader_proxy_roundtrips() {
        let (s, _d) = store();
        let c = s.update_config(&json!({"reader_proxy": "  https://r.jina.ai/  "})).unwrap();
        assert_eq!(c.reader_proxy, "https://r.jina.ai/");
        assert!(s.update_config(&json!({"reader_proxy": ""})).unwrap().reader_proxy.is_empty());
    }

    #[test]
    fn masks_api_key() {
        assert_eq!(mask_key(""), "");
        assert_eq!(mask_key("short"), "*****");
        let m = mask_key("sk-abcdefghijklmnop");
        assert!(m.starts_with("sk-") && m.ends_with("mnop"));
        assert!(!m.contains("abcdefghij"));
    }

    #[test]
    fn config_roundtrip_keeps_key_and_masks_it() {
        let (s, _d) = store();
        let pub1 = s
            .update_config(&json!({"base_url":"https://x/v1/","model":"m","api_key":"sk-1234567890"}))
            .unwrap();
        assert!(pub1.has_key);
        assert!(!pub1.api_key_masked.contains("1234567890"));
        assert_eq!(pub1.base_url, "https://x/v1");
        s.update_config(&json!({"api_key":""})).unwrap();
        assert_eq!(s.config().api_key, "sk-1234567890");
        s.update_config(&json!({"clear_api_key": true})).unwrap();
        assert!(s.config().api_key.is_empty());
    }

    #[test]
    fn config_survives_reopen() {
        let d = tempfile::tempdir().unwrap();
        {
            let s = Store::open(d.path()).unwrap();
            s.update_config(&json!({"api_key":"sk-persist-123456","model":"mm"}))
                .unwrap();
        }
        let s2 = Store::open(d.path()).unwrap();
        assert_eq!(s2.config().api_key, "sk-persist-123456");
        assert_eq!(s2.config().model, "mm");
    }

    #[test]
    fn rejects_path_traversal() {
        let (s, _d) = store();
        for bad in ["../evil.txt", "a/../../evil", "/etc/passwd", "C:\\Windows\\win.ini", "", "   "] {
            assert!(s.resolve_ws(bad).is_err(), "should reject {:?}", bad);
        }
        assert!(s.resolve_ws("notes/a.txt").is_ok());
    }

    #[test]
    fn workspace_write_read_append_list() {
        let (s, _d) = store();
        s.ws_write("notes/a.txt", "hello", "overwrite").unwrap();
        s.ws_write("notes/a.txt", " world", "append").unwrap();
        assert_eq!(s.ws_read("notes/a.txt").unwrap(), "hello world");
        let listing = s.ws_list("").unwrap();
        assert!(listing.contains("notes/"));
        s.save_attachment("pic.png", &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1]).unwrap();
        let listing2 = s.ws_list("").unwrap();
        assert!(listing2.contains("pic.png") && listing2.contains(", image)"), "{}", listing2);
        assert!(s.ws_write("../escape.txt", "x", "overwrite").is_err());
    }

    #[test]
    fn memory_and_todo_crud() {
        let (s, _d) = store();
        let m = s.memory_save("user likes tea").unwrap();
        assert_eq!(s.memory_search("TEA").len(), 1);
        assert_eq!(s.memory_search("coffee").len(), 0);
        assert!(s.memory_save("   ").is_err());
        assert!(s.memory_delete(&m.id).unwrap());
        let t = s.todo_add("buy milk").unwrap();
        assert!(s.todo_done(&t.id, true).unwrap());
        assert!(s.todo_list()[0].done);
        assert!(s.todo_delete(&t.id).unwrap());
        assert!(s.todo_list().is_empty());
    }

    #[test]
    fn update_session_handles_flags_and_prompt() {
        let (s, _d) = store();
        let sess = s.new_session("t").unwrap();
        let out = s
            .update_session(&sess.id, None, Some(true), Some(false), Some(Some("  只对这个会话  ".into())))
            .unwrap();
        assert!(out.pinned);
        assert!(!out.archived);
        assert_eq!(out.prompt.as_deref(), Some("只对这个会话"));

        // clearing the prompt
        let out = s.update_session(&sess.id, None, None, None, Some(None)).unwrap();
        assert!(out.prompt.is_none());
        // an empty string also clears
        let out = s
            .update_session(&sess.id, None, None, None, Some(Some("   ".into())))
            .unwrap();
        assert!(out.prompt.is_none());
        // omitted fields are untouched
        let out = s.update_session(&sess.id, None, None, None, None).unwrap();
        assert!(out.pinned);
        // title still validated
        assert!(s.update_session(&sess.id, Some("  "), None, None, None).is_err());
        assert!(s.update_session("nope", None, Some(true), None, None).is_err());
    }

    #[test]
    fn filtered_lists_and_pinned_sorting() {
        let (s, _d) = store();
        let a = s.new_session("a").unwrap();
        let b = s.new_session("b").unwrap();
        let c = s.new_session("c").unwrap();
        s.update_session(&b.id, None, Some(true), None, None).unwrap();
        s.update_session(&c.id, None, None, Some(true), None).unwrap();

        let active = s.sessions_filtered(Some(false));
        assert_eq!(active.len(), 2);
        // pinned first
        assert_eq!(active[0].id, b.id);

        let archived = s.sessions_filtered(Some(true));
        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0].id, c.id);

        assert_eq!(s.sessions_filtered(None).len(), 3);
        // unpinning drops it back into plain time order (all three share a second
        // here, so only assert membership, not the exact order)
        s.update_session(&b.id, None, Some(false), None, None).unwrap();
        let active2 = s.sessions_filtered(Some(false));
        assert!(active2.iter().all(|x| !x.pinned));
        assert_eq!(active2.len(), 2);
        assert!(active2.iter().any(|x| x.id == a.id));
        assert!(active2.iter().any(|x| x.id == b.id));
    }

    #[test]
    fn old_session_files_load_without_the_new_fields() {
        let d = tempfile::tempdir().unwrap();
        // exactly what an older build wrote
        fs::write(
            d.path().join("sessions.json"),
            r#"[{"id":"s-old","title":"旧会话","created_at":1,"updated_at":2,"messages":[]}]"#,
        )
        .unwrap();
        let s = Store::open(d.path()).unwrap();
        let got = s.session("s-old").unwrap();
        assert!(!got.pinned);
        assert!(!got.archived);
        assert!(got.prompt.is_none());
    }

    #[test]
    fn rename_session_validates_and_truncates() {
        let (s, _d) = store();
        let sess = s.new_session("old").unwrap();
        assert_eq!(s.rename_session(&sess.id, "  新标题  ").unwrap(), "新标题");
        assert_eq!(s.session(&sess.id).unwrap().title, "新标题");
        assert!(s.rename_session(&sess.id, "   ").is_err());
        assert!(s.rename_session("nope", "x").is_err());
        let long = "字".repeat(200);
        let got = s.rename_session(&sess.id, &long).unwrap();
        assert_eq!(got.chars().count(), 60);
    }

    #[test]
    fn save_attachment_sanitises_and_dedupes_names() {
        let (s, _d) = store();
        assert_eq!(s.save_attachment("a.txt", b"one").unwrap(), "a.txt");
        // same name again gets a suffix instead of overwriting
        assert_eq!(s.save_attachment("a.txt", b"two").unwrap(), "a-1.txt");
        assert_eq!(s.ws_read("a.txt").unwrap(), "one");
        assert_eq!(s.ws_read("a-1.txt").unwrap(), "two");
        // path separators and traversal are stripped
        let n = s.save_attachment("../../evil.txt", b"x").unwrap();
        assert!(!n.contains('/') && !n.contains('\\') && !n.contains(".."));
        assert!(s.resolve_ws(&n).unwrap().starts_with(s.workspace_dir()));
        // dotfiles and empty names are refused
        assert!(s.save_attachment("...", b"x").is_err());
        assert!(s.save_attachment("", b"x").is_err());
        assert!(s.save_attachment("a.txt", b"").is_err());
    }

    #[test]
    fn read_attachment_roundtrips() {
        let (s, _d) = store();
        let n = s.save_attachment("p.png", &[0u8, 1, 2, 255]).unwrap();
        assert_eq!(s.read_attachment(&n).unwrap(), vec![0u8, 1, 2, 255]);
        assert!(s.read_attachment("missing.png").is_err());
        assert!(s.read_attachment("../config.json").is_err());
    }

    #[test]
    fn session_append_and_title() {
        let (s, _d) = store();
        let sess = s.new_session("").unwrap();
        s.append_message(&sess.id, Message::new("user", "hello there"))
            .unwrap();
        let got = s.session(&sess.id).unwrap();
        assert_eq!(got.messages.len(), 1);
        assert_eq!(got.title, "hello there");
        assert!(s.delete_session(&sess.id).unwrap());
        assert!(s.append_message(&sess.id, Message::new("user", "x")).is_err());
    }

    #[test]
    fn v8_migrates_legacy_data_into_default_workspace() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("config.json"), json!({"base_url":"https://x/v1","model":"m","workspace_prompt":"旧工作区提示","rounds_migrated":true,"budget_migrated":true}).to_string()).unwrap();
        fs::write(d.path().join("sessions.json"), r#"[{"id":"s-old","title":"旧会话","created_at":1,"updated_at":2,"messages":[]}]"#).unwrap();
        fs::write(d.path().join("memory.json"), r#"[{"id":"m-old","text":"旧记忆","created_at":1}]"#).unwrap();
        fs::write(d.path().join("todos.json"), r#"[{"id":"t-old","text":"旧待办","done":false,"created_at":1}]"#).unwrap();
        fs::create_dir_all(d.path().join("workspace")).unwrap();
        fs::write(d.path().join("workspace").join("old.txt"), "旧文件").unwrap();
        let s = Store::open(d.path()).unwrap();
        let ws = s.workspaces();
        assert_eq!(ws.len(), 1);
        assert_eq!(ws[0].id, DEFAULT_WORKSPACE_ID);
        assert_eq!(ws[0].name, DEFAULT_WORKSPACE_NAME);
        assert_eq!(ws[0].prompt, "旧工作区提示");
        assert_eq!(s.active_workspace_id(), "default");
        let old = s.session("s-old").unwrap();
        assert_eq!(old.workspace_id, "default");
        assert!(old.messages.is_empty());
        let mem = s.memory_all();
        assert_eq!(mem.len(), 1);
        assert_eq!(mem[0].text, "旧记忆");
        assert_eq!(mem[0].workspace_id, "default");
        let todos = s.todos_all();
        assert_eq!(todos.len(), 1);
        assert_eq!(todos[0].text, "旧待办");
        assert_eq!(todos[0].workspace_id, "default");
        assert_eq!(s.ws_read("old.txt").unwrap(), "旧文件");
        let raw: serde_json::Value = serde_json::from_str(&fs::read_to_string(d.path().join("config.json")).unwrap()).unwrap();
        assert_eq!(raw["workspace_prompt"], "旧工作区提示");
        assert!(d.path().join("workspaces.json").exists());
        drop(s);
        // reopening must not duplicate the default workspace or lose data
        let s2 = Store::open(d.path()).unwrap();
        assert_eq!(s2.workspaces().len(), 1);
        assert_eq!(s2.session("s-old").unwrap().workspace_id, "default");
        assert_eq!(s2.workspaces()[0].prompt, "旧工作区提示");
    }

    #[test]
    fn v8_repairs_unknown_workspace_ids_and_active() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("workspaces.json"), json!({"active_workspace":"ghost","workspaces":[{"id":"w-keep","name":"保留区","prompt":"保留提示"}]}).to_string()).unwrap();
        fs::write(d.path().join("sessions.json"), json!([{"id":"s-ghost","workspace_id":"ghost","title":"幽灵","created_at":1,"updated_at":2,"messages":[]},{"id":"s-keep","workspace_id":"w-keep","title":"保留","created_at":1,"updated_at":3,"messages":[]}]).to_string()).unwrap();
        fs::write(d.path().join("memory.json"), json!([{"id":"m-ghost","workspace_id":"ghost","text":"幽灵记忆","created_at":1}]).to_string()).unwrap();
        fs::write(d.path().join("todos.json"), json!([{"id":"t-ghost","workspace_id":"ghost","text":"幽灵待办","done":false,"created_at":1}]).to_string()).unwrap();
        let s = Store::open(d.path()).unwrap();
        let ws = s.workspaces();
        assert_eq!(ws.len(), 2);
        assert_eq!(ws[0].id, "default");
        assert_eq!(ws[1].id, "w-keep");
        assert_eq!(s.active_workspace_id(), "default");
        assert_eq!(s.session("s-ghost").unwrap().workspace_id, "default");
        assert_eq!(s.session("s-keep").unwrap().workspace_id, "w-keep");
        assert_eq!(s.memory_all()[0].workspace_id, "default");
        assert_eq!(s.todos_all()[0].workspace_id, "default");
        assert_eq!(s.workspaces_public()[1].session_count, 1);
    }

    #[test]
    fn v8_workspace_crud_isolation_and_cascade() {
        let (s, _d) = store();
        let def_s = s.new_session("默认会话").unwrap();
        let def_m = s.memory_save("默认记忆").unwrap();
        let _def_t = s.todo_add("默认待办").unwrap();
        s.ws_write("default.txt", "D", "overwrite").unwrap();
        let a = s.create_workspace(" 工作 A ", "工作A提示").unwrap();
        assert_eq!(a.name, "工作 A");
        assert_eq!(a.prompt, "工作A提示");
        assert!(!a.is_default);
        assert_eq!(s.active_workspace_id(), "default");
        assert!(s.create_workspace("工作 A", "").is_err());
        assert!(s.create_workspace("   ", "").is_err());
        assert!(s.create_workspace(&"长".repeat(41), "").is_err());
        assert!(s.create_workspace("合法名", &"长".repeat(8001)).is_err());
        s.activate_workspace(&a.id).unwrap();
        let sa = s.new_session("A 会话").unwrap();
        assert_eq!(sa.workspace_id, a.id);
        assert_eq!(s.sessions_filtered(None).len(), 1);
        assert_eq!(s.sessions_filtered(None)[0].id, sa.id);
        assert_eq!(s.sessions_filtered_in("default", None).len(), 1);
        assert_eq!(s.sessions_filtered_in("default", None)[0].id, def_s.id);
        let ma = s.memory_save("A 记忆").unwrap();
        assert_eq!(ma.workspace_id, a.id);
        assert_eq!(s.memory_list()[0].text, "A 记忆");
        assert_eq!(s.memory_list_in("default")[0].id, def_m.id);
        let ta = s.todo_add("A 待办").unwrap();
        assert_eq!(ta.workspace_id, a.id);
        assert_eq!(s.todo_list()[0].text, "A 待办");
        assert_eq!(s.todo_list_in("default").len(), 1);
        s.ws_write("a/one.txt", "A file", "overwrite").unwrap();
        assert_eq!(s.ws_read("a/one.txt").unwrap(), "A file");
        assert!(s.ws_read_in("default", "a/one.txt").is_err());
        assert_eq!(s.ws_read_in("default", "default.txt").unwrap(), "D");
        assert!(s.ws_list_in(&a.id, "").unwrap().contains("a/"));
        // Active-workspace wrappers must not touch another workspace by stale id.
        assert!(s.update_session(&def_s.id, None, Some(true), None, None).is_err());
        assert!(!s.delete_session(&def_s.id).unwrap());
        assert!(!s.memory_delete(&def_m.id).unwrap());
        let up = s.update_workspace(&a.id, Some("B 计划"), Some(Some("新提示"))).unwrap();
        assert_eq!(up.name, "B 计划");
        assert_eq!(up.prompt, "新提示");
        let pub_a = s.workspace_public(&a.id).unwrap();
        assert_eq!(pub_a.session_count, 1);
        assert_eq!(pub_a.memory_count, 1);
        assert_eq!(pub_a.todo_count, 1);
        assert_eq!(pub_a.file_count, 1);
        assert_eq!(s.workspace_public("default").unwrap().session_count, 1);
        assert_eq!(s.workspace_public("default").unwrap().file_count, 1);
        assert!(s.delete_workspace(&a.id, false).unwrap_err().contains("确认"));
        assert!(s.delete_workspace(DEFAULT_WORKSPACE_ID, true).is_err());
        assert!(s.workspace(&a.id).is_some());
        let sum = s.delete_workspace(&a.id, true).unwrap();
        assert_eq!((sum.removed_sessions, sum.removed_memory, sum.removed_todos, sum.removed_files), (1, 1, 1, 1));
        assert_eq!(sum.active_workspace, "default");
        assert_eq!(s.active_workspace_id(), "default");
        assert!(s.workspace(&a.id).is_none());
        assert!(s.session(&sa.id).is_none());
        assert_eq!(s.memory_list().len(), 1);
        assert_eq!(s.todo_list().len(), 1);
        assert_eq!(s.ws_read("default.txt").unwrap(), "D");
        assert_eq!(s.workspaces().len(), 1);
        assert!(s.delete_workspace(DEFAULT_WORKSPACE_ID, true).is_err());
    }

    #[test]
    fn v8_active_workspace_and_prompt_alias_persist_across_restart() {
        let d = tempfile::tempdir().unwrap();
        let wid;
        {
            let s = Store::open(d.path()).unwrap();
            let b = s.create_workspace("工作 B", "B 初").unwrap();
            s.update_workspace(&b.id, None, Some(Some("B 改"))).unwrap();
            s.activate_workspace(&b.id).unwrap();
            s.update_config(&json!({"workspace_prompt":"默认改"})).unwrap();
            wid = b.id;
            assert_eq!(s.workspace("default").unwrap().prompt, "默认改");
            assert_eq!(s.workspace(&wid).unwrap().prompt, "B 改");
        }
        let s2 = Store::open(d.path()).unwrap();
        assert_eq!(s2.active_workspace_id(), wid);
        assert_eq!(s2.workspace(&wid).unwrap().prompt, "B 改");
        assert_eq!(s2.workspace("default").unwrap().prompt, "默认改");
        assert_eq!(s2.config().workspace_prompt, "默认改");
        assert_eq!(s2.config_public().workspace_prompt, "默认改");
        assert_eq!(s2.config_public().active_workspace, wid);
        assert_eq!(s2.workspaces().len(), 2);
    }

    #[test]
    fn v8_ws_snapshot_is_recursive_and_skips_binary() {
        let (s, d) = store();
        let a = s.create_workspace("快照区", "").unwrap();
        s.ws_write_in(&a.id, "dir/n.md", "nested", "overwrite").unwrap();
        let files_dir = d.path().join("workspaces").join(&a.id).join("files");
        fs::write(files_dir.join("bin.dat"), [0xffu8, 0xfe, 0x00]).unwrap();
        let snap = s.ws_snapshot(&a.id);
        assert_eq!(snap, vec![("dir/n.md".to_string(), "nested".to_string())]);
        assert_eq!(s.workspace_public(&a.id).unwrap().file_count, 2);
    }


    #[test]
    fn v10_migrates_legacy_single_provider_preserving_fields() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("config.json"), json!({
            "base_url": "https://legacy.example/v1", "model": "legacy-model",
            "api_key": "sk-legacy-123456789", "rounds_migrated": true, "budget_migrated": true
        }).to_string()).unwrap();
        let s = Store::open(d.path()).unwrap();
        let c = s.config();
        assert_eq!(c.providers.len(), 1);
        let p = &c.providers[0];
        assert_eq!(p.id, "default");
        assert_eq!(p.name, "默认");
        assert_eq!(p.base_url, "https://legacy.example/v1");
        assert_eq!(p.model, "legacy-model");
        assert_eq!(p.api_key, "sk-legacy-123456789");
        assert_eq!(c.active_provider, "default");
        assert_eq!(c.base_url, p.base_url);
        assert_eq!(c.model, p.model);
        assert_eq!(c.api_key, p.api_key);
        let pubc = s.config_public();
        assert_eq!(pubc.providers.len(), 1);
        assert!(pubc.providers[0].active);
        assert!(pubc.providers[0].has_key);
        assert!(!serde_json::to_string(&pubc).unwrap().contains("sk-legacy-123456789"));
        let raw: Value = serde_json::from_str(&fs::read_to_string(d.path().join("config.json")).unwrap()).unwrap();
        assert_eq!(raw["providers"][0]["api_key"], "sk-legacy-123456789");
        assert_eq!(raw["providers"][0]["name"], "默认");
        assert_eq!(raw["active_provider"], "default");
        drop(s);
        let s2 = Store::open(d.path()).unwrap();
        let c2 = s2.config();
        assert_eq!(c2.providers.len(), 1);
        assert_eq!(c2.providers[0].api_key, "sk-legacy-123456789");
        assert_eq!(c2.providers[0].model, "legacy-model");
    }

    #[test]
    fn v10_provider_crud_masks_keys_and_blank_patch_keeps_values() {
        let (s, _d) = store();
        let default_id = s.active_provider_id();
        let created = s.create_provider("火山方舟", "https://ark.example/api/plan/v3/", "deepseek-v4.1-flash", "sk-plan-secret-1234").unwrap();
        assert!(!created.active);
        assert!(created.has_key);
        assert_eq!(created.base_url, "https://ark.example/api/plan/v3");
        assert!(!serde_json::to_string(&created).unwrap().contains("sk-plan-secret-1234"));
        assert_eq!(s.active_provider_id(), default_id, "creating must not switch active");
        let same = s.update_provider(&created.id, &json!({"name": "火山方舟 Agent Plan", "api_key": "", "base_url": "", "model": ""})).unwrap();
        assert_eq!(same.name, "火山方舟 Agent Plan");
        assert_eq!(same.base_url, created.base_url);
        assert_eq!(same.model, created.model);
        assert_eq!(same.api_key_masked, created.api_key_masked);
        assert_eq!(s.provider(&created.id).unwrap().api_key, "sk-plan-secret-1234");
        let updated = s.update_provider(&created.id, &json!({"api_key": "sk-plan-rotated-5678", "model": "deepseek-v4.1-flash-pro"})).unwrap();
        assert_eq!(updated.model, "deepseek-v4.1-flash-pro");
        assert!(updated.api_key_masked.ends_with("5678"));
        assert_eq!(s.provider(&created.id).unwrap().api_key, "sk-plan-rotated-5678");
        let blank_name = s.update_provider(&created.id, &json!({"name": "   "})).unwrap();
        assert_eq!(blank_name.name, "火山方舟 Agent Plan");
        assert!(s.create_provider("火山方舟 Agent Plan", "https://x", "m", "").is_err());
        let all = serde_json::to_string(&s.providers_public()).unwrap();
        assert!(!all.contains("sk-plan-secret-1234"));
        assert!(!all.contains("sk-plan-rotated-5678"));
        assert!(all.contains("has_key"));
    }

    #[test]
    fn v10_activate_switches_chat_fields_and_legacy_writes_sync_active_only() {
        let (s, _d) = store();
        let default_id = s.active_provider_id();
        let default_before = s.provider(&default_id).unwrap();
        let b = s.create_provider("B", "https://b.example/v1", "model-b", "sk-b-123456789").unwrap();
        let active = s.activate_provider(&b.id).unwrap();
        assert!(active.active);
        let c = s.config();
        assert_eq!(c.active_provider, b.id);
        assert_eq!(c.base_url, "https://b.example/v1");
        assert_eq!(c.model, "model-b");
        assert_eq!(c.api_key, "sk-b-123456789");
        let pubc = s.config_public();
        assert_eq!(pubc.active_provider, b.id);
        assert_eq!(pubc.base_url, "https://b.example/v1");
        assert_eq!(pubc.model, "model-b");
        // old /api/config writes update the active provider, never the other one
        s.update_config(&json!({"base_url": "https://b2.example/v1/", "model": "model-b2", "api_key": "sk-b-new-987654321"})).unwrap();
        let pb = s.provider(&b.id).unwrap();
        assert_eq!(pb.base_url, "https://b2.example/v1");
        assert_eq!(pb.model, "model-b2");
        assert_eq!(pb.api_key, "sk-b-new-987654321");
        let pd = s.provider(&default_id).unwrap();
        assert_eq!(pd.base_url, default_before.base_url);
        assert_eq!(pd.api_key, default_before.api_key);
        s.update_config(&json!({"api_key": ""})).unwrap();
        assert_eq!(s.provider(&b.id).unwrap().api_key, "sk-b-new-987654321");
        s.update_config(&json!({"clear_api_key": true})).unwrap();
        assert!(s.provider(&b.id).unwrap().api_key.is_empty());
        assert_eq!(s.provider(&default_id).unwrap().api_key, default_before.api_key);
        // PATCH-style activate flag also switches
        s.activate_provider(&default_id).unwrap();
        let switched = s.update_provider(&b.id, &json!({"activate": true})).unwrap();
        assert!(switched.active);
        assert_eq!(s.active_provider_id(), b.id);
    }

    #[test]
    fn v10_active_provider_persists_across_restart() {
        let d = tempfile::tempdir().unwrap();
        let b_id;
        {
            let s = Store::open(d.path()).unwrap();
            let b = s.create_provider("持久 Provider", "https://persist.example/v1", "persist-model", "sk-persist-123456789").unwrap();
            s.update_provider(&b.id, &json!({"activate": true})).unwrap();
            b_id = b.id;
            assert_eq!(s.active_provider_id(), b_id);
        }
        let s2 = Store::open(d.path()).unwrap();
        assert_eq!(s2.active_provider_id(), b_id);
        let c = s2.config();
        assert_eq!(c.providers.len(), 2);
        assert_eq!(c.base_url, "https://persist.example/v1");
        assert_eq!(c.model, "persist-model");
        assert_eq!(c.api_key, "sk-persist-123456789");
        assert_eq!(c.providers.iter().find(|p| p.id == b_id).unwrap().api_key, "sk-persist-123456789");
        assert_eq!(s2.providers_public().iter().filter(|p| p.active).count(), 1);
    }

    #[test]
    fn v10_delete_active_falls_back_and_last_provider_is_protected() {
        let (s, _d) = store();
        let default_id = s.active_provider_id();
        let b = s.create_provider("B", "https://b.example/v1", "model-b", "sk-b-123456789").unwrap();
        s.activate_provider(&b.id).unwrap();
        let active_after = s.delete_provider(&b.id).unwrap();
        assert_eq!(active_after, default_id);
        assert_eq!(s.active_provider_id(), default_id);
        assert_eq!(s.providers_public().len(), 1);
        assert!(s.provider(&b.id).is_none());
        assert_eq!(s.config().model, "gpt-4o-mini");
        assert_eq!(s.config_public().active_provider, default_id);
        let err = s.delete_provider(&default_id).unwrap_err();
        assert!(err.contains("最后一个"));
        assert_eq!(s.providers_public().len(), 1);
    }

    #[test]
    fn v12_todo_reminder_due_once_and_clear() {
        let (s, _d) = store();
        let t = s.todo_add_remind_in("default", "吃药", Some(2_000_000_000_000)).unwrap();
        assert_eq!(t.remind_at, Some(2_000_000_000_000));
        assert_eq!(s.take_due_todo_reminders(1_999_999_999_999).unwrap(), 0);
        assert_eq!(s.take_due_todo_reminders(2_000_000_000_000).unwrap(), 1);
        assert_eq!(s.take_due_todo_reminders(2_000_000_000_000).unwrap(), 0);
        let notes = s.pending_notifications();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, "todo");
        assert_eq!(notes[0].title, "待办提醒");
        assert!(s.ack_notifications(&[notes[0].id.clone()]).is_ok());
        assert!(s.pending_notifications().is_empty());
        let t2 = s.todo_add_remind_in("default", "交报告", Some(2_000_000_000_000)).unwrap();
        let changed = s.todo_update_in("default", &t2.id, &serde_json::json!({"remind_at": null})).unwrap().unwrap();
        assert_eq!(changed.remind_at, None);
        assert_eq!(s.take_due_todo_reminders(2_000_000_000_000).unwrap(), 0);
        let t3 = s.todo_add_remind_in("default", "已完成", Some(2_000_000_000_000)).unwrap();
        s.todo_update_in("default", &t3.id, &serde_json::json!({"done": true})).unwrap();
        assert_eq!(s.take_due_todo_reminders(2_000_000_000_000).unwrap(), 0);
        assert_eq!(s.next_alarm_at_ms(), None);
        s.todo_add_remind_in("default", "未来提醒", Some(3_000_000_000_000)).unwrap();
        assert_eq!(s.next_alarm_at_ms(), Some(3_000_000_000_000));
    }

    #[test]
    fn v12_scheduled_task_crud_due_and_advance() {
        let (s, _d) = store();
        assert_eq!(advance_daily(1_000_000, 1_000_000), 87_400_000);
        let t = s.create_scheduled_task("default", "晨报", "总结待办", "daily", 2_000_000_000_000, true).unwrap();
        assert_eq!(t.next_run_at, Some(2_000_000_000_000));
        assert!(s.due_scheduled_tasks(1_999_999_999_999).is_empty());
        assert_eq!(s.due_scheduled_tasks(2_000_000_000_000).len(), 1);
        let off = s.update_scheduled_task(&t.id, &serde_json::json!({"enabled": false})).unwrap().unwrap();
        assert_eq!(off.next_run_at, None);
        assert!(s.due_scheduled_tasks(9_999_999_999_999).is_empty());
        s.update_scheduled_task(&t.id, &serde_json::json!({"enabled": true})).unwrap();
        s.record_scheduled_run(&t.id, 2_000_000_000_000, "ok", "", Some("sess-1")).unwrap();
        let after = s.scheduled_tasks_all().into_iter().find(|x| x.id == t.id).unwrap();
        assert!(after.enabled);
        assert!(after.next_run_at.unwrap() > 2_000_000_000_000);
        assert_eq!(after.last_session_id.as_deref(), Some("sess-1"));
        let once = s.create_scheduled_task("default", "一次性", "查天气", "once", 2_000_000_000_000, true).unwrap();
        s.record_scheduled_run(&once.id, 2_000_000_000_000, "ok", "", None).unwrap();
        let after_once = s.scheduled_tasks_all().into_iter().find(|x| x.id == once.id).unwrap();
        assert!(!after_once.enabled);
        assert_eq!(after_once.next_run_at, None);
        assert!(s.delete_scheduled_task(&t.id).unwrap());
        assert!(!s.delete_scheduled_task(&t.id).unwrap());
    }

    #[test]
    fn v13_timezone_config_and_local_string_reminders() {
        let (s, d) = store();
        let cfg = s.config();
        assert_eq!(cfg.timezone, "Asia/Shanghai");
        let pubc = s.config_public();
        assert_eq!(pubc.timezone_offset_minutes, 480);
        assert_eq!(pubc.timezone_label, "北京时间 (UTC+8)");
        let pub_utc = s.update_config(&serde_json::json!({"timezone":"UTC"})).unwrap();
        assert_eq!(pub_utc.timezone, "UTC");
        assert_eq!(pub_utc.timezone_offset_minutes, 0);
        assert!(s.update_config(&serde_json::json!({"timezone":"Mars/Olympus"})).is_err());
        assert_eq!(s.config().timezone, "UTC");
        s.update_config(&serde_json::json!({"timezone":"Asia/Shanghai"})).unwrap();
        assert_eq!(s.config().timezone, "Asia/Shanghai");
        // Persisted value survives reopening the store.
        drop(s);
        let s2 = Store::open(d.path()).unwrap();
        assert_eq!(s2.config().timezone, "Asia/Shanghai");

        // 2026-12-26 08:00 Beijing == 2026-12-26 00:00 UTC.
        let expected = 1_798_243_200_000u64;
        let td = s2.todo_add_in("default", "本地时间解析").unwrap();
        let updated = s2.todo_update_in("default", &td.id, &serde_json::json!({"remind_at":"2026-12-26 08:00"})).unwrap().unwrap();
        assert_eq!(updated.remind_at, Some(expected));
        assert_eq!(s2.todo_update_in("default", &td.id, &serde_json::json!({"remind_at":""})).unwrap().unwrap().remind_at, None);
        let updated = s2.todo_update_in("default", &td.id, &serde_json::json!({"remind_at":"2026-12-26T08:00"})).unwrap().unwrap();
        assert_eq!(updated.remind_at, Some(expected));
        assert!(s2.todo_update_in("default", &td.id, &serde_json::json!({"remind_at":"2026-02-30 08:00"})).is_err());

        // A daily 08:00 Beijing run at 00:00 UTC advances to the next 08:00 Beijing.
        let task = s2.create_scheduled_task("default", "早上八点", "总结待办", "daily", expected, true).unwrap();
        assert_eq!(task.next_run_at, Some(expected));
        let edited = s2.update_scheduled_task(&task.id, &serde_json::json!({"run_at":"2026-12-26 08:00"})).unwrap().unwrap();
        assert_eq!(edited.run_at, expected);
        s2.record_scheduled_run(&task.id, expected, "ok", "", None).unwrap();
        let after = s2.scheduled_tasks_all().into_iter().find(|x| x.id == task.id).unwrap();
        assert_eq!(after.last_run_at, Some(expected));
        assert_eq!(after.next_run_at, Some(1_798_329_600_000)); // 2026-12-27 00:00 UTC = 08:00 Beijing
        assert!(after.enabled);
        assert_eq!(crate::timeutil::format_ms_full(after.next_run_at.unwrap(), "Asia/Shanghai"), "2026-12-27 08:00:00（北京时间 UTC+8）");
    }

    #[test]
    fn v15_legacy_flat_memory_migrates_without_loss() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("memory.json"), r#"[{"id":"m-old","text":"旧记忆原文","created_at":1}]"#).unwrap();
        let s = Store::open(d.path()).unwrap();
        let nodes = s.memory_all();
        assert_eq!(nodes.len(), 1);
        let n = &nodes[0];
        assert_eq!(n.id, "m-old");
        assert_eq!(n.text, "旧记忆原文");
        assert_eq!(n.detail, "旧记忆原文");
        assert_eq!(n.summary, "旧记忆原文");
        assert_eq!(n.kind, "note");
        assert_eq!(n.topic, "未分类");
        assert_eq!(n.status, "active");
        assert_eq!(n.created_at, 1);
        assert_eq!(n.updated_at, 1);
        assert_eq!(n.source.origin, "legacy");
        assert_eq!(n.source.label, "旧版记忆");
        assert!(n.supersedes.is_empty() && n.superseded_by.is_none());
        assert_eq!(s.memory_l0_in("default").matches("旧记忆原文").count(), 1);
        drop(s);
        let s = Store::open(d.path()).unwrap();
        assert_eq!(s.memory_all()[0].source.origin, "legacy"); // no double migration
        let m = s.memory_save("新记忆").unwrap();
        assert_eq!(m.source.origin, "manual");
        assert_eq!(m.source.label, "手动");
        assert_eq!(m.detail, "新记忆");
        assert_eq!(m.text, "新记忆");
        assert_eq!(m.status, "active");
        drop(s);
        let s = Store::open(d.path()).unwrap();
        let fresh = s.memory_get_in("default", &m.id).unwrap();
        assert_eq!(fresh.source.origin, "manual");
        assert_eq!(fresh.detail, "新记忆");
        assert_eq!(s.memory_all().len(), 2);
    }

    #[test]
    fn v15_layered_memory_l0_recall_supersede_update_history_and_budget() {
        let (s, _d) = store();
        let draft1 = MemoryDraft { kind: "preference".into(), topic: "饮品".into(), summary: "用户喜欢喝乌龙茶".into(), detail: "L2-TEA-DETAIL 原话".into(), slot: Some("饮品偏好".into()), quote: "我喜欢喝乌龙茶".into(), keywords: Vec::new(), resolution: None };
        let src = MemorySource { origin: "auto".into(), label: "自动抽取".into(), session_id: "s-1".into(), session_title: "聊天".into(), quote: "我喜欢喝乌龙茶".into(), created_at: 100, message_index: Some(2) };
        let o1 = s.memory_apply_in("default", draft1.clone(), src.clone(), true).unwrap();
        assert_eq!(o1.action, "created");
        assert_eq!(o1.node.detail, "L2-TEA-DETAIL 原话");
        let od = s.memory_apply_in("default", draft1.clone(), src.clone(), true).unwrap();
        assert_eq!(od.action, "duplicate");
        assert_eq!(od.node.id, o1.node.id);
        assert_eq!(s.memory_active_in("default").len(), 1);
        assert_eq!(s.memory_all().len(), 1);
        let mut draft2 = draft1.clone();
        draft2.summary = "用户喜欢喝美式咖啡".into(); draft2.detail = "L2-COFFEE-DETAIL 新事实".into(); draft2.quote = "其实我更喜欢美式".into();
        let mut src2 = src.clone(); src2.quote = "其实我更喜欢美式".into();
        let o2 = s.memory_apply_in("default", draft2, src2, true).unwrap();
        assert_eq!(o2.action, "superseded");
        assert_eq!(o2.node.supersedes, vec![o1.node.id.clone()]);
        let old = s.memory_get_in("default", &o1.node.id).unwrap();
        assert_eq!(old.status, "superseded");
        assert_eq!(old.superseded_by.as_deref(), Some(o2.node.id.as_str()));
        assert_eq!(s.memory_active_in("default").len(), 1);
        assert_eq!(s.memory_all().len(), 2);
        let proj = s.memory_apply_in("default", MemoryDraft { kind: "project".into(), topic: "轻舟".into(), summary: "项目轻舟采用 Rust 核心".into(), detail: "L2-PROJECT-DETAIL".into(), slot: None, quote: String::new(), keywords: Vec::new(), resolution: None }, MemorySource { origin: "manual".into(), label: "手动".into(), created_at: 101, ..Default::default() }, true).unwrap();
        assert_eq!(proj.action, "created");
        let l0 = s.memory_l0_in("default");
        assert!(!l0.contains("L2-"), "L0 must not leak L2 detail");
        assert!(l0.contains("用户喜欢喝美式咖啡") && l0.contains("项目轻舟采用 Rust 核心"), "L0={}", l0);
        assert!(!l0.contains("乌龙茶") && !l0.contains(&o1.node.id), "L0 should only include active nodes");
        assert!(l0.contains("memory_recall") && l0.contains("memory_get"));
        assert!(l0.chars().count() <= MEMORY_L0_MAX_CHARS);
        let recall = s.memory_recall_in("default", "咖啡", None, false, 5);
        assert_eq!(recall.len(), 1); assert_eq!(recall[0].id, o2.node.id);
        assert!(s.memory_recall_in("default", "乌龙", None, false, 5).is_empty());
        let hist = s.memory_recall_in("default", "乌龙", None, true, 5);
        assert_eq!(hist.len(), 1); assert_eq!(hist[0].id, o1.node.id); assert_eq!(hist[0].status, "superseded");
        assert_eq!(s.memory_recall_in("default", "", None, false, 8).len(), 2);
        assert_eq!(s.memory_recall_in("default", "", None, true, 8).len(), 3);
        assert_eq!(s.memory_recall_in("default", "", Some("饮品"), false, 8).len(), 1);
        let got = s.memory_get_in("default", &o1.node.id).unwrap();
        assert_eq!(got.detail, "L2-TEA-DETAIL 原话");
        assert_eq!(got.source.session_id, "s-1");
        assert_eq!(got.source.label, "自动抽取");
        assert_eq!(got.source.message_index, Some(2));
        let chain = s.memory_chain_in("default", &o2.node.id);
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].id, o1.node.id); assert_eq!(chain[1].id, o2.node.id);
        assert_eq!(chain[0].superseded_by.as_deref(), Some(o2.node.id.as_str()));
        // Manual edit creates a third version and keeps the chain in graph order.
        let up = s.memory_update_in("default", &o2.node.id, &serde_json::json!({"summary":"用户只喝美式咖啡","detail":"L2-COFFEE-V3"}), None).unwrap();
        assert_eq!(up.action, "updated");
        assert_ne!(up.node.id, o2.node.id);
        assert_eq!(up.node.supersedes, vec![o2.node.id.clone()]);
        assert_eq!(up.node.summary, "用户只喝美式咖啡");
        assert_eq!(up.node.detail, "L2-COFFEE-V3");
        assert_eq!(up.node.source.origin, "manual_edit"); assert_eq!(up.node.source.label, "手动编辑");
        assert_eq!(s.memory_get_in("default", &o2.node.id).unwrap().status, "superseded");
        let chain3 = s.memory_chain_in("default", &up.node.id);
        assert_eq!(chain3.iter().map(|n| n.id.clone()).collect::<Vec<_>>(), vec![o1.node.id.clone(), o2.node.id.clone(), up.node.id.clone()]);
        let l0b = s.memory_l0_in("default");
        assert!(l0b.contains("只喝美式咖啡") && !l0b.contains("用户喜欢喝美式咖啡") && !l0b.contains("L2-"));
        let topics = s.memory_topics_in("default");
        let drink = topics.iter().find(|t| t.topic == "饮品").unwrap();
        assert_eq!((drink.active, drink.total), (1, 3));
        let project = topics.iter().find(|t| t.topic == "轻舟").unwrap();
        assert_eq!((project.active, project.total), (1, 1));
        // Workspace isolation.
        let b = s.create_workspace("B", "").unwrap();
        assert!(s.memory_active_in(&b.id).is_empty());
        assert!(s.memory_recall_in(&b.id, "咖啡", None, true, 8).is_empty());
        assert!(s.memory_get_in(&b.id, &o2.node.id).is_none());
        assert!(s.memory_chain_in(&b.id, &up.node.id).is_empty());
        assert!(s.memory_l0_in(&b.id).is_empty());
        let bn = s.memory_apply_in(&b.id, MemoryDraft { kind: "note".into(), topic: "B主题".into(), summary: "B 的摘要".into(), detail: "B L2 秘密".into(), slot: None, quote: String::new(), keywords: Vec::new(), resolution: None }, MemorySource { origin: "manual".into(), label: "手动".into(), ..Default::default() }, true).unwrap();
        assert!(s.memory_get_in("default", &bn.node.id).is_none());
        assert!(s.memory_l0_in("default").contains("只喝美式咖啡") && !s.memory_l0_in("default").contains("B 的摘要"));
        // L0 budget: many long active memories are capped and point to recall.
        let c = s.create_workspace("C", "").unwrap();
        for i in 0..40 {
            let r = s.memory_apply_in(&c.id, MemoryDraft { kind: "fact".into(), topic: format!("主题{}", i), summary: format!("摘要{:02}-{}", i, "长".repeat(50)), detail: format!("DETAIL-L2-{}", i), slot: Some(format!("slot-{}", i)), quote: String::new(), keywords: Vec::new(), resolution: None }, MemorySource { origin: "manual".into(), label: "手动".into(), ..Default::default() }, true).unwrap();
            assert_eq!(r.action, "created");
        }
        let l0c = s.memory_l0_in(&c.id);
        assert!(l0c.chars().count() <= MEMORY_L0_MAX_CHARS, "chars={}", l0c.chars().count());
        assert!(l0c.contains("还有") && l0c.contains("memory_recall"));
        assert!(l0c.contains("摘要") && !l0c.contains("DETAIL-L2-"));
        assert!(l0c.lines().count() < 30);
        // Deleting a single node does not destroy other versions.
        assert!(s.memory_delete_in("default", &proj.node.id).unwrap());
        assert!(s.memory_get_in("default", &proj.node.id).is_none());
        assert_eq!(s.memory_active_in("default").len(), 1);
        assert_eq!(s.memory_chain_in("default", &up.node.id).len(), 3);
    }

    #[test]
    fn v16_memory_keywords_same_topic_different_slots_and_cjk_recall() {
        let (s, _d) = store();
        let cfg = s.config();
        assert!(cfg.memory_semantic_expand);
        let pubc = s.config_public();
        assert!(pubc.memory_semantic_expand);
        s.update_config(&serde_json::json!({"memory_semantic_expand": false})).unwrap();
        assert!(!s.config().memory_semantic_expand);
        s.update_config(&serde_json::json!({"memory_semantic_expand": true})).unwrap();
        let ws = s.create_workspace("V16", "").unwrap();
        let src = |origin: &str, label: &str| MemorySource { origin: origin.into(), label: label.into(), ..Default::default() };
        let tea = s.memory_apply_in(&ws.id, MemoryDraft { kind: "preference".into(), topic: "饮品偏好".into(), summary: "用户喜欢喝乌龙茶".into(), detail: "清香型乌龙茶".into(), slot: Some("茶偏好".into()), quote: "我喜欢乌龙茶".into(), keywords: vec!["乌龙茶".into(), "清香型".into()], resolution: None }, src("manual", "手动"), true).unwrap();
        assert_eq!(tea.action, "created");
        let coffee = s.memory_apply_in(&ws.id, MemoryDraft { kind: "preference".into(), topic: "饮品偏好".into(), summary: "用户喜欢喝美式咖啡".into(), detail: "每天下午冰美式".into(), slot: Some("饮品偏好".into()), quote: "我喜欢美式".into(), keywords: vec!["咖啡".into(), "美式".into(), "牛奶".into(), "咖啡".into()], resolution: None }, src("manual", "手动"), true).unwrap();
        // Different explicit slots are distinct facts, even with similar template summaries in one topic.
        assert_eq!(coffee.action, "created");
        assert_eq!(s.memory_active_in(&ws.id).len(), 2);
        assert_eq!(coffee.node.keywords, vec!["咖啡", "美式", "牛奶"]);
        let rec = s.memory_recall_in(&ws.id, "我平时喜欢喝什么咖啡", None, false, 5);
        assert_eq!(rec[0].id, coffee.node.id, "{:?}", rec.iter().map(|m| m.id.clone()).collect::<Vec<_>>());
        assert!(s.memory_search_in(&ws.id, "我平时喜欢喝什么咖啡").iter().any(|m| m.id == coffee.node.id));
        // Keyword-only lookup (牛奶 is not in summary/detail/quote/topic/slot).
        let kw = s.memory_recall_in(&ws.id, "牛奶", None, false, 5);
        assert_eq!(kw[0].id, coffee.node.id);
        // v19: editing keywords is metadata-only -> same active node/id, normalize duplicates.
        let up = s.memory_update_in(&ws.id, &coffee.node.id, &serde_json::json!({"keywords":["咖啡","Espresso","咖啡"]}), None).unwrap();
        assert_eq!(up.action, "updated");
        assert_eq!(up.node.keywords, vec!["咖啡", "Espresso"]);
        assert_eq!(up.node.id, coffee.node.id);
        assert_eq!(s.memory_get_in(&ws.id, &coffee.node.id).unwrap().status, "active");
        // L0 carries up to 3 keywords for active nodes.
        let l0 = s.memory_l0_in(&ws.id);
        assert!(l0.contains("关键词：咖啡、Espresso"), "{}", l0);
        assert!(l0.contains("自然语言"), "{}", l0);
        assert!(l0.chars().count() <= MEMORY_L0_MAX_CHARS);
    }

    #[test]
    fn v17_resolution_independent_from_status_and_l0_marker() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("memory.json"), r#"[{"id":"m-old","text":"旧节点没有 resolution 字段","created_at":1}]"#).unwrap();
        let s0 = Store::open(d.path()).unwrap();
        let old_loaded = s0.memory_all();
        assert_eq!(old_loaded[0].resolution, "open");
        assert!(old_loaded[0].resolved_at.is_none());

        let (s, _d) = store();
        let ws = s.create_workspace("V17", "").unwrap();
        let src = || MemorySource { origin: "manual".into(), label: "手动".into(), ..Default::default() };
        let mk = |summary: &str, slot: &str, resolution: Option<&str>| MemoryDraft {
            kind: "project".into(), topic: "任务".into(), summary: summary.into(), detail: format!("{} detail", summary),
            slot: Some(slot.into()), quote: String::new(), keywords: Vec::new(), resolution: resolution.map(|x| x.to_string()),
        };
        let first = s.memory_apply_in(&ws.id, mk("论文初稿", "论文", None), src(), true).unwrap();
        assert_eq!(first.node.resolution, "open");
        assert!(first.node.resolved_at.is_none());
        // v19: resolved/reopen are metadata -> update the SAME active node/id.
        let resolved = s.memory_update_in(&ws.id, &first.node.id, &serde_json::json!({"resolved": true}), None).unwrap();
        assert_eq!(resolved.action, "updated");
        assert_eq!(resolved.node.id, first.node.id);
        assert_eq!(resolved.node.status, "active");
        assert_eq!(resolved.node.resolution, "resolved");
        assert!(resolved.node.resolved_at.is_some());
        let same_node = s.memory_get_in(&ws.id, &first.node.id).unwrap();
        assert_eq!(same_node.status, "active");
        assert_eq!(same_node.resolution, "resolved");
        let reopened = s.memory_update_in(&ws.id, &resolved.node.id, &serde_json::json!({"resolution": "open"}), None).unwrap();
        assert_eq!(reopened.node.id, first.node.id);
        assert_eq!(reopened.node.status, "active");
        assert_eq!(reopened.node.resolution, "open");
        assert!(reopened.node.resolved_at.is_none());
        let unchanged = s.memory_update_in(&ws.id, &reopened.node.id, &serde_json::json!({"resolution": "open"}), None).unwrap();
        assert_eq!(unchanged.action, "unchanged");
        // Direct resolved draft sets resolved_at; a duplicate without resolution preserves it.
        let done = s.memory_apply_in(&ws.id, mk("论文已交", "论文状态", Some("resolved")), src(), true).unwrap();
        assert_eq!(done.node.resolution, "resolved");
        assert!(done.node.resolved_at.is_some());
        let dup = s.memory_apply_in(&ws.id, mk("论文已交", "论文状态", None), src(), true).unwrap();
        assert_eq!(dup.action, "duplicate");
        assert_eq!(dup.node.id, done.node.id);
        assert_eq!(dup.node.resolution, "resolved");
        assert!(dup.node.resolved_at.is_some());
        // Explicit open on duplicate reopens in place without creating a version.
        let dup_open = s.memory_apply_in(&ws.id, mk("论文已交", "论文状态", Some("open")), src(), true).unwrap();
        assert_eq!(dup_open.action, "duplicate");
        assert_eq!(dup_open.node.id, done.node.id);
        assert_eq!(dup_open.node.resolution, "open");
        assert!(dup_open.node.resolved_at.is_none());
        let resolved2 = s.memory_apply_in(&ws.id, mk("项目已交付", "交付状态", Some("resolved")), src(), true).unwrap();
        assert_eq!(resolved2.node.resolution, "resolved");
        // Content edit still creates a new version; superseded + resolved can coexist.
        let revised = s.memory_update_in(&ws.id, &resolved2.node.id, &serde_json::json!({"summary":"项目已交付（修订）","detail":"修订后的详情"}), None).unwrap();
        assert_eq!(revised.action, "updated");
        assert_ne!(revised.node.id, resolved2.node.id);
        assert_eq!(revised.node.resolution, "resolved");
        let old_resolved = s.memory_get_in(&ws.id, &resolved2.node.id).unwrap();
        assert_eq!(old_resolved.status, "superseded");
        assert_eq!(old_resolved.resolution, "resolved");
        assert!(old_resolved.resolved_at.is_some());
        assert_eq!(old_resolved.superseded_by.as_deref(), Some(revised.node.id.as_str()));
        // Default recall still returns a resolved active node (it is not history).
        let rec = s.memory_recall_in(&ws.id, "项目已交付", None, false, 5);
        assert!(rec.iter().any(|m| m.id == revised.node.id && m.resolution == "resolved"));
        // L0 only active nodes, marks resolved, stays within the 1200-char budget.
        let l0 = s.memory_l0_in(&ws.id);
        assert!(l0.contains("项目已交付（修订）") && l0.contains("已解决"), "{}", l0);
        assert!(!l0.contains(&resolved2.node.id), "old version must not be in L0: {}", l0);
        assert!(l0.chars().count() <= MEMORY_L0_MAX_CHARS);
    }

    #[test]
    fn v18_session_summary_is_atomic_monotonic_and_keeps_full_history() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("sessions.json"), r#"[{"id":"s-legacy","title":"旧会话","created_at":1,"updated_at":2,"messages":[{"role":"user","content":"旧问题"}]}]"#).unwrap();
        let legacy = Store::open(d.path()).unwrap();
        let old = legacy.session("s-legacy").unwrap();
        assert_eq!(old.summary, "");
        assert_eq!(old.summary_upto, 0);
        assert!(old.summary_updated_at.is_none());

        let ws = legacy.create_workspace("V18", "").unwrap();
        let sess = legacy.new_session_in(&ws.id, "滚动摘要").unwrap();
        for i in 0..6 { legacy.append_message(&sess.id, Message::new(if i % 2 == 0 { "user" } else { "assistant" }, &format!("message-{}", i))).unwrap(); }
        let before = legacy.session(&sess.id).unwrap().messages.clone();
        let updated = legacy.set_session_summary(&sess.id, 0, "第一次摘要", 4).unwrap();
        assert_eq!(updated.summary, "第一次摘要");
        assert_eq!(updated.summary_upto, 4);
        assert!(updated.summary_updated_at.is_some());
        assert_eq!(updated.messages.len(), 6, "original messages must never be deleted");
        assert_eq!(updated.messages.iter().map(|m| m.content.clone()).collect::<Vec<_>>(), before.iter().map(|m| m.content.clone()).collect::<Vec<_>>());
        assert!(legacy.set_session_summary(&sess.id, 0, "冲突摘要", 5).is_err(), "stale boundary must fail");
        assert_eq!(legacy.session(&sess.id).unwrap().summary, "第一次摘要");
        let merged = legacy.set_session_summary(&sess.id, 4, "第二次合并摘要", 6).unwrap();
        assert_eq!(merged.summary, "第二次合并摘要");
        assert_eq!(merged.summary_upto, 6);
        assert!(legacy.set_session_summary(&sess.id, 6, "x", 5).is_err(), "boundary must be monotonic");
        assert!(legacy.set_session_summary(&sess.id, 6, "x", 7).is_err(), "cannot cover more than stored messages");
        assert!(legacy.set_session_summary(&sess.id, 6, "   ", 7).is_err());
        drop(legacy);
        let reloaded = Store::open(d.path()).unwrap();
        let after = reloaded.session(&sess.id).unwrap();
        assert_eq!(after.summary, "第二次合并摘要");
        assert_eq!(after.summary_upto, 6);
        assert_eq!(after.messages.len(), 6);
        assert_eq!(after.messages[0].content, "message-0");
        assert!(reloaded.config().auto_compact, "auto_compact defaults on");
        reloaded.update_config(&serde_json::json!({"auto_compact": false})).unwrap();
        assert!(!reloaded.config().auto_compact);
        assert!(!reloaded.config().auto_read_replies, "auto_read_replies defaults off for old configs/users");
        reloaded.update_config(&serde_json::json!({"auto_read_replies": true})).unwrap();
        assert!(reloaded.config().auto_read_replies);
        assert!(reloaded.config_public().auto_read_replies);
    }

    #[test]
    fn v19_duplicate_active_slot_migration_prefers_open_current_and_keeps_history() {
        let d = tempfile::tempdir().unwrap();
        let mk = |id: &str, status: &str, res: &str, updated: u64, summary: &str| MemoryNode {
            id: id.into(), workspace_id: "default".into(), kind: "project".into(), topic: "任务".into(),
            summary: summary.into(), detail: format!("{} detail", summary), text: format!("{} detail", summary),
            source: MemorySource::default(), created_at: updated.saturating_sub(50), updated_at: updated,
            status: status.into(), resolution: res.into(), resolved_at: if res == "resolved" { Some(updated) } else { None },
            slot: Some("Qingzhou-Memory-System-Test！".into()), ..Default::default()
        };
        let old_resolved = mk("m-old-resolved", "active", "resolved", 300, "版本链 history 尚未验证，待用户确认");
        let cur_open = mk("m-cur-open", "active", "open", 200, "当前新版：排序与状态已修复");
        let old2_open = mk("m-old2-open", "active", "open", 100, "更旧 active 重复");
        fs::write(d.path().join("memory.json"), serde_json::to_vec(&vec![old_resolved, cur_open, old2_open]).unwrap()).unwrap();
        let s = Store::open(d.path()).unwrap();
        assert_eq!(s.memory_all().len(), 3, "migration must not delete history");
        let active = s.memory_active_in("default");
        assert_eq!(active.len(), 1, "one active per workspace+slot: {:?}", active.iter().map(|m| &m.id).collect::<Vec<_>>());
        assert_eq!(active[0].id, "m-cur-open", "open current wins over newer resolved duplicate");
        assert_eq!(active[0].resolution, "open");
        let old_got = s.memory_get_in("default", "m-old-resolved").unwrap();
        assert_eq!(old_got.status, "superseded");
        assert_eq!(old_got.resolution, "resolved", "resolution survives supersession");
        assert_eq!(old_got.resolved_at, Some(300));
        assert_eq!(old_got.superseded_by.as_deref(), Some("m-cur-open"));
        let old2_got = s.memory_get_in("default", "m-old2-open").unwrap();
        assert_eq!(old2_got.status, "superseded");
        assert_eq!(old2_got.superseded_by.as_deref(), Some("m-cur-open"));
        let keeper = s.memory_get_in("default", "m-cur-open").unwrap();
        assert!(keeper.supersedes.contains(&"m-old-resolved".to_string()) && keeper.supersedes.contains(&"m-old2-open".to_string()), "{:?}", keeper.supersedes);
        // Exact-slot query: the current open active is the only default result and comes first with history too.
        let rec = s.memory_recall_in("default", "qingzhou-memory-system-test", None, false, 5);
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].id, "m-cur-open");
        let hist = s.memory_recall_in("default", "Qingzhou Memory System Test", None, true, 5);
        assert_eq!(hist[0].id, "m-cur-open", "active current must outrank old resolved history: {:?}", hist.iter().map(|m| (&m.id, m.status.as_str(), m.resolution.as_str())).collect::<Vec<_>>());
        assert!(hist.iter().any(|m| m.id == "m-old-resolved" && m.status == "superseded" && m.resolution == "resolved"));
        assert!(hist.iter().any(|m| m.id == "m-old2-open"));
        let raw = fs::read_to_string(d.path().join("memory.json")).unwrap();
        assert!(raw.contains("m-old-resolved") && raw.contains("m-old2-open") && raw.contains("m-cur-open"));
        drop(s);
        let s2 = Store::open(d.path()).unwrap();
        assert_eq!(s2.memory_active_in("default").len(), 1);
        assert_eq!(s2.memory_active_in("default")[0].id, "m-cur-open");
        assert_eq!(s2.memory_all().len(), 3);
    }

    #[test]
    fn v19_memory_update_metadata_in_place_vs_content_version_and_slot_uniqueness() {
        let (s, _d) = store();
        let ws = s.create_workspace("V19", "").unwrap();
        let src = || MemorySource { origin: "manual".into(), label: "手动".into(), ..Default::default() };
        let draft = |summary: &str, slot: &str| MemoryDraft { kind: "fact".into(), topic: "V19主题".into(), summary: summary.into(), detail: format!("{} detail", summary), slot: Some(slot.into()), quote: "旧引用".into(), keywords: vec!["旧".into()], resolution: None };
        let a = s.memory_apply_in(&ws.id, draft("初始摘要", "SlotA"), src(), true).unwrap();
        let id = a.node.id.clone();
        // Metadata/status-only edit: keywords + quote + resolved + explicit resolved_at -> same active id.
        let m = s.memory_update_in(&ws.id, &id, &serde_json::json!({"keywords":["新词","新词"],"quote":"改后的引用","resolved":true,"resolved_at":1234567890u64}), None).unwrap();
        assert_eq!(m.action, "updated");
        assert_eq!(m.node.id, id);
        assert_eq!(m.node.status, "active");
        assert_eq!(m.node.summary, "初始摘要");
        assert_eq!(m.node.detail, "初始摘要 detail");
        assert_eq!(m.node.kind, "fact");
        assert_eq!(m.node.topic, "V19主题");
        assert_eq!(m.node.slot.as_deref(), Some("SlotA"));
        assert_eq!(m.node.keywords, vec!["新词"]);
        assert_eq!(m.node.source.quote, "改后的引用");
        assert_eq!(m.node.resolution, "resolved");
        assert_eq!(m.node.resolved_at, Some(1234567890));
        assert_eq!(s.memory_active_in(&ws.id).len(), 1);
        assert_eq!(s.memory_list_in(&ws.id).len(), 1);
        let u = s.memory_update_in(&ws.id, &id, &serde_json::json!({"resolved":true}), None).unwrap();
        assert_eq!(u.action, "unchanged");
        assert_eq!(u.node.id, id);
        assert_eq!(u.node.resolved_at, Some(1234567890), "repeated status update preserves explicit resolved_at");
        let op = s.memory_update_in(&ws.id, &id, &serde_json::json!({"resolution":"open"}), None).unwrap();
        assert_eq!(op.node.id, id);
        assert_eq!(op.node.resolution, "open");
        assert_eq!(op.node.resolved_at, None);
        assert_eq!(s.memory_list_in(&ws.id).len(), 1);
        assert!(s.memory_update_in(&ws.id, &id, &serde_json::json!({"resolved":true,"resolved_at":"bad"}), None).is_err());
        assert_eq!(s.memory_list_in(&ws.id).len(), 1);
        // Content edit creates a new version superseding the old; same node not mutated.
        let v2 = s.memory_update_in(&ws.id, &id, &serde_json::json!({"summary":"新版摘要","detail":"新版详情"}), None).unwrap();
        assert_eq!(v2.action, "updated");
        assert_ne!(v2.node.id, id);
        assert_eq!(v2.node.status, "active");
        assert_eq!(s.memory_active_in(&ws.id).len(), 1);
        assert_eq!(s.memory_active_in(&ws.id)[0].id, v2.node.id);
        assert_eq!(v2.node.supersedes, vec![id.clone()]);
        let old = s.memory_get_in(&ws.id, &id).unwrap();
        assert_eq!(old.status, "superseded");
        assert_eq!(old.superseded_by.as_deref(), Some(v2.node.id.as_str()));
        // Content/slot change onto an occupied slot supersedes that slot's other active too.
        let other = s.memory_apply_in(&ws.id, draft("B摘要", "SlotB"), src(), true).unwrap();
        let v3 = s.memory_update_in(&ws.id, &v2.node.id, &serde_json::json!({"slot":"slotb","summary":"合并新版"}), None).unwrap();
        assert_ne!(v3.node.id, v2.node.id);
        assert_eq!(v3.node.slot.as_deref(), Some("slotb"));
        assert!(v3.node.supersedes.contains(&v2.node.id) && v3.node.supersedes.contains(&other.node.id), "{:?}", v3.node.supersedes);
        assert_eq!(s.memory_active_in(&ws.id).len(), 1);
        assert_eq!(s.memory_active_in(&ws.id)[0].id, v3.node.id);
        assert_eq!(s.memory_get_in(&ws.id, &other.node.id).unwrap().status, "superseded");
        assert_eq!(s.memory_get_in(&ws.id, &other.node.id).unwrap().superseded_by.as_deref(), Some(v3.node.id.as_str()));
        // memory_apply_in with merge=false also folds same normalized slot active nodes into supersedes.
        let v4 = s.memory_apply_in(&ws.id, draft("再次更新", "SLOTB"), src(), false).unwrap();
        assert_eq!(v4.action, "superseded");
        assert!(v4.node.supersedes.contains(&v3.node.id));
        assert_eq!(s.memory_active_in(&ws.id).len(), 1);
        assert_eq!(s.memory_active_in(&ws.id)[0].id, v4.node.id);
        assert_eq!(s.memory_get_in(&ws.id, &v3.node.id).unwrap().status, "superseded");
        assert_eq!(s.memory_list_in(&ws.id).len(), 5, "all old versions remain in history");
    }

}
