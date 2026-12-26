//! 🚪 정문 (0.0.0.0:8000) - EA · nginx · 웹 · 앱이 처음 닿는 곳. 지금은 받은 요청을 그대로 Python(127.0.0.1:8001)에게 넘김
//!   (다음 단계: EA 잠금 확인 · 체결 보고처럼 Rust 가 맡을 주소를 여기서 바로 처리)
//!   접속 주소 규칙 (services/access_service.py 와 맞춤):
//!     이 PC(127.0.0.1)에서 온 요청은 머리말을 그대로 - nginx 가 붙인 X-Forwarded-For 도 그대로, EA 처럼 머리말이 없으면 Python 이 '이 PC' 로 봄
//!     바깥(공유기 · Tailscale)에서 바로 온 요청은 X-Forwarded-For · X-Real-IP 를 진짜 주소로 덮어씀 (흉내 못 내게)
//!   Python 이 대답하지 않으면 502
//!   🔒 단, EA 잠금 확인(이 PC 에서 온 GET /lock/status)은 Python 이 다시 켜지는 동안 Rust 가 대신 답함 (lock_fallback)
//!     잠금 판단은 Rust 것(src/lock.rs - Python 과 맞춰 보는 그 판단) · 설정은 Python 이 마지막으로 보낸 것 (10분 안)
//!     일일 손실 · 수동 잠금 종류는 Python 이 마지막으로 답한 값 · Python 이 10분 넘게 안 물었으면 대신 안 함

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use std::net::SocketAddr;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub struct Front {
    pub to: String,
    pub http: reqwest::Client,
    pub data: PathBuf,
}

/// Python 이 /rs/lock/state 로 마지막에 보낸 잠금 설정 · 강조 단어 (main.rs lock_state 가 넣음)
/// Rust 서버 포트 (main 이 넣음) · 정문에서 Rust 가 바로 답한 수
pub static RS_PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(8200);
pub static FIRST_RUST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static LOCK_CFG: Mutex<Option<(Value, Vec<String>, Instant)>> = Mutex::new(None);
/// 계좌 번호 → Python 이 마지막으로 답한 잠금 상태 (일일 손실 · 수동 잠금 종류를 빌려 씀)
static LAST: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);
pub static MISSING: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeSet<String>>> = std::sync::LazyLock::new(Default::default);
static FAILS: AtomicU64 = AtomicU64::new(0);
pub static FALLBACKS: AtomicU64 = AtomicU64::new(0);
const CFG_FRESH_SEC: u64 = 600;

pub fn remember_cfg(cfg: &Value, hl: &[String]) {
    if let Ok(mut g) = LOCK_CFG.lock() {
        *g = Some((cfg.clone(), hl.to_vec(), Instant::now()));
    }
}

fn account_number(pq: &str) -> Option<String> {
    let q = pq.split_once('?')?.1;
    q.split('&').find_map(|kv| kv.strip_prefix("account_number=")).and_then(|v| v.trim().parse::<i64>().ok()).map(|n| n.to_string())
}

fn now_us() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// Python 이 없을 때 EA 잠금 확인에 Rust 가 대신 답함 - 못 하면 None (그럼 예전처럼 502)
async fn lock_fallback(f: &Front, num: &str) -> Option<Value> {
    // Python 이 보낸 설정 (10분 안) · 없으면 data/rust_lockcfg.on 일 때 settings.json 에서 (src/lockx.rs fresh_cfg)
    let (cfg, hl) = crate::lockx::fresh_cfg()?;
    let last = LAST.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(num).cloned()));
    let path = f.data.join("traderos.db");
    let n = num.to_string();
    let mut out = tokio::task::spawn_blocking(move || -> Option<Value> {
        let c = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
        c.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
        let aid: i64 = c.query_row("SELECT id FROM accounts WHERE account_number = ?", [&n], |r| r.get(0)).ok()?;
        crate::lock::state(&crate::lock::Sqlite(&c), aid, now_us(), &cfg, &hl).ok()
    }).await.ok()??;
    // 일일 손실 · 수동 잠금 종류 - 워커가 쓴 파일로 직접 (src/lockx.rs) · 못 하면 Python 의 마지막 답에서 빌려 씀
    let mut tried = out.clone();
    //   (꺼진 채 - data/rust_lockx.on 이 있을 때만)
    if f.data.join("rust_lockx.on").exists() && aid_of(&f.data, num).is_some() && crate::lockx::add_extras(&f.data, aid_of(&f.data, num).unwrap_or(-1), &mut tried, &cfg_now()).is_ok() {
        return Some(tried);
    }
    let o = out.as_object_mut()?;
    o.remove("_manual_lock_until");
    if let Some(l) = last.as_ref() {
        if let Some(d) = l.get("daily_loss") {
            o.insert("daily_loss".into(), d.clone());
        }
        if o.get("reason").and_then(|v| v.as_str()) == Some("manual") && o.get("locked") == Some(&Value::Bool(true)) {
            if let Some(k) = l.get("manual_kind") {
                o.insert("manual_kind".into(), k.clone());
            }
        }
    }
    Some(out)
}

pub(crate) const HOP: [&str; 8] = ["connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailer", "transfer-encoding", "upgrade"];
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
    // EA 잠금 확인 (Python access_service.is_local 과 같은 '이 PC' - 머리말에 주소가 없음)
    let lock_num = if parts.method == axum::http::Method::GET && parts.uri.path() == "/lock/status" && local
        && !["x-forwarded-for", "x-real-ip", "forwarded"].iter().any(|h| parts.headers.contains_key(*h)) { account_number(pq) } else { None };
    // 🔌 EA 연결 기록 (data/rust_ea.on 일 때만 - src/ea.rs) - 누가 답하든 Rust 가 적음
    if parts.method == axum::http::Method::GET && parts.uri.path() == "/lock/status" && crate::ea::on(&f.data) {
        if let Some(num) = account_number(pq) {
            let ua = parts.headers.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let (d, h, py, pq2) = (f.data.clone(), f.http.clone(), f.to.clone(), pq.to_string());
            tokio::spawn(async move { crate::ea::on_lock_status(&d, &h, &py, &num, &pq2, &ua).await });
        }
    }
    // 🔒 EA 잠금 확인을 Rust 가 직접 (data/rust_lockst.on 일 때만 - src/lockx.rs)
    if let Some(num) = &lock_num {
        let ua = parts.headers.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or("");
        if let Some(v) = crate::lockx::lock_status(&f.data, &f.http, &f.to, num, pq, ua).await {
            return axum::Json(v).into_response();
        }
    }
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
    // 🛡 바깥 접속 검사 (src/access.rs) - Python 이 볼 모양(127.0.0.1 + 넘긴 머리말)으로 판단
    let acc = crate::access::decide(&f.data, &headers, parts.uri.path());
    if crate::access::on(&f.data) {
        if let Some((false, c, why)) = &acc {
            return crate::access::block(*c, why);
        }
        if let Some(r) = crate::access::auth(&f.data, &parts.method, parts.uri.path(), &headers, &bytes).await {
            return r;
        }
    }
    // 🛠 관리 화면 :8000/admin/ 화면 · 로그인 (src/access.rs admin - data/rust_admin_page.on)
    if let Some(r) = crate::access::admin(&f.data, &parts.method, parts.uri.path(), &headers, &bytes).await {
        return r;
    }
    // 🗂 웹 화면 파일 (src/webfiles.rs - data/rust_static.on) - 접속 검사를 Rust 가 통과로 본 것만
    if matches!(&acc, Some((true, _, _))) && crate::webfiles::on(&f.data) {
        if let Some(r) = crate::webfiles::serve(&f.data, &parts.method, parts.uri.path(), &parts.headers).await {
            return r;
        }
    }
    // 🧾 체결 보고를 Rust 가 받아 저장 (data/rust_trades.on 일 때만) → EA 에 바로 답 · 기록한 뒤 할 일은 Python 에게 (없으면 모아 뒀다가)
    if parts.method == axum::http::Method::POST && parts.uri.path() == "/trades" && crate::tshadow::enabled(&f.data) {
        if let Some(d) = crate::tshadow::parse(&bytes) {
            let t0 = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs_f64()).unwrap_or(0.0);
            let t1 = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs_f64()).unwrap_or(0.0);
            let (dd, d2) = (f.data.clone(), d.clone());
            match tokio::task::spawn_blocking(move || crate::tshadow::record(&dd, &d2)).await {
                Ok(crate::tshadow::Rec::Dup) => {
                    crate::blog::request(t0, t1(), 200);
                    return axum::Json(serde_json::json!({"ok": true, "duplicate": true})).into_response();
                }
                Ok(crate::tshadow::Rec::Saved(id)) => {
                    let (dd, http, py) = (f.data.clone(), f.http.clone(), f.to.clone());
                    tokio::spawn(async move { crate::tshadow::tell_python(&dd, &http, &py, &d, id).await });
                    crate::blog::request(t0, t1(), 200);
                    return axum::Json(serde_json::json!({"ok": true})).into_response();
                }
                Ok(crate::tshadow::Rec::Fail(e)) => {
                    eprintln!("[rs trades] 저장 못 함 (EA 가 다시 보냄): {e}");
                    crate::blog::request(t0, t1(), 500);
                    return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(serde_json::json!({"detail": e}))).into_response();
                }
                Err(_) => {}
            }
        }
    }
    // 🛠 :8000/admin/api/… 도 관리 화면 규칙으로 판정한 뒤 Rust 에게 바로 (src/adminport.rs admin_first)
    if crate::access::on(&f.data) {
        if let Some(r) = crate::adminport::admin_first(&f.data, &f.http, &parts, &headers, &bytes, true, "127.0.0.1").await {
            return r;
        }
    }
    // 🦀 Rust 먼저 (main.py _RustFirst 를 정문에서) - Rust 가 받는 주소면 Rust 에게 바로 · 실패면 Python 에게 (주문 주소는 409 · 연결 안 됨일 때만)
    //   관리 화면(/admin/…)은 관리 화면 규칙이 따로라 빼고 · 접속 검사를 통과한 것만 · data/rust_front_first.off 면 예전처럼 Python 이
    if matches!(&acc, Some((true, _, _))) && !f.data.join("rust_front_first.off").exists() {
        let np = parts.uri.path();
        let np = if np == "/trading-api" { "/" } else { np.strip_prefix("/trading-api").filter(|x| x.starts_with('/')).unwrap_or(np) };
        let m = parts.method.as_str();
        // 🦀 Python 없이 켬 - 웹이 부르는 /rs/… (api/rs_router.py 가 하던 것) · 웹의 잠금 상태 (/lock/status) 는 Rust 가 바로
        if crate::nopy() && np.starts_with("/rs/") && (m == "GET" || m == "PUT") {
            let qs = parts.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
            let url = format!("http://127.0.0.1:{}{np}{qs}", RS_PORT.load(Ordering::SeqCst));
            let mut rq = f.http.request(parts.method.clone(), &url).timeout(std::time::Duration::from_secs(15));
            if m == "PUT" {
                rq = rq.header("content-type", "application/json").body(bytes.clone());
            }
            return match rq.send().await {
                Ok(r) => {
                    let st = r.status().as_u16();
                    let ct = r.headers().get("content-type").cloned().unwrap_or_else(|| HeaderValue::from_static("application/json"));
                    let b = r.bytes().await.unwrap_or_default();
                    Response::builder().status(st).header("content-type", ct).header("x-served-by", "rust").body(Body::from(b)).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
                }
                Err(_) => (StatusCode::SERVICE_UNAVAILABLE, axum::Json(serde_json::json!({"detail": "Rust 서버가 꺼져 있어요"}))).into_response(),
            };
        }
        if crate::nopy() && m == "GET" && np == "/lock/status" {
            if let Some(num) = account_number(pq) {
                let ua = parts.headers.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                if let Some(v) = crate::lockx::lock_status(&f.data, &f.http, &f.to, &num, pq, &ua).await {
                    return axum::Json(v).into_response();
                }
            }
        }
        if ["GET", "PUT", "POST", "DELETE", "PATCH"].contains(&m) && !np.starts_with("/admin") {
            // 🧾 Python 없이 켰으면 FastAPI 입력 검사(422)를 Rust 가 먼저 (src/fval.rs)
            if crate::nopy() {
                let ct = parts.headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("");
                if let Some(r) = crate::fval::check(m, np, parts.uri.query().unwrap_or(""), ct, &bytes) {
                    return r;
                }
            }
            if let Some(once) = crate::route_kind(m, np) {
                let qs = parts.uri.query().map(|q| format!("?{q}")).unwrap_or_default();
                let url = format!("http://127.0.0.1:{}/rs{np}{qs}", RS_PORT.load(Ordering::SeqCst));
                let mut rq = f.http.request(parts.method.clone(), &url).timeout(std::time::Duration::from_secs(if once { 60 } else { 8 }));
                if ["PUT", "POST", "PATCH"].contains(&m) {
                    let ct = parts.headers.get("content-type").and_then(|v| v.to_str().ok()).filter(|v| v.to_lowercase().starts_with("multipart/")).unwrap_or("application/json").to_string();
                    rq = rq.header("content-type", ct).body(bytes.clone());
                }
                match rq.send().await {
                    Ok(r) => {
                        let st = r.status().as_u16();
                        if (once && st != 409) || (200..300).contains(&st) || crate::nopy() {     // Python 없이 켰으면 Rust 답을 그대로 (넘길 곳이 없음)
                            let ct = r.headers().get("content-type").cloned().unwrap_or_else(|| HeaderValue::from_static("application/json"));
                            let cc = r.headers().get("cache-control").cloned();
                            let b = r.bytes().await.unwrap_or_default();
                            if crate::nopy() && st == 409 && !(200..300).contains(&st) {
                                // 🐍 Rust 가 'Python 이' 라며 넘긴 것 - Python 을 한 번만 띄워 예전 코드로 (주문 주소는 '아직 안 함' 일 때만)
                                let d = String::from_utf8_lossy(&b).to_string();
                                if d.contains("Python") && (!once || d.contains("아직")) {
                                    let mut hs = HeaderMap::new();
                                    for (k, v) in parts.headers.iter() {
                                        if !HOP.contains(&k.as_str()) {
                                            hs.append(k.clone(), v.clone());
                                        }
                                    }
                                    if let Some(r2) = crate::pyhttp::run(&f.data, "main", m, np, parts.uri.query().unwrap_or(""), &hs, &bytes).await {
                                        return r2;
                                    }
                                }
                            }
                            let mut out = Response::builder().status(st).header("content-type", ct).header("x-served-by", "rust");
                            if let Some(c) = cc {
                                out = out.header("cache-control", c);
                            }
                            FIRST_RUST.fetch_add(1, Ordering::SeqCst);
                            return out.body(Body::from(b)).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
                        }
                    }
                    Err(e) if once && !e.is_connect() => {
                        return (StatusCode::GATEWAY_TIMEOUT, [("x-served-by", "rust")],
                                axum::Json(serde_json::json!({"detail": "주문 서버(Rust) 답이 없어요. 주문이 들어갔는지 MT5 에서 먼저 확인하세요."}))).into_response();
                    }
                    Err(_) => {}
                }
            }
        }
    }
    // 🧾 체결 보고 그림자 (src/tshadow.rs) - Python 이 받기 전 DB 로 할 일을 계산해 둠 (Rust 는 안 씀)
    let shadow = if parts.method == axum::http::Method::POST && parts.uri.path() == "/trades" && !f.data.join("rust_trades_shadow.off").exists() {
        match crate::tshadow::parse(&bytes) {
            Some(d) => {
                let dd = f.data.clone();
                tokio::task::spawn_blocking(move || crate::tshadow::before(&dd, d)).await.ok().flatten()
            }
            None => None,
        }
    } else {
        None
    };
    // 쉬던 연결을 Python 이 이미 닫았으면(오류 답 뒤 등) 보내자마자 끊김 - Python 은 받지 못한 것이라 한 번 더 보냄
    let mut sent = f.http.request(parts.method.clone(), &url).headers(headers.clone()).body(bytes.clone()).send().await;
    if let Err(e) = &sent {
        let d = format!("{e:?}");
        if !e.is_timeout() && !e.is_connect() && ["ConnectionReset", "IncompleteMessage", "ConnectionAborted", "BrokenPipe", "ChannelClosed"].iter().any(|k| d.contains(k)) {
            sent = f.http.request(parts.method.clone(), &url).headers(headers.clone()).body(bytes.clone()).send().await;
        }
    }
    let r = match sent {
        Ok(r) => r,
        Err(e) => {
            if let Some(num) = lock_num.as_deref() {
                if let Some(v) = lock_fallback(&f, num).await {
                    if FALLBACKS.fetch_add(1, Ordering::SeqCst) % 100 == 0 {
                        println!("[rs front] 🔒 Python 이 없어 EA 잠금 확인에 Rust 가 대신 답함 ({}번째)", FALLBACKS.load(Ordering::SeqCst));
                    }
                    let mut r = axum::Json(v).into_response();
                    r.headers_mut().insert("x-traderos-answer", HeaderValue::from_static("rust-fallback"));
                    return r;
                }
            }
            if crate::nopy() {
                // 🦀 Python 없이 켠 상태 - 아직 Rust 로 안 옮긴 주소 (처음 한 번만 기록 → 다음에 옮길 것)
                let key = format!("{} {}", parts.method, parts.uri.path());
                let first = MISSING.lock().map(|mut m| m.insert(key.clone())).unwrap_or(false);
                let np = parts.uri.path();
                let np = np.strip_prefix("/trading-api").filter(|x| x.starts_with('/')).unwrap_or(np);
                // 🦀 Python 에도 없는 주소 (robots.txt · favicon · 훑고 다니는 봇 등) - Python 을 띄우지 않고 FastAPI 와 같은 답
                match crate::fval::known(parts.method.as_str(), np) {
                    (false, false) => return (StatusCode::NOT_FOUND, axum::Json(serde_json::json!({"detail": "Not Found"}))).into_response(),
                    (false, true) => return (StatusCode::METHOD_NOT_ALLOWED, axum::Json(serde_json::json!({"detail": "Method Not Allowed"}))).into_response(),
                    _ => {}
                }
                if let Some(r) = crate::pyhttp::run(&f.data, "main", parts.method.as_str(), np, parts.uri.query().unwrap_or(""), &headers, &bytes).await {
                    return r;                      // 🐍 Python 을 한 번만 띄워 예전 코드로 답함 (src/pyhttp.rs)
                }
                if first {
                    println!("[rs front] 🐍 Python 없이는 아직 안 되는 주소: {key}");
                }
                return (StatusCode::SERVICE_UNAVAILABLE, axum::Json(serde_json::json!({"detail": "이 기능은 아직 Rust 로 옮기지 않았어요 (지금은 Python 없이 켠 상태예요)."}))).into_response();
            }
            let n = FAILS.fetch_add(1, Ordering::SeqCst);
            if n < 5 || n % 100 == 0 {
                eprintln!("[rs front] Python 에게 못 넘김 ({}번째): {e}", n + 1);
            }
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
    if let Some(a) = &acc {
        let st = r.status().as_u16();
        if st == 401 || st == 403 {
            let b = match r.bytes().await {
                Ok(b) => b,
                Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
            };
            crate::access::compare(&f.data, parts.uri.path(), a, st, Some(&b));
            return out.body(Body::from(b)).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
        }
        crate::access::compare(&f.data, parts.uri.path(), a, st, None);
    }
    if let Some(p) = shadow {
        let st = r.status().as_u16();
        let b = match r.bytes().await {
            Ok(b) => b,
            Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
        };
        let (dd, bb) = (f.data.clone(), b.clone());
        tokio::task::spawn_blocking(move || crate::tshadow::after(&dd, p, st, &bb));
        return out.body(Body::from(b)).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
    }
    if let (Some(num), true) = (lock_num, r.status().is_success()) {
        // 잠금 상태는 작음 - 받아 두고 그대로 돌려줌 (일일 손실 · 수동 잠금 종류를 Python 없을 때 빌려 씀)
        let b = match r.bytes().await {
            Ok(b) => b,
            Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
        };
        if let Ok(v) = serde_json::from_slice::<Value>(&b) {
            if v.is_object() {
                if let Ok(mut g) = LAST.lock() {
                    g.get_or_insert_with(HashMap::new).insert(num, v);
                }
            }
        }
        return out.body(Body::from(b)).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
    }
    out.body(Body::from_stream(r.bytes_stream())).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

pub async fn serve(bind: String, to: String, data: PathBuf) {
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
    let st = Arc::new(Front { to, http: client(), data });
    let app = axum::Router::new().fallback(proxy).with_state(st);
    let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
}

fn aid_of(data: &std::path::Path, num: &str) -> Option<i64> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    c.query_row("SELECT id FROM accounts WHERE account_number = ?", [num], |r| r.get(0)).ok()
}

fn cfg_now() -> Value {
    LOCK_CFG.lock().ok().and_then(|g| g.as_ref().map(|x| x.0.clone())).unwrap_or(Value::Null)
}
