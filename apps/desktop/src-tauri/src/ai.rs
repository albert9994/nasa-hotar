//! Local AI advisor (cargo feature `ai-server`, on by default).
//!
//! At launch the app reads `~/.hotar/ai.env` (and the `LLM_*` environment variables, which win), and when an LLM is
//! configured it serves the Hotar API (crates/hotar-server: explain, chat, score adjustment) on 127.0.0.1. The UI asks
//! for that address with `ai_server_url` before it renders. Without a configuration nothing is started and the UI keeps
//! its template explanations and on-device score. The API key never leaves this computer except to the LLM provider.
//!
//! The server only trusts this app: every launch generates a random bearer token (never compiled in, never written to
//! disk) that the UI fetches with `ai_server_token` and sends as `X-Hotar-Token`; the server also checks the `Origin`
//! (Tauri's own origins) and the `Host` (127.0.0.1:<port>), so a web page open in a browser cannot use the local port to
//! spend the user's LLM quota.

use std::sync::Mutex;

/// Base URL and per-launch token of the embedded server.
#[derive(Clone)]
pub struct Started {
    pub url: String,
    pub token: String,
}

#[derive(Default)]
pub struct AiServer(pub Mutex<Option<Started>>);

/// Preferred port (next to the standalone server's 8787, so both can run); any free port is used when it is taken.
#[cfg(feature = "ai-server")]
const PORT: u16 = 8788;

/// Built without the `ai-server` feature: no local AI.
#[cfg(not(feature = "ai-server"))]
pub fn start() -> Option<Started> {
    None
}

/// Starts the embedded server when an LLM is configured. Returns its base URL and the per-launch token.
#[cfg(feature = "ai-server")]
pub fn start() -> Option<Started> {
    hotar_server::envfile::load_local_env();
    if std::env::var_os("HOTAR_RATE_LIMIT_PER_HOUR").is_none() {
        // one person on their own key: no need for the public per-IP limit
        std::env::set_var("HOTAR_RATE_LIMIT_PER_HOUR", "1000");
    }
    hotar_server::llm::LlmConfig::from_env()?;
    let listener = match hotar_server::bind_loopback(PORT) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("AI server: cannot bind 127.0.0.1: {e}");
            return None;
        }
    };
    let addr = listener.local_addr().ok()?;
    let token = hotar_server::generate_token();
    // `tauri dev` serves the UI from the Vite dev server: allow that origin in debug builds only
    let extra_origins = if cfg!(debug_assertions) {
        vec!["http://localhost:1420".to_string()]
    } else {
        Vec::new()
    };
    let state = hotar_server::AppState::from_env().embedded(hotar_server::EmbeddedConfig {
        token: token.clone(),
        port: addr.port(),
        extra_origins,
    });
    tauri::async_runtime::spawn(async move {
        if let Err(e) = hotar_server::serve_std(listener, state).await {
            eprintln!("AI server stopped: {e}");
        }
    });
    Some(Started {
        url: format!("http://{addr}"),
        token,
    })
}

/// Base URL of the embedded AI server, or null when no LLM is configured.
#[tauri::command]
pub fn ai_server_url(state: tauri::State<'_, AiServer>) -> Option<String> {
    state.0.lock().ok().and_then(|g| g.as_ref().map(|s| s.url.clone()))
}

/// This launch's bearer token for the embedded server (`X-Hotar-Token`), or null when no server runs.
#[tauri::command]
pub fn ai_server_token(state: tauri::State<'_, AiServer>) -> Option<String> {
    state.0.lock().ok().and_then(|g| g.as_ref().map(|s| s.token.clone()))
}
