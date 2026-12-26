//! 🛡 바깥 접속 검사 · 로그인 (services/access_service.py · main.py _AccessGuard · /auth/…)
//!   정문이 Python 에게 넘기는 모양 그대로(받는 쪽은 127.0.0.1 + 넘긴 머리말) 판단해 Python 과 같은 답
//!   - 늘: Rust 판단을 Python 답과 맞춰 봄 (그림자) - 다르면 logs/rust_access_shadow.log
//!   - data/rust_access.on 이 있으면: 막을 요청은 Rust 가 바로 막음 · /auth/status · login · logout 도 Rust 가
//!     (그래도 Python 도 계속 같은 검사를 함 - 두 겹)
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub static SAME: AtomicU64 = AtomicU64::new(0);
pub static DIFF: AtomicU64 = AtomicU64::new(0);
pub static BLOCKED: AtomicU64 = AtomicU64::new(0);
const COOKIE: &str = "traderos_session";

pub fn on(data: &Path) -> bool {
    data.join("rust_access.on").exists()
}

fn hget<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a HeaderValue> {
    h.get_all(k).iter().last()
}

fn latin1(v: &HeaderValue) -> String {
    v.as_bytes().iter().map(|&b| b as char).collect()
}

/// is_local (받는 쪽 주소는 늘 127.0.0.1 - 정문에서 넘김)
pub fn is_local(h: &HeaderMap) -> bool {
    !["x-forwarded-for", "x-real-ip", "forwarded"].iter().any(|k| h.contains_key(*k))
}

pub fn client_ip(h: &HeaderMap) -> String {
    let f = hget(h, "x-forwarded-for").filter(|v| !v.is_empty()).or_else(|| hget(h, "x-real-ip").filter(|v| !v.is_empty()));
    match f {
        Some(v) => latin1(v).split(',').next().unwrap_or("").trim_matches(crate::tgset::py_space).to_string(),
        None => "127.0.0.1".into(),
    }
}

fn in_nets(ip: &str, nets: &[&str]) -> bool {
    let Ok(a) = ip.parse::<std::net::IpAddr>() else { return false };
    nets.iter().any(|n| {
        let (base, bits) = n.split_once('/').unwrap();
        let bits: u32 = bits.parse().unwrap();
        match (a, base.parse::<std::net::IpAddr>().unwrap()) {
            (std::net::IpAddr::V4(x), std::net::IpAddr::V4(y)) => (u32::from(x) >> (32 - bits)) == (u32::from(y) >> (32 - bits)),
            (std::net::IpAddr::V6(x), std::net::IpAddr::V6(y)) => (u128::from(x) >> (128 - bits)) == (u128::from(y) >> (128 - bits)),
            _ => false,
        }
    })
}

fn is_ts(ip: &str) -> bool {
    in_nets(ip, &["100.64.0.0/10", "fd7a:115c:a1e0::/48"])
}

fn is_lan(ip: &str) -> bool {
    in_nets(ip, &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fe80::/10", "fc00::/7"])
}

/// access_cfg (mode, password_hash, session_days)
fn cfg(data: &Path) -> Option<(String, String, i64)> {
    let st = crate::settings::get(data).ok()?;
    let a = match st.get("access") { Some(Value::Object(m)) => m.clone(), Some(v) if crate::pyfmt::truthy(Some(v)) => return None, _ => serde_json::Map::new() };
    let mode = match a.get("mode") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_str()?.to_string(), _ => "open".into() };
    let ph = match a.get("password_hash") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_str()?.to_string(), _ => String::new() };
    let sd = match a.get("session_days") { Some(v) if crate::pyfmt::truthy(Some(v)) => match crate::pyfmt::int(v) { Some(Ok(i)) => i, _ => return None }, _ => 30 };
    Some((mode, ph, sd))
}

fn key(data: &Path) -> Option<Vec<u8>> {
    std::fs::read(data.join("session.key")).ok().filter(|k| k.len() >= 32)
}

fn sign(k: &[u8], exp: &str) -> String {
    use hmac::{Hmac, Mac};
    let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(k).unwrap();
    m.update(exp.as_bytes());
    m.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// check_session - None = 판단 못 함 (키 파일 없음 → Python 이 새로 만듦)
fn check_session(data: &Path, tok: Option<String>) -> Option<bool> {
    let Some(t) = tok.filter(|t| !t.is_empty() && t.contains('.')) else { return Some(false) };
    let (exp, sig) = t.split_once('.').unwrap();
    if exp.is_empty() || !exp.chars().all(|c| c.is_ascii_digit()) {
        return Some(false);
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    if exp.parse::<f64>().ok()? < now {
        return Some(false);
    }
    let k = key(data)?;
    let good = sign(&k, exp);
    Some(good.len() == sig.len() && good.bytes().zip(sig.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0)
}

fn session_of(h: &HeaderMap) -> Option<String> {
    let raw = latin1(hget(h, "cookie")?);
    let mut found = None;
    for part in raw.split(';') {
        let p = part.trim_matches(crate::tgset::py_space);
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        if k == COOKIE {
            found = Some(v.to_string());
            return found;
        }
    }
    found
}

fn norm_path(p: &str) -> &str {
    if p == "/trading-api" { "/" } else if let Some(x) = p.strip_prefix("/trading-api/") { let _ = x; &p["/trading-api".len()..] } else { p }
}

/// decide - (통과?, 상태코드, 이유) · None = 판단 못 함
pub fn decide(data: &Path, h: &HeaderMap, path: &str) -> Option<(bool, u16, String)> {
    if is_local(h) {
        return Some((true, 0, String::new()));
    }
    let np = norm_path(path);
    if np == "/admin" || np.starts_with("/admin/") {
        return Some((true, 0, String::new()));          // /admin 은 관리 화면 규칙으로만 (main.py _AdminMount 가 _AccessGuard 보다 바깥)
    }
    let (mode, _, _) = cfg(data)?;
    match mode.as_str() {
        "open" => Some((true, 0, String::new())),
        "tailscale" => {
            let ip = client_ip(h);
            if is_ts(&ip) { Some((true, 0, String::new())) } else {
                Some((false, 403, format!("이 서버는 Tailscale로만 접속할 수 있습니다. (접속 주소 {ip}) - 같은 와이파이에서 쓰려면 관리 화면 '접속' 탭에서 '같은 네트워크'로 바꾸세요.")))
            }
        }
        "lan" => {
            let ip = client_ip(h);
            if is_lan(&ip) || is_ts(&ip) { Some((true, 0, String::new())) } else {
                Some((false, 403, format!("이 서버는 같은 네트워크(공유기)와 Tailscale에서만 접속할 수 있습니다. (접속 주소 {ip})")))
            }
        }
        _ => {
            let p = norm_path(path);
            if p.starts_with("/auth/") || p.starts_with("/hook/") || p == "/app" || p.starts_with("/app/") {
                return Some((true, 0, String::new()));
            }
            if check_session(data, session_of(h))? {
                return Some((true, 0, String::new()));
            }
            Some((false, 401, "로그인이 필요합니다.".into()))
        }
    }
}

pub fn block(code: u16, why: &str) -> Response {
    BLOCKED.fetch_add(1, Ordering::Relaxed);
    (StatusCode::from_u16(code).unwrap_or(StatusCode::FORBIDDEN), axum::Json(json!({"detail": why, "login": code == 401}))).into_response()
}

/// 그림자: Python 이 막았는지 (상태 401/403 + {"detail", "login"}) 와 Rust 판단 비교
pub fn compare(data: &Path, path: &str, rust: &(bool, u16, String), st: u16, body: Option<&[u8]>) {
    let py: Option<(u16, String)> = if st == 401 || st == 403 {
        body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).filter(|v| v.get("login").is_some()).map(|v| (st, v["detail"].as_str().unwrap_or("").to_string()))
    } else { None };
    let same = match (&py, rust.0) {
        (None, true) => true,
        (Some((c, d)), false) => *c == rust.1 && *d == rust.2,
        _ => false,
    };
    if same {
        SAME.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let n = DIFF.fetch_add(1, Ordering::Relaxed);
    if n < 50 {
        let line = format!("[{}] {path} Python={:?} Rust={:?}\n", crate::lock::kst_iso(now_f() as i64), py, rust);
        let p = data.parent().unwrap_or(data).join("logs").join("rust_access_shadow.log");
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

// ── /auth/… ──

static FAILS: Mutex<Option<HashMap<String, Vec<f64>>>> = Mutex::new(None);

fn now_f() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn verify(pw: &str, stored: &str) -> bool {
    use base64::Engine;
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 4 {
        return false;
    }
    let e = base64::engine::general_purpose::STANDARD;
    let (Ok(rounds), Ok(salt), Ok(dk)) = (parts[1].trim().parse::<u32>(), e.decode(parts[2]), e.decode(parts[3])) else { return false };
    if rounds == 0 || dk.len() != 32 {
        return false;
    }
    let got = crate::admin::pbkdf2(pw.as_bytes(), &salt, rounds);
    got.iter().zip(dk.iter()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
}

/// /auth/status · /auth/login · /auth/logout - None = Python 에게
pub async fn auth(data: &Path, method: &axum::http::Method, path: &str, h: &HeaderMap, body: &[u8]) -> Option<Response> {
    if !on(data) {
        return None;
    }
    let p = norm_path(path);
    match (method.as_str(), p) {
        ("GET", "/auth/status") => {
            let (mode, _, _) = cfg(data)?;
            let li = is_local(h) || check_session(data, session_of(h))?;
            Some(axum::Json(json!({"mode": mode, "need_login": mode == "public", "logged_in": li})).into_response())
        }
        ("POST", "/auth/login") => {
            let pw = match serde_json::from_slice::<Value>(body).ok().and_then(|v| v.get("password").and_then(|x| x.as_str()).map(String::from)) {
                Some(p) => p,
                None if crate::nopy() => return Some(json_err(422, "password 가 필요해요")),
                None => return None,
            };
            let (mode, ph, days) = cfg(data)?;
            if mode != "public" {
                return Some(axum::Json(json!({"ok": true})).into_response());
            }
            let k = key(data)?;
            let ip = client_ip(h);
            let now = now_f();
            {
                let mut g = FAILS.lock().ok()?;
                let m = g.get_or_insert_with(HashMap::new);
                let ts: Vec<f64> = m.get(&ip).cloned().unwrap_or_default().into_iter().filter(|t| now - t < 600.0).collect();
                m.insert(ip.clone(), ts.clone());
                if ts.len() >= 5 {
                    let wait = (600.0 - (now - ts[ts.len() - 1])) as i64 + 1;
                    return Some((StatusCode::TOO_MANY_REQUESTS, axum::Json(json!({"detail": format!("비밀번호를 여러 번 틀렸습니다. {}분 뒤에 다시 시도하세요.", wait.div_euclid(60) + 1)}))).into_response());
                }
            }
            let ok = !ph.is_empty() && { let (pw2, ph2) = (pw.clone(), ph.clone()); tokio::task::spawn_blocking(move || verify(&pw2, &ph2)).await.ok()? };
            if !ok {
                if let Ok(mut g) = FAILS.lock() {
                    g.get_or_insert_with(HashMap::new).entry(ip).or_default().push(now_f());
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                return Some((StatusCode::UNAUTHORIZED, axum::Json(json!({"detail": "비밀번호가 틀렸습니다."}))).into_response());
            }
            if let Ok(mut g) = FAILS.lock() {
                g.get_or_insert_with(HashMap::new).remove(&ip);
            }
            let exp = ((now_f() + (days * 86400) as f64) as i64).to_string();
            let tok = format!("{exp}.{}", sign(&k, &exp));
            let https = h.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).map(|x| x == "https").unwrap_or(false);
            let c = format!("{COOKIE}={tok}; HttpOnly; Max-Age={}; Path=/; SameSite=strict{}", days * 86400, if https { "; Secure" } else { "" });
            let mut r = axum::Json(json!({"ok": true})).into_response();
            r.headers_mut().insert("set-cookie", HeaderValue::from_str(&c).ok()?);
            Some(r)
        }
        ("POST", "/auth/logout") => {
            let mut r = axum::Json(json!({"ok": true})).into_response();
            r.headers_mut().insert("set-cookie", HeaderValue::from_static("traderos_session=\"\"; expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; Path=/; SameSite=lax"));
            Some(r)
        }
        _ => None,
    }
}

// ══ 관리 화면 :8000/admin/ (api/admin_router.py admin_page · admin_login · admin_logout) - data/rust_admin_page.on 일 때만 ══
//   여기로 온 요청은 늘 '원격' 취급 (services/admin_remote.py via_main)

const ADMIN_COOKIE: &str = "traderos_admin";
const LOGIN_HTML: &str = include_str!("admin_login.html");

fn admin_cfg(data: &Path) -> Option<(bool, String, i64)> {
    let st = crate::settings::get(data).ok()?;
    let a = match st.get("admin_remote") { Some(Value::Object(m)) => m.clone(), Some(v) if crate::pyfmt::truthy(Some(v)) => return None, _ => serde_json::Map::new() };
    let ph = match a.get("password_hash") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_str()?.to_string(), _ => String::new() };
    let sd = match a.get("session_days") { Some(v) if crate::pyfmt::truthy(Some(v)) => match crate::pyfmt::int(v) { Some(Ok(i)) => i, _ => return None }, _ => 7 };
    Some((crate::pyfmt::truthy(a.get("enabled")), ph, sd))
}

fn admin_ip(h: &HeaderMap) -> String {
    client_ip(h)
}

fn cookie_of(h: &HeaderMap, name: &str) -> Option<String> {
    // Starlette request.cookies - 같은 이름이면 마지막
    let mut out = None;
    for v in h.get_all("cookie") {
        for part in latin1(v).split(';') {
            let p = part.trim();
            if let Some((k, val)) = p.split_once('=') {
                if k.trim() == name {
                    let val = val.trim();
                    out = Some(val.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(val).to_string());
                }
            }
        }
    }
    out
}

fn admin_session_ok(data: &Path, tok: Option<String>) -> Option<bool> {
    let Some(t) = tok.filter(|t| !t.is_empty() && t.contains('.')) else { return Some(false) };
    let (exp, sig) = t.split_once('.').unwrap();
    if exp.is_empty() || !exp.chars().all(|c| c.is_ascii_digit()) || exp.parse::<f64>().ok()? < now_f() {
        return Some(false);
    }
    let k = std::fs::read(data.join("admin_session.key")).ok().filter(|k| k.len() >= 32)?;
    let good = sign(&k, exp);
    Some(good.len() == sig.len() && good.bytes().zip(sig.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0)
}

fn json_err(code: u16, msg: &str) -> Response {
    (StatusCode::from_u16(code).unwrap_or(StatusCode::FORBIDDEN), axum::Json(json!({"detail": msg}))).into_response()
}

/// check_network (via_main) - Err = 막는 답
fn admin_network(data: &Path, h: &HeaderMap) -> Option<Result<(), Response>> {
    let (en, _, _) = admin_cfg(data)?;
    if !en {
        return Some(Err(json_err(403, "/admin 으로 열려면 서버 PC의 관리 화면(http://127.0.0.1:8100/) '접속' 탭에서 '관리 화면 원격 접속'을 켜세요.")));
    }
    let ip = admin_ip(h);
    if !(["127.0.0.1", "::1", "localhost"].contains(&ip.as_str()) || is_lan(&ip) || is_ts(&ip)) {
        return Some(Err(json_err(403, &format!("관리 화면은 같은 네트워크(공유기)나 Tailscale 에서만 열 수 있습니다. (접속 주소 {ip})"))));
    }
    Some(Ok(()))
}

fn same_origin(h: &HeaderMap) -> bool {
    let host = h.get("host").and_then(|v| v.to_str().ok()).unwrap_or("");
    let src = h.get("origin").and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty()).or_else(|| h.get("referer").and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty()));
    let Some(src) = src else { return false };
    // urlparse(src).netloc - "//" 뒤 · 다음 / ? # 앞
    let netloc = match src.find("//") {
        Some(i) if i == 0 || (src[..i].ends_with(':') && src[..i - 1].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))) => {
            let r = &src[i + 2..];
            r[..r.find(['/', '?', '#']).unwrap_or(r.len())].to_string()
        }
        _ => String::new(),
    };
    netloc == host
}

/// None = Python 에게
pub async fn admin(data: &Path, method: &axum::http::Method, path: &str, h: &HeaderMap, body: &[u8]) -> Option<Response> {
    if !data.join("rust_admin_page.on").exists() {
        return None;
    }
    let p = norm_path(path);
    if p == "/admin" {
        let mut r = Response::builder().status(307).body(axum::body::Body::empty()).ok()?;
        r.headers_mut().insert("location", HeaderValue::from_str(&format!("{path}/")).ok()?);
        return Some(r);
    }
    let sub = p.strip_prefix("/admin")?;
    match (method.as_str(), sub) {
        ("GET", "/") => {
            if let Err(r) = admin_network(data, h)? {
                return Some(r);
            }
            let ok = admin_session_ok(data, cookie_of(h, ADMIN_COOKIE))?;
            let root = data.parent().unwrap_or(data).to_path_buf();
            let (html, ct) = if ok { (std::fs::read(root.join("admin_ui").join("index.html")).ok()?, "text/html; charset=utf-8") } else { (LOGIN_HTML.as_bytes().to_vec(), "text/html; charset=utf-8") };
            let mut r = Response::builder().status(200).body(axum::body::Body::from(html)).ok()?;
            r.headers_mut().insert("content-type", HeaderValue::from_static(ct));
            r.headers_mut().insert("cache-control", HeaderValue::from_static("no-store"));
            Some(r)
        }
        ("POST", "/api/admin-login") => {
            let pw = match serde_json::from_slice::<Value>(body).ok().and_then(|v| v.get("password").and_then(|x| x.as_str()).map(String::from)) {
                Some(p) => p,
                None if crate::nopy() => return Some(json_err(422, "password 가 필요해요")),
                None => return None,
            };
            if let Err(r) = admin_network(data, h)? {
                return Some(r);
            }
            if !same_origin(h) {
                return Some(json_err(403, "다른 페이지에서 보낸 요청은 받지 않습니다."));
            }
            let (_, ph, days) = admin_cfg(data)?;
            let k = std::fs::read(data.join("admin_session.key")).ok().filter(|k| k.len() >= 32)?;
            let ip = admin_ip(h);
            let key = format!("admin:{ip}");
            let now = now_f();
            {
                let mut g = FAILS.lock().ok()?;
                let m = g.get_or_insert_with(HashMap::new);
                let ts: Vec<f64> = m.get(&key).cloned().unwrap_or_default().into_iter().filter(|t| now - t < 600.0).collect();
                m.insert(key.clone(), ts.clone());
                if ts.len() >= 5 {
                    let wait = (600.0 - (now - ts[ts.len() - 1])) as i64 + 1;
                    return Some(json_err(429, &format!("비밀번호를 여러 번 틀렸습니다. {}분 뒤에 다시 시도하세요.", wait.div_euclid(60) + 1)));
                }
            }
            let ok = !ph.is_empty() && { let (a, b) = (pw.clone(), ph.clone()); tokio::task::spawn_blocking(move || verify(&a, &b)).await.ok()? };
            if !ok {
                if let Ok(mut g) = FAILS.lock() {
                    g.get_or_insert_with(HashMap::new).entry(key).or_default().push(now_f());
                }
                println!("[admin] 원격 로그인 실패 - {ip}");
                return Some(json_err(401, "비밀번호가 맞지 않습니다."));
            }
            if let Ok(mut g) = FAILS.lock() {
                g.get_or_insert_with(HashMap::new).remove(&key);
            }
            let exp = ((now_f() + (days * 86400) as f64) as i64).to_string();
            let tok = format!("{exp}.{}", sign(&k, &exp));
            println!("[admin] 원격 로그인 - {ip}");
            let c = format!("{ADMIN_COOKIE}={tok}; HttpOnly; Max-Age={}; Path=/; SameSite=strict", days * 86400);
            let mut r = axum::Json(json!({"ok": true})).into_response();
            r.headers_mut().insert("set-cookie", HeaderValue::from_str(&c).ok()?);
            Some(r)
        }
        ("POST", "/api/admin-logout") => {
            let mut r = axum::Json(json!({"ok": true})).into_response();
            r.headers_mut().insert("set-cookie", HeaderValue::from_static("traderos_admin=\"\"; expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; Path=/; SameSite=lax"));
            Some(r)
        }
        _ => None,
    }
}

/// admin_remote.check 의 거절 (상태코드, 이유) - 통과면 None (admin_api_ok 가 None 일 때 Python 없이 켰으면 이 답을 그대로)
pub fn admin_deny(data: &Path, h: &HeaderMap, method: &str, api_path: &str, via_main: bool, peer: &str) -> Option<(u16, String)> {
    let proxy = ["x-forwarded-for", "x-real-ip", "forwarded"].iter().any(|k| h.contains_key(*k));
    let loopback = ["127.0.0.1", "::1", "localhost"].contains(&peer);
    if !via_main && loopback && !proxy {
        return None;
    }
    let en = admin_cfg(data).map(|c| c.0).unwrap_or(false);
    if !en {
        return Some((403, if via_main {
            "/admin 으로 열려면 서버 PC의 관리 화면(http://127.0.0.1:8100/) '접속' 탭에서 '관리 화면 원격 접속'을 켜세요.".into()
        } else {
            "관리 화면은 서버가 돌고 있는 PC에서만 열 수 있습니다. (원격 접속 꺼짐)".into()
        }));
    }
    let ip = if via_main && loopback { h.get("x-forwarded-for").or_else(|| h.get("x-real-ip")).and_then(|v| v.to_str().ok()).map(|v| v.split(',').next().unwrap_or("").trim().to_string()).filter(|x| !x.is_empty()).unwrap_or_else(|| peer.to_string()) } else { peer.to_string() };
    if !(["127.0.0.1", "::1", "localhost"].contains(&ip.as_str()) || is_lan(&ip) || is_ts(&ip)) {
        return Some((403, format!("관리 화면은 같은 네트워크(공유기)나 Tailscale 에서만 열 수 있습니다. (접속 주소 {ip})")));
    }
    if ["/api/admin-remote", "/api/telegram/updates"].iter().any(|p| api_path.contains(p)) {
        return Some((403, "이 항목은 서버 PC에서만 열 수 있습니다.".into()));
    }
    if admin_session_ok(data, cookie_of(h, ADMIN_COOKIE)) != Some(true) {
        return Some((401, "관리자 로그인이 필요합니다.".into()));
    }
    if !["GET", "HEAD", "OPTIONS"].contains(&method) && !same_origin(h) {
        return Some((403, "다른 페이지에서 보낸 요청은 받지 않습니다.".into()));
    }
    None
}

/// 관리 API 판정 (services/admin_remote.py check + _AdminRustFirst 의 바꾸는 요청 규칙) - Some(local?) = Rust 에게 넘겨도 됨 · None = Python 에게
///   via_main: :8000/admin 으로 옴 (h 는 정문이 넘기는 머리말 - x-forwarded-for 에 바깥 주소) · 아니면 8100 (peer = 실제로 붙은 주소)
pub fn admin_api_ok(data: &Path, h: &HeaderMap, method: &str, api_path: &str, via_main: bool, peer: &str) -> Option<bool> {
    let proxy = ["x-forwarded-for", "x-real-ip", "forwarded"].iter().any(|k| h.contains_key(*k));
    let loopback = ["127.0.0.1", "::1", "localhost"].contains(&peer);
    if !via_main && loopback && !proxy {
        return Some(true);
    }
    let (en, _, _) = admin_cfg(data)?;
    if !en {
        return None;
    }
    let ip = if via_main && loopback { h.get("x-forwarded-for").or_else(|| h.get("x-real-ip")).and_then(|v| v.to_str().ok()).map(|v| v.split(',').next().unwrap_or("").trim().to_string()).filter(|x| !x.is_empty()).unwrap_or_else(|| peer.to_string()) } else { peer.to_string() };
    if !(["127.0.0.1", "::1", "localhost"].contains(&ip.as_str()) || is_lan(&ip) || is_ts(&ip)) {
        return None;
    }
    if ["/api/admin-remote", "/api/telegram/updates"].iter().any(|p| api_path.contains(p)) {
        return None;
    }
    if admin_session_ok(data, cookie_of(h, ADMIN_COOKIE)) != Some(true) {
        return None;
    }
    if !["GET", "HEAD", "OPTIONS"].contains(&method) && !same_origin(h) {
        return None;
    }
    Some(false)
}
