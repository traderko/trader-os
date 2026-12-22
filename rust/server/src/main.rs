//! 🦀 TraderOS Rust 서버 - Python 서버 옆에서 도는 작은 웹 서버 (천천히 일을 넘겨받는 중)
//!
//! 주소 (모두 /rs 로 시작 - 웹은 FastAPI 의 /rs/… 로 부르고 FastAPI 가 여기로 넘겨줌, 로그인 확인은 FastAPI 가)
//!   GET /rs/health          {"ok", "name", "version", "uptime_s", "pid"} - 살아 있나
//!   GET /rs/backtest        [{"key", "title", "n"}] - data/backtest/*.json 목록 (api/backtest_router.py 와 같음)
//!   GET /rs/backtest/{key}  그 파일 그대로
//!   GET /rs/trade-tags      근거 태그 목록 [{"id", "name", "type", "created_at"}] (api/trade_tag.py 와 같음) - DB 읽기
//!   GET /rs/trade-tags/usage  근거마다 붙은 거래 수 {"근거 id": 건수}
//!   GET /rs/accounts/{계좌번호}/positions?symbol=…  지금 포지션 - MT5 워커에게 물어서 (api/account_router.py 와 같음, 3단계)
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
    http: reqwest::Client,          // MT5 워커에게 묻는 데 계속 씀 (연결 재사용)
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

// ── MT5 워커에게 묻기 (3단계) ──

const WORKER_PORT_BASE: i64 = 9000; // services/worker_client.py 와 같음 - 워커 포트 = 9000 + 계좌 id

/// 계좌번호 → 계좌 id (DB accounts 표)
async fn account_id(s: &Shared, number: String) -> Result<i64, Response> {
    let n2 = number.clone();
    let id = with_db(s, move |c| {
        c.query_row("SELECT id FROM accounts WHERE account_number = ?1", [n2], |r| r.get::<_, i64>(0)).map(Some).or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(e),
        })
    })
    .await?;
    id.ok_or_else(|| err(StatusCode::NOT_FOUND, &format!("account not found: {number}")))
}

/// 워커에게 GET - 연결 안 되면 503, 워커가 오류면 그 상태 그대로 (services/worker_client.py worker_get 과 같음)
async fn worker_get(s: &Shared, id: i64, path: &str, query: &[(&str, &str)]) -> Result<Value, Response> {
    let url = format!("http://127.0.0.1:{}{}", WORKER_PORT_BASE + id, path);
    let res = match s.http.get(&url).query(query).send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() => return Err(err(StatusCode::SERVICE_UNAVAILABLE, &format!("워커(account_id={id})에 연결할 수 없습니다."))),
        Err(e) => return Err(err(StatusCode::GATEWAY_TIMEOUT, &format!("워커 응답 없음: {e}"))),
    };
    let code = res.status();
    if !code.is_success() {
        let text = res.text().await.unwrap_or_default();
        return Err(err(StatusCode::from_u16(code.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY), &text));
    }
    res.json::<Value>().await.map_err(|e| err(StatusCode::BAD_GATEWAY, &format!("워커 응답을 못 읽음: {e}")))
}

/// 유닉스 초 → "2026-12-23T01:02:03Z" (Python pydantic 이 UTC 시각을 쓰는 모양과 같게)
fn utc_iso(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // 1970-01-01 부터 days 일 뒤의 날짜 (Howard Hinnant 의 civil_from_days)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// 워커의 포지션 한 줄 → 웹이 받는 모양 (schemas/position.py PositionOut 칸만, 같은 형)
fn position_out(p: &Value) -> Value {
    let f = |k: &str| p.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let i = |k: &str| p.get(k).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|x| x as i64))).unwrap_or(0);
    let t = p.get("time").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
    json!({
        "ticket": i("ticket"),
        "symbol": p.get("symbol").and_then(|v| v.as_str()).unwrap_or(""),
        "volume": f("volume"),
        "type": i("type"),
        "price_open": f("price_open"),
        "price_current": f("price_current"),
        "profit": f("profit"),
        "swap": f("swap"),
        "sl": f("sl"),
        "tp": f("tp"),
        "time": utc_iso(t),
        "comment": p.get("comment").and_then(|v| v.as_str()).unwrap_or(""),
        "magic": i("magic"),
        "contract_size": p.get("contract_size").and_then(|v| v.as_f64()),
    })
}

async fn positions(State(s): State<Shared>, Path(number): Path<String>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let Some(symbol) = q.get("symbol") else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "symbol 이 필요해요");
    };
    if number.parse::<i64>().is_err() {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "계좌번호가 숫자가 아니에요");
    }
    let id = match account_id(&s, number).await {
        Ok(v) => v,
        Err(e) => return e,
    };
    match worker_get(&s, id, "/positions", &[("symbol", symbol.as_str())]).await {
        Ok(Value::Array(a)) => Json(Value::Array(a.iter().map(position_out).collect())).into_response(),
        Ok(_) => err(StatusCode::BAD_GATEWAY, "워커 응답이 목록이 아니에요"),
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
        .route("/rs/accounts/{number}/positions", get(positions))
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
    let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)).build().expect("http client");
    let state = Arc::new(AppState { data, started: Instant::now(), http });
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
    fn utc() {
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_iso(1_798_000_000), "2026-12-23T04:26:40Z");
        assert_eq!(utc_iso(951_782_400), "2000-02-29T00:00:00Z");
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
