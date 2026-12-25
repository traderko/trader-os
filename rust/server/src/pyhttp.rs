//! 🐍 Python 서버 없이 켠 때 - Rust 가 아직 못 하는 웹 · 관리 화면 요청 하나를 Python 을 한 번만 띄워 예전 코드로 (services/http_oneshot.py)
//!   정문(src/front.rs) · 관리 앱(src/adminport.rs) 이 '넘길 Python 이 없음' 일 때 부름 · 접속 검사는 그 전에 끝남
//!   한꺼번에 2개까지 · 같은 GET 이 도는 중이면 기다리지 않고 바로 '잠시 뒤' · GET 은 10초 동안 같은 답 · 실패한 GET 은 60초 동안 다시 안 띄움
//!   data/rust_pyhttp.off 면 안 함
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

static GATE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// GET 답 (status, headers, body, 언제)
static CACHE: Mutex<Option<HashMap<String, (u16, Vec<(String, String)>, Vec<u8>, Instant)>>> = Mutex::new(None);
static BUSY: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);

/// 이 주소는 Python 한 번 실행으로 넘기지 않음 (자주 부르는 것 · Rust ↔ Python 사이 것)
pub fn skip(method: &str, path: &str) -> bool {
    path.starts_with("/internal/") || path.starts_with("/rs/") || path == "/lock/status" || path.starts_with("/rates") || (method == "POST" && path == "/trades")
        || (method == "GET" && (path.starts_with("/live/") || (path.starts_with("/mt5/") && path != "/mt5/positions/all") || path.ends_with("/positions") || path.ends_with("/at")))
}

fn resp(st: u16, hs: &[(String, String)], body: Vec<u8>) -> Response {
    let mut b = Response::builder().status(st).header("x-served-by", "python-oneshot");
    for (k, v) in hs {
        if ["content-length", "transfer-encoding", "connection", "server", "date"].contains(&k.to_lowercase().as_str()) {
            continue;
        }
        b = b.header(k.as_str(), v.as_str());
    }
    b.body(Body::from(body)).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// 처리했으면 Some(답) · None = 못 함 (그대로 '아직 안 됨' 을 답하면 됨)
pub async fn run(data: &Path, app: &str, method: &str, path: &str, query: &str, headers: &HeaderMap, body: &[u8]) -> Option<Response> {
    if data.join("rust_pyhttp.off").exists() || skip(method, path) {
        return None;
    }
    let py = crate::acct::python()?;
    let key = format!("{app} {method} {path}?{query}");
    let get = method == "GET";
    if get {
        if let Some((st, hs, b, at)) = CACHE.lock().ok()?.get_or_insert_with(HashMap::new).get(&key).cloned() {
            let fresh = if (200..300).contains(&st) { 10 } else { 60 };
            if at.elapsed().as_secs() < fresh {
                return Some(resp(st, &hs, b));
            }
        }
        let mut busy = BUSY.lock().ok()?;
        let s = busy.get_or_insert_with(Default::default);
        if s.contains(&key) {
            return Some((StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({"detail": "준비하는 중이에요. 잠시 뒤 다시 해 주세요."}))).into_response());
        }
        s.insert(key.clone());
    }
    let out = run_inner(data, &py, app, method, path, query, headers, body).await;
    if get {
        if let Ok(mut b) = BUSY.lock() {
            b.get_or_insert_with(Default::default).remove(&key);
        }
    }
    match out {
        Some((st, hs, b)) => {
            if get {
                if let Ok(mut c) = CACHE.lock() {
                    let m = c.get_or_insert_with(HashMap::new);
                    m.retain(|_, v| v.3.elapsed().as_secs() < 120);
                    m.insert(key, (st, hs.clone(), b.clone(), Instant::now()));
                }
            }
            Some(resp(st, &hs, b))
        }
        None => {
            if get {
                if let Ok(mut c) = CACHE.lock() {
                    c.get_or_insert_with(HashMap::new).insert(key, (503, vec![("content-type".into(), "application/json".into())],
                        serde_json::to_vec(&json!({"detail": "이 기능은 지금 처리하지 못했어요. 잠시 뒤 다시 해 주세요."})).unwrap_or_default(), Instant::now()));
                }
            }
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_inner(data: &Path, py: &str, app: &str, method: &str, path: &str, query: &str, headers: &HeaderMap, body: &[u8]) -> Option<(u16, Vec<(String, String)>, Vec<u8>)> {
    let _permit = GATE.acquire().await.ok()?;
    let hs: Vec<Value> = headers.iter().filter_map(|(k, v)| v.to_str().ok().map(|v| json!([k.as_str(), v]))).collect();
    let input = json!({"app": app, "method": method, "path": path, "query": query, "headers": hs,
                       "body": base64::engine::general_purpose::STANDARD.encode(body)});
    let dir = data.join("tmp_http");
    let _ = std::fs::create_dir_all(&dir);
    let mut rb = [0u8; 6];
    let _ = getrandom::getrandom(&mut rb);
    let outp = dir.join(format!("{}.json", rb.iter().map(|x| format!("{x:02x}")).collect::<String>()));
    let (py2, out2, inb) = (py.to_string(), outp.clone(), serde_json::to_vec(&input).ok()?);
    let t0 = Instant::now();
    let done = tokio::task::spawn_blocking(move || -> Result<bool, String> {
        use std::io::Write;
        let mut cmd = std::process::Command::new(&py2);
        cmd.args(["-m", "services.http_oneshot"]).arg(&out2).env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1")
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut ch = cmd.spawn().map_err(|e| e.to_string())?;
        if let Some(mut si) = ch.stdin.take() {
            let _ = si.write_all(&inb);
        }
        let start = Instant::now();
        loop {
            match ch.try_wait() {
                Ok(Some(st)) => return Ok(st.success()),
                Ok(None) if start.elapsed() > Duration::from_secs(150) => {
                    let _ = ch.kill();
                    let _ = ch.wait();
                    return Err("150초 안에 끝나지 않음".into());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(150)),
                Err(e) => return Err(e.to_string()),
            }
        }
    }).await;
    let secs = t0.elapsed().as_secs_f64();
    let res: Option<Value> = std::fs::read(&outp).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let _ = std::fs::remove_file(&outp);
    match (done, res) {
        (Ok(Ok(true)), Some(v)) => {
            let st = v["status"].as_u64().unwrap_or(500) as u16;
            let hs: Vec<(String, String)> = v["headers"].as_array().map(|a| a.iter().filter_map(|x| Some((x.get(0)?.as_str()?.to_string(), x.get(1)?.as_str()?.to_string()))).collect()).unwrap_or_default();
            let b = base64::engine::general_purpose::STANDARD.decode(v["body"].as_str().unwrap_or("")).unwrap_or_default();
            println!("[rs front] 🐍 Python 한 번 실행으로 답함: {method} {path} → {st} ({secs:.1}초)");
            Some((st, hs, b))
        }
        (r, _) => {
            let why = match r { Ok(Ok(_)) => "오류로 끝남".to_string(), Ok(Err(e)) => e, Err(_) => "실행 실패".into() };
            println!("[rs front] 🐍 Python 한 번 실행 실패: {method} {path} - {why}");
            None
        }
    }
}
