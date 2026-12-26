use crate::store::{Message, ToolCall};

/// Rough token estimate: CJK ~1 token per char, ASCII ~1 per 4 chars, plus per-message overhead.
pub fn estimate_tokens(text: &str) -> usize {
    let mut cjk = 0usize;
    let mut other = 0usize;
    for c in text.chars() {
        if c as u32 >= 0x2E80 {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    cjk + other / 4 + 1
}

pub fn message_tokens(m: &Message) -> usize {
    let mut t = estimate_tokens(&m.content) + 4;
    if let Some(items) = &m.attachments {
        for a in items {
            t += crate::upload::token_cost(&a.kind, a.size);
        }
    }
    if let Some(r) = &m.reasoning {
        t += estimate_tokens(r);
    }
    if let Some(calls) = &m.tool_calls {
        for c in calls {
            t += estimate_tokens(&c.function.name) + estimate_tokens(&c.function.arguments) + 8;
        }
    }
    t
}

pub fn total_tokens(msgs: &[Message]) -> usize {
    msgs.iter().map(message_tokens).sum()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(max_chars).collect();
    format!("{}…[已裁剪]", head)
}

/// v18: the explicit summary block inserted after the main system prompt.
pub fn summary_prompt_block(summary: &str) -> String {
    format!("## 早期对话摘要（已压缩）\n由早期对话压缩而来，可能省略细节；完整原文仍保留在会话记录中，可回看。\n{}", summary.trim())
}

/// v18: raw token estimate for the next request including summary and unsummarized tail
/// (does not apply build_context dropping; used by the auto-compaction trigger).
pub fn raw_context_tokens(system: Option<&str>, history: &[Message], summary: &str, summary_upto: usize) -> usize {
    let upto = summary_upto.min(history.len());
    let active = upto > 0 && !summary.trim().is_empty();
    let mut sys = system.unwrap_or("").to_string();
    if active {
        if !sys.is_empty() { sys.push_str("\n\n"); }
        sys.push_str(&summary_prompt_block(summary));
    }
    let mut total = if system.is_some() || active { estimate_tokens(&sys) + 4 } else { 0 };
    total += total_tokens(&history[upto..]);
    total
}

/// v18: choose a safe user-message boundary for the next rolling summary.
/// Keeps recent turns (about 22% of the budget, at least 120 tokens) plus the current
/// user turn uncompressed; returns None when there are fewer than 2 new old messages.
pub fn choose_compact_target(history: &[Message], summary_upto: usize, budget: usize) -> Option<usize> {
    let n = history.len();
    let upto = summary_upto.min(n);
    if n == 0 || upto >= n { return None; }
    let last_user = history.iter().rposition(|m| m.role == "user")?;
    if last_user <= upto { return None; }
    let keep_budget = ((budget.saturating_mul(22)) / 100).max(120);
    let mut start = last_user;
    let mut acc = 0usize;
    for i in (upto..=last_user).rev() {
        acc = acc.saturating_add(message_tokens(&history[i]));
        if history[i].role == "user" { start = i; }
        if acc >= keep_budget { break; }
    }
    let target = if start <= upto { last_user } else { start };
    if target <= upto || target - upto < 2 { return None; }
    Some(target)
}

/// Build the message list to send to the model.
/// - always keeps the system prompt (index 0 of the input is assumed to be system, if present)
/// - always keeps the most recent user message
/// - v18: when a rolling summary exists, system is augmented with the summary block and
///   the summarized prefix history[..summary_upto] is not sent again (original stays stored)
/// - when over budget: first shrink old tool outputs, then drop the oldest messages
/// - never leaves an orphan tool message (a tool result whose assistant tool_calls was dropped)
pub fn build_context(system: Option<&str>, history: &[Message], budget: usize) -> Vec<Message> {
    build_context_with_summary(system, history, budget, "", 0)
}

/// v18: build context with an optional rolling summary covering history[..summary_upto].
pub fn build_context_with_summary(system: Option<&str>, history: &[Message], budget: usize, summary: &str, summary_upto: usize) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::new();
    let mut used = 0usize;
    let upto = summary_upto.min(history.len());
    let active = upto > 0 && !summary.trim().is_empty();
    let mut sys_text = system.unwrap_or("").to_string();
    if active {
        if !sys_text.is_empty() { sys_text.push_str("\n\n"); }
        sys_text.push_str(&summary_prompt_block(summary));
    }
    if system.is_some() || active {
        let m = Message::new("system", &sys_text);
        used += message_tokens(&m);
        out.push(m);
    }

    let mut body: Vec<Message> = if active { history[upto..].to_vec() } else { history.to_vec() };

    // Never send a trailing empty assistant turn.
    while let Some(last) = body.last() {
        if last.role == "assistant" && last.content.is_empty() && last.tool_calls.is_none() {
            body.pop();
        } else {
            break;
        }
    }

    // Pass 1: shrink old tool outputs (keep the newest 2 tool results intact).
    let tool_positions: Vec<usize> = body
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == "tool")
        .map(|(i, _)| i)
        .collect();
    let keep_intact = 2usize;
    for (n, idx) in tool_positions.iter().enumerate() {
        let from_end = tool_positions.len() - n;
        if from_end > keep_intact {
            let m = &mut body[*idx];
            m.content = truncate_chars(&m.content, 400);
        }
    }

    // Pass 2: drop oldest messages while over budget, keeping the last user message.
    let mut start = 0usize;
    let last_user = body.iter().rposition(|m| m.role == "user");
    loop {
        let slice = &body[start..];
        let mut t = used;
        for m in slice {
            t += message_tokens(m);
        }
        if t <= budget || start >= body.len() {
            break;
        }
        if let Some(lu) = last_user {
            if start >= lu {
                break;
            }
        }
        start += 1;
    }

    // Drop leading orphan tool messages and any assistant tool_calls whose results were cut.
    while start < body.len() {
        let m = &body[start];
        if m.role == "tool" {
            start += 1;
            continue;
        }
        if m.role == "assistant" {
            if let Some(calls) = &m.tool_calls {
                let ids: Vec<&str> = calls.iter().map(|c| c.id.as_str()).collect();
                let rest = &body[start + 1..];
                let all_present = ids.iter().all(|id| {
                    rest.iter()
                        .any(|x| x.role == "tool" && x.tool_call_id.as_deref() == Some(*id))
                });
                if !all_present {
                    start += 1;
                    continue;
                }
            }
        }
        break;
    }

    // Drop any tool message whose call id has no matching assistant tool_calls in the kept slice.
    let mut kept: Vec<Message> = Vec::new();
    for m in body[start..].iter() {
        if m.role == "tool" {
            let id = m.tool_call_id.clone().unwrap_or_default();
            let ok = kept.iter().any(|x| {
                x.role == "assistant"
                    && x
                        .tool_calls
                        .as_ref()
                        .map(|cs: &Vec<ToolCall>| cs.iter().any(|c| c.id == id))
                        .unwrap_or(false)
            });
            if !ok {
                continue;
            }
        }
        kept.push(m.clone());
    }

    out.extend(kept);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(t: &str) -> Message {
        Message::new("user", t)
    }
    fn assistant(t: &str) -> Message {
        Message::new("assistant", t)
    }
    fn tool(id: &str, t: &str) -> Message {
        Message::tool_result(id, "calc", t)
    }
    fn assistant_call(id: &str) -> Message {
        let mut m = Message::new("assistant", "");
        m.tool_calls = Some(vec![ToolCall {
            id: id.to_string(),
            kind: "function".to_string(),
            function: crate::store::FnCall {
                name: "calc".to_string(),
                arguments: "{\"expr\":\"1+1\"}".to_string(),
            },
        }]);
        m
    }

    #[test]
    fn estimates_tokens_reasonably() {
        assert!(estimate_tokens("hello world") >= 3);
        assert!(estimate_tokens("你好世界") >= 4);
        assert!(estimate_tokens("") >= 1);
    }

    #[test]
    fn keeps_everything_when_under_budget() {
        let h = vec![user("hi"), assistant("hello"), user("how are you")];
        let out = build_context(Some("sys"), &h, 10_000);
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].role, "system");
    }

    #[test]
    fn drops_oldest_when_over_budget() {
        let mut h = Vec::new();
        for i in 0..50 {
            h.push(user(&format!("message number {} with some padding text", i)));
            h.push(assistant(&format!("reply number {} with some padding text", i)));
        }
        let out = build_context(Some("sys"), &h, 300);
        assert!(total_tokens(&out) <= 300 + 40);
        assert!(out.len() < h.len());
        // the newest user message must survive
        assert!(out.iter().any(|m| m.role == "user" && m.content.contains("49")));
    }

    #[test]
    fn never_leaves_orphan_tool_messages() {
        let h = vec![
            user("q1"),
            assistant_call("c1"),
            tool("c1", "result one"),
            user("q2"),
            assistant_call("c2"),
            tool("c2", "result two"),
            user("q3"),
        ];
        let out = build_context(Some("sys"), &h, 60);
        for m in &out {
            if m.role == "tool" {
                let id = m.tool_call_id.clone().unwrap();
                assert!(
                    out.iter().any(|x| x.role == "assistant"
                        && x
                            .tool_calls
                            .as_ref()
                            .map(|cs| cs.iter().any(|c| c.id == id))
                            .unwrap_or(false)),
                    "orphan tool message {}",
                    id
                );
            }
        }
    }

    #[test]
    fn shrinks_old_tool_outputs_first() {
        let big = "x".repeat(4000);
        let h = vec![
            user("q1"),
            assistant_call("c1"),
            tool("c1", &big),
            user("q2"),
            assistant_call("c2"),
            tool("c2", &big),
            user("q3"),
            assistant_call("c3"),
            tool("c3", "small"),
            user("q4"),
        ];
        let out = build_context(Some("sys"), &h, 500);
        let first_tool = out.iter().find(|m| m.role == "tool").unwrap();
        assert!(first_tool.content.chars().count() < 1000);
    }

    #[test]
    fn drops_trailing_empty_assistant() {
        let h = vec![user("hi"), assistant("")];
        let out = build_context(None, &h, 1000);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].role, "user");
    }
    #[test]
    fn v18_summary_replaces_prefix_and_keeps_system_and_recent_tool_protocol() {
        let h = vec![
            user("V18-OLD-USER-ONE"), assistant("V18-OLD-ASSISTANT-ONE"),
            user("TOOL-QUESTION"), assistant_call("ct1"), tool("ct1", "OLD-TOOL-RESULT"),
            user("RECENT-USER-KEEP"), assistant("RECENT-ASSISTANT-KEEP"),
        ];
        let out = build_context_with_summary(Some("SYS-MAIN"), &h, 10_000, "SUMMARY-ABC", 5);
        assert_eq!(out[0].role, "system");
        let sys = &out[0].content;
        assert!(sys.starts_with("SYS-MAIN"));
        assert!(sys.contains("早期对话摘要（已压缩）"));
        assert!(sys.contains("由早期对话压缩而来，可能省略细节"));
        assert!(sys.contains("SUMMARY-ABC"));
        let joined = out.iter().map(|m| m.content.clone()).collect::<Vec<_>>().join("\n");
        assert!(!joined.contains("V18-OLD-USER-ONE") && !joined.contains("V18-OLD-ASSISTANT-ONE") && !joined.contains("OLD-TOOL-RESULT"), "summarized prefix must not be sent again: {}", joined);
        assert!(joined.contains("RECENT-USER-KEEP") && joined.contains("RECENT-ASSISTANT-KEEP"));
        // Without a summary the same history is sent in full.
        let full = build_context(Some("SYS-MAIN"), &h, 10_000);
        assert!(full.iter().any(|m| m.content.contains("V18-OLD-USER-ONE")) || full[0].content.contains("V18-OLD-USER-ONE") == false);
        assert!(full.iter().skip(1).any(|m| m.content.contains("V18-OLD-USER-ONE")));
        // A boundary that lands on a tool message never leaks an orphan tool result.
        let orphan_boundary = build_context_with_summary(Some("SYS"), &h, 10_000, "SUM", 4);
        for m in &orphan_boundary {
            if m.role == "tool" {
                let id = m.tool_call_id.clone().unwrap_or_default();
                assert!(orphan_boundary.iter().any(|x| x.role == "assistant" && x.tool_calls.as_ref().map(|cs| cs.iter().any(|c| c.id == id)).unwrap_or(false)));
            }
        }
        let raw = raw_context_tokens(Some("SYS-MAIN"), &h, "SUMMARY-ABC", 5);
        let built = total_tokens(&out);
        assert!(raw >= built);
    }

    #[test]
    fn v18_choose_target_keeps_recent_tail_and_user_boundary() {
        let mut h = Vec::new();
        for i in 0..24 {
            h.push(user(&format!("old user {} padding padding padding padding padding padding", i)));
            h.push(assistant(&format!("old answer {} padding padding padding padding padding padding", i)));
        }
        h.push(user("current question"));
        let target = choose_compact_target(&h, 0, 1200).expect("target");
        assert!(target > 0 && target < h.len());
        assert_eq!(h[target].role, "user", "boundary must start at a user message");
        assert!(h.len() - target >= 2, "keep recent messages too");
        let old_raw = raw_context_tokens(Some("SYSTEM"), &h, "", 0);
        let new_raw = raw_context_tokens(Some("SYSTEM"), &h, "short summary", target);
        assert!(new_raw < old_raw, "summary must reduce raw input: old={} new={}", old_raw, new_raw);
        // Existing summary boundary only moves forward; no target when nothing new old exists.
        assert_eq!(choose_compact_target(&h, target, 1200).map(|t| t > target), Some(true));
        let mut only_current = vec![user("q1"), assistant("a1"), user("q2")];
        assert!(choose_compact_target(&only_current, 2, 1200).is_none());
        only_current.truncate(1);
        assert!(choose_compact_target(&only_current, 0, 1200).is_none());
    }

}
