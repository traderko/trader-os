//! 🛠 관리 앱 포트 (:8100) 를 Rust 가 엶 - data/rust_admin_port.on 이 있을 때만 (없으면 지금처럼 Python 이 8100)
//!   Python 관리 앱은 127.0.0.1:8101 로 물러나고, Rust 가 받은 요청을 그대로 넘김 + 접속한 주소(x-traderos-peer)
//!   (Python services/admin_remote.py 가 그 주소로 '이 PC 인지 · 원격인지' 를 원래 규칙대로 판정)
//!   원격 접속 설정(admin_remote.enabled)이 바뀌면 0.0.0.0 ↔ 127.0.0.1 로 다시 엶
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn on(data: &Path) -> bool {
    data.join("rust_admin_port.on").exists()
}

pub fn port() -> u16 {
    std::env::var("ADMIN_PORT").ok().and_then(|x| x.trim().parse().ok()).unwrap_or(8100)
}

struct St {
    to: String,
    data: PathBuf,
    http: reqwest::Client,
}

async fn proxy(State(s): State<Arc<St>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let pq = parts.uri.path_and_query().map(|x| x.as_str()).unwrap_or("/");
    let url = format!("{}{pq}", s.to);
    let mut headers = HeaderMap::new();
    for (k, v) in parts.headers.iter() {
        let n = k.as_str();
        if crate::front::HOP.contains(&n) || n == "x-traderos-peer" {
            continue;
        }
        headers.append(k.clone(), v.clone());
    }
    let ip = addr.ip().to_canonical().to_string();
    if let Ok(v) = HeaderValue::from_str(&ip) {
        headers.insert(HeaderName::from_static("x-traderos-peer"), v);
    }
    let bytes = match axum::body::to_bytes(body, 64 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "요청이 너무 커요").into_response(),
    };
    // 🦀 관리 API 를 Rust 가 바로 (api/admin_app.py _AdminRustFirst 를 여기서) - 판정을 통과하고 Rust 가 받는 주소면
    if let Some(r) = admin_first(&s.data, &s.http, &parts, &headers, &bytes, false, &ip).await {
        return r;
    }
    let hcopy = headers.clone();
    let r = match s.http.request(parts.method.clone(), &url).headers(headers).body(bytes.clone()).timeout(std::time::Duration::from_secs(300)).send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() && crate::nopy() => {
            // 🦀 Python 관리 앱이 없으면 (Python 없이 켬) 화면 · 로그인 · 로그아웃은 Rust 가
            if let Some(r) = page_fallback(&s.data, &parts, hcopy.clone(), &bytes, &ip).await {
                return r;
            }
            // 🦀 관리 앱에도 없는 주소 - Python 을 띄우지 않고 FastAPI 와 같은 답
            match crate::fval::known(parts.method.as_str(), &format!("/admin{}", parts.uri.path())) {
                (false, false) => return (StatusCode::NOT_FOUND, axum::Json(serde_json::json!({"detail": "Not Found"}))).into_response(),
                (false, true) => return (StatusCode::METHOD_NOT_ALLOWED, axum::Json(serde_json::json!({"detail": "Method Not Allowed"}))).into_response(),
                _ => {}
            }
            // 🐍 Python 관리 앱을 한 번만 띄워 예전 코드로 (src/pyhttp.rs) - 관리 앱 규칙(admin_guard)도 예전 그대로
            if let Some(r) = crate::pyhttp::run(&s.data, "admin", parts.method.as_str(), parts.uri.path(), parts.uri.query().unwrap_or(""), &hcopy, &bytes).await {
                return r;
            }
            return (StatusCode::SERVICE_UNAVAILABLE, axum::Json(serde_json::json!({"detail": "이 기능은 아직 Rust 로 옮기지 않았어요 (지금은 Python 없이 켠 상태예요)."}))).into_response();
        }
        Err(_) => return (StatusCode::BAD_GATEWAY, axum::Json(serde_json::json!({"detail": "관리 서버(Python)가 아직 준비되지 않았어요. 잠시 뒤 다시 해 주세요."}))).into_response(),
    };
    let mut out = Response::builder().status(r.status().as_u16());
    for (k, v) in r.headers().iter() {
        if crate::front::HOP.contains(&k.as_str()) {
            continue;
        }
        out = out.header(k, v);
    }
    out.body(Body::from_stream(r.bytes_stream())).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// 8100 의 화면 (api/admin_router.py admin_page) · 로그인 · 로그아웃 - Python 이 없을 때만
async fn page_fallback(data: &Path, parts: &axum::http::request::Parts, mut h: HeaderMap, body: &[u8], ip: &str) -> Option<Response> {
    let proxy = ["x-forwarded-for", "x-real-ip", "forwarded"].iter().any(|k| h.contains_key(*k));
    let local = ["127.0.0.1", "::1", "localhost"].contains(&ip) && !proxy;
    let path = parts.uri.path();
    if parts.method == axum::http::Method::GET && path == "/" && local {
        let html = std::fs::read(data.parent().unwrap_or(data).join("admin_ui").join("index.html")).ok()?;
        return Response::builder().status(200).header("content-type", "text/html; charset=utf-8").header("cache-control", "no-store").body(Body::from(html)).ok();
    }
    if !(path == "/" || path == "/api/admin-login" || path == "/api/admin-logout") {
        return None;
    }
    if !proxy {
        h.insert(HeaderName::from_static("x-forwarded-for"), HeaderValue::from_str(ip).ok()?);
    }
    // 원격 - :8000/admin 과 같은 규칙 (src/access.rs admin)
    let mut f = data.to_path_buf();
    f.push("rust_admin_page.on");
    if !f.exists() {
        return None;
    }
    crate::access::admin(data, &parts.method, &format!("/admin{path}"), &h, body).await
}

fn remote_on(data: &Path) -> bool {
    crate::settings::get(data).ok().map(|st| crate::pyfmt::truthy(st.get("admin_remote").and_then(|a| a.get("enabled")))).unwrap_or(false)
}

/// 8100 을 열고, 원격 접속 설정이 바뀌면 다시 엶
pub async fn run(data: PathBuf) {
    if !on(&data) {
        return;
    }
    let p = port();
    let st = Arc::new(St { to: format!("http://127.0.0.1:{}", p + 1), data: data.clone(), http: crate::front::client() });
    loop {
        let remote = remote_on(&data);
        let addr = SocketAddr::from((if remote { [0, 0, 0, 0] } else { [127, 0, 0, 1] }, p));
        let listener = match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[rs admin] {addr} 을 못 엶 (5초 뒤 다시): {e}");
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                continue;
            }
        };
        println!("[rs] 🛠 관리 화면 {addr} → {} ({})", st.to, if remote { "원격 접속 켜짐" } else { "이 PC에서만" });
        let app = axum::Router::new().fallback(proxy).with_state(st.clone());
        let d2 = data.clone();
        let changed = async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                if remote_on(&d2) != remote {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;   // 설정 저장 답이 먼저 나가게
                    break;
                }
            }
        };
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(changed).await;
        println!("[rs admin] 원격 접속 설정이 바뀌어 관리 화면을 다시 엶");
    }
}


/// 관리 API → Rust /rs/admin/… (2xx · GET 의 302/307 만 그대로) · None = Python 에게 (거절 글 · Rust 가 못 한 것)
pub async fn admin_first(data: &Path, http: &reqwest::Client, parts: &axum::http::request::Parts, h: &HeaderMap, body: &axum::body::Bytes, via_main: bool, peer: &str) -> Option<Response> {
    if data.join("rust_front_first.off").exists() {
        return None;
    }
    let m = parts.method.as_str();
    if !["GET", "PUT", "POST", "PATCH", "DELETE"].contains(&m) {
        return None;
    }
    let p = parts.uri.path();
    let p = p.strip_prefix("/trading-api").filter(|x| x.starts_with('/')).unwrap_or(p);
    let api = if via_main { p.strip_prefix("/admin")? } else { p };
    if !api.starts_with("/api/") {
        return None;
    }
    crate::route_kind(m, &format!("/admin{api}"))?;
    let local = match crate::access::admin_api_ok(data, h, m, api, via_main, peer) {
        Some(l) => l,
        None if crate::nopy() => match crate::access::admin_deny(data, h, m, api, via_main, peer) {
            Some((c, msg)) => return Some((StatusCode::from_u16(c).unwrap_or(StatusCode::FORBIDDEN), axum::Json(serde_json::json!({"detail": msg}))).into_response()),
            None => false,
        },
        None => return None,
    };
    if crate::nopy() {
        let ct = h.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("");
        if let Some(r) = crate::fval::check(m, &format!("/admin{api}"), parts.uri.query().unwrap_or(""), ct, body) {
            return Some(r);                            // 🧾 FastAPI 입력 검사 (src/fval.rs)
        }
    }
    let qs = parts.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
    let url = format!("http://127.0.0.1:{}/rs/admin{api}{qs}", crate::front::RS_PORT.load(std::sync::atomic::Ordering::SeqCst));
    let mut rq = http.request(parts.method.clone(), &url).timeout(std::time::Duration::from_secs(120))
        .header("x-admin-local", if local { "1" } else { "0" }).header("x-admin-via", if via_main { "main" } else { "" });
    if m != "GET" {
        rq = rq.header("content-type", "application/json").body(body.clone());
    }
    let r = rq.send().await.ok()?;
    let st = r.status().as_u16();
    let loc = r.headers().get("location").cloned();
    if !((200..300).contains(&st) || (m == "GET" && (st == 302 || st == 307) && loc.is_some())) && !crate::nopy() {
        return None;                                   // Python 없이 켰으면 Rust 의 오류 답도 그대로 (넘길 곳이 없음)
    }
    let ct = r.headers().get("content-type").cloned();
    let b = r.bytes().await.ok()?;
    let mut out = Response::builder().status(st).header("x-served-by", "rust");
    if let Some(c) = ct {
        out = out.header("content-type", c);
    }
    if let Some(l) = loc {
        out = out.header("location", l);
    }
    out.body(Body::from(b)).ok()
}
