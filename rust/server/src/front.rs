//! 🚪 정문 (0.0.0.0:8000) - EA · nginx · 웹 · 앱이 처음 닿는 곳. 지금은 받은 요청을 그대로 Python(127.0.0.1:8001)에게 넘김
//!   (다음 단계: EA 잠금 확인 · 체결 보고처럼 Rust 가 맡을 주소를 여기서 바로 처리)
//!   접속 주소 규칙 (services/access_service.py 와 맞춤):
//!     이 PC(127.0.0.1)에서 온 요청은 머리말을 그대로 - nginx 가 붙인 X-Forwarded-For 도 그대로, EA 처럼 머리말이 없으면 Python 이 '이 PC' 로 봄
//!     바깥(공유기 · Tailscale)에서 바로 온 요청은 X-Forwarded-For · X-Real-IP 를 진짜 주소로 덮어씀 (흉내 못 내게)
//!   Python 이 대답하지 않으면 502

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use std::net::SocketAddr;
use std::sync::Arc;

pub struct Front {
    pub to: String,
    pub http: reqwest::Client,
}

const HOP: [&str; 8] = ["connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailer", "transfer-encoding", "upgrade"];
const MAX_BODY: usize = 25 * 1024 * 1024;

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(5))
        .pool_idle_timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("front client")
}

pub async fn proxy(State(f): State<Arc<Front>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let pq = parts.uri.path_and_query().map(|x| x.as_str()).unwrap_or("/");
    let url = format!("{}{pq}", f.to);
    let local = addr.ip().is_loopback();
    let mut headers = HeaderMap::new();
    for (k, v) in parts.headers.iter() {
        let n = k.as_str();
        if HOP.contains(&n) {
            continue;
        }
        if !local && (n == "x-forwarded-for" || n == "x-real-ip" || n == "forwarded") {
            continue;                                     // 바깥에서 보낸 주소 머리말은 믿지 않음
        }
        headers.append(k.clone(), v.clone());
    }
    if !local {
        let ip = addr.ip().to_string();
        if let Ok(v) = HeaderValue::from_str(&ip) {
            headers.insert(HeaderName::from_static("x-forwarded-for"), v.clone());
            headers.insert(HeaderName::from_static("x-real-ip"), v);
        }
    }
    let bytes = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "요청이 너무 커요").into_response(),
    };
    let r = match f.http.request(parts.method.clone(), &url).headers(headers).body(bytes).send().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[rs front] Python 에게 못 넘김: {e}");
            return (StatusCode::BAD_GATEWAY, axum::Json(serde_json::json!({"detail": "서버(Python)가 아직 준비되지 않았어요. 잠시 뒤 다시 해 주세요."}))).into_response();
        }
    };
    let mut out = Response::builder().status(r.status().as_u16());
    for (k, v) in r.headers().iter() {
        if HOP.contains(&k.as_str()) {
            continue;
        }
        out = out.header(k, v);
    }
    out.body(Body::from_stream(r.bytes_stream())).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

pub async fn serve(bind: String, to: String) {
    let addr: SocketAddr = match bind.parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[rs front] 주소가 이상해요 {bind}: {e}");
            return;
        }
    };
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[rs front] {addr} 에서 못 엶 (Python 이 대신 받음): {e}");    // 정문 없이도 Rust 의 다른 일은 계속
            return;
        }
    };
    println!("[rs] 🚪 정문 {addr} → {to}");
    let st = Arc::new(Front { to, http: client() });
    let app = axum::Router::new().fallback(proxy).with_state(st);
    let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
}
