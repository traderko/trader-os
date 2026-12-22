//! 🦀 TraderOS Rust 서버 - Python 서버 옆에서 도는 작은 웹 서버 (천천히 일을 넘겨받는 중)
//!
//! 주소 (모두 /rs 로 시작 - 웹은 FastAPI 의 /rs/… 로 부르고 FastAPI 가 여기로 넘겨줌, 로그인 확인은 FastAPI 가)
//!   GET /rs/health          {"ok", "name", "version", "uptime_s", "pid"} - 살아 있나
//!   GET /rs/backtest        [{"key", "title", "n"}] - data/backtest/*.json 목록 (api/backtest_router.py 와 같음)
//!   GET /rs/backtest/{key}  그 파일 그대로
//!   GET /rs/trade-tags      근거 태그 목록 [{"id", "name", "type", "created_at"}] (api/trade_tag.py 와 같음) - DB 읽기
//!   GET /rs/trade-tags/usage  근거마다 붙은 거래 수 {"근거 id": 건수}
//!
//! DB (data/traderos.db) 는 읽기 전용으로만 엶 - 쓰기는 아직 Python 이 함 (WAL 이라 읽기와 쓰기가 서로 안 막음)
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

// ── DB 읽기 (2단계) ──

/// 읽기 전용으로 DB 를 열어 f 를 돌림 (따로 스레드에서 - 서버가 안 멈추게)
async fn with_db<T: Send + 'static>(s: &Shared, f: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<T> + Send + 'static) -> Result<T, Response> {
    let path = s.data.join("traderos.db");
    let r = tokio::task::spawn_blocking(move || {
        let c = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        c.busy_timeout(std::time::Duration::from_secs(3))?;
        f(&c)
    })
    .await;
    match r {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, &format!("DB 읽기 실패: {e}"))),
        Err(_) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, "DB 읽기 실패")),
    }
}

/// SQLite 에 UTC 로 저장된 시각 "2026-10-22 04:12:04.368494" → Python isoformat 과 같은 "2026-10-22T04:12:04.368494+00:00"
/// (db/types.py TZDateTime - 마이크로초가 0 이면 소수점 없이)
fn iso_utc(v: Option<String>) -> Value {
    match v {
        None => Value::Null,
        Some(t) => {
            let mut t = t.replace(' ', "T");
            if let Some(dot) = t.find('.') {
                if t[dot + 1..].chars().all(|c| c == '0') {
                    t.truncate(dot);
                }
            }
            Value::String(format!("{t}+00:00"))
        }
    }
}

async fn trade_tags(State(s): State<Shared>) -> Response {
    let r = with_db(&s, |c| {
        let mut st = c.prepare("SELECT id, name, type, created_at FROM trade_tags")?;
        let rows = st.query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "name": r.get::<_, Option<String>>(1)?,
                "type": r.get::<_, String>(2)?,
                "created_at": iso_utc(r.get::<_, Option<String>>(3)?),
            }))
        })?;
        rows.collect::<rusqlite::Result<Vec<Value>>>()
    })
    .await;
    match r {
        Ok(v) => Json(Value::Array(v)).into_response(),
        Err(e) => e,
    }
}

async fn trade_tags_usage(State(s): State<Shared>) -> Response {
    let r = with_db(&s, |c| {
        let mut st = c.prepare("SELECT tag_id, COUNT(DISTINCT trade_id) FROM trade_tag_map GROUP BY tag_id")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
        let mut m = serde_json::Map::new();
        for x in rows {
            let (k, n) = x?;
            m.insert(k.to_string(), json!(n));
        }
        Ok(Value::Object(m))
    })
    .await;
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => e,
    }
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
        .route("/rs/trade-tags", get(trade_tags))
        .route("/rs/trade-tags/usage", get(trade_tags_usage))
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
    fn iso() {
        assert_eq!(iso_utc(Some("2026-10-22 04:12:04.368494".into())), json!("2026-10-22T04:12:04.368494+00:00"));
        assert_eq!(iso_utc(Some("2026-10-22 04:12:04.000000".into())), json!("2026-10-22T04:12:04+00:00"));
        assert_eq!(iso_utc(Some("2026-10-22 04:12:04".into())), json!("2026-10-22T04:12:04+00:00"));
        assert_eq!(iso_utc(None), Value::Null);
    }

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
