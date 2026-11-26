//! Embedded-mode token / Origin / Host checks, standalone CORS, body limit, client-IP parsing and load shedding.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use hotar_server::llm::{BoxFuture, ChatMessage, ChatOpts, LlmClient, LlmError, TokenStream};
use hotar_server::{
    app, generate_token, AppState, CorsPolicy, EmbeddedConfig, MAX_BODY_BYTES, TOKEN_HEADER,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "per-launch-secret";
const PORT: u16 = 8788;

fn dirs() -> Vec<std::path::PathBuf> {
    let root = format!("{}/../../apps/web/public/data", env!("CARGO_MANIFEST_DIR"));
    vec![format!("{root}/mock/farms").into()]
}

fn embedded() -> AppState {
    AppState::new(dirs()).embedded(EmbeddedConfig {
        token: TOKEN.into(),
        port: PORT,
        extra_origins: vec![],
    })
}

struct Resp {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

async fn send(
    state: &AppState,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> Resp {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = app(state.clone())
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

async fn get_health(state: &AppState, headers: &[(&str, &str)]) -> Resp {
    send(state, "GET", "/api/health", headers, Body::empty()).await
}

#[test]
fn tokens_are_random_and_long() {
    let (a, b) = (generate_token(), generate_token());
    assert_eq!(a.len(), 64);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}

#[tokio::test]
async fn embedded_requires_the_token() {
    let st = embedded();
    let host = ("host", "127.0.0.1:8788");
    let none = get_health(&st, &[host]).await;
    assert_eq!(none.status, StatusCode::UNAUTHORIZED, "{}", none.body);
    let wrong = get_health(&st, &[host, (TOKEN_HEADER, "guess")]).await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    // a token that is a prefix / extension of the real one is wrong too
    let prefix = get_health(&st, &[host, (TOKEN_HEADER, "per-launch")]).await;
    assert_eq!(prefix.status, StatusCode::UNAUTHORIZED);
    let ok = get_health(&st, &[host, (TOKEN_HEADER, TOKEN)]).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
}

#[tokio::test]
async fn embedded_rejects_foreign_hosts_even_with_the_token() {
    let st = embedded();
    for host in [
        "evil.example",
        "evil.example:8788",
        "127.0.0.1:9999",
        "127.0.0.1",
    ] {
        let r = get_health(&st, &[("host", host), (TOKEN_HEADER, TOKEN)]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "host {host}");
    }
    let no_host = get_health(&st, &[(TOKEN_HEADER, TOKEN)]).await;
    assert_eq!(no_host.status, StatusCode::FORBIDDEN, "no Host header");
    for host in ["127.0.0.1:8788", "localhost:8788", "LOCALHOST:8788"] {
        let r = get_health(&st, &[("host", host), (TOKEN_HEADER, TOKEN)]).await;
        assert_eq!(r.status, StatusCode::OK, "host {host}");
    }
}

#[tokio::test]
async fn embedded_rejects_foreign_origins_and_answers_tauri_ones() {
    let st = embedded();
    let base = [("host", "127.0.0.1:8788"), (TOKEN_HEADER, TOKEN)];
    let mut evil = base.to_vec();
    evil.push(("origin", "https://evil.example"));
    let r = get_health(&st, &evil).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.headers.get("access-control-allow-origin").is_none());

    for origin in ["tauri://localhost", "http://tauri.localhost"] {
        let mut h = base.to_vec();
        h.push(("origin", origin));
        let r = get_health(&st, &h).await;
        assert_eq!(r.status, StatusCode::OK, "{origin}");
        assert_eq!(r.headers["access-control-allow-origin"], origin);
    }
}

#[tokio::test]
async fn embedded_preflight_is_limited_to_tauri_origins_and_allows_the_token_header() {
    let st = embedded();
    let pre = |origin: &'static str| {
        let st = st.clone();
        async move {
            send(
                &st,
                "OPTIONS",
                "/api/explain",
                &[
                    ("host", "127.0.0.1:8788"),
                    ("origin", origin),
                    ("access-control-request-method", "POST"),
                    (
                        "access-control-request-headers",
                        "content-type,x-hotar-token",
                    ),
                ],
                Body::empty(),
            )
            .await
        }
    };
    let bad = pre("https://evil.example").await;
    assert!(
        bad.headers.get("access-control-allow-origin").is_none(),
        "no ACAO for a foreign origin: {:?}",
        bad.headers
    );
    let good = pre("tauri://localhost").await;
    assert_eq!(
        good.headers["access-control-allow-origin"],
        "tauri://localhost"
    );
    let allowed = good.headers["access-control-allow-headers"]
        .to_str()
        .unwrap()
        .to_lowercase();
    assert!(allowed.contains("x-hotar-token"), "{allowed}");
    assert_ne!(good.headers["access-control-allow-origin"], "*");
}

#[tokio::test]
async fn embedded_dev_origin_can_be_added_and_nothing_else() {
    let st = AppState::new(dirs()).embedded(EmbeddedConfig {
        token: TOKEN.into(),
        port: PORT,
        extra_origins: vec!["http://localhost:1420/".into()],
    });
    let h = [
        ("host", "127.0.0.1:8788"),
        (TOKEN_HEADER, TOKEN),
        ("origin", "http://localhost:1420"),
    ];
    assert_eq!(get_health(&st, &h).await.status, StatusCode::OK);
    let h = [
        ("host", "127.0.0.1:8788"),
        (TOKEN_HEADER, TOKEN),
        ("origin", "http://localhost:3000"),
    ];
    assert_eq!(get_health(&st, &h).await.status, StatusCode::FORBIDDEN);
}

/// Counts model calls: a rejected request must never reach the LLM.
#[derive(Default)]
struct Counting(AtomicUsize);

impl LlmClient for Counting {
    fn stream(
        &self,
        _m: Vec<ChatMessage>,
        _o: ChatOpts,
    ) -> BoxFuture<'_, Result<TokenStream, LlmError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(LlmError::Unavailable("test".into())) })
    }
    fn complete(
        &self,
        _m: Vec<ChatMessage>,
        _o: ChatOpts,
    ) -> BoxFuture<'_, Result<String, LlmError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(r#"{"delta":0,"reason":"fine","confidence":"low"}"#.to_string()) })
    }
}

#[tokio::test]
async fn a_web_page_without_the_token_cannot_burn_the_llm_quota() {
    let llm = Arc::new(Counting::default());
    let st = embedded().with_llm(llm.clone());
    let body = || Body::from(json!({ "farmId": "iowa", "lang": "en" }).to_string());
    for path in ["/api/explain", "/api/score"] {
        // a page on another origin, with the right Host but no token (it cannot know it)
        let r = send(
            &st,
            "POST",
            path,
            &[
                ("host", "127.0.0.1:8788"),
                ("origin", "https://evil.example"),
                ("content-type", "application/json"),
            ],
            body(),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
        // same, from a tool with no Origin at all
        let r = send(
            &st,
            "POST",
            path,
            &[
                ("host", "127.0.0.1:8788"),
                ("content-type", "application/json"),
            ],
            body(),
        )
        .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(
        llm.0.load(Ordering::SeqCst),
        0,
        "no model call without the token"
    );
}

// ---------- standalone ----------

#[tokio::test]
async fn standalone_cors_defaults_to_local_origins_not_any() {
    let st = AppState::new(dirs());
    let ok = get_health(&st, &[("origin", "http://localhost:3000")]).await;
    assert_eq!(
        ok.headers["access-control-allow-origin"],
        "http://localhost:3000"
    );
    let evil = get_health(&st, &[("origin", "https://evil.example")]).await;
    assert_eq!(
        evil.status,
        StatusCode::OK,
        "standalone has no token; CORS only stops browsers reading"
    );
    assert!(evil.headers.get("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn standalone_cors_is_configurable_and_any_is_opt_in() {
    let st = AppState::new(dirs()).with_cors(CorsPolicy::parse(
        "https://app.example.com/, https://b.example",
    ));
    let a = get_health(&st, &[("origin", "https://app.example.com")]).await;
    assert_eq!(
        a.headers["access-control-allow-origin"],
        "https://app.example.com"
    );
    let none = get_health(&st, &[("origin", "http://localhost:3000")]).await;
    assert!(none.headers.get("access-control-allow-origin").is_none());
    let any = AppState::new(dirs()).with_cors(CorsPolicy::parse("*"));
    let r = get_health(&any, &[("origin", "https://whatever.example")]).await;
    assert_eq!(r.headers["access-control-allow-origin"], "*");
}

fn big_json(bytes: usize) -> String {
    format!(r#"{{"farmId":"iowa","pad":"{}"}}"#, "x".repeat(bytes))
}

#[tokio::test]
async fn bodies_over_1_mib_get_413() {
    assert_eq!(MAX_BODY_BYTES, 1024 * 1024);
    let st = AppState::new(dirs());
    for (label, headers) in [
        (
            "chunked / no length",
            vec![("content-type", "application/json")],
        ),
        (
            "with content-length",
            vec![
                ("content-type", "application/json"),
                ("content-length", "2097200"),
            ],
        ),
    ] {
        let r = send(
            &st,
            "POST",
            "/api/simulate",
            &headers,
            Body::from(big_json(2 * 1024 * 1024)),
        )
        .await;
        assert_eq!(
            r.status,
            StatusCode::PAYLOAD_TOO_LARGE,
            "{label}: {}",
            r.body
        );
    }
    // the embedded server has the same limit
    let em = embedded();
    let r = send(
        &em,
        "POST",
        "/api/explain",
        &[
            ("host", "127.0.0.1:8788"),
            (TOKEN_HEADER, TOKEN),
            ("content-type", "application/json"),
        ],
        Body::from(big_json(2 * 1024 * 1024)),
    )
    .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    // a normal body is fine
    let r = send(
        &st,
        "POST",
        "/api/simulate",
        &[("content-type", "application/json")],
        Body::from(json!({ "farmId": "iowa" }).to_string()),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn http_paths_are_capped_at_10k() {
    let st = AppState::new(dirs());
    let r = send(
        &st,
        "POST",
        "/api/stress",
        &[("content-type", "application/json")],
        Body::from(
            json!({ "farmId": "iowa", "kind": "quant", "params": { "paths": 10_001 } }).to_string(),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(r.body.contains("10000"), "{}", r.body);
    let r = send(
        &st,
        "POST",
        "/api/portfolio",
        &[("content-type", "application/json")],
        Body::from(json!({ "farmId": "iowa", "params": { "paths": 50_000 } }).to_string()),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
}

#[tokio::test]
async fn rate_limit_key_is_the_rightmost_trusted_forwarded_hop() {
    // limit 1; the model is called once per new (sheet, score, lang) key, so vary `lang` to avoid cache hits
    let post = |st: &AppState, lang: &str, xff: &str| {
        let st = st.clone();
        let (lang, xff) = (lang.to_string(), xff.to_string());
        async move {
            let r = send(
                &st,
                "POST",
                "/api/score",
                &[
                    ("content-type", "application/json"),
                    ("x-forwarded-for", &xff),
                ],
                Body::from(json!({ "farmId": "iowa", "lang": lang }).to_string()),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            serde_json::from_str::<Value>(&r.body).unwrap()
        }
    };
    let llm = Arc::new(Counting::default());
    let st = AppState::new(dirs())
        .with_llm(llm.clone())
        .with_trusted_hops(1)
        .with_rate_limit(1);
    // the client controls the left side of the header: new fake entries do not mint a fresh quota
    let first = post(&st, "en", "spoof-1, 203.0.113.7").await;
    assert!(!first["llm"].is_null(), "first call is within quota");
    let spoofed = post(&st, "ro", "spoof-2, 203.0.113.7").await;
    assert!(
        spoofed["llm"].is_null(),
        "same rightmost hop -> same client -> over quota"
    );
    // a different client behind the proxy has its own quota
    let other = post(&st, "fr", "spoof-1, 198.51.100.9").await;
    assert!(!other["llm"].is_null());
    assert_eq!(llm.0.load(Ordering::SeqCst), 2);

    // without trusted hops the header is ignored entirely: every request is the same "unknown" peer here
    let st0 = AppState::new(dirs())
        .with_llm(Arc::new(Counting::default()))
        .with_rate_limit(1);
    assert!(!post(&st0, "en", "a").await["llm"].is_null());
    assert!(post(&st0, "ro", "b").await["llm"].is_null());
}

#[tokio::test]
async fn saturated_gate_answers_503_and_a_slow_request_times_out() {
    // one permit: while the optimizer runs, any other compute request is shed instead of queued
    let st = AppState::new(dirs()).with_max_concurrency(1);
    let heavy = {
        let st = st.clone();
        tokio::spawn(async move {
            send(
                &st,
                "POST",
                "/api/optimize",
                &[("content-type", "application/json")],
                Body::from(json!({ "farmId": "iowa" }).to_string()),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    let shed = send(
        &st,
        "POST",
        "/api/simulate",
        &[("content-type", "application/json")],
        Body::from(json!({ "farmId": "iowa" }).to_string()),
    )
    .await;
    assert_eq!(
        shed.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        shed.body
    );
    let first = heavy.await.unwrap();
    assert_eq!(
        first.status,
        StatusCode::OK,
        "the admitted request still completes"
    );
    // after it finished the permit is back
    let again = send(
        &st,
        "POST",
        "/api/simulate",
        &[("content-type", "application/json")],
        Body::from(json!({ "farmId": "iowa" }).to_string()),
    )
    .await;
    assert_eq!(again.status, StatusCode::OK);

    let slow = AppState::new(dirs()).with_request_timeout(Some(Duration::from_millis(30)));
    let r = send(
        &slow,
        "POST",
        "/api/optimize",
        &[("content-type", "application/json")],
        Body::from(json!({ "farmId": "iowa" }).to_string()),
    )
    .await;
    assert_eq!(r.status, StatusCode::REQUEST_TIMEOUT, "{}", r.body);
}
