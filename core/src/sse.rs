use crate::store::{FnCall, ToolCall};
use serde_json::Value;

/// One decoded SSE event from an OpenAI-compatible stream.
#[derive(Debug, Clone, PartialEq)]
pub enum SseEvent {
    TextDelta(String),
    ReasoningDelta(String),
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
    Done,
    Error(String),
}

fn get_str(v: &Value, path: &[&str]) -> Option<String> {
    let mut cur = v;
    for p in path {
        cur = cur.get(*p)?;
    }
    cur.as_str().map(|s| s.to_string())
}

/// Decode one data: payload (already stripped of the "data: " prefix).
pub fn decode_data_line(data: &str) -> Result<Vec<SseEvent>, String> {
    let data = data.trim();
    if data.is_empty() {
        return Ok(vec![]);
    }
    if data == "[DONE]" {
        return Ok(vec![SseEvent::Done]);
    }
    let v: Value = serde_json::from_str(data).map_err(|e| format!("bad json: {}", e))?;
    if let Some(err) = v.get("error") {
        let msg = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("upstream error")
            .to_string();
        return Ok(vec![SseEvent::Error(msg)]);
    }
    let mut out = Vec::new();
    let choices = match v.get("choices").and_then(|c| c.as_array()) {
        Some(c) => c,
        None => return Ok(out),
    };
    for ch in choices {
        let delta = match ch.get("delta") {
            Some(d) => d,
            None => continue,
        };
        if let Some(t) = delta.get("content").and_then(|c| c.as_str()) {
            if !t.is_empty() {
                out.push(SseEvent::TextDelta(t.to_string()));
            }
        }
        // Several providers name the thinking stream differently.
        for key in ["reasoning_content", "reasoning", "thinking"] {
            if let Some(r) = delta.get(key).and_then(|c| c.as_str()) {
                if !r.is_empty() {
                    out.push(SseEvent::ReasoningDelta(r.to_string()));
                    break;
                }
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_array()) {
            for (i, c) in calls.iter().enumerate() {
                let index = c
                    .get("index")
                    .and_then(|x| x.as_u64())
                    .map(|x| x as usize)
                    .unwrap_or(i);
                let id = get_str(c, &["id"]);
                let name = get_str(c, &["function", "name"]);
                let arguments = get_str(c, &["function", "arguments"]).unwrap_or_default();
                out.push(SseEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                });
            }
        }
    }
    Ok(out)
}

/// Incremental SSE line splitter: feed bytes, get complete data: payloads.
#[derive(Default)]
pub struct SseSplitter {
    buf: String,
}

impl SseSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(chunk);
        let mut out = Vec::new();
        loop {
            let pos = match self.buf.find('\n') {
                Some(p) => p,
                None => break,
            };
            let line: String = self.buf.drain(..=pos).collect();
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(rest) = line.strip_prefix("data:") {
                let payload = rest.trim();
                if !payload.is_empty() {
                    out.push(payload.to_string());
                }
            }
        }
        out
    }

    pub fn flush(&mut self) -> Option<String> {
        let rest = self.buf.trim().to_string();
        self.buf.clear();
        if let Some(r) = rest.strip_prefix("data:") {
            let p = r.trim().to_string();
            if p.is_empty() {
                None
            } else {
                Some(p)
            }
        } else {
            None
        }
    }
}

/// Accumulates tool_call deltas by index into complete calls.
#[derive(Default)]
pub struct ToolCallAccumulator {
    pub calls: Vec<ToolCall>,
}

impl ToolCallAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, index: usize, id: Option<String>, name: Option<String>, args: &str) {
        while self.calls.len() <= index {
            self.calls.push(ToolCall {
                id: String::new(),
                kind: "function".to_string(),
                function: FnCall {
                    name: String::new(),
                    arguments: String::new(),
                },
            });
        }
        let c = &mut self.calls[index];
        if let Some(id) = id {
            if !id.is_empty() {
                c.id = id;
            }
        }
        if let Some(name) = name {
            if !name.is_empty() {
                c.function.name = name;
            }
        }
        c.function.arguments.push_str(args);
    }

    pub fn finish(mut self) -> Vec<ToolCall> {
        for (i, c) in self.calls.iter_mut().enumerate() {
            if c.id.is_empty() {
                c.id = format!("call_{}", i);
            }
            if c.function.arguments.trim().is_empty() {
                c.function.arguments = "{}".to_string();
            }
        }
        self.calls
            .into_iter()
            .filter(|c| !c.function.name.is_empty())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_data_lines() {
        let mut s = SseSplitter::new();
        let got = s.push("data: {\"a\":1}\n\ndata: [DONE]\n");
        assert_eq!(got, vec!["{\"a\":1}".to_string(), "[DONE]".to_string()]);
    }

    #[test]
    fn handles_chunk_boundaries_and_crlf() {
        let mut s = SseSplitter::new();
        assert!(s.push("data: {\"a\"").is_empty());
        let got = s.push(":1}\r\n");
        assert_eq!(got, vec!["{\"a\":1}".to_string()]);
    }

    #[test]
    fn ignores_comments_and_event_lines() {
        let mut s = SseSplitter::new();
        let got = s.push(": keep-alive\nevent: message\ndata: {\"x\":1}\n");
        assert_eq!(got, vec!["{\"x\":1}".to_string()]);
    }

    #[test]
    fn decodes_text_delta() {
        let ev = decode_data_line(r#"{"choices":[{"delta":{"content":"hi"}}]}"#).unwrap();
        assert_eq!(ev, vec![SseEvent::TextDelta("hi".into())]);
    }

    #[test]
    fn decodes_reasoning_delta() {
        let ev = decode_data_line(r#"{"choices":[{"delta":{"reasoning_content":"think"}}]}"#).unwrap();
        assert_eq!(ev, vec![SseEvent::ReasoningDelta("think".into())]);
    }

    #[test]
    fn decodes_tool_call_delta() {
        let ev = decode_data_line(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"calc","arguments":"{\"expr\""}}]}}]}"#,
        )
        .unwrap();
        assert_eq!(
            ev,
            vec![SseEvent::ToolCallDelta {
                index: 0,
                id: Some("c1".into()),
                name: Some("calc".into()),
                arguments: "{\"expr\"".into()
            }]
        );
    }

    #[test]
    fn decodes_done_and_error() {
        assert_eq!(decode_data_line("[DONE]").unwrap(), vec![SseEvent::Done]);
        let ev = decode_data_line(r#"{"error":{"message":"bad key"}}"#).unwrap();
        assert_eq!(ev, vec![SseEvent::Error("bad key".into())]);
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(decode_data_line("{not json").is_err());
    }

    #[test]
    fn accumulates_tool_calls_across_chunks() {
        let mut acc = ToolCallAccumulator::new();
        acc.push(0, Some("c1".into()), Some("calc".into()), "{\"exp");
        acc.push(0, None, None, "r\":\"1+1\"}");
        acc.push(1, Some("c2".into()), Some("get_time".into()), "");
        let calls = acc.finish();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].function.name, "calc");
        assert_eq!(calls[0].function.arguments, "{\"expr\":\"1+1\"}");
        assert_eq!(calls[1].function.arguments, "{}");
    }

    #[test]
    fn drops_nameless_tool_calls() {
        let mut acc = ToolCallAccumulator::new();
        acc.push(0, Some("c1".into()), None, "{}");
        assert!(acc.finish().is_empty());
    }
}
