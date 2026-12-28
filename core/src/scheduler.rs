//! v12 unattended scheduler: todo reminders + scheduled read-only agent runs.
use crate::agent::{run_chat_readonly, AgentCtx, RunRegistry};
use crate::store::Store;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Run one due tick. Serialized by `lock`; if an interactive run is active the
/// scheduled task is left due and retried by the next tick/alarm (never interrupts chat).
pub async fn tick(
    ctx: &Arc<AgentCtx>,
    registry: &RunRegistry,
    lock: &tokio::sync::Mutex<()>,
    now_ms: u64,
) -> Value {
    let _guard = lock.lock().await;
    let reminders = ctx.store.take_due_todo_reminders(now_ms).unwrap_or(0);
    let mut busy = !registry.running_sessions().is_empty();
    let mut ran: Vec<Value> = Vec::new();
    if !busy {
        let due = ctx.store.due_scheduled_tasks(now_ms);
        for task in due {
            if !registry.running_sessions().is_empty() { busy = true; break; }
            let tz = ctx.store.config().timezone;
            let title = format!("定时任务 · {} · {}", task.name, crate::timeutil::format_secs_full(now_ms / 1000, &tz));
            let session = match ctx.store.new_session_in(&task.workspace_id, &title) {
                Ok(s) => s,
                Err(e) => {
                    let msg = format!("创建定时任务会话失败：{}", e);
                    let _ = ctx.store.record_scheduled_run(&task.id, now_ms, "failed", &msg, None);
                    let _ = ctx.store.queue_notification("task", &task.name, &format!("执行失败：{}", msg), None, &task.workspace_id);
                    ran.push(json!({"id": task.id, "status": "failed", "error": msg}));
                    continue;
                }
            };
            let outcome = run_chat_readonly(ctx.clone(), session.id.clone(), task.prompt.clone()).await;
            let session_now = ctx.store.session(&session.id);
            let last_text = session_now.as_ref().map(|s| {
                s.messages.iter().rev().find(|m| m.role == "assistant" && !m.content.trim().is_empty()).map(|m| m.content.clone()).unwrap_or_default()
            }).unwrap_or_default();
            let failed = outcome.cancelled || outcome.error.is_some();
            let err = outcome.error.clone().unwrap_or_else(|| if outcome.cancelled { "任务已取消".into() } else { String::new() });
            let status = if failed { "failed" } else { "ok" };
            let _ = ctx.store.record_scheduled_run(&task.id, now_ms, status, &err, Some(&session.id));
            let preview: String = if failed {
                format!("执行失败：{}", if err.is_empty() { "模型没有返回内容" } else { &err })
            } else if last_text.trim().is_empty() {
                "模型没有返回正文，请打开会话查看工具记录。".to_string()
            } else {
                last_text.trim().chars().take(160).collect()
            };
            let _ = ctx.store.queue_notification("task", &task.name, &preview, Some(&session.id), &task.workspace_id);
            ran.push(json!({"id": task.id, "status": status, "session_id": session.id, "error": err}));
        }
    }
    json!({
        "now": now_ms,
        "busy": busy,
        "reminders": reminders,
        "ran": ran,
        "pending_notifications": ctx.store.pending_notifications().len(),
        "next_alarm_at": ctx.store.next_alarm_at_ms(),
    })
}

/// Test/support helper: make a Store-backed context without starting HTTP.
pub fn ctx_for_store(store: Arc<Store>, http: reqwest::Client) -> Arc<AgentCtx> {
    Arc::new(AgentCtx { store, registry: RunRegistry::new(), http })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn v12_tick_runs_todo_reminders_and_defers_tasks_when_chat_busy() {
        let d = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(d.path()).unwrap());
        let ctx = ctx_for_store(store.clone(), reqwest::Client::new());
        store.todo_add_remind_in("default", "提醒", Some(2_000_000_000_000)).unwrap();
        let t = store.create_scheduled_task("default", "任务", "只读查询", "once", 2_000_000_000_000, true).unwrap();
        let busy = RunRegistry::new();
        let _flag = busy.start("interactive-session");
        let lock = tokio::sync::Mutex::new(());
        let out = tick(&ctx, &busy, &lock, 2_000_000_000_001).await;
        assert_eq!(out["busy"], true);
        assert_eq!(out["reminders"], 1);
        assert_eq!(out["ran"].as_array().unwrap().len(), 0);
        assert_eq!(store.pending_notifications().len(), 1);
        assert_eq!(store.due_scheduled_tasks(2_000_000_000_001).len(), 1);
        assert!(crate::tools::is_read_only_tool("calc"));
        assert!(crate::tools::is_read_only_tool("code_run"));
        assert!(!crate::tools::is_read_only_tool("workspace_write"));
        assert_eq!(_flag.load(std::sync::atomic::Ordering::SeqCst), false);
        let _ = t;
    }
}
