use crate::agent::{run_chat_with_reserved, AgentCtx, RunRegistry, UiEvent};
use crate::store::Store;
use axum::extract::{DefaultBodyLimit, Path as AxPath, Query, State};
use axum::http::{header::{HeaderValue, CONTENT_TYPE, CACHE_CONTROL}, HeaderMap, StatusCode};
use axum::response::sse::{Event, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use tokio::sync::mpsc;

pub struct AppState {
    pub store: Arc<Store>,
    pub updates: Arc<crate::update::UpdateManager>,
    pub registry: Arc<RunRegistry>,
    pub http: reqwest::Client,
    pub token: String,
    pub ui_html: &'static str,
    pub port: std::sync::atomic::AtomicU16,
    pub scheduler_lock: tokio::sync::Mutex<()>,
}

type Shared = Arc<AppState>;

fn err(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(json!({"error": msg.into()}))).into_response()
}

fn token_from(headers: &HeaderMap, q: &HashMap<String, String>) -> Option<String> {
    if let Some(v) = headers.get("x-qz-token").and_then(|v| v.to_str().ok()) {
        return Some(v.to_string());
    }
    q.get("token").cloned()
}

/// Constant-ish comparison that does not leak length through timing.
fn tokens_match(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut diff = (ab.len() ^ bb.len()) as u8;
    for i in 0..ab.len().max(bb.len()) {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

fn authorize(state: &AppState, headers: &HeaderMap, q: &HashMap<String, String>) -> Result<(), Response> {
    let provided = token_from(headers, q)
        .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "missing token"))?;
    if !tokens_match(&provided, &state.token) {
        return Err(err(StatusCode::FORBIDDEN, "bad token"));
    }
    // Same-origin only: if the browser sends Origin, it must be our own loopback origin.
    if let Some(origin) = headers.get(axum::http::header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let port = state.port.load(std::sync::atomic::Ordering::SeqCst);
        let expected = [
            format!("http://127.0.0.1:{}", port),
            format!("http://localhost:{}", port),
        ];
        if !expected.iter().any(|e| e == origin) {
            return Err(err(StatusCode::FORBIDDEN, "cross-origin request refused"));
        }
    }
    Ok(())
}

macro_rules! auth {
    ($state:expr, $headers:expr, $q:expr) => {
        if let Err(r) = authorize(&$state, &$headers, &$q) {
            return r;
        }
    };
}

/// Target workspace for an API call: explicit ?workspace_id= / body.workspace_id wins,
/// otherwise the persisted active workspace. Unknown ids are rejected.
fn resolve_workspace(state: &AppState, q: &HashMap<String, String>, body: Option<&Value>) -> Result<String, Response> {
    let from_q = q.get("workspace_id").map(|s| s.trim()).filter(|s| !s.is_empty());
    let from_body = body.and_then(|b| b.get("workspace_id")).and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty());
    match from_q.or(from_body) {
        Some(id) => {
            if state.store.workspace(id).is_some() { Ok(id.to_string()) }
            else { Err(err(StatusCode::BAD_REQUEST, format!("工作区不存在：{}", id))) }
        }
        None => Ok(state.store.active_workspace_id()),
    }
}

/// True when any live chat run/approval belongs to this workspace. Used so HTTP
/// callers get the same busy guard as the UI and never silently switch/delete a running workspace.
fn workspace_has_active_run(state: &AppState, workspace_id: &str) -> bool {
    state
        .registry
        .running_sessions()
        .iter()
        .any(|sid| state.store.session(sid).map(|s| s.workspace_id == workspace_id).unwrap_or(false))
}

/// Query flag: /api/workspaces/:id/delete?confirm=1 or true.
fn query_confirm(q: &HashMap<String, String>) -> bool {
    matches!(q.get("confirm").map(|v| v.as_str()), Some("1") | Some("true") | Some("yes"))
}

pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/state", get(api_state))
        .route("/api/ui/active", get(api_ui_active_get).post(api_ui_active_set))
        .route("/api/context", get(api_context))
        .route("/api/upload", post(api_upload).layer(DefaultBodyLimit::max(28_000_000)))
        .route("/api/attachment", get(api_attachment))
        .route("/api/backup", get(api_backup))
        .route("/api/backup/import", post(api_backup_import).layer(DefaultBodyLimit::max(20_000_000)))
        .route("/api/chat", post(api_chat))
        .route("/api/chat/cancel", post(api_cancel))
        .route("/api/approval", post(api_approval))
        .route("/api/approvals", get(api_approvals))
        .route("/api/config", get(api_config_get).post(api_config_post))
        .route("/api/phone/state", get(api_phone_state))
        .route("/api/phone/stop", post(api_phone_stop))
        .route("/api/browser-download", post(api_browser_download))
        .route("/api/config/test", post(api_config_test))
        .route("/api/models", post(api_models))
        .route("/api/sessions", get(api_sessions).post(api_session_new))
        .route("/api/sessions/{id}", get(api_session_get).delete(api_session_del).patch(api_session_rename))
        .route("/api/sessions/{id}/compact", post(api_session_compact))
        .route("/api/memory", get(api_memory_list).post(api_memory_add))
        .route("/api/memory/l0", get(api_memory_l0))
        .route("/api/memory/topics", get(api_memory_topics))
        .route("/api/memory/{id}", get(api_memory_get).post(api_memory_update).patch(api_memory_update).delete(api_memory_del))
        .route("/api/extensions", get(api_extensions))
        .route("/api/extensions/skills/{id}", get(api_extension_skill_get).delete(api_extension_skill_delete))
        .route("/api/extensions/skills/{id}/toggle", post(api_extension_skill_toggle))
        .route("/api/extensions/skills/{id}/rollback", post(api_extension_skill_rollback))
        .route("/api/extensions/plugins/{id}", get(api_extension_plugin_get).delete(api_extension_plugin_delete))
        .route("/api/extensions/plugins/{id}/toggle", post(api_extension_plugin_toggle))
        .route("/api/extensions/plugins/{id}/rollback", post(api_extension_plugin_rollback))
        .route("/api/extensions/plugins/{id}/secrets", post(api_extension_plugin_secrets))
        .route("/api/mcp/servers", get(api_mcp_list).post(api_mcp_create))
        .route("/api/mcp/servers/{id}", axum::routing::patch(api_mcp_patch).delete(api_mcp_delete))
        .route("/api/mcp/servers/{id}/test", post(api_mcp_test))
        .route("/api/mcp/servers/{id}/refresh", post(api_mcp_refresh))
        .route("/api/update/status", get(api_update_status))
        .route("/api/update/check", post(api_update_check))
        .route("/api/update/download", post(api_update_download))
        .route("/api/update/cancel", post(api_update_cancel))
        .route("/api/update/reject", post(api_update_reject))
        .route("/api/extensions/registry/check", post(api_extension_registry_check))
        .route("/api/extensions/registry/install", post(api_extension_registry_install))
        .route("/api/extensions/install-local", post(api_extension_install_local).layer(DefaultBodyLimit::max(2_000_000)))
        .route("/api/extensions/code-plugins/inspect", post(api_extension_code_inspect).layer(DefaultBodyLimit::max(2_000_000)))
        .route("/api/extensions/code-plugins/{id}/toggle", post(api_extension_code_toggle))
        .route("/api/extensions/code-plugins/{id}", axum::routing::delete(api_extension_code_delete))
        .route("/api/extensions/tts/{id}/toggle", post(api_extension_tts_toggle))
        .route("/api/extensions/tts/{id}/rollback", post(api_extension_tts_rollback))
        .route("/api/extensions/tts/{id}", axum::routing::delete(api_extension_tts_delete))
        .route("/api/tts/status", get(api_tts_status))
        .route("/api/tts/speak/claim", post(api_tts_speak_claim))
        .route("/api/tts/speak/result", post(api_tts_speak_result))
        .route("/api/model-tools", get(api_model_tools))
        .route("/api/tts/active", post(api_tts_active))
        .route("/api/tts/asset", get(api_tts_asset))
        .route("/tts-engine.js", get(tts_engine_js))
        .route("/api/todos", get(api_todo_list).post(api_todo_add))
        .route("/api/todos/{id}", post(api_todo_update).delete(api_todo_del))
        .route("/api/workspace", get(api_ws_list))
        .route("/api/workspace/file", get(api_ws_read))
        .route("/api/workspace/files", get(api_ws_files))
        .route("/api/workspace/download", get(api_ws_download))
        .route("/api/audit", get(api_audit))
        .route("/api/workspaces", get(api_workspaces).post(api_workspace_new))
        .route("/api/workspaces/{id}", axum::routing::patch(api_workspace_patch).delete(api_workspace_delete))
        .route("/api/workspaces/{id}/activate", post(api_workspace_activate))
        .route("/api/providers", get(api_providers).post(api_provider_new))
        .route("/api/providers/{id}", axum::routing::patch(api_provider_patch).delete(api_provider_delete))
        .route("/api/providers/{id}/activate", post(api_provider_activate))
        .route("/api/scheduled-tasks", get(api_scheduled_list).post(api_scheduled_new))
        .route("/api/scheduled-tasks/{id}", axum::routing::patch(api_scheduled_patch).delete(api_scheduled_del))
        .route("/api/scheduler", get(api_scheduler_state))
        .route("/api/scheduler/tick", post(api_scheduler_tick))
        .route("/api/notifications", get(api_notifications))
        .route("/api/notifications/ack", post(api_notifications_ack))
        .route("/api/native/status", get(api_native_status))
        .with_state(state)
}

async fn index(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = authorize(&state, &headers, &q) {
        return r;
    }
    Html(state.ui_html).into_response()
}

async fn api_state(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let active = state.store.active_workspace_id();
    let active_ws = state.store.workspace(&active);
    Json(json!({
        "config": state.store.config_public(),
        "approval_policy": crate::approval::mode_policy_public(),
        "active_workspace": active,
        "active_workspace_name": active_ws.as_ref().map(|w| w.name.clone()).unwrap_or_default(),
        "workspaces": state.store.workspaces_public(),
        "sessions": state.store.sessions_filtered(None).iter().map(|s| json!({
            "id": s.id, "title": s.title, "created_at": s.created_at,
            "updated_at": s.updated_at, "messages": s.messages.len(), "workspace_id": s.workspace_id
        })).collect::<Vec<_>>(),
        "todos": state.store.todo_list(),
        "memory_count": state.store.memory_active_in(&state.store.active_workspace_id()).len(),
        "ui_active_session": read_ui_active_state(&state).get("session_id").and_then(|v| v.as_str()).unwrap_or(""),
        "tools": crate::tools::all_tools().iter().map(|t| json!({
            "name": t.name,
            "effect": match t.effect { crate::tools::Effect::ReadOnly => "read", crate::tools::Effect::Mutating => "write" },
            "network": t.network
        })).collect::<Vec<_>>(),
    }))
    .into_response()
}

static UI_ACTIVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn ui_active_path(state: &AppState) -> std::path::PathBuf {
    state.store.root().join("ui_active.json")
}

/// v39: shared active session/workspace for main WebView + overlay ball panel.
/// Reads a small JSON pointer and validates it against the current active workspace/session.
fn read_ui_active_state(state: &AppState) -> Value {
    let ws = state.store.active_workspace_id();
    let raw: Value = std::fs::read_to_string(ui_active_path(state)).ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(Value::Null);
    let mut sid = raw.get("session_id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let mut title = String::new();
    let mut message_count = 0usize;
    let mut updated_at = 0u64;
    let mut running = false;
    if let Some(sess) = state.store.session(&sid) {
        if sess.workspace_id == ws {
            title = sess.title.clone();
            message_count = sess.messages.len();
            updated_at = sess.updated_at;
            running = state.registry.is_running(&sid);
        } else {
            sid.clear();
        }
    } else {
        sid.clear();
    }
    json!({
        "ok": true,
        "active_workspace": ws,
        "active_session": sid,
        "title": title,
        "message_count": message_count,
        "updated_at": updated_at,
        "running": running
    })
}

async fn api_ui_active_get(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let _g = UI_ACTIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    Json(read_ui_active_state(&state)).into_response()
}

async fn api_ui_active_set(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let sid = match body.get("session_id").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return err(StatusCode::BAD_REQUEST, "session_id is required"),
    };
    let Some(sess) = state.store.session(&sid) else { return err(StatusCode::NOT_FOUND, "session not found"); };
    let ws = state.store.active_workspace_id();
    if sess.workspace_id != ws {
        return err(StatusCode::CONFLICT, "会话不属于当前工作区，请先切换工作区");
    }
    let _g = UI_ACTIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = ui_active_path(&state);
    let tmp = path.with_extension("json.tmp");
    let data = json!({"session_id": sid, "workspace_id": ws, "updated_at": crate::store::now_ts()}).to_string();
    if let Err(e) = std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, &path)) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, format!("保存共享会话状态失败：{}", e));
    }
    Json(read_ui_active_state(&state)).into_response()
}

fn to_axum_event(ev: &UiEvent) -> Event {
    let (name, data) = ev.parts();
    Event::default().event(name).data(data)
}

async fn api_chat(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let session_id = match body.get("session_id").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return err(StatusCode::BAD_REQUEST, "session_id is required"),
    };
    let message = match body.get("message").and_then(|v| v.as_str()) {
        Some(s) => s.to_string(),
        None => return err(StatusCode::BAD_REQUEST, "message is required"),
    };
    if state.store.session(&session_id).is_none() {
        return err(StatusCode::NOT_FOUND, "session not found");
    }
    if message.chars().count() > 20_000 {
        return err(StatusCode::BAD_REQUEST, "message too long");
    }
    let attachments = parse_attachments(&body);
    // v39 review: reserve the per-session running slot atomically BEFORE returning SSE, so two
    // concurrent requests can never both return 200 SSE; the loser always gets HTTP 409.
    let cancel = match state.registry.start_if_idle(&session_id) {
        Some(c) => c,
        None => return err(StatusCode::CONFLICT, "该会话正在生成中，请等待完成或先停止后再发送"),
    };
    let (tx, rx) = mpsc::unbounded_channel::<UiEvent>();
    let ctx = Arc::new(AgentCtx {
        store: state.store.clone(),
        registry: state.registry.clone(),
        http: state.http.clone(),
    });
    let sid = session_id.clone();
    tokio::spawn(async move {
        run_chat_with_reserved(ctx, sid, message, attachments, tx, cancel).await;
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        match rx.recv().await {
            Some(ev) => Some((Ok::<_, Infallible>(to_axum_event(&ev)), rx)),
            None => None,
        }
    });
    Sse::new(stream).into_response()
}

/// Read the attachment references from a chat request body, validating the shape.
fn parse_attachments(body: &Value) -> Vec<crate::store::Attachment> {
    let mut out = Vec::new();
    if let Some(arr) = body.get("attachments").and_then(|v| v.as_array()) {
        for it in arr.iter().take(crate::upload::MAX_ATTACHMENTS) {
            let name = it.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if name.trim().is_empty() {
                continue;
            }
            out.push(crate::store::Attachment {
                kind: it
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("text")
                    .to_string(),
                name: name.to_string(),
                mime: it.get("mime").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                size: it.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
            });
        }
    }
    out
}

/// POST /api/upload  { name, mime, data_base64 }
/// Stores the file in the workspace and returns the reference to send with the message.
async fn api_upload(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let target_ws = match resolve_workspace(&state, &q, Some(&body)) { Ok(v) => v, Err(r) => return r };
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let mime = body.get("mime").and_then(|v| v.as_str()).unwrap_or("");
    let data = body.get("data_base64").and_then(|v| v.as_str()).unwrap_or("");
    if name.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "缺少文件名");
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") || name.chars().any(|c| c.is_control()) || name.chars().count() > 160 {
        return err(StatusCode::BAD_REQUEST, "文件名不能包含路径分隔符、..、控制字符，且不超过 160 字");
    }
    if data.is_empty() {
        return err(StatusCode::BAD_REQUEST, "缺少文件内容");
    }
    let kind = match crate::upload::classify(name, mime) {
        Ok(k) => k,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let bytes = match base64_decode_bytes(data) {
        Some(b) => b,
        None => return err(StatusCode::BAD_REQUEST, "文件内容不是合法的 base64"),
    };
    if let Err(e) = crate::upload::check_size(kind, bytes.len()) {
        return err(StatusCode::BAD_REQUEST, e);
    }
    if kind == "office" {
        if let Err(e) = crate::office::validate_upload(name, &bytes) { return err(StatusCode::BAD_REQUEST, e); }
    }
    let mime_out = if kind == "office" {
        crate::office::kind_of(name).map(crate::office::mime_of).unwrap_or("application/octet-stream").to_string()
    } else if kind == "image" {
        let ext = crate::upload::extension_of(name);
        match ext.as_str() { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "webp" => "image/webp", _ => if mime.is_empty() { "image/png" } else { mime } }.to_string()
    } else if mime.is_empty() { "text/plain; charset=utf-8".to_string() } else { mime.to_string() };
    let stored = match state.store.save_attachment_in(&target_ws, name, &bytes) {
        Ok(n) => n,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    Json(json!({
        "ok": true,
        "kind": kind,
        "name": stored,
        "mime": mime_out,
        "size": bytes.len(),
        "workspace_id": target_ws
    }))
    .into_response()
}

fn base64_decode_bytes(s: &str) -> Option<Vec<u8>> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out: Vec<u8> = Vec::new();
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    for c in s.bytes() {
        if c == b'=' || c == b'\n' || c == b'\r' {
            continue;
        }
        let v = match T.iter().position(|&t| t == c) {
            Some(v) => v as u32,
            None => return None,
        };
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// PATCH /api/sessions/:id  { title?, pinned?, archived?, prompt? }
async fn api_session_rename(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let target_ws = match resolve_workspace(&state, &q, Some(&body)) { Ok(v) => v, Err(r) => return r };
    let title = body.get("title").and_then(|v| v.as_str());
    let pinned = body.get("pinned").and_then(|v| v.as_bool());
    let archived = body.get("archived").and_then(|v| v.as_bool());
    // prompt: absent = unchanged, null or "" = cleared, string = set
    let prompt = body.get("prompt").map(|v| match v {
        Value::Null => None,
        Value::String(s) if s.trim().is_empty() => None,
        Value::String(s) => Some(s.clone()),
        _ => None,
    });
    if let Some(p) = &prompt {
        if let Some(txt) = p {
            if txt.chars().count() > 8000 {
                return err(StatusCode::BAD_REQUEST, "会话提示词太长（最多 8000 字）");
            }
        }
    }
    match state
        .store
        .update_session_in(&target_ws, &id, title, pinned, archived, prompt)
    {
        Ok(s) => Json(json!({
            "ok": true,
            "id": s.id,
            "workspace_id": s.workspace_id,
            "title": s.title,
            "pinned": s.pinned,
            "archived": s.archived,
            "has_prompt": s.prompt.as_ref().map(|p| !p.trim().is_empty()).unwrap_or(false)
        }))
        .into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
/// Build the backup JSON without any API key. Shared by GET /api/backup and the
/// no-key rollback point saved before an import.
fn backup_snapshot(state: &AppState) -> Value {
    let cfg = state.store.config();
    let workspaces = state.store.workspaces();
    let active_workspace = state.store.active_workspace_id();
    let mut all_files: Vec<Value> = Vec::new();
    let mut default_files: Vec<Value> = Vec::new();
    for w in &workspaces {
        for (name, content) in state.store.ws_snapshot(&w.id) {
            let entry = json!({"workspace_id": w.id, "name": name, "content": content});
            if w.id == crate::store::DEFAULT_WORKSPACE_ID {
                default_files.push(json!({"name": name, "content": content}));
            }
            all_files.push(entry);
        }
    }
    json!({
        "format": "qingzhou-backup",
        "version": crate::VERSION,
        "note": "本备份包含所有工作区且不含 API Key；导入时现有同 id/同 base_url provider 的 key 会保留，新 provider 需重新填写。",
        "config": {
            "base_url": cfg.base_url,
            "model": cfg.model,
            "context_budget": cfg.context_budget,
            "max_tool_rounds": cfg.max_tool_rounds,
            "search_url": cfg.search_url,
            "reader_proxy": cfg.reader_proxy,
            "approve_network": cfg.approve_network,
            "tools_enabled": cfg.tools_enabled,
            "auto_memory": cfg.auto_memory,
            "memory_semantic_expand": cfg.memory_semantic_expand,
            "auto_compact": cfg.auto_compact,
            "auto_read_replies": cfg.auto_read_replies,
            "registry_url": cfg.registry_url,
            "registry_mirror_urls": cfg.registry_mirror_urls,
            "download_mirror_prefixes": cfg.download_mirror_prefixes,
            "update_url": crate::update::sanitize_url_for_display(&cfg.update_url),
            "update_mirror_urls": cfg.update_mirror_urls.iter().map(|u| crate::update::sanitize_url_for_display(u)).collect::<Vec<_>>(),
            "update_mirror_prefixes": cfg.update_mirror_prefixes.iter().map(|p| crate::update::sanitize_mirror_prefix_for_display(p)).collect::<Vec<_>>(),
            "reasoning_effort": cfg.reasoning_effort,
            "timezone": cfg.timezone,
            "system_prompt": cfg.system_prompt,
            "active_provider": cfg.active_provider,
            "providers": cfg.providers.iter().map(|p| json!({
                "id": p.id, "name": p.name, "base_url": p.base_url, "model": p.model
            })).collect::<Vec<_>>(),
            // v31: MCP server definitions without secrets/tokens; all server-returned
            // metadata/cache strings are re-redacted and length-capped by the helper.
            "mcp_servers": cfg.mcp_servers.iter().map(crate::mcp::mcp_server_backup_json).collect::<Vec<_>>()
        },
        "active_workspace": active_workspace,
        "workspaces": workspaces,
        "workspace_files": all_files,
        // Legacy top-level view of the default workspace files (pre-v8 shape).
        "workspace": default_files,
        "sessions": state.store.sessions_all(),
        "memory": state.store.memory_all(),
        "todos": state.store.todos_all(),
        "scheduled_tasks": state.store.scheduled_tasks_all()
    })
}

/// GET /api/backup
/// A JSON snapshot with sessions, memory, todos, workspace files and the config
/// **without the API key**. The key is never included, not even masked.
async fn api_backup(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(backup_snapshot(&state)).into_response()
}

/// POST /api/backup/import — overwrite-restore a qingzhou-backup JSON after explicit confirm.
/// Body may be the backup object directly (confirm:true / ?confirm=1) or {backup, confirm:true}.
async fn api_backup_import(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    payload: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    auth!(state, headers, q);
    let body = match payload { Ok(Json(v)) => v, Err(e) => return err(e.status(), format!("备份 JSON 无效：{}", e.body_text())) };
    let confirm = query_confirm(&q) || body.get("confirm").and_then(|v| v.as_bool()) == Some(true);
    if !confirm { return err(StatusCode::BAD_REQUEST, "导入备份需要明确确认（confirm=true 或 ?confirm=1）"); }
    if !state.registry.running_sessions().is_empty() {
        return err(StatusCode::CONFLICT, "有会话正在生成中，请先等它结束/停止再导入备份");
    }
    let backup_value: Value = match body.get("backup") {
        Some(Value::Object(_)) => body.get("backup").cloned().unwrap_or(Value::Null),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) { Ok(v) => v, Err(e) => return err(StatusCode::BAD_REQUEST, format!("backup 字符串不是有效 JSON：{}", e)) },
        Some(_) => return err(StatusCode::BAD_REQUEST, "backup 必须是对象或 JSON 字符串"),
        None => body.clone(),
    };
    let rollback_snapshot = backup_snapshot(&state);
    let rollback_path = match state.store.write_rollback_backup(&rollback_snapshot) {
        Ok(p) => p,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("保存导入前回滚点失败，未修改数据：{}", e)),
    };
    match state.store.import_backup_value(&backup_value) {
        Ok(summary) => Json(json!({ "ok": true, "imported": summary, "rollback_path": rollback_path })).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_cancel(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let sid = body.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
    let ok = state.registry.cancel(sid);
    Json(json!({"cancelled": ok})).into_response()
}

async fn api_approvals(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let session = q.get("session").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let list = state.registry.pending_approvals(session.as_deref());
    let approvals: Vec<Value> = list.into_iter().map(|p| json!({
        "id": p.id, "name": p.name, "args": p.args, "session_id": p.session_id, "created_at": p.created_at
    })).collect();
    Json(json!({"ok": true, "approvals": approvals})).into_response()
}

async fn api_model_tools(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(json!({
        "ok": true,
        "tools": crate::tools::tools_json_for(&state.store),
        "context": crate::tools::runtime_tools_context(&state.store)
    })).into_response()
}

async fn api_tts_speak_claim(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let req = state.registry.claim_speak();
    Json(json!({"ok": true, "request": req.map(|r| json!({"id": r.id, "text": r.text, "speed": r.speed}))})).into_response()
}

async fn api_tts_speak_result(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let id = match body.get("id").and_then(|v| v.as_str()) { Some(s) if !s.trim().is_empty() => s.trim().to_string(), _ => return err(StatusCode::BAD_REQUEST, "id is required") };
    let ok = body.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let error = body.get("error").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if !state.registry.resolve_speak(&id, ok, &error) { return err(StatusCode::NOT_FOUND, "no such pending TTS speak request"); }
    Json(json!({"ok": true})).into_response()
}

async fn api_approval(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let id = match body.get("id").and_then(|v| v.as_str()) {
        Some(s) => s.to_string(),
        None => return err(StatusCode::BAD_REQUEST, "id is required"),
    };
    let allow = body.get("allow").and_then(|v| v.as_bool()).unwrap_or(false);
    let found = state.registry.resolve(&id, allow);
    if !found {
        return err(StatusCode::NOT_FOUND, "no such pending approval");
    }
    Json(json!({"ok": true, "allowed": allow})).into_response()
}

async fn api_config_get(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(state.store.config_public()).into_response()
}

async fn api_config_post(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    match state.store.update_config(&body) {
        Ok(c) => {
            if body.get("update_url").is_some() || body.get("update_mirror_urls").is_some() || body.get("update_mirror_prefixes").is_some() {
                let _ = state.updates.reset_if_idle(&state.store);
            }
            if body.get("phone_control_enabled").is_some() && body.get("phone_control_enabled").and_then(|v| v.as_bool()) == Some(false) {
                crate::phone::clear_all_snaps(&state.store);
                let _ = crate::phone::bridge_stop(&state.store).await;
            }
            Json(c).into_response()
        }
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_phone_state(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(crate::phone::phone_state_value(&state.store).await).into_response()
}

async fn api_phone_stop(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    match crate::phone::stop_phone_control(&state.store).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

// ---------------- v36 manual browser download (loopback+token only; Android DownloadListener; not a model tool) ----------------

async fn api_browser_download(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let url = match body.get("url").and_then(|v| v.as_str()) {
        Some(u) if !u.trim().is_empty() => u,
        _ => return err(StatusCode::BAD_REQUEST, "缺少 url"),
    };
    let dest_dir = match body.get("dest_dir").and_then(|v| v.as_str()) {
        Some(d) if !d.trim().is_empty() => d,
        _ => return err(StatusCode::BAD_REQUEST, "缺少 dest_dir（App 专属 Download 目录）"),
    };
    let max_bytes = body.get("max_bytes").and_then(|v| v.as_u64());
    let timeout_ms = body.get("timeout_ms").and_then(|v| v.as_u64());
    match crate::download::download_browser_file(url, dest_dir, max_bytes, timeout_ms).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

// ---------------- v21 manual app update API (local loopback only; never registered as model tools) ----------------

async fn api_update_status(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(state.updates.status_json(&state.store)).into_response()
}

async fn api_update_check(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let local = ["manifest_text", "local_manifest", "manifest"].iter().find_map(|k| body.get(*k)).map(|v| match v {
        Value::String(s) => Ok(s.clone()),
        Value::Object(_) => Ok(v.to_string()),
        _ => Err("本地更新清单必须是 JSON 文本或对象".to_string()),
    });
    let local = match local { Some(Ok(s)) => Some(s), Some(Err(e)) => return err(StatusCode::BAD_REQUEST, e), None => None };
    match state.updates.check(&state.store, local).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_update_download(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    match state.updates.start_download(&state.store).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_update_cancel(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    match state.updates.cancel(&state.store) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_update_reject(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let reason = body.get("reason").and_then(|v| v.as_str()).unwrap_or("");
    match state.updates.reject_native_verify(&state.store, reason) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

// ---------------- v20 extensions API (skills / declarative plugins / registry) ----------------

async fn api_extensions(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(crate::extensions::extensions_public(&state.store)).into_response()
}

async fn api_extension_skill_get(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    match crate::extensions::skill_detail(&state.store, &id) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::NOT_FOUND, e),
    }
}

async fn api_extension_skill_delete(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    if !query_confirm(&q) { return err(StatusCode::BAD_REQUEST, "删除技能需要确认（?confirm=1）"); }
    match crate::extensions::delete_skill(&state.store, &id) {
        Ok(true) => Json(json!({"ok": true, "deleted": id})).into_response(),
        Ok(false) => err(StatusCode::NOT_FOUND, format!("技能 {} 不存在", id)),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_skill_toggle(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let Some(enabled) = body.get("enabled").and_then(|v| v.as_bool()) else { return err(StatusCode::BAD_REQUEST, "enabled 必须是布尔值"); };
    match crate::extensions::toggle_skill(&state.store, &id, enabled) {
        Ok(rec) => Json(json!({"ok": true, "id": rec.id, "enabled": rec.enabled})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_skill_rollback(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let confirm = query_confirm(&q) || body.get("confirm").and_then(|v| v.as_bool()) == Some(true);
    if !confirm { return err(StatusCode::BAD_REQUEST, "回滚技能需要确认（confirm=true 或 ?confirm=1）"); }
    let Some(rev) = body.get("rev").and_then(|v| v.as_str()) else { return err(StatusCode::BAD_REQUEST, "缺少 rev"); };
    match crate::extensions::rollback_skill(&state.store, &id, rev) {
        Ok(rec) => Json(json!({"ok": true, "id": rec.id, "version": rec.version, "current_rev": rec.current_rev, "skill": crate::extensions::skill_detail(&state.store, &rec.id).unwrap_or(Value::Null)})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_plugin_get(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    match crate::extensions::plugin_detail(&state.store, &id) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::NOT_FOUND, e),
    }
}

async fn api_extension_plugin_delete(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    if !query_confirm(&q) { return err(StatusCode::BAD_REQUEST, "删除插件需要确认（?confirm=1）"); }
    match crate::extensions::delete_plugin(&state.store, &id) {
        Ok(true) => Json(json!({"ok": true, "deleted": id})).into_response(),
        Ok(false) => err(StatusCode::NOT_FOUND, format!("插件 {} 不存在", id)),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_plugin_toggle(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let Some(enabled) = body.get("enabled").and_then(|v| v.as_bool()) else { return err(StatusCode::BAD_REQUEST, "enabled 必须是布尔值"); };
    match crate::extensions::toggle_plugin(&state.store, &id, enabled) {
        Ok(rec) => Json(json!({"ok": true, "id": rec.id, "enabled": rec.enabled})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_plugin_rollback(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let confirm = query_confirm(&q) || body.get("confirm").and_then(|v| v.as_bool()) == Some(true);
    if !confirm { return err(StatusCode::BAD_REQUEST, "回滚本地插件需要确认（confirm=true 或 ?confirm=1）"); }
    let rev = body.get("rev").and_then(|v| v.as_str()).unwrap_or("");
    match crate::extensions::rollback_plugin(&state.store, &id, rev) {
        Ok(rec) => Json(json!({"ok": true, "id": rec.id, "version": rec.version, "current_rev": crate::extensions::plugin_current_rev(&rec), "plugin": crate::extensions::plugin_detail(&state.store, &rec.id).unwrap_or(Value::Null)})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_plugin_secrets(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    match crate::extensions::set_plugin_secrets(&state.store, &id, &body) {
        Ok(v) => Json(json!({"ok": true, "plugin": v})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}


// ---- v31: remote HTTP MCP server management (secrets never returned) ----

async fn api_mcp_list(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(crate::mcp::list_mcp_servers(&state.store)).into_response()
}

async fn api_mcp_create(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    payload: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    auth!(state, headers, q);
    let body = match payload { Ok(Json(v)) => v, Err(e) => return err(e.status(), format!("请求 JSON 无效：{}", e.body_text())) };
    match crate::mcp::create_mcp_server(&state.store, &body) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_mcp_patch(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    payload: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    auth!(state, headers, q);
    let body = match payload { Ok(Json(v)) => v, Err(e) => return err(e.status(), format!("请求 JSON 无效：{}", e.body_text())) };
    match crate::mcp::update_mcp_server(&state.store, &id, &body) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_mcp_delete(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    match crate::mcp::delete_mcp_server(&state.store, &id) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::NOT_FOUND, e),
    }
}

async fn api_mcp_test(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    match crate::mcp::test_mcp_server(&state.store, &id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, e),
    }
}

async fn api_mcp_refresh(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    match crate::mcp::refresh_mcp_server(&state.store, &id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, e),
    }
}

async fn api_extension_registry_check(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    match crate::extensions::registry_check_json(&state.store).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, e),
    }
}

async fn api_extension_registry_install(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let Some(id) = body.get("id").and_then(|v| v.as_str()) else { return err(StatusCode::BAD_REQUEST, "缺少扩展 id"); };
    let confirm = query_confirm(&q) || body.get("confirm").and_then(|v| v.as_bool()) == Some(true);
    let third = body.get("confirm_third_party").and_then(|v| v.as_bool()) == Some(true);
    let confirm_permissions = body.get("confirm_permissions").and_then(|v| v.as_bool()) == Some(true);
    match crate::extensions::registry_install_with_permissions(&state.store, id, confirm, third, confirm_permissions).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_install_local(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    use base64::Engine as _;
    let confirm = query_confirm(&q) || body.get("confirm").and_then(|v| v.as_bool()) == Some(true);
    if !confirm { return err(StatusCode::BAD_REQUEST, "本地安装扩展需要确认（confirm=true）"); }
    let Some(b64) = body.get("zip_base64").and_then(|v| v.as_str()) else { return err(StatusCode::BAD_REQUEST, "缺少 zip_base64"); };
    if b64.len() > 1_400_000 { return err(StatusCode::BAD_REQUEST, "扩展包过大"); }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(b64.trim()) { Ok(b) => b, Err(_) => return err(StatusCode::BAD_REQUEST, "zip_base64 不是有效 base64") };
    let hint = body.get("type").and_then(|v| v.as_str());
    let confirm_permissions = body.get("confirm_permissions").and_then(|v| v.as_bool()) == Some(true);
    match crate::extensions::install_local_zip_with_permissions(&state.store, &bytes, hint, true, confirm_permissions) {
        Ok(v) => Json(json!({"ok": true, "result": v})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_code_inspect(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    payload: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    auth!(state, headers, q);
    use base64::Engine as _;
    let body = match payload { Ok(Json(v)) => v, Err(e) => return err(e.status(), format!("请求 JSON 无效：{}", e.body_text())) };
    let Some(b64) = body.get("zip_base64").and_then(|v| v.as_str()) else { return err(StatusCode::BAD_REQUEST, "缺少 zip_base64"); };
    if b64.len() > 1_400_000 { return err(StatusCode::BAD_REQUEST, "代码插件包过大（最大 512KB）"); }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(b64.trim()) { Ok(b) => b, Err(_) => return err(StatusCode::BAD_REQUEST, "zip_base64 不是有效 base64") };
    match crate::extensions::inspect_code_plugin_zip(&state.store, &bytes) {
        Ok(v) => Json(json!({"ok": true, "preview": v})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_code_toggle(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    payload: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    auth!(state, headers, q);
    let body = match payload { Ok(Json(v)) => v, Err(e) => return err(e.status(), format!("请求 JSON 无效：{}", e.body_text())) };
    let Some(enabled) = body.get("enabled").and_then(|v| v.as_bool()) else { return err(StatusCode::BAD_REQUEST, "enabled 必须是布尔值"); };
    let confirm_permissions = body.get("confirm_permissions").and_then(|v| v.as_bool()) == Some(true);
    match crate::codeplugin::toggle_code_plugin(&state.store, &id, enabled, confirm_permissions) {
        Ok(rec) => Json(json!({"ok": true, "id": rec.id, "enabled": rec.enabled, "permissions": rec.manifest.permissions, "permissions_summary": crate::codeplugin::permissions_summary(&rec.manifest.permissions)})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_code_delete(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    if !query_confirm(&q) { return err(StatusCode::BAD_REQUEST, "删除代码插件需要确认（?confirm=1）"); }
    match crate::codeplugin::delete_code_plugin(&state.store, &id) {
        Ok(true) => Json(json!({"ok": true, "deleted": id})).into_response(),
        Ok(false) => err(StatusCode::NOT_FOUND, format!("代码插件 {} 不存在", id)),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_tts_toggle(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let Some(enabled) = body.get("enabled").and_then(|v| v.as_bool()) else { return err(StatusCode::BAD_REQUEST, "enabled 必须是布尔值"); };
    match crate::tts::toggle_tts(&state.store, &id, enabled) {
        Ok(rec) => Json(json!({"ok": true, "id": rec.id, "enabled": rec.enabled})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_tts_rollback(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    if !query_confirm(&q) && body.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
        return err(StatusCode::BAD_REQUEST, "回滚 TTS 语音包需要确认（?confirm=1 或 confirm=true）");
    }
    let Some(rev) = body.get("rev").and_then(|v| v.as_str()) else { return err(StatusCode::BAD_REQUEST, "缺少 rev"); };
    match crate::tts::rollback_tts(&state.store, &id, rev) {
        Ok(rec) => Json(json!({"ok": true, "id": rec.id, "version": rec.version, "current_rev": rec.current_rev, "sha256": rec.sha256})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_extension_tts_delete(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    if !query_confirm(&q) { return err(StatusCode::BAD_REQUEST, "删除离线 TTS 语音包需要确认（?confirm=1）"); }
    match crate::tts::delete_tts(&state.store, &id) {
        Ok(true) => Json(json!({"ok": true, "deleted": id})).into_response(),
        Ok(false) => err(StatusCode::NOT_FOUND, format!("TTS 语音包 {} 不存在", id)),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_tts_status(State(state): State<Shared>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    auth!(state, headers, q);
    Json(crate::tts::tts_status_json(&state.store)).into_response()
}

async fn api_tts_active(State(state): State<Shared>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>, Json(body): Json<Value>) -> Response {
    auth!(state, headers, q);
    let Some(id) = body.get("id").and_then(|v| v.as_str()) else { return err(StatusCode::BAD_REQUEST, "缺少 id"); };
    match crate::tts::set_active_tts(&state.store, id) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_tts_asset(State(state): State<Shared>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    auth!(state, headers, q);
    let Some(id) = q.get("id").map(|x| x.as_str()) else { return err(StatusCode::BAD_REQUEST, "缺少 id"); };
    let Some(file) = q.get("file").map(|x| x.as_str()) else { return err(StatusCode::BAD_REQUEST, "缺少 file"); };
    match crate::tts::tts_asset_bytes(&state.store, id, file) {
        Ok((bytes, path)) => {
            let ct = if path.ends_with(".wasm") { "application/wasm" } else { "application/octet-stream" };
            let mut r = Response::new(axum::body::Body::from(bytes));
            r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(ct));
            r.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r.headers_mut().insert(axum::http::header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            r
        }
        Err(e) => err(StatusCode::NOT_FOUND, e),
    }
}

/// Public static built-in TTS engine adapter (no secrets/config; the UI loads it from the loopback page).
async fn tts_engine_js() -> Response {
    let mut r = Response::new(axum::body::Body::from(crate::TTS_ENGINE_JS));
    r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/javascript; charset=utf-8"));
    r.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r.headers_mut().insert(axum::http::header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

use crate::endpoint::model_endpoints;

/// Resolve base_url/model/api_key for /api/models and /api/config/test (v10).
/// The active provider is the default; `provider_id` selects another saved one.
/// Explicit form fields override the selected provider (blank api_key keeps stored).
fn resolve_connection_fields(state: &AppState, body: &Value) -> Result<(String, String, String), (StatusCode, String)> {
    let stored = state.store.config();
    let mut base = stored.base_url.clone();
    let mut model = stored.model.clone();
    let mut key = stored.api_key.clone();
    if let Some(pid) = body.get("provider_id").and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let p = state.store.provider(pid).ok_or((StatusCode::NOT_FOUND, format!("Provider 不存在：{}", pid)))?;
        base = p.base_url;
        model = p.model;
        key = p.api_key;
    }
    if let Some(v) = body.get("base_url") {
        match v {
            Value::Null => {}
            Value::String(s) if s.trim().is_empty() => base = String::new(),
            Value::String(s) => base = s.trim().to_string(),
            _ => return Err((StatusCode::BAD_REQUEST, "base_url 必须是字符串".into())),
        }
    }
    if let Some(v) = body.get("model") {
        match v {
            Value::Null => {}
            Value::String(s) => {
                let m = s.trim();
                if !m.is_empty() { model = m.to_string(); }
            }
            _ => return Err((StatusCode::BAD_REQUEST, "model 必须是字符串".into())),
        }
    }
    if let Some(v) = body.get("api_key") {
        match v {
            Value::Null => {}
            Value::String(s) => { if !s.is_empty() { key = s.clone(); } },
            _ => return Err((StatusCode::BAD_REQUEST, "api_key 必须是字符串".into())),
        }
    }
    Ok((base, model, key))
}

/// POST /api/models  { provider_id?, base_url?, api_key? }
/// Works before the config is saved: values from the body win, the stored config fills gaps.
/// The key is never echoed back.
async fn api_models(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let (base, _model, key) = match resolve_connection_fields(&state, &body) {
        Ok(v) => v,
        Err((status, msg)) => return err(status, msg),
    };

    if base.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "请先填写 Base URL");
    }
    if let Err(e) = url::Url::parse(&base) {
        return err(StatusCode::BAD_REQUEST, format!("Base URL 无效：{}", e));
    }
    let candidates = model_endpoints(&base);
    if candidates.is_empty() {
        return err(StatusCode::BAD_REQUEST, "请先填写 Base URL");
    }

    let mut last_err = String::from("未知错误");
    for ep in &candidates {
        let mut req = state
            .http
            .get(ep)
            .header(reqwest::header::ACCEPT, "application/json")
            .header("x-opencode-session", crate::provider_session_id("models"));
        if !key.trim().is_empty() {
            req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {}", key));
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("请求 {} 失败：{}", ep, e);
                continue;
            }
        };
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            let short: String = text.chars().take(200).collect();
            last_err = format!("{} 返回 HTTP {}：{}", ep, status.as_u16(), short);
            continue;
        }
        let v: Value = match resp.json().await {
            Ok(v) => v,
            Err(e) => {
                last_err = format!("{} 返回的不是 JSON：{}", ep, e);
                continue;
            }
        };
        // OpenAI shape: {"data":[{"id":...,"name":...}]}; some servers return a bare array.
        let arr = v
            .get("data")
            .and_then(|d| d.as_array())
            .or_else(|| v.get("models").and_then(|d| d.as_array()))
            .or_else(|| v.as_array());
        let mut models: Vec<Value> = Vec::new();
        if let Some(items) = arr {
            for it in items {
                let id = it
                    .get("id")
                    .and_then(|x| x.as_str())
                    .or_else(|| it.get("name").and_then(|x| x.as_str()));
                if let Some(id) = id {
                    let name = it.get("name").and_then(|x| x.as_str()).unwrap_or(id);
                    models.push(json!({"id": id, "name": name}));
                }
            }
        }
        let n = models.len();
        return Json(json!({
            "ok": true,
            "endpoint": ep,
            "models": models,
            "count": n,
            "empty": n == 0
        }))
        .into_response();
    }
    err(StatusCode::BAD_GATEWAY, last_err)
}

/// POST /api/config/test  { provider_id?, base_url?, model?, api_key? }  - overrides are optional.
async fn api_config_test(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let (base, model, key) = match resolve_connection_fields(&state, &body) {
        Ok(v) => v,
        Err((status, msg)) => return err(status, msg),
    };
    if key.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "尚未配置 API Key");
    }
    let candidates = crate::endpoint::chat_endpoints(&base);
    if candidates.is_empty() {
        return err(StatusCode::BAD_REQUEST, "请先填写 Base URL");
    }
    let payload = json!({
        "model": model,
        "messages": [{"role":"user","content":"ping"}],
        "max_tokens": 8,
        "stream": false
    });
    let session_header = crate::provider_session_id("config-test");
    let ua = crate::user_agent();
    let mut tried: Vec<String> = Vec::new();
    let mut last = String::from("未知错误");
    for (i, url) in candidates.iter().enumerate() {
        tried.push(url.clone());
        let resp = match state
            .http
            .post(url)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {}", key))
            .header("x-opencode-session", session_header.clone())
            .header(reqwest::header::USER_AGENT, ua.clone())
            .json(&payload)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last = format!("请求 {} 失败：{}", url, e);
                if i + 1 < candidates.len() {
                    continue;
                }
                return err(StatusCode::BAD_GATEWAY, last);
            }
        };
        let status = resp.status();
        if status.is_success() {
            return Json(json!({"ok": true, "message": "连接成功", "endpoint": url})).into_response();
        }
        let code = status.as_u16();
        let text = resp.text().await.unwrap_or_default();
        let short: String = text.chars().take(300).collect();
        last = format!("HTTP {}（{}）：{}", code, url, short);
        if crate::endpoint::is_path_miss(code) && i + 1 < candidates.len() {
            continue;
        }
        return err(StatusCode::BAD_GATEWAY, last);
    }
    err(
        StatusCode::BAD_GATEWAY,
        format!("{}（已尝试：{}）", last, tried.join(" 、 ")),
    )
}

/// GET /api/context?session=<id>
/// Estimated tokens the next request would send for this session, using the same
/// window logic as the agent, so the UI can show honest usage.
async fn api_context(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let cfg = state.store.config();
    let budget = cfg.context_budget;
    let sid = match q.get("session") {
        Some(s) if !s.is_empty() => s.clone(),
        _ => return err(StatusCode::BAD_REQUEST, "session is required"),
    };
    let session = match state.store.session(&sid) {
        Some(s) => s,
        None => return err(StatusCode::NOT_FOUND, "session not found"),
    };
    let workspace_prompt = state.store.workspace(&session.workspace_id).map(|w| w.prompt).unwrap_or_default();
    let session_prompt = session.prompt.clone().unwrap_or_default();
    let mut sys = crate::agent::compose_system_prompt(&cfg.system_prompt, &workspace_prompt, &session_prompt);
    let skill_index = crate::extensions::skills_prompt_block(&state.store);
    if !skill_index.is_empty() { sys.push_str("\n\n"); sys.push_str(&skill_index); }
    let messages = crate::context::build_context_with_summary(Some(&sys), &session.messages, budget, &session.summary, session.summary_upto);
    let used = crate::context::total_tokens(&messages);
    let percent = if budget == 0 {
        0.0
    } else {
        (used as f64 * 100.0 / budget as f64).round()
    };
    Json(json!({
        "session": sid,
        "workspace_id": session.workspace_id,
        "used": used,
        "budget": budget,
        "percent": percent,
        "sent_messages": messages.len(),
        "stored_messages": session.messages.len(),
        "summary_upto": session.summary_upto.min(session.messages.len()),
        "has_summary": !session.summary.trim().is_empty() && session.summary_upto > 0,
        "summary_chars": session.summary.chars().count(),
        "remaining_messages": session.messages.len().saturating_sub(session.summary_upto.min(session.messages.len())),
    }))
    .into_response()
}

async fn api_sessions(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    // ?archived=1 lists the archive; default is the active list.
    let archived = match q.get("archived").map(|v| v.as_str()) {
        Some("1") | Some("true") => Some(true),
        Some("0") | Some("false") => Some(false),
        _ => Some(false),
    };
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    let list: Vec<Value> = state
        .store
        .sessions_filtered_in(&target, archived)
        .iter()
        .map(|s| json!({
            "id": s.id, "title": s.title, "workspace_id": s.workspace_id,
            "created_at": s.created_at, "updated_at": s.updated_at,
            "messages": s.messages.len(),
            "pinned": s.pinned, "archived": s.archived,
            "has_prompt": s.prompt.as_ref().map(|p| !p.trim().is_empty()).unwrap_or(false),
            "has_summary": !s.summary.trim().is_empty() && s.summary_upto > 0,
            "summary_upto": s.summary_upto.min(s.messages.len())
        }))
        .collect();
    Json(json!({"sessions": list, "workspace_id": target})).into_response()
}
async fn api_session_new(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, Some(&body)) { Ok(v) => v, Err(r) => return r };
    let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("");
    match state.store.new_session_in(&target, title) {
        Ok(s) => Json(json!({"id": s.id, "title": s.title, "workspace_id": s.workspace_id})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_session_get(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    match state.store.session(&id) {
        Some(mut s) if s.workspace_id == target => {
            // v30: defense-in-depth for old/unredacted data on API reads.
            crate::store::redact_sensitive_tool_calls(&mut s.messages);
            Json(s).into_response()
        }
        _ => err(StatusCode::NOT_FOUND, "session not found in this workspace"),
    }
}
/// v18: POST /api/sessions/{id}/compact — manually summarize early messages (no history deleted).
async fn api_session_compact(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    match state.store.session(&id) {
        Some(s) if s.workspace_id == target => {}
        _ => return err(StatusCode::NOT_FOUND, "session not found in this workspace"),
    }
    if state.registry.is_running(&id) {
        return err(StatusCode::CONFLICT, "会话正在生成中，请等这一轮结束后再压缩早期对话");
    }
    match crate::compact::compact_session_now(&state.store, &id).await {
        Ok(out) => Json(json!({
            "ok": true, "action": out.action, "summary": out.summary, "summary_upto": out.summary_upto,
            "covered_messages": out.covered_messages, "previous_upto": out.previous_upto
        })).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_session_del(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    if state.store.session(&id).map(|s| s.workspace_id == target).unwrap_or(false) {
        state.registry.cancel(&id);
    }
    match state.store.delete_session_in(&target, &id) {
        Ok(removed) => Json(json!({"deleted": removed})).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}
fn memory_node_value(node: &crate::store::MemoryNode, action: Option<&str>) -> Value {
    let mut v = serde_json::to_value(node).unwrap_or_else(|_| json!({}));
    // v17: expose both the stored string resolution and a convenience bool.
    v["resolved"] = json!(node.resolution == "resolved");
    if let Some(a) = action { v["action"] = json!(a); }
    v
}

async fn api_memory_list(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    let nodes = state.store.memory_list_in(&target);
    let active = nodes.iter().filter(|m| m.status == "active").count();
    let l0 = state.store.memory_l0_in(&target);
    let l0_chars = l0.chars().count();
    let l0_max_chars = crate::store::MEMORY_L0_MAX_CHARS;
    let memory_vals: Vec<Value> = nodes.iter().map(|n| memory_node_value(n, None)).collect();
    Json(json!({"memory": memory_vals, "workspace_id": target, "active_count": active, "l0": l0, "l0_chars": l0_chars, "l0_max_chars": l0_max_chars})).into_response()
}
async fn api_memory_add(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, Some(&body)) { Ok(v) => v, Err(r) => return r };
    let text = body.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
    let structured = ["summary","detail","topic","kind","slot","key","keywords","resolution","resolved"].iter().any(|k| body.get(*k).map(|v| !v.is_null()).unwrap_or(false));
    if !structured {
        return match state.store.memory_save_in(&target, text) {
            Ok(node) => Json(memory_node_value(&node, Some("created"))).into_response(),
            Err(e) => err(StatusCode::BAD_REQUEST, e),
        };
    }
    let detail = body.get("detail").and_then(|v| v.as_str()).unwrap_or(text).trim().to_string();
    let summary = body.get("summary").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let kind = body.get("kind").and_then(|v| v.as_str()).unwrap_or("note");
    let topic = body.get("topic").and_then(|v| v.as_str()).unwrap_or("未分类");
    let slot = body.get("slot").or_else(|| body.get("key")).and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let quote = body.get("quote").and_then(|v| v.as_str()).unwrap_or(text);
    let keywords = body.get("keywords").map(crate::store::keywords_from_value).unwrap_or_default();
    let resolution = crate::store::resolution_from_patch(body.get("resolution"), body.get("resolved"));
    let draft = crate::store::MemoryDraft { kind: kind.to_string(), topic: topic.to_string(), summary, detail, slot, quote: quote.to_string(), keywords, resolution };
    let now = crate::store::now_ts();
    let source = crate::store::MemorySource { origin: "manual".into(), label: "手动".into(), quote: quote.to_string(), created_at: now, ..Default::default() };
    match state.store.memory_apply_in(&target, draft, source, true) {
        Ok(o) => Json(memory_node_value(&o.node, Some(&o.action))).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_memory_update(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, Some(&body)) { Ok(v) => v, Err(r) => return r };
    match state.store.memory_update_in(&target, &id, &body, None) {
        Ok(o) => Json(memory_node_value(&o.node, Some(&o.action))).into_response(),
        Err(e) => { let code = if e.contains("not found") { StatusCode::NOT_FOUND } else { StatusCode::BAD_REQUEST }; err(code, e) }
    }
}
async fn api_memory_get(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    match state.store.memory_get_in(&target, &id) {
        None => err(StatusCode::NOT_FOUND, format!("memory {} not found", id)),
        Some(node) => {
            let chain = state.store.memory_chain_in(&target, &id);
            let mut v = memory_node_value(&node, None);
            let history_vals: Vec<Value> = chain.iter().map(|n| memory_node_value(n, None)).collect();
            v["node"] = memory_node_value(&node, None);
            v["memory"] = memory_node_value(&node, None);
            v["history"] = json!(history_vals);
            v["workspace_id"] = json!(target);
            Json(v).into_response()
        }
    }
}
async fn api_memory_l0(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    let l0 = state.store.memory_l0_in(&target);
    let active = state.store.memory_active_in(&target).len();
    Json(json!({"workspace_id": target, "l0": l0, "chars": l0.chars().count(), "active_count": active, "max_chars": crate::store::MEMORY_L0_MAX_CHARS})).into_response()
}
async fn api_memory_topics(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    Json(json!({"workspace_id": target, "topics": state.store.memory_topics_in(&target)})).into_response()
}
async fn api_memory_del(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    match state.store.memory_delete_in(&target, &id) {
        Ok(removed) => Json(json!({"deleted": removed})).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}
async fn api_todo_list(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    Json(json!({"todos": state.store.todo_list_in(&target), "workspace_id": target})).into_response()
}
async fn api_todo_add(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, Some(&body)) { Ok(v) => v, Err(r) => return r };
    let text = body.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let tz = state.store.config().timezone;
    let remind_at = match body.get("remind_at") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(v) => match crate::timeutil::parse_datetime_value(v, &tz) {
            Ok(ms) => Some(ms),
            Err(e) => return err(StatusCode::BAD_REQUEST, &e),
        },
    };
    match state.store.todo_add_remind_in(&target, text, remind_at) {
        Ok(t) => Json(t).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_todo_update(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut body = body;
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, Some(&body)) { Ok(v) => v, Err(r) => return r };
    if body.get("done").is_none() && body.get("text").is_none() && body.get("remind_at").is_none() { body = json!({"done": true}); }
    match state.store.todo_update_in(&target, &id, &body) {
        Ok(Some(t)) => Json(json!({"updated": true, "todo": t})).into_response(),
        Ok(None) => Json(json!({"updated": false})).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}
async fn api_todo_del(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    match state.store.todo_delete_in(&target, &id) {
        Ok(removed) => Json(json!({"deleted": removed})).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}
async fn api_ws_list(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    let path = q.get("path").cloned().unwrap_or_default();
    match state.store.ws_list_in(&target, &path) {
        Ok(listing) => Json(json!({"path": path, "listing": listing, "workspace_id": target})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_ws_read(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    let path = match q.get("path") {
        Some(p) => p.clone(),
        None => return err(StatusCode::BAD_REQUEST, "path is required"),
    };
    match state.store.ws_read_in(&target, &path) {
        Ok(content) => Json(json!({"path": path, "content": content, "workspace_id": target})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_ws_files(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    let base = match state.store.resolve_ws_in(&target, "__probe__") { Ok(p) => p.parent().map(|x| x.to_path_buf()).unwrap_or_default(), Err(_) => return err(StatusCode::BAD_REQUEST, "工作区路径不可用") };
    let _ = base;
    let root_dir = state.store.root().to_path_buf();
    let ws_base = if target == "default" { root_dir.join("workspace") } else { root_dir.join("workspaces").join(&target).join("files") };
    let mut files: Vec<Value> = Vec::new();
    fn walk(dir: &std::path::Path, prefix: &str, out: &mut Vec<Value>, depth: usize) {
        if depth > 5 || out.len() >= 500 { return; }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with(".qz-") || name.ends_with(".qz.tmp") || name.contains(".qz-") && name.ends_with(".tmp") { continue; }
            let rel = if prefix.is_empty() { name.clone() } else { format!("{}/{}", prefix, name) };
            let Ok(meta) = e.metadata() else { continue }; if meta.file_type().is_symlink() { continue; }
            if meta.is_dir() { walk(&e.path(), &rel, out, depth + 1); continue; }
            if !meta.is_file() || out.len() >= 500 { continue; }
            let ext = crate::upload::extension_of(&name);
            let kind = if matches!(ext.as_str(), "docx" | "xlsx" | "pptx") { "office" } else if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") { "image" } else if matches!(ext.as_str(), "txt" | "md" | "markdown" | "csv" | "json" | "log") { "text" } else { "file" };
            let mime = if kind == "office" { crate::office::kind_of(&name).map(crate::office::mime_of).unwrap_or("application/octet-stream").to_string() } else if kind == "image" { match ext.as_str() { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "webp" => "image/webp", "gif" => "image/gif", _ => "application/octet-stream" }.to_string() } else if kind == "text" { "text/plain; charset=utf-8".to_string() } else { "application/octet-stream".to_string() };
            let modified = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            out.push(json!({"path": rel, "name": name, "kind": kind, "ext": ext, "size": meta.len(), "modified_at": modified, "mime": mime, "downloadable": meta.len() <= 25 * 1024 * 1024}));
        }
    }
    walk(&ws_base, "", &mut files, 0);
    files.sort_by(|a, b| a["path"].as_str().unwrap_or("").cmp(b["path"].as_str().unwrap_or("")));
    Json(json!({"workspace_id": target, "files": files, "truncated": files.len() >= 500})).into_response()
}

fn percent_encode_filename(raw: &str) -> String {
    let mut o = String::new();
    for b in raw.as_bytes() { if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') { o.push(*b as char); } else { o.push_str(&format!("%{:02X}", b)); } }
    o
}

async fn api_ws_download(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    let path = match q.get("path").map(|s| s.trim()).filter(|s| !s.is_empty()) { Some(p) => p.to_string(), None => return err(StatusCode::BAD_REQUEST, "path is required") };
    let p = match state.store.resolve_ws_in(&target, &path) { Ok(p) => p, Err(e) => return err(StatusCode::BAD_REQUEST, e) };
    let meta = match std::fs::metadata(&p) { Ok(m) => m, Err(e) => return err(StatusCode::NOT_FOUND, format!("文件不存在：{}", e)) };
    if !meta.is_file() { return err(StatusCode::BAD_REQUEST, "只能下载文件"); }
    if meta.len() > 25 * 1024 * 1024 { return err(StatusCode::BAD_REQUEST, "文件超过 25MB 下载上限"); }
    let bytes = match std::fs::read(&p) { Ok(b) => b, Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("读取文件失败：{}", e)) };
    let name = p.file_name().and_then(|x| x.to_str()).unwrap_or("download.bin").to_string();
    let ext = crate::upload::extension_of(&name);
    let mime = if let Some(k) = crate::office::kind_of(&name) { crate::office::mime_of(k).to_string() } else { match ext.as_str() { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "webp" => "image/webp", "gif" => "image/gif", "pdf" => "application/pdf", "txt" | "md" | "markdown" | "csv" | "json" | "log" => "text/plain; charset=utf-8", "zip" => "application/zip", _ => "application/octet-stream" }.to_string() };
    let ascii_fallback: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let cd = format!("attachment; filename=\"{}\"; filename*=UTF-8''{}", ascii_fallback, percent_encode_filename(&name));
    let mut res = bytes.into_response();
    if let Ok(hv) = HeaderValue::from_str(&mime) { res.headers_mut().insert(CONTENT_TYPE, hv); }
    if let Ok(hv) = HeaderValue::from_str(&cd) { res.headers_mut().insert(axum::http::header::CONTENT_DISPOSITION, hv); }
    res.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res.headers_mut().insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    res
}

async fn api_audit(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let limit = q.get("limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(50).clamp(1, 200);
    let path = state.store.root().join("audit.jsonl");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(limit);
    let entries: Vec<Value> = lines[start..].iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect();
    Json(json!({"entries": entries, "total": lines.len(), "path": "audit.jsonl"})).into_response()
}

// ---- v12: image display / scheduled tasks / notification queue / native status ----
async fn api_attachment(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    let name = q.get("name").cloned().unwrap_or_default();
    let img = match crate::tools::load_view_image_in(&state.store, &target, &json!({"path": name})) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let mut res = img.bytes.into_response();
    res.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(img.mime));
    res.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
    res.headers_mut().insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    res
}

async fn api_scheduled_list(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, None) { Ok(v) => v, Err(r) => return r };
    Json(json!({"tasks": state.store.scheduled_tasks_in(&target), "workspace_id": target, "next_alarm_at": state.store.next_alarm_at_ms()})).into_response()
}

async fn api_scheduled_new(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let target = match resolve_workspace(&state, &q, Some(&body)) { Ok(v) => v, Err(r) => return r };
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let prompt = body.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
    let repeat = body.get("repeat").and_then(|v| v.as_str()).unwrap_or("once");
    let tz = state.store.config().timezone;
    let run_at = match body.get("run_at") {
        None | Some(Value::Null) => 0,
        Some(v) => match crate::timeutil::parse_datetime_value(v, &tz) {
            Ok(ms) => ms,
            Err(e) => return err(StatusCode::BAD_REQUEST, &e),
        },
    };
    let enabled = body.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    match state.store.create_scheduled_task(&target, name, prompt, repeat, run_at, enabled) {
        Ok(t) => Json(json!({"ok": true, "task": t})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_scheduled_patch(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    match state.store.update_scheduled_task(&id, &body) {
        Ok(Some(t)) => Json(json!({"ok": true, "task": t})).into_response(),
        Ok(None) => err(StatusCode::NOT_FOUND, "定时任务不存在"),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn api_scheduled_del(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    match state.store.delete_scheduled_task(&id) {
        Ok(true) => Json(json!({"ok": true, "deleted": true})).into_response(),
        Ok(false) => err(StatusCode::NOT_FOUND, "定时任务不存在"),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn api_scheduler_state(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(json!({"tasks": state.store.scheduled_tasks_all(), "pending_notifications": state.store.pending_notifications().len(), "next_alarm_at": state.store.next_alarm_at_ms()})).into_response()
}

async fn api_scheduler_tick(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let ctx = Arc::new(AgentCtx { store: state.store.clone(), registry: state.registry.clone(), http: state.http.clone() });
    let result = crate::scheduler::tick(&ctx, &state.registry, &state.scheduler_lock, crate::scheduler::now_ms()).await;
    Json(result).into_response()
}

async fn api_notifications(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let list = if q.get("all").map(|v| v == "1" || v == "true").unwrap_or(false) { state.store.notifications_all() } else { state.store.pending_notifications() };
    let tz = state.store.config().timezone;
    let list: Vec<Value> = list.into_iter().map(|n| {
        let ts = if n.created_at < 1_000_000_000_000 { n.created_at.saturating_mul(1000) } else { n.created_at };
        let mut v = serde_json::to_value(&n).unwrap_or_else(|_| json!({}));
        v["created_at"] = json!(ts);
        v["created_at_local"] = json!(crate::timeutil::format_ms_full(ts, &tz));
        v
    }).collect();
    Json(json!({"notifications": list, "timezone": tz})).into_response()
}

async fn api_notifications_ack(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let ids: Vec<String> = body.get("ids").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
    match state.store.ack_notifications(&ids) {
        Ok(n) => Json(json!({"ok": true, "acked": n})).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn api_native_status(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    let path = state.store.root().join("native-status.json");
    if let Ok(s) = std::fs::read_to_string(path) {
        if let Ok(mut v) = serde_json::from_str::<Value>(&s) {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("available".into(), json!(true));
                obj.insert("android".into(), json!(true));
                return Json(v).into_response();
            }
        }
    }
    Json(json!({"available": false, "android": false, "notification_granted": false, "exact_alarm": false, "ignoring_battery": false, "service_running": false, "sdk_int": 0, "update_supported": false, "can_request_install": false})).into_response()
}

// ---- workspaces (v8) ----
async fn api_workspaces(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(json!({
        "workspaces": state.store.workspaces_public(),
        "active_workspace": state.store.active_workspace_id(),
    })).into_response()
}
async fn api_workspace_new(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let prompt = match body.get("prompt") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return err(StatusCode::BAD_REQUEST, "prompt 必须是字符串"),
    };
    match state.store.create_workspace(name, prompt) {
        Ok(w) => Json(json!({"ok": true, "workspace": w})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_workspace_patch(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    if state.store.workspace(&id).is_none() { return err(StatusCode::NOT_FOUND, format!("工作区不存在：{}", id)); }
    let name = match body.get("name") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Null) => None,
        Some(_) => return err(StatusCode::BAD_REQUEST, "name 必须是字符串"),
    };
    let prompt = match body.get("prompt") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.as_str())),
        Some(_) => return err(StatusCode::BAD_REQUEST, "prompt 必须是字符串或 null"),
    };
    match state.store.update_workspace(&id, name, prompt) {
        Ok(w) => Json(json!({"ok": true, "workspace": w})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_workspace_activate(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    if state.store.workspace(&id).is_none() { return err(StatusCode::NOT_FOUND, format!("工作区不存在：{}", id)); }
    let current = state.store.active_workspace_id();
    if current != id && (workspace_has_active_run(&state, &current) || workspace_has_active_run(&state, &id)) {
        return err(StatusCode::CONFLICT, "当前工作区有对话正在运行，请先等待完成或停止后再切换工作区");
    }
    match state.store.activate_workspace(&id) {
        Ok(w) => Json(json!({"ok": true, "active_workspace": w.id, "workspace": w})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_workspace_delete(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    let confirm = query_confirm(&q);
    if workspace_has_active_run(&state, &id) {
        return err(StatusCode::CONFLICT, "该工作区有对话正在运行，请先等待完成或停止后再删除工作区");
    }
    match state.store.delete_workspace(&id, confirm) {
        Ok(summary) => Json(json!({"ok": true, "deleted": true, "id": summary.id, "active_workspace": summary.active_workspace.clone(), "summary": summary})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

// ---- providers (v10) ----
fn any_chat_running(state: &AppState) -> bool {
    !state.registry.running_sessions().is_empty()
}
async fn api_providers(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(state, headers, q);
    Json(json!({
        "providers": state.store.providers_public(),
        "active_provider": state.store.active_provider_id(),
    })).into_response()
}
async fn api_provider_new(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    let pick = |key: &str| -> Result<String, Response> {
        match body.get(key) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(err(StatusCode::BAD_REQUEST, format!("{} 必须是字符串", key))),
        }
    };
    let name = match pick("name") { Ok(v) => v, Err(r) => return r };
    let base = match pick("base_url") { Ok(v) => v, Err(r) => return r };
    let model = match pick("model") { Ok(v) => v, Err(r) => return r };
    let key = match pick("api_key") { Ok(v) => v, Err(r) => return r };
    match state.store.create_provider(&name, &base, &model, &key) {
        Ok(p) => Json(json!({"ok": true, "provider": p, "active_provider": state.store.active_provider_id()})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_provider_patch(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    auth!(state, headers, q);
    if state.store.provider(&id).is_none() { return err(StatusCode::NOT_FOUND, format!("Provider 不存在：{}", id)); }
    let wants_active = body.get("activate").and_then(|v| v.as_bool()) == Some(true)
        || body.get("active").and_then(|v| v.as_bool()) == Some(true);
    if wants_active && state.store.active_provider_id() != id && any_chat_running(&state) {
        return err(StatusCode::CONFLICT, "当前有对话正在生成，请先等待完成或停止后再切换 Provider");
    }
    match state.store.update_provider(&id, &body) {
        Ok(p) => Json(json!({"ok": true, "provider": p, "active_provider": state.store.active_provider_id()})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_provider_activate(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    if state.store.provider(&id).is_none() { return err(StatusCode::NOT_FOUND, format!("Provider 不存在：{}", id)); }
    if state.store.active_provider_id() != id && any_chat_running(&state) {
        return err(StatusCode::CONFLICT, "当前有对话正在生成，请先等待完成或停止后再切换 Provider");
    }
    match state.store.activate_provider(&id) {
        Ok(p) => {
            let active = p.id.clone();
            Json(json!({"ok": true, "provider": p, "active_provider": active})).into_response()
        }
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}
async fn api_provider_delete(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    AxPath(id): AxPath<String>,
) -> Response {
    auth!(state, headers, q);
    if state.store.provider(&id).is_none() { return err(StatusCode::NOT_FOUND, format!("Provider 不存在：{}", id)); }
    if state.store.active_provider_id() == id && any_chat_running(&state) {
        return err(StatusCode::CONFLICT, "当前有对话正在生成，请先等待完成或停止后再删除当前 Provider");
    }
    match state.store.delete_provider(&id) {
        Ok(active) => Json(json!({"ok": true, "deleted": true, "id": id, "active_provider": active})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

/// Bind 127.0.0.1 only. Returns the bound port.
pub async fn serve(state: Shared, port: u16) -> Result<u16, String> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| format!("bind 127.0.0.1:{}: {}", port, e))?;
    let actual = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .port();
    state
        .port
        .store(actual, std::sync::atomic::Ordering::SeqCst);
    let app = router(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(actual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Message;

    #[test]
    fn token_compare() {
        assert!(tokens_match("abc", "abc"));
        assert!(!tokens_match("abc", "abd"));
        assert!(!tokens_match("abc", "abcd"));
        assert!(!tokens_match("", "x"));
        assert!(tokens_match("", ""));
    }

    #[test]
    fn token_from_header_or_query() {
        let mut h = HeaderMap::new();
        let mut q = HashMap::new();
        assert!(token_from(&h, &q).is_none());
        h.insert("x-qz-token", "abc".parse().unwrap());
        assert_eq!(token_from(&h, &q).as_deref(), Some("abc"));
        let h2 = HeaderMap::new();
        q.insert("token".into(), "xyz".into());
        assert_eq!(token_from(&h2, &q).as_deref(), Some("xyz"));
    }

    fn make_state() -> (Shared, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(d.path()).unwrap());
        let st = Arc::new(AppState {
            updates: Arc::new(crate::update::UpdateManager::new(store.root())),
            store,
            registry: RunRegistry::new(),
            http: reqwest::Client::new(),
            token: "secret-token".into(),
            ui_html: "<html>ui</html>",
            port: std::sync::atomic::AtomicU16::new(0),
            scheduler_lock: tokio::sync::Mutex::new(()),
        });
        (st, d)
    }

    #[tokio::test]
    async fn rejects_missing_and_bad_token() {
        let (st, _d) = make_state();
        let h = HeaderMap::new();
        let q = HashMap::new();
        assert!(authorize(&st, &h, &q).is_err());
        let mut q2 = HashMap::new();
        q2.insert("token".into(), "wrong".into());
        assert!(authorize(&st, &h, &q2).is_err());
        let mut q3 = HashMap::new();
        q3.insert("token".into(), "secret-token".into());
        assert!(authorize(&st, &h, &q3).is_ok());
    }

    #[tokio::test]
    async fn rejects_foreign_origin() {
        let (st, _d) = make_state();
        st.port.store(8123, std::sync::atomic::Ordering::SeqCst);
        let mut h = HeaderMap::new();
        h.insert(axum::http::header::ORIGIN, "http://evil.example".parse().unwrap());
        let mut q = HashMap::new();
        q.insert("token".into(), "secret-token".into());
        assert!(authorize(&st, &h, &q).is_err());
        let mut h2 = HeaderMap::new();
        h2.insert(axum::http::header::ORIGIN, "http://127.0.0.1:8123".parse().unwrap());
        assert!(authorize(&st, &h2, &q).is_ok());
    }

    #[tokio::test]
    async fn serves_ui_and_state_over_loopback() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", port);

        let unauth = client.get(&base).send().await.unwrap();
        assert_eq!(unauth.status(), 401);

        let ok = client
            .get(format!("{}/?token=secret-token", base))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        assert!(ok.text().await.unwrap().contains("ui"));

        let state = client
            .get(format!("{}/api/state", base))
            .header("x-qz-token", "secret-token")
            .send()
            .await
            .unwrap();
        assert_eq!(state.status(), 200);
        let v: Value = state.json().await.unwrap();
        assert!(v["config"]["base_url"].is_string());
        assert_eq!(v["config"]["has_key"], false);
    }

    #[tokio::test]
    async fn config_never_echoes_full_key() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", port);
        let resp = client
            .post(format!("{}/api/config", base))
            .header("x-qz-token", "secret-token")
            .json(&json!({"api_key": "sk-supersecret-value-1234", "model": "m"}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let text = resp.text().await.unwrap();
        assert!(!text.contains("supersecret"));
        assert!(text.contains("****"));
    }

    #[tokio::test]
    async fn session_crud_over_http() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", port);
        let hdr = "secret-token";
        let created: Value = client
            .post(format!("{}/api/sessions", base))
            .header("x-qz-token", hdr)
            .json(&json!({"title":"t1"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = created["id"].as_str().unwrap().to_string();
        let got = client
            .get(format!("{}/api/sessions/{}", base, id))
            .header("x-qz-token", hdr)
            .send()
            .await
            .unwrap();
        assert_eq!(got.status(), 200);
        let del = client
            .delete(format!("{}/api/sessions/{}", base, id))
            .header("x-qz-token", hdr)
            .send()
            .await
            .unwrap();
        assert_eq!(del.status(), 200);
        let gone = client
            .get(format!("{}/api/sessions/{}", base, id))
            .header("x-qz-token", hdr)
            .send()
            .await
            .unwrap();
        assert_eq!(gone.status(), 404);
    }

    #[tokio::test]
    async fn approval_endpoint_reports_unknown_id() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", port);
        let resp = client
            .post(format!("{}/api/approval", base))
            .header("x-qz-token", "secret-token")
            .json(&json!({"id":"nope","allow":true}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 404);
    }

    #[tokio::test]
    async fn models_endpoint_needs_base_url() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", port);
        let resp = client
            .post(format!("{}/api/models", base))
            .header("x-qz-token", "secret-token")
            .json(&json!({"base_url": "   "}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400);
        let bad = client
            .post(format!("{}/api/models", base))
            .header("x-qz-token", "secret-token")
            .json(&json!({"base_url": "not a url"}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), 400);
    }

    #[tokio::test]
    async fn models_endpoint_requires_token() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let resp = client
            .post(format!("http://127.0.0.1:{}/api/models", port))
            .json(&json!({"base_url": "https://example.com"}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 401);
    }

    #[tokio::test]
    async fn context_endpoint_reports_usage() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", port);
        let hdr = "secret-token";

        // no session -> 400
        let bad = client
            .get(format!("{}/api/context", base))
            .header("x-qz-token", hdr)
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), 400);

        // unknown session -> 404
        let missing = client
            .get(format!("{}/api/context?session=nope", base))
            .header("x-qz-token", hdr)
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), 404);

        let created: Value = client
            .post(format!("{}/api/sessions", base))
            .header("x-qz-token", hdr)
            .json(&json!({"title":"ctx"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = created["id"].as_str().unwrap().to_string();

        let empty: Value = client
            .get(format!("{}/api/context?session={}", base, id))
            .header("x-qz-token", hdr)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        // an empty session still sends the system prompt
        assert!(empty["used"].as_u64().unwrap() > 0);
        assert_eq!(empty["budget"].as_u64().unwrap(), 500_000);
        assert_eq!(empty["stored_messages"].as_u64().unwrap(), 0);

        // usage grows with stored messages
        st.store
            .append_message(&id, crate::store::Message::new("user", &"x".repeat(400)))
            .unwrap();
        let grown: Value = client
            .get(format!("{}/api/context?session={}", base, id))
            .header("x-qz-token", hdr)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(grown["used"].as_u64().unwrap() > empty["used"].as_u64().unwrap());
        assert_eq!(grown["stored_messages"].as_u64().unwrap(), 1);
        assert!(grown["percent"].as_f64().unwrap() >= 0.0);
    }

    #[tokio::test]
    async fn context_endpoint_requires_token() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let resp = client
            .get(format!("http://127.0.0.1:{}/api/context?session=x", port))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 401);
    }

    #[test]
    fn message_helper_shapes() {
        let m = Message::tool_result("c1", "calc", "2");
        assert_eq!(m.role, "tool");
        assert_eq!(m.tool_call_id.as_deref(), Some("c1"));
    }

    #[tokio::test]
    async fn workspace_switch_and_delete_are_guarded_while_a_chat_runs() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", port);
        let hdr = "secret-token";
        let created: Value = client.post(format!("{}/api/workspaces", base))
            .header("x-qz-token", hdr).json(&json!({"name": "B", "prompt": "bp"})).send().await.unwrap()
            .json().await.unwrap();
        let bid = created["workspace"]["id"].as_str().unwrap().to_string();
        let sess: Value = client.post(format!("{}/api/sessions", base))
            .header("x-qz-token", hdr).json(&json!({"title": "run"})).send().await.unwrap()
            .json().await.unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();
        let _run = st.registry.start(&sid);
        let blocked = client.post(format!("{}/api/workspaces/{}/activate", base, bid))
            .header("x-qz-token", hdr).send().await.unwrap();
        assert_eq!(blocked.status(), 409);
        assert_eq!(st.store.active_workspace_id(), "default");
        let c: Value = client.post(format!("{}/api/workspaces", base))
            .header("x-qz-token", hdr).json(&json!({"name": "C"})).send().await.unwrap()
            .json().await.unwrap();
        let cid = c["workspace"]["id"].as_str().unwrap().to_string();
        let csess: Value = client.post(format!("{}/api/sessions", base))
            .header("x-qz-token", hdr).json(&json!({"title": "runC", "workspace_id": cid})).send().await.unwrap()
            .json().await.unwrap();
        let csid = csess["id"].as_str().unwrap().to_string();
        assert_eq!(csess["workspace_id"], cid);
        let _crun = st.registry.start(&csid);
        let del_blocked = client.delete(format!("{}/api/workspaces/{}?confirm=1", base, cid))
            .header("x-qz-token", hdr).send().await.unwrap();
        assert_eq!(del_blocked.status(), 409);
        assert!(st.store.workspace(&cid).is_some());
        st.registry.finish(&csid);
        let del_ok = client.delete(format!("{}/api/workspaces/{}?confirm=1", base, cid))
            .header("x-qz-token", hdr).send().await.unwrap();
        assert_eq!(del_ok.status(), 200);
        st.registry.finish(&sid);
        let act_ok = client.post(format!("{}/api/workspaces/{}/activate", base, bid))
            .header("x-qz-token", hdr).send().await.unwrap();
        assert_eq!(act_ok.status(), 200);
    }


    #[tokio::test]
    async fn v39_shared_active_session_and_chat_busy() {
        let (st, _d) = make_state();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", port);
        let hdr = "secret-token";
        let mk = |title: &str| { let c = client.clone(); let b = base.clone(); let t = title.to_string(); async move { c.post(format!("{}/api/sessions", b)).header("x-qz-token", hdr).json(&json!({"title": t})).send().await.unwrap().json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string() } };
        let s1 = mk("shared-one").await;
        let s2 = mk("shared-two").await;
        let a0: Value = client.get(format!("{}/api/ui/active", base)).header("x-qz-token", hdr).send().await.unwrap().json().await.unwrap();
        assert_eq!(a0["active_session"], "", "no active pointer initially: {}", a0);
        let set1: Value = client.post(format!("{}/api/ui/active", base)).header("x-qz-token", hdr).json(&json!({"session_id": s1})).send().await.unwrap().json().await.unwrap();
        assert_eq!(set1["active_session"], s1);
        let a1: Value = client.get(format!("{}/api/ui/active", base)).header("x-qz-token", hdr).send().await.unwrap().json().await.unwrap();
        assert_eq!(a1["active_session"], s1);
        assert_eq!(a1["message_count"], 0);
        // No-token and unknown-session requests are rejected.
        let noauth = client.get(format!("{}/api/ui/active", base)).send().await.unwrap();
        assert_eq!(noauth.status(), 401);
        let bad = client.post(format!("{}/api/ui/active", base)).header("x-qz-token", hdr).json(&json!({"session_id": "missing"})).send().await.unwrap();
        assert_eq!(bad.status(), 404);
        // A live run in the same session blocks a second chat request (per-session serialization).
        let flag = st.registry.start(&s1);
        let busy = client.post(format!("{}/api/chat", base)).header("x-qz-token", hdr).json(&json!({"session_id": s1, "message": "second concurrent send"})).send().await.unwrap();
        assert_eq!(busy.status(), 409, "second chat in running session must return busy");
        assert!(flag.load(std::sync::atomic::Ordering::SeqCst) == false);
        st.registry.finish(&s1);
        // Switching shared active session updates GET for the other page (main <-> overlay sync).
        let set2: Value = client.post(format!("{}/api/ui/active", base)).header("x-qz-token", hdr).json(&json!({"session_id": s2})).send().await.unwrap().json().await.unwrap();
        assert_eq!(set2["active_session"], s2);
        let a2: Value = client.get(format!("{}/api/ui/active", base)).header("x-qz-token", hdr).send().await.unwrap().json().await.unwrap();
        assert_eq!(a2["active_session"], s2);
    }


    #[tokio::test]
    async fn v39_concurrent_chat_requests_reserve_atomically() {
        use std::io::{Read, Write};
        // A local slow OpenAI-compatible listener holds the winning turn open.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut sock = match stream { Ok(s) => s, Err(_) => break };
                std::thread::spawn(move || {
                    let mut buf = [0u8; 8192];
                    let _ = sock.read(&mut buf);
                    std::thread::sleep(std::time::Duration::from_millis(2500));
                    let _ = sock.write_all(b"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                });
            }
        });
        let (st, _d) = make_state();
        st.store.update_config(&json!({"base_url": format!("http://127.0.0.1:{}/v1", addr.port()), "model": "slow-test", "api_key": ""})).unwrap();
        let port = serve(st.clone(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", port);
        let hdr = "secret-token";
        let sid: String = client.post(format!("{}/api/sessions", base)).header("x-qz-token", hdr).json(&json!({"title": "concurrent atomic"})).send().await.unwrap().json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
        let mk = |msg: &str| {
            let c = client.clone(); let b = base.clone(); let sid2 = sid.clone(); let m = msg.to_string();
            async move { c.post(format!("{}/api/chat", b)).header("x-qz-token", hdr).json(&json!({"session_id": sid2, "message": m})).send().await.unwrap() }
        };
        let (r1, r2) = tokio::join!(mk("first concurrent turn"), mk("second concurrent turn"));
        let s1 = r1.status();
        let s2 = r2.status();
        assert!((s1 == 200 && s2 == 409) || (s1 == 409 && s2 == 200), "exactly one concurrent chat must win, got {} / {}", s1, s2);
        let busy_text = if s1 == 409 { r1.text().await.unwrap() } else { r2.text().await.unwrap() };
        assert!(busy_text.contains("正在生成中"), "loser must get explicit busy error: {}", busy_text);
        let _ = client.post(format!("{}/api/chat/cancel", base)).header("x-qz-token", hdr).json(&json!({"session_id": sid})).send().await.unwrap();
        for _ in 0..120 {
            if !st.registry.is_running(&sid) { break; }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(!st.registry.is_running(&sid), "winning turn must finish/cancel cleanly");
        let sess = st.store.session(&sid).unwrap();
        let user_msgs: Vec<_> = sess.messages.iter().filter(|m| m.role == "user").collect();
        assert_eq!(user_msgs.len(), 1, "losing request must never append a user message: {:?}", sess.messages);
        // Pre-reserved cancel slot must be reachable by /api/chat/cancel and release after run.
        assert!(st.registry.cancel(&sid) == false, "cancel after finish should report not running");
    }
}
