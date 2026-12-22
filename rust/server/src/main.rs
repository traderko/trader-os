//! 🦀 TraderOS Rust 서버 - Python 서버 옆에서 도는 작은 웹 서버 (천천히 일을 넘겨받는 중)
//!
//! 주소 (모두 /rs 로 시작 - 웹은 FastAPI 의 /rs/… 로 부르고 FastAPI 가 여기로 넘겨줌, 로그인 확인은 FastAPI 가)
//!   GET /rs/health          {"ok", "name", "version", "uptime_s", "pid"} - 살아 있나
//!   GET /rs/backtest        [{"key", "title", "n"}] - data/backtest/*.json 목록 (api/backtest_router.py 와 같음)
//!   GET /rs/backtest/{key}  그 파일 그대로
//!
//! 127.0.0.1 에서만 받음 (밖에서는 못 들어옴)

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

struct AppState {
    data: PathBuf,
    started: Instant,
}

type Shared = Arc<AppState>;

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "detail": msg }))).into_response()
}

async fn health(State(s): State<Shared>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "name": "traderos_server",
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_s": s.started.elapsed().as_secs(),
        "pid": std::process::id(),
    }))
}

/// 백테스트 이름: 영문 소문자 · 숫자 · _ · - 만 (1~40자) - 폴더 밖 파일을 못 읽게
fn valid_key(k: &str) -> bool {
    !k.is_empty() && k.len() <= 40 && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

async fn backtest_list(State(s): State<Shared>) -> Response {
    let dir = s.data.join("backtest");
    let mut names = Vec::new();
    if let Ok(mut rd) = tokio::fs::read_dir(&dir).await {
        while let Ok(Some(e)) = rd.next_entry().await {
            let n = e.file_name().to_string_lossy().to_string();
            if n.ends_with(".json") && !n.ends_with(".tags.json") {
                names.push(n);
            }
        }
    }
    names.sort();
    let mut out = Vec::new();
    for n in names {
        let key = n.trim_end_matches(".json").to_string();
        match tokio::fs::read(dir.join(&n)).await.ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            Some(j) => {
                let title = j.get("title").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or(&key).to_string();
                let cnt = j.get("trades").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
                out.push(json!({ "key": key, "title": title, "n": cnt }));
            }
            None => eprintln!("[rs] {n} 읽기 실패"),
        }
    }
    Json(Value::Array(out)).into_response()
}

async fn backtest_one(State(s): State<Shared>, Path(key): Path<String>) -> Response {
    if !valid_key(&key) {
        return err(StatusCode::BAD_REQUEST, "이름이 잘못됐어요");
    }
    match tokio::fs::read(s.data.join("backtest").join(format!("{key}.json"))).await {
        Ok(b) => ([(header::CONTENT_TYPE, "application/json")], b).into_response(),
        Err(_) => err(StatusCode::NOT_FOUND, "없는 백테스트예요"),
    }
}

fn app(state: Shared) -> Router {
    Router::new()
        .route("/rs/health", get(health))
        .route("/rs/backtest", get(backtest_list))
        .route("/rs/backtest/{key}", get(backtest_one))
        .with_state(state)
}

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

#[tokio::main]
async fn main() {
    let port: u16 = arg("--port").and_then(|p| p.parse().ok()).unwrap_or(8200);
    let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data".into()));
    let state = Arc::new(AppState { data, started: Instant::now() });
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[rs] {addr} 에서 못 엶: {e}");
            std::process::exit(1);
        }
    };
    println!("[rs] 🦀 traderos_server {} - http://{addr}", env!("CARGO_PKG_VERSION"));
    axum::serve(listener, app(state)).await.ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert!(valid_key("ma120"));
        assert!(valid_key("a_b-1"));
        assert!(!valid_key("../x"));
        assert!(!valid_key("MA120"));
        assert!(!valid_key(""));
        assert!(!valid_key(&"a".repeat(41)));
    }
}
