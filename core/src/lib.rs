pub mod agent;
pub mod approval;
pub mod auto_memory;
pub mod codeplugin;
pub mod context;
pub mod compact;
pub mod endpoint;
pub mod extensions;
pub mod jssandbox;
pub mod mcp;
pub mod office;
pub mod memory_search;
pub mod phone;
pub mod browser;
pub mod download;
pub mod upload;
pub mod scheduler;
pub mod server;
pub mod sse;
pub mod store;
pub mod tools;
pub mod timeutil;
pub mod tts;
pub mod update;

use agent::{AgentCtx, RunRegistry};
use std::sync::atomic::AtomicU16;
use std::sync::Arc;

/// The single-file UI, embedded at compile time.
pub const UI_HTML: &str = include_str!("../ui/index.html");
/// Built-in offline TTS engine adapter (MIT), loaded by the UI; contains no secrets.
pub const TTS_ENGINE_JS: &str = include_str!("../ui/tts-engine.js");

/// Version reported in the User-Agent header.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Android versionCode of this build (manual update manifest compares against this).
pub const VERSION_CODE: u64 = 42;

/// Standard base64 with padding (for data: URLs).
pub fn base64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len() / 3 * 4 + 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn user_agent() -> String {
    format!("qingzhou/{}", VERSION)
}

/// Stable per-install session id for providers that require one (OpenCode Zen).
/// Derived from the session id so it stays the same across the turns of a chat.
pub fn provider_session_id(seed: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    seed.hash(&mut h);
    let a = h.finish();
    let mut h2 = std::collections::hash_map::DefaultHasher::new();
    (seed, a).hash(&mut h2);
    let b = h2.finish();
    format!("qz-{:016x}{:016x}", a, b)
}

pub struct Started {
    pub port: u16,
    pub token: String,
    pub url: String,
}

fn random_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

pub fn build_state(data_dir: &str, token: String) -> Result<Arc<server::AppState>, String> {
    let store = Arc::new(store::Store::open(std::path::Path::new(data_dir))?);
    let updates = Arc::new(update::UpdateManager::new(store.root()));
    Ok(Arc::new(server::AppState {
        store,
        updates,
        registry: RunRegistry::new(),
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(180))
            .build()
            .unwrap_or_default(),
        token,
        ui_html: UI_HTML,
        port: AtomicU16::new(0),
        scheduler_lock: tokio::sync::Mutex::new(()),
    }))
}

/// Start the loopback service. A port of 0 picks a free port.
pub async fn start(data_dir: &str, port: u16) -> Result<Started, String> {
    let token = random_token();
    let state = build_state(data_dir, token.clone())?;
    let actual = server::serve(state, port).await?;
    Ok(Started {
        port: actual,
        token: token.clone(),
        url: format!("http://127.0.0.1:{}/?token={}", actual, token),
    })
}

pub fn agent_ctx(state: &Arc<server::AppState>) -> Arc<AgentCtx> {
    Arc::new(AgentCtx {
        store: state.store.clone(),
        registry: state.registry.clone(),
        http: state.http.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_long_and_random() {
        let a = random_token();
        let b = random_token();
        assert_eq!(a.len(), 48);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[tokio::test]
    async fn start_binds_loopback_and_serves_ui() {
        let d = tempfile::tempdir().unwrap();
        let s = start(d.path().to_str().unwrap(), 0).await.unwrap();
        assert!(s.port > 0);
        assert!(s.url.contains("127.0.0.1"));
        let body = reqwest::get(&s.url).await.unwrap().text().await.unwrap();
        assert!(body.contains("<html") || body.contains("<!DOCTYPE"));
    }
}
