//! v27 全局权限 / 自动批准模式 + 自动批准审计日志。
use crate::store::Store;
use serde_json::{json, Value};
use std::io::Write;

pub const MODE_CAUTIOUS: &str = "cautious";
pub const MODE_AUTO: &str = "auto";
pub const MODE_FULL: &str = "full";

pub fn normalize_mode(raw: &str) -> Option<String> {
    match raw.trim().to_lowercase().as_str() {
        "cautious" | "谨慎" => Some(MODE_CAUTIOUS.to_string()),
        "auto" | "workspace_auto" | "工作区自动" | "省心" => Some(MODE_AUTO.to_string()),
        "full" | "完全权限" => Some(MODE_FULL.to_string()),
        _ => None,
    }
}
pub fn valid_mode(raw: &str) -> bool { normalize_mode(raw).is_some() }
pub fn mode_label(mode: &str) -> &'static str {
    match mode { MODE_AUTO => "工作区自动", MODE_FULL => "完全权限", _ => "谨慎" }
}

/// auto 模式自动批准的 App 内常规非破坏性/低风险变更工具。
/// 插件相关写操作（plugin_create/update/rollback/delete 与任何需要审批的插件 HTTP 调用）以及
/// 记忆删除仍逐次审批。完整清单同步写入 README 与 UI。
pub const AUTO_ALLOW_TOOLS: &[&str] = &[
    "workspace_write", "office_create", "office_edit",
    "memory_save", "memory_update",
    "todo_add", "todo_update", "todo_done", "todo_delete",
    "schedule_create", "schedule_update", "schedule_delete",
    "skill_create", "skill_update",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// 不需要审批（只读工具或无需审批的插件 GET）
    Allow,
    /// 权限模式自动批准（需写入 trace + audit.jsonl）
    AutoAllow { mode: String, label: String },
    /// 逐次询问用户
    Ask,
}

/// 统一的审批决策入口：内置工具与动态插件工具都通过这里。
pub fn decide(store: &Store, mode: &str, name: &str, approve_network: bool) -> Decision {
    let needs = crate::tools::needs_approval_in(store, name, approve_network);
    if !needs { return Decision::Allow; }
    let mode = normalize_mode(mode).unwrap_or_else(|| MODE_CAUTIOUS.to_string());
    let builtin = crate::tools::find_tool(name);
    match mode.as_str() {
        MODE_FULL => {
            let mcp_known = name.starts_with("mcp__") && crate::mcp::mcp_tool_exists(store, name);
            let code_known = name.starts_with("code__") && crate::codeplugin::code_tool_exists(store, name);
            if builtin.is_some() || crate::extensions::plugin_needs_approval(store, name, approve_network).is_some() || mcp_known || code_known {
                Decision::AutoAllow { mode, label: format!("自动允许（模式：{}）", mode_label(MODE_FULL)) }
            } else { Decision::Ask }
        }
        MODE_AUTO => {
            if builtin.is_some() && AUTO_ALLOW_TOOLS.contains(&name) {
                Decision::AutoAllow { mode: mode.clone(), label: format!("自动允许（模式：{}）", mode_label(&mode)) }
            } else { Decision::Ask }
        }
        _ => Decision::Ask,
    }
}

/// v30: per-call decision. code_run stays read-only by default, but explicit
/// allow_write behaves like workspace_write (cautious asks; auto/full auto-allow
/// with trace+audit) and allow_network follows the fetch_url/approve_network rule
/// (when approve_network is on, auto mode still asks; full auto-allows; when off,
/// network-only calls need no approval). Unattended denial is enforced by agent
/// before this decision is used.
pub fn decide_for_call(store: &Store, mode: &str, name: &str, approve_network: bool, args: &Value) -> Decision {
    if name.starts_with("phone_") {
        let cfg = store.config();
        if !cfg.phone_control_enabled {
            // Fail closed inside the tool without bothering the user for approval.
            return Decision::Allow;
        }
        if matches!(name, "phone_status" | "phone_snapshot" | "phone_screenshot") {
            return Decision::Allow;
        }
        let mode = normalize_mode(mode).unwrap_or_else(|| MODE_CAUTIOUS.to_string());
        if mode == MODE_FULL && cfg.phone_auto_operate {
            return Decision::AutoAllow {
                mode,
                label: format!("自动允许（模式：{}，手机操控高风险自动操作）", mode_label(MODE_FULL)),
            };
        }
        return Decision::Ask;
    }
    if name == "download_file" {
        // v36: download = network + workspace write. Cautious asks every time; auto allows
        // workspace write but still asks when approve_network is on; full auto-allows + audit.
        let mode = normalize_mode(mode).unwrap_or_else(|| MODE_CAUTIOUS.to_string());
        return match mode.as_str() {
            MODE_FULL => Decision::AutoAllow { mode, label: format!("自动允许（模式：{}）", mode_label(MODE_FULL)) },
            MODE_AUTO => {
                if approve_network { Decision::Ask }
                else { Decision::AutoAllow { mode: mode.clone(), label: format!("自动允许（模式：{}）", mode_label(&mode)) } }
            }
            _ => Decision::Ask,
        };
    }
    if name != "code_run" {
        return decide(store, mode, name, approve_network);
    }
    let (allow_write, allow_network) = crate::jssandbox::code_run_flags(args);
    let network_gated = allow_network && approve_network;
    let needs = allow_write || network_gated;
    if !needs { return Decision::Allow; }
    let mode = normalize_mode(mode).unwrap_or_else(|| MODE_CAUTIOUS.to_string());
    match mode.as_str() {
        MODE_FULL => Decision::AutoAllow { mode, label: format!("自动允许（模式：{}）", mode_label(MODE_FULL)) },
        MODE_AUTO => {
            // Same as workspace_write: auto allows in-workspace writes. Network
            // approval (approve_network on) still asks in auto mode, matching fetch_url.
            if allow_write && !network_gated {
                Decision::AutoAllow { mode: mode.clone(), label: format!("自动允许（模式：{}）", mode_label(&mode)) }
            } else {
                Decision::Ask
            }
        }
        _ => Decision::Ask,
    }
}

fn key_sensitive(k: &str) -> bool {
    let l = k.to_lowercase();
    ["api_key", "apikey", "token", "secret", "password", "passwd", "authorization", "cookie", "private_key", "credential", "auth"]
        .iter().any(|x| l.contains(x))
}
fn summarize_value(v: &Value, depth: usize) -> Value {
    if depth > 4 { return json!("…"); }
    match v {
        Value::Object(o) => { let mut m = serde_json::Map::new(); for (k, x) in o.iter().take(30) { if key_sensitive(k) { m.insert(k.clone(), json!("[已隐藏]")); } else { m.insert(k.clone(), summarize_value(x, depth + 1)); } } Value::Object(m) }
        Value::Array(a) => Value::Array(a.iter().take(12).map(|x| summarize_value(x, depth + 1)).collect()),
        Value::String(s) => { let c: String = s.chars().take(120).collect(); if s.chars().count() > 120 { Value::String(format!("{}…（{} 字）", c, s.chars().count())) } else { Value::String(c) } }
        other => other.clone(),
    }
}
fn args_summary(args_raw: &str) -> String {
    let v: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
    let s = match &v { Value::Null => "(非 JSON 参数)".to_string(), _ => serde_json::to_string(&summarize_value(&v, 0)).unwrap_or_default() };
    s.chars().take(700).collect()
}
fn args_sha256(args_raw: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, args_raw.as_bytes());
    d.as_ref().iter().map(|b| format!("{:02x}", b)).collect()
}
fn result_brief(out: &str) -> String {
    let flat: String = out.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let one: String = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    let c: String = one.chars().take(180).collect(); if one.chars().count() > 180 { format!("{}…", c) } else { c }
}

/// v30: code_run audit arguments omit the script body and input entirely; only
/// capability flags/hashes are stored so written file contents cannot leak.
fn args_summary_for_tool(tool: &str, args_raw: &str) -> String {
    // v31: MCP call arguments (and results) are never written to audit logs;
    // only hashes are kept (trace/approval card shows a redacted summary).
    if tool.starts_with("mcp__") {
        return "{\"note\":\"MCP 调用参数不写入审计（SHA-256 见 args_sha256）\"}".to_string();
    }
    if tool.starts_with("code__") {
        return "{\"note\":\"代码插件参数不写入审计（SHA-256 见 args_sha256）\"}".to_string();
    }
    if tool.starts_with("browser_") {
        return "{\"note\":\"浏览器工具参数不写入审计（页面内容/输入文字/截图不写入；SHA-256 见 args_sha256）\"}".to_string();
    }
    if tool == "download_file" {
        return "{\"note\":\"下载工具参数不写入审计（URL 查询串/文件名不写入；SHA-256 见 args_sha256）\"}".to_string();
    }
    if tool == "phone_input" {
        let v: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
        if let Some(o) = v.as_object() {
            let mut m = serde_json::Map::new();
            if let Some(r) = o.get("ref") { m.insert("ref".into(), r.clone()); }
            if let Some(c) = o.get("clear") { m.insert("clear".into(), c.clone()); }
            if let Some(t) = o.get("text").and_then(|x| x.as_str()) {
                m.insert("text".into(), json!(format!("[已隐藏；{} 字]", t.chars().count())));
            }
            let s = serde_json::to_string(&Value::Object(m)).unwrap_or_default();
            return s.chars().take(700).collect();
        }
    }
    if tool != "code_run" {
        return args_summary(args_raw);
    }
    let v: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
    let Some(o) = v.as_object() else {
        return "(非 JSON 参数)".to_string();
    };
    let mut m = serde_json::Map::new();
    if let Some(code) = o.get("code").and_then(|x| x.as_str()) {
        m.insert("code".into(), json!(format!("[代码内容已省略；{} 字，SHA-256 {}]", code.chars().count(), args_sha256(code))));
    }
    for k in ["allow_write", "allow_network", "timeout_ms"] {
        if let Some(x) = o.get(k) { m.insert(k.into(), x.clone()); }
    }
    if let Some(inp) = o.get("input") {
        let s = serde_json::to_string(inp).unwrap_or_default();
        m.insert("input".into(), json!(format!("[输入已省略；{} 字节，SHA-256 {}]", s.len(), args_sha256(&s))));
    }
    let s = serde_json::to_string(&Value::Object(m)).unwrap_or_default();
    s.chars().take(700).collect()
}

/// v30: code_run results can include script output, file text or fetched bodies;
/// audit only keeps a generic marker (metadata summary stays in session trace).
fn result_brief_for_tool(tool: &str, out: &str) -> String {
    if tool.starts_with("mcp__") {
        return "MCP 工具已调用（参数、结果与令牌不写入审计）".to_string();
    }
    if tool.starts_with("code__") {
        return "代码插件工具已调用（参数、结果、工作区内容与网络响应不写入审计）".to_string();
    }
    if tool.starts_with("browser_") {
        return "浏览器工具已调用（页面内容、输入文字与截图不写入审计）".to_string();
    }
    if tool == "download_file" {
        return "下载工具已调用（下载内容、URL 与文件名不写入审计）".to_string();
    }
    if tool == "code_run" {
        return "code_run 已执行（脚本输出、文件内容与网络响应不写入审计）".to_string();
    }
    if tool == "phone_input" {
        return "phone_input 已执行（输入内容不写入审计）".to_string();
    }
    result_brief(out)
}

/// v30: redact phone_input text before showing tool args in UI trace/approval cards.
pub fn redact_args_for_display(name: &str, args_raw: &str) -> String {
    if name == "download_file" {
        // v36: never expose URL query/fragment or sensitive keys in trace/history.
        let v: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
        return match v {
            Value::Object(_) => {
                let mut red = summarize_value(&v, 0);
                if let Value::Object(m) = &mut red {
                    if let Some(Value::String(u)) = m.get_mut("url") {
                        let base = u.split('#').next().unwrap_or(u.as_str()).to_string();
                        *u = match base.split_once('?') {
                            Some((b, _)) => format!("{}?[查询参数已隐藏]", b),
                            None => base,
                        };
                    }
                }
                serde_json::to_string(&red).unwrap_or_else(|_| "{\"error\":\"[参数已隐藏]\"}".to_string())
            }
            _ => "{\"error\":\"[参数不是合法 JSON 对象，已隐藏]\"}".to_string(),
        };
    }
    if name == "browser_type" {
        // v33: typed text is never shown/stored; keep ref/submit and only the character count.
        let v: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
        let Some(o) = v.as_object() else { return "{\"text\":\"[已隐藏]\"}".to_string(); };
        let mut m = serde_json::Map::new();
        for (k, val) in o {
            if k == "text" {
                let already = val.as_str().map(|s| s.starts_with("[已隐藏")).unwrap_or(false);
                if already { m.insert(k.clone(), val.clone()); }
                else {
                    let n = val.as_str().map(|s| s.chars().count()).unwrap_or(0);
                    m.insert(k.clone(), json!(format!("[已隐藏；{} 字]", n)));
                }
            } else { m.insert(k.clone(), val.clone()); }
        }
        return serde_json::to_string(&Value::Object(m)).unwrap_or_else(|_| "{\"text\":\"[已隐藏]\"}".to_string());
    }
    if name.starts_with("browser_") {
        let v: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
        return match v {
            Value::Object(_) => {
                let mut red = summarize_value(&v, 0);
                if let Value::Object(m) = &mut red {
                    if let Some(Value::String(u)) = m.get_mut("url") {
                        let base = u.split('#').next().unwrap_or(u.as_str()).to_string();
                        *u = match base.split_once('?') {
                            Some((b, _)) => format!("{}?[查询参数已隐藏]", b),
                            None => base,
                        };
                    }
                }
                serde_json::to_string(&red).unwrap_or_else(|_| "{\"error\":\"[参数已隐藏]\"}".to_string())
            }
            _ => "{\"error\":\"[参数不是合法 JSON 对象，已隐藏]\"}".to_string(),
        };
    }
    if name.starts_with("mcp__") || name.starts_with("code__") {
        // v31/v32: MCP / code-plugin tool args can contain sensitive values; return a bounded,
        // key-redacted JSON string (always parseable JSON, safe to persist/display).
        let v: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
        return match v {
            Value::Object(_) => {
                let red = summarize_value(&v, 0);
                serde_json::to_string(&red).unwrap_or_else(|_| "{\"error\":\"[参数已隐藏]\"}".to_string())
            }
            _ => "{\"error\":\"[参数不是合法 JSON 对象，已隐藏]\"}".to_string(),
        };
    }
    if name != "phone_input" {
        return args_raw.to_string();
    }
    let v: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
    let Some(o) = v.as_object() else {
        // Never echo malformed phone_input args in trace/audit/storage.
        return "{\"text\":\"[已隐藏]\"}".to_string();
    };
    let mut m = serde_json::Map::new();
    for (k, val) in o {
        if k == "text" {
            let already = val.as_str().map(|s| s.starts_with("[已隐藏")).unwrap_or(false);
            if already {
                m.insert(k.clone(), val.clone());
            } else {
                let n = val.as_str().map(|s| s.chars().count()).unwrap_or(0);
                m.insert(k.clone(), json!(format!("[已隐藏；{} 字]", n)));
            }
        } else {
            m.insert(k.clone(), val.clone());
        }
    }
    serde_json::to_string(&Value::Object(m)).unwrap_or_else(|_| "{\"text\":\"[已隐藏]\"}".to_string())
}

/// 自动批准后写本地审计日志（%data%/audit.jsonl）。不记录完整密钥/参数；哈希用于追溯原始参数。
pub fn record_auto(store: &Store, mode: &str, tool: &str, args_raw: &str, decision_label: &str, ok: bool, output: &str) -> Result<(), String> {
    let entry = json!({
        "ts": crate::store::now_ts(),
        "mode": normalize_mode(mode).unwrap_or_else(|| MODE_CAUTIOUS.to_string()),
        "mode_label": mode_label(mode),
        "tool": tool,
        "decision": "auto_allowed",
        "decision_label": decision_label,
        "args_sha256": args_sha256(args_raw),
        "args_summary": args_summary_for_tool(tool, args_raw),
        "ok": ok,
        "result_summary": result_brief_for_tool(tool, output),
        "output_sha256": args_sha256(output),
    });
    let path = store.root().join("audit.jsonl");
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| format!("写入审计日志失败：{}", e))?;
    let line = serde_json::to_string(&entry).map_err(|e| format!("序列化审计日志失败：{}", e))?;
    writeln!(f, "{}", line).map_err(|e| format!("写入审计日志失败：{}", e))?;
    f.flush().map_err(|e| format!("刷新审计日志失败：{}", e))?;
    Ok(())
}

/// 给 UI/测试用：当前模式允许与仍审批的清单（静态说明）。
pub fn mode_policy_public() -> Value {
    json!({
        "modes": [
            {"id": "cautious", "label": "谨慎（默认）", "summary": "所有需审批的工具逐次弹窗确认；只读工具保持原样。code_run 默认只读/纯计算免审批，只有显式 allow_write/allow_network 才按写/联网规则处理。远程 MCP 工具（mcp__*）属于外部动作，每次调用都逐次确认。内嵌浏览器 browser_click/browser_type 每次逐次确认；browser_open/snapshot/scroll/back/forward/screenshot 在 approve_network 开启时逐次确认。"},
            {"id": "auto", "label": "工作区自动（省心）", "summary": "自动批准 App 内常规创作/整理操作；插件写操作、插件 HTTP 写请求、删除记忆仍逐次确认。code_run 的 allow_write 同 workspace_write 自动允许并审计；allow_network 在 approve_network 开启时仍逐次确认。远程 MCP 工具（mcp__*）仍每次逐次确认。内嵌浏览器 browser_click/browser_type 仍逐次确认；browser_open/snapshot/scroll/back/forward/screenshot 在 approve_network 开启时仍逐次确认。" , "auto_allow": AUTO_ALLOW_TOOLS},
            {"id": "full", "label": "完全权限 · App 内", "summary": "模型可调用的全部 App 内工具（含插件创建/更新/回滚/删除/HTTP 写请求与已启用并刷新的远程 MCP 工具）自动允许并写审计；手机操控不受完全权限自动覆盖，仍由独立总开关控制且动作默认逐次确认，只有另开「允许自动操作屏幕（高风险）」才自动允许并审计；仍不授予 Android/system/root 权限，不能自动安装 APK、改系统设置、清 Key、备份覆盖导入。开启需红色二次确认。", "auto_allow": ["* 模型可调用的全部内置/动态工具（手机操控动作除外，需独立高风险子开关）"]}
        ],
        "auto_always_ask": ["memory_delete", "plugin_create", "plugin_update", "plugin_rollback", "plugin_delete", "browser_click/browser_type（谨慎/工作区自动模式始终逐次确认；完全权限自动允许并写审计）", "需要审批的插件 HTTP 请求", "approve_network 开启时的 fetch_url/search_web/code_run allow_network/browser_open/snapshot/scroll/back/forward/screenshot（auto 模式不自动放宽网络读）", "phone_tap/phone_long_press/phone_swipe/phone_input/phone_key/phone_wait/phone_open_app（谨慎/工作区自动逐次确认；完全权限也需另开高风险子开关）", "mcp__<server>__<tool> 远程 MCP 工具（谨慎/工作区自动逐次确认；完全权限自动允许并审计；无人值守定时任务全部禁止）"],
        "auto_full_never_bypass": ["Android 系统权限/系统设置", "安装 APK/应用更新（属于 UI/系统动作）", "清除 API Key", "备份覆盖导入/回滚点", "无人值守定时任务仍只读，权限模式不能给它开写权限"],
        "audit_log": "audit.jsonl"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn store() -> (tempfile::TempDir, Store) { let d = tempfile::tempdir().unwrap(); let s = Store::open(d.path()).unwrap(); (d, s) }
    #[test]
    fn modes_decide_builtin_tools_as_specified() {
        let (_d, s) = store();
        // reads never ask, regardless of mode or approve_network
        for mode in ["cautious", "auto", "full"] { assert_eq!(decide(&s, mode, "workspace_read", false), Decision::Allow); assert_eq!(decide(&s, mode, "office_read", false), Decision::Allow); assert_eq!(decide(&s, mode, "office_read", true), Decision::Allow); for ap in [false, true] { assert_eq!(decide(&s, mode, "code_run", ap), Decision::Allow, "v28 code_run must never need approval"); } assert!(crate::tools::is_read_only_tool("code_run")); }
        // cautious asks for every mutating/network-approval tool
        for name in ["workspace_write", "office_create", "office_edit", "memory_save", "memory_delete", "plugin_create", "plugin_delete", "schedule_create"] { assert_eq!(decide(&s, "cautious", name, false), Decision::Ask, "{}", name); }
        assert_eq!(decide(&s, "cautious", "fetch_url", true), Decision::Ask);
        assert_eq!(decide(&s, "cautious", "fetch_url", false), Decision::Allow);
        assert_eq!(decide(&s, "cautious", "search_web", false), Decision::Allow);
        // auto: App-internal regular creation/organising auto-allowed, with traceable mode/label
        for name in AUTO_ALLOW_TOOLS { match decide(&s, "auto", name, false) { Decision::AutoAllow { mode, label } => { assert_eq!(mode, "auto"); assert!(label.contains("工作区自动")); }, other => panic!("{} expected auto allow, got {:?}", name, other) } }
        // auto still asks for dangerous/external changes
        for name in ["memory_delete", "plugin_create", "plugin_update", "plugin_rollback", "plugin_delete"] { assert_eq!(decide(&s, "auto", name, false), Decision::Ask, "{}", name); }
        assert_eq!(decide(&s, "auto", "fetch_url", true), Decision::Ask);
        assert_eq!(decide(&s, "auto", "fetch_url", false), Decision::Allow);
        assert_eq!(decide(&s, "auto", "totally_unknown_tool", false), Decision::Ask);
        // full: all model-callable built-ins (including destructive/memory/plugin) auto allowed, unknown still asks
        for name in ["memory_delete", "plugin_create", "plugin_update", "plugin_rollback", "plugin_delete", "office_edit", "workspace_write", "fetch_url"] { match decide(&s, "full", name, true) { Decision::AutoAllow { mode, label } => { assert_eq!(mode, "full"); assert!(label.contains("完全权限")); }, other => panic!("{} expected full allow, got {:?}", name, other) } }
        assert_eq!(decide(&s, "full", "no_such_tool", false), Decision::Ask);
    }
    #[test]
    fn mode_normalization_and_audit_log() {
        assert_eq!(normalize_mode("auto").as_deref(), Some("auto")); assert_eq!(normalize_mode(" 完全权限 ").as_deref(), Some("full")); assert_eq!(normalize_mode("unknown"), None); assert!(valid_mode("cautious"));
        let (_d, s) = store();
        let raw = json!({"path": "a.txt", "api_key": "sk-should-not-leak", "content": "some private body text here which should be truncated in summary beyond one hundred and twenty chars xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}).to_string();
        assert!(!args_summary(&raw).contains("sk-should-not-leak")); assert!(args_summary(&raw).contains("[已隐藏]"));
        record_auto(&s, "auto", "workspace_write", &raw, "自动允许（模式：工作区自动）", true, "已写入 a.txt").unwrap();
        let txt = std::fs::read_to_string(s.root().join("audit.jsonl")).unwrap(); assert!(!txt.contains("sk-should-not-leak")); assert!(!txt.contains("xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx")); assert!(txt.len() < 2000, "audit line must stay a bounded summary"); let v: Value = serde_json::from_str(txt.lines().next().unwrap()).unwrap();
        assert_eq!(v["mode"], "auto"); assert_eq!(v["tool"], "workspace_write"); assert_eq!(v["decision"], "auto_allowed"); assert_eq!(v["ok"], true); assert_eq!(v["args_sha256"].as_str().unwrap().len(), 64); assert!(v["args_summary"].as_str().unwrap().contains("a.txt"));
    }
}
