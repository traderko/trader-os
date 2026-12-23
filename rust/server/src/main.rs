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
//!   PUT /rs/trade-tags/{id} {"name", "type"}  근거 이름 바꾸기 → 바뀐 근거 (api/trade_tag.py update_tag 와 같음, 4단계 - 처음 쓰기)
//!
//!   (스스로 도는 일) ↩️ 1시간봉 되돌림 알림 - src/retrace.rs (5단계) · /rs/health 의 "jobs" 에 "retrace"
//!   POST /rs/debug/retrace  {cs, now, price, min_ratio, label, stats, top} → 계산 · 글 (Python 과 맞춰 보기용)
//!
//!   GET /rs/trades?year&month&account_number  그 달 거래 목록 (api/trade.py get_trades 와 같음 - src/trades.rs)
//!   GET /rs/trades/balance-before?…  청산 직전 잔고 - 모두 저장돼 있을 때만 (아니면 409 → Python)
//!   POST /rs/lock/state {account_id, now_us, cfg, highlight} → 잠금 판단 (6단계 그림자 - Python 이 맞춰 보기만 · src/lock.rs)
//!
//! DB (data/traderos.db): 읽기는 읽기 전용으로 엶 · 쓰기는 근거 이름 바꾸기만 (트랜잭션 하나로, Python 과 같이 써도 WAL · 기다리기 5초)
//!
//! 127.0.0.1 에서만 받음 (밖에서는 못 들어옴)

mod lock;
mod misc;
mod trades;
mod writes;
mod retrace;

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
        "jobs": if retrace::RUNNING.load(std::sync::atomic::Ordering::SeqCst) { json!(["retrace"]) } else { json!([]) },
        // Python 이 이 주소들은 Rust 에게 먼저 넘김 (main.py _RustFirst) - Rust 가 실패하면 Python 이 답함. Rust 쪽 주소는 앞에 /rs
        "routes": ROUTES,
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

/// 쓰기용으로 DB 를 열어 f 를 트랜잭션 하나 안에서 돌림 - f 가 Err 면 아무것도 안 바뀜
/// f 의 Ok(Err(응답)) = 규칙 위반 (이름 비었음 · 겹침 · 없음) → 되돌리고 그 응답
async fn with_db_write<T: Send + 'static>(
    s: &Shared,
    f: impl FnOnce(&rusqlite::Transaction) -> rusqlite::Result<Result<T, (StatusCode, String)>> + Send + 'static,
) -> Result<T, Response> {
    let path = s.data.join("traderos.db");
    let r = tokio::task::spawn_blocking(move || -> rusqlite::Result<Result<T, (StatusCode, String)>> {
        let mut c = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        c.busy_timeout(std::time::Duration::from_secs(5))?;
        c.execute_batch("PRAGMA foreign_keys=ON")?;    // Python(db/session.py)과 같게 - 없는 거래 · 근거를 가리키면 실패
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        if out.is_ok() {
            tx.commit()?;
        }                                          // 규칙 위반이면 tx 를 그냥 버려서 되돌림
        Ok(out)
    })
    .await;
    match r {
        Ok(Ok(Ok(v))) => Ok(v),
        Ok(Ok(Err((code, msg)))) => Err(err(code, &msg)),
        Ok(Err(e)) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, &format!("DB 쓰기 실패: {e}"))),
        Err(_) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, "DB 쓰기 실패")),
    }
}

/// SQLite 에 UTC 로 저장된 시각 "2026-10-22 04:12:04.368494" → Python isoformat 과 같은 "2026-10-22T04:12:04.368494+00:00"
/// (db/types.py TZDateTime - 마이크로초가 0 이면 소수점 없이)
pub(crate) fn iso_utc_pub(v: Option<String>) -> Value {
    iso_utc(v)
}

fn iso_utc(v: Option<String>) -> Value {
    match v {
        None => Value::Null,
        Some(t) => {
            let mut t = t.replace(' ', "T");
            if let Some(dot) = t.find('.') {
                if t[dot + 1..].chars().all(|c| c == '0') {
                    t.truncate(dot);
                } else {
                    while t.len() - dot - 1 < 6 {
                        t.push('0');                   // Python 처럼 소수점 아래 6자리 (".5" → ".500000")
                    }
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

/// 근거 이름 바꾸기 - Python api/trade_tag.py update_tag 와 같은 규칙
///   없는 근거 404 · 이름이 비면 400 · 같은 종류에 같은 이름이 있으면 400 · type 은 entry/exit/loss 만 (아니면 422)
async fn trade_tag_rename(State(s): State<Shared>, Path(id): Path<i64>, body: axum::body::Bytes) -> Response {
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "JSON 이 아니에요");
    };
    let name = v.get("name").and_then(|x| x.as_str()).map(|x| x.trim().to_string());
    let ty = v.get("type").and_then(|x| x.as_str()).map(|x| x.to_string());
    let (Some(name), Some(ty)) = (name, ty) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "name · type 이 필요해요");
    };
    if !["entry", "exit", "loss"].contains(&ty.as_str()) {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "type 은 entry · exit · loss 중 하나");
    }
    let r = with_db_write(&s, move |tx| {
        let found: Option<Option<String>> = tx
            .query_row("SELECT created_at FROM trade_tags WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0))
            .map(Some)
            .or_else(|e| if matches!(e, rusqlite::Error::QueryReturnedNoRows) { Ok(None) } else { Err(e) })?;
        let Some(created) = found else {
            return Ok(Err((StatusCode::NOT_FOUND, "근거를 찾지 못했습니다.".to_string())));
        };
        if name.is_empty() {
            return Ok(Err((StatusCode::BAD_REQUEST, "근거 이름을 넣으세요.".to_string())));
        }
        let dup: i64 = tx.query_row(
            "SELECT COUNT(*) FROM trade_tags WHERE name = ?1 AND type = ?2 AND id != ?3",
            rusqlite::params![name, ty, id],
            |r| r.get(0),
        )?;
        if dup > 0 {
            return Ok(Err((StatusCode::BAD_REQUEST, format!("'{name}' 근거가 이미 있습니다."))));
        }
        tx.execute("UPDATE trade_tags SET name = ?1, type = ?2 WHERE id = ?3", rusqlite::params![name, ty, id])?;
        Ok(Ok(json!({ "id": id, "name": name, "type": ty, "created_at": iso_utc(created) })))
    })
    .await;
    match r {
        Ok(v) => Json(v).into_response(),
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

pub(crate) const WORKER_PORT_BASE: i64 = 9000; // services/worker_client.py 와 같음 - 워커 포트 = 9000 + 계좌 id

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
pub(crate) fn utc_iso(secs: i64) -> String {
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

/// 맞춰 보기용 - Python retrace.compute · text_of 와 같은 입력을 받아 Rust 결과를 돌려줌
async fn debug_retrace(body: axum::body::Bytes) -> Response {
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "JSON") };
    let nz = |x: Option<&Value>| x.and_then(|y| y.as_f64()).filter(|y| *y != 0.0);
    let cs: Vec<retrace::Bar> = v["cs"].as_array().map(|a| a.iter().map(|r| retrace::Bar {
        t: r["t"].as_f64().unwrap_or(0.0) as i64, h: r["h"].as_f64().unwrap_or(0.0), l: r["l"].as_f64().unwrap_or(0.0), o: nz(r.get("o")), c: nz(r.get("c")),
    }).collect()).unwrap_or_default();
    match retrace::compute(&cs, v["now"].as_f64().unwrap_or(0.0), v["price"].as_f64(), v["min_ratio"].as_f64().unwrap_or(1.0)) {
        None => Json(json!(null)).into_response(),
        Some(r) => {
            let label = v["label"].as_str().unwrap_or("");
            let head = v["top"].as_f64().map(|t| retrace::head(label, t)).unwrap_or_default();
            Json(json!({"max_pct": r.max_pct, "close_pct": r.close_pct, "big": r.big, "text": retrace::text_of(&r, label, &v["stats"], &head)})).into_response()
        }
    }
}

/// 🔒 잠금 판단 (6단계 그림자) - Python 이 같은 시각 · 설정으로 물어 자기 답과 맞춰 봄 (src/lock.rs)
async fn lock_state(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "JSON") };
    let (Some(aid), Some(now)) = (v["account_id"].as_i64(), v["now_us"].as_i64()) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "account_id · now_us 가 필요해요");
    };
    let cfg = v["cfg"].clone();
    let hl: Vec<String> = v["highlight"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
    match with_db(&s, move |c| Ok(lock::state(&lock::Sqlite(c), aid, now, &cfg, &hl))).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::INTERNAL_SERVER_ERROR, &e),
        Err(r) => r,
    }
}

/// Rust 가 먼저 받는 주소 (원래 Python 주소 · 같은 답) - 더 옮길 때마다 여기 더함
const ROUTES: [&str; 20] = [
    "GET /backtest", "GET /backtest/{key}", "GET /trade-tags", "GET /trade-tags/usage",
    "GET /accounts/{number}/positions", "PUT /trade-tags/{id}",
    "GET /trades", "GET /trades/balance-before", "GET /trades/annual",
    "GET /live/prefs", "GET /live/drawings/{group}",
    "GET /notes", "GET /trade-groups/{group_id}",
    "GET /lock/loss-events", "GET /trade-notes/sources",
    "PUT /live/prefs", "PUT /live/drawings/{group}", "PUT /notes",
    "PUT /trade-tags", "PUT /trade-notes",
];

/// JSON 정수만 (Python pydantic 은 "5" · 5.0 도 받지만 그런 건 Python 에게)
fn strict_int(v: Option<&Value>) -> Option<i64> {
    v.and_then(|x| if x.is_i64() { x.as_i64() } else { None })
}

/// 🏷 PUT /rs/trade-tags {trade_id, tag_ids} - 그 거래의 근거를 통째로 바꿈 (api/trade_tag.py update_trade_tags)
async fn trade_tags_replace(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "JSON") };
    let tid = strict_int(v.get("trade_id"));
    let tags: Option<Vec<i64>> = v.get("tag_ids").and_then(|a| a.as_array()).and_then(|a| a.iter().map(|x| strict_int(Some(x))).collect());
    let (Some(tid), Some(tags)) = (tid, tags) else { return err(StatusCode::CONFLICT, "모양이 애매해요 - Python 이 저장") };
    let r = with_db_write(&s, move |tx| {
        tx.execute("DELETE FROM trade_tag_map WHERE trade_tag_map.trade_id = ?", [tid])?;
        for t in &tags {
            tx.execute("INSERT INTO trade_tag_map (trade_id, tag_id, auto) VALUES (?, ?, NULL)", [tid, *t])?;
        }
        Ok(Ok(()))
    })
    .await;
    match r {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(r) => r,
    }
}

/// 📝 PUT /rs/trade-notes {trade_id, time_frame, entry_reason?, …} - 이미 있는 메모 고치기만 (api/trade_note.py upsert_note)
///   새 메모 만들기는 Python 이 (만든 시각 기본값이 Python 쪽에만 있음) → 없으면 409
async fn trade_note_update(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(v)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "JSON") };
    let (Some(tid), Some(tf)) = (strict_int(v.get("trade_id")), strict_int(v.get("time_frame"))) else {
        return err(StatusCode::CONFLICT, "모양이 애매해요 - Python 이 저장");
    };
    let mut sets: Vec<(&'static str, rusqlite::types::Value)> = vec![("trade_id", rusqlite::types::Value::Integer(tid)), ("time_frame", rusqlite::types::Value::Integer(tf))];
    for k in ["entry_reason", "exit_reason", "loss_reason", "memo"] {
        match v.get(k) {
            None => {}
            Some(Value::Null) => sets.push((k, rusqlite::types::Value::Null)),
            Some(Value::String(t)) => sets.push((k, rusqlite::types::Value::Text(t.clone()))),
            Some(_) => return err(StatusCode::CONFLICT, "모양이 애매해요 - Python 이 저장"),
        }
    }
    let r = with_db_write(&s, move |tx| {
        let id: Option<i64> = match tx.query_row("SELECT id FROM trade_notes WHERE trade_notes.trade_id = ?", [tid], |r| r.get(0)) {
            Ok(v) => Some(v),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(e) => return Err(e),
        };
        let Some(id) = id else { return Ok(Err((StatusCode::CONFLICT, "새 메모 - Python 이 만듦".to_string()))) };
        let sql = format!("UPDATE trade_notes SET {} WHERE id = ?", sets.iter().map(|(k, _)| format!("{k} = ?")).collect::<Vec<_>>().join(", "));
        let mut args: Vec<rusqlite::types::Value> = sets.into_iter().map(|(_, v)| v).collect();
        args.push(rusqlite::types::Value::Integer(id));
        tx.execute(&sql, rusqlite::params_from_iter(args))?;
        let row = tx.query_row(
            "SELECT id, trade_id, time_frame, entry_reason, exit_reason, loss_reason, memo, created_at, updated_at FROM trade_notes WHERE id = ?",
            [id],
            |r| Ok(json!({
                "id": r.get::<_, i64>(0)?, "trade_id": r.get::<_, Option<i64>>(1)?, "time_frame": r.get::<_, Option<i64>>(2)?,
                "entry_reason": r.get::<_, Option<String>>(3)?, "exit_reason": r.get::<_, Option<String>>(4)?, "loss_reason": r.get::<_, Option<String>>(5)?,
                "memo": r.get::<_, Option<String>>(6)?, "created_at": iso_utc(r.get::<_, Option<String>>(7)?), "updated_at": iso_utc(r.get::<_, Option<String>>(8)?),
            })),
        )?;
        Ok(Ok(row))
    })
    .await;
    match r {
        Ok(v) => Json(v).into_response(),
        Err(r) => r,
    }
}

fn fail(f: writes::Fail) -> Response {
    match f {
        writes::Fail::Python(m) => err(StatusCode::CONFLICT, &m),
        writes::Fail::Same(c, m) => err(StatusCode::from_u16(c).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY), &m),
    }
}

/// 파일 저장은 한 번에 하나씩 (Rust 안에서 겹치지 않게)
static FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// ✏️ PUT /rs/live/prefs {set: {키: 값 | null}}
async fn live_prefs_put(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "JSON") };
    let _g = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match writes::prefs_put(&s.data, &v) {
        Ok(v) => Json(v).into_response(),
        Err(f) => fail(f),
    }
}

/// ✏️ PUT /rs/live/drawings/{group} [{id, t1, p1, t2, p2, ext}]
async fn live_drawings_put(State(s): State<Shared>, Path(group): Path<String>, body: axum::body::Bytes) -> Response {
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "JSON") };
    let _g = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match writes::drawings_put(&s.data, &group, &v) {
        Ok(v) => Json(v).into_response(),
        Err(f) => fail(f),
    }
}

/// ✏️ PUT /rs/notes?book=… {text} → 저장한 뒤 GET /notes 와 같은 답
async fn notes_put(State(s): State<Shared>, q: axum::extract::Query<std::collections::HashMap<String, String>>, body: axum::body::Bytes) -> Response {
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "JSON") };
    {
        let _g = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(f) = writes::notes_put(&s.data, q.get("book").map(|x| x.as_str()), &v) {
            return fail(f);
        }
    }
    notes_get(State(s), q).await
}

/// 🔒 GET /rs/lock/loss-events?account_number&year&month - 일일 손실 한도 기록 (src/misc.rs)
async fn loss_events(State(s): State<Shared>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let g = |k: &str| q.get(k).and_then(|v| v.trim().parse::<i64>().ok());
    let (Some(n), Some(y), Some(m)) = (g("account_number"), g("year"), g("month")) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "account_number · year · month 가 필요해요");
    };
    let id = match account_id(&s, n.to_string()).await {
        Ok(v) => v,
        Err(e) => return e,
    };
    match misc::loss_events(&s.data, id, y, m) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::CONFLICT, &e),
    }
}

/// 📋 GET /rs/trade-notes/sources?kind=o|c&exclude=1,2&limit=20 (src/misc.rs)
async fn note_sources(State(s): State<Shared>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let kind = q.get("kind").map(|k| k.as_str()).filter(|k| *k == "o" || *k == "c").map(|k| k.to_string());
    let limit = match q.get("limit") {
        None => 20,
        Some(v) => match v.trim().parse::<i64>() {
            Ok(x) => x.clamp(1, 50),
            Err(_) => return err(StatusCode::UNPROCESSABLE_ENTITY, "limit 이 숫자가 아니에요"),
        },
    };
    let ex_raw = q.get("exclude").cloned().unwrap_or_default();
    if !ex_raw.is_ascii() {
        return err(StatusCode::CONFLICT, "exclude 모양이 애매해요 - Python 이 답함");
    }
    let ex: Vec<i64> = ex_raw.split(',').map(|x| x.trim()).filter(|x| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit())).filter_map(|x| x.parse().ok()).collect();
    match with_db(&s, move |c| misc::sources(c, kind.as_deref(), &ex, limit)).await {
        Ok(v) => Json(v).into_response(),
        Err(r) => r,
    }
}

/// 📘 GET /rs/notes?book=me|mudda|pro|jikill - services/notes.py info() 와 같음 {text, updated, book}
///   파일이 없거나 (기본 글) · 예전 노트 나누기(_migrate)가 필요하면 409 → Python 이 답함
async fn notes_get(State(s): State<Shared>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let (book, file) = writes::note_file(q.get("book").map(|s| s.as_str()));
    if !s.data.join("notes_jikill.md").exists() && s.data.join("notes.md").exists() {
        return err(StatusCode::CONFLICT, "노트 나누기가 필요할 수 있어요 - Python 이 답함");
    }
    let p = s.data.join(file);
    let (bytes, meta) = match (std::fs::read(&p), std::fs::metadata(&p)) {
        (Ok(b), Ok(m)) => (b, m),
        _ => return err(StatusCode::CONFLICT, "노트 파일이 없어요 - Python 이 기본 글로 답함"),
    };
    let Ok(text) = String::from_utf8(bytes) else { return err(StatusCode::INTERNAL_SERVER_ERROR, "노트 글자를 못 읽음") };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");      // Python 글자 파일 읽기와 같게
    let updated = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| {
        let k = d.as_secs() as i64 + 9 * 3600;
        let (y, m, dd) = lock::civil_from_days(k.div_euclid(86_400));
        let r = k.rem_euclid(86_400);
        format!("{y:04}-{m:02}-{dd:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
    });
    Json(json!({"text": text, "updated": updated, "book": book})).into_response()
}

/// 📦 GET /rs/trade-groups/{group_id} - 묶음의 거래 id (api/trade_group.py get_group)
async fn trade_group(State(s): State<Shared>, Path(gid): Path<String>) -> Response {
    let Ok(gid) = gid.parse::<i64>() else { return err(StatusCode::UNPROCESSABLE_ENTITY, "묶음 번호가 숫자가 아니에요") };
    let r = with_db(&s, move |c| {
        let mut st = c.prepare("SELECT id FROM trades WHERE group_id = ? ORDER BY open_time, id")?;
        let ids = st.query_map([gid], |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    })
    .await;
    match r {
        Ok(ids) => Json(json!({"group_id": gid, "trade_ids": ids})).into_response(),
        Err(r) => r,
    }
}

/// FastAPI bool 과 같게 (true/1/yes/on/t/y · false/0/no/off/f/n)
fn fa_bool(v: Option<&String>) -> Option<bool> {
    match v?.trim().to_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "t" | "y" => Some(true),
        "0" | "false" | "no" | "off" | "f" | "n" => Some(false),
        _ => None,
    }
}

/// 📒 GET /rs/trades/annual?year&is_all&account_number
async fn trades_annual(State(s): State<Shared>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let g = |k: &str| q.get(k).and_then(|v| v.trim().parse::<i64>().ok());
    let (Some(y), Some(all), Some(n)) = (g("year"), fa_bool(q.get("is_all")), g("account_number")) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "year · is_all · account_number 가 필요해요");
    };
    match with_db(&s, move |c| trades::annual(c, y, all, n)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::NOT_FOUND, &e),
        Err(r) => r,
    }
}

/// data/<이름>.json 을 읽어 객체면 그대로 · 없으면 {} (Python 과 같음) · 못 읽으면(깨짐 등) 500 → Python 이 답함
fn read_obj(s: &Shared, name: &str) -> Result<serde_json::Map<String, Value>, Response> {
    match std::fs::read(s.data.join(name)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::Map::new()),
        Err(_) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, "파일을 못 읽음")),
        Ok(b) => match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Ok(serde_json::Map::new()),
            Err(_) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, "파일 모양이 이상함")),
        },
    }
}

/// 📈 GET /rs/live/prefs - 실시간 차트 설정 (data/ui_prefs.json · api/live_router.py prefs_get)
async fn live_prefs(State(s): State<Shared>) -> Response {
    match read_obj(&s, "ui_prefs.json") {
        Ok(m) => Json(Value::Object(m)).into_response(),
        Err(r) => r,
    }
}

/// 📈 GET /rs/live/drawings/{group} - 추세선 (data/drawings.json · api/live_router.py drawings)
async fn live_drawings(State(s): State<Shared>, Path(group): Path<String>) -> Response {
    match read_obj(&s, "drawings.json") {
        Ok(mut m) => Json(m.remove(&group).unwrap_or(json!([]))).into_response(),
        Err(r) => r,
    }
}

/// 📒 GET /rs/trades/balance-before - 모두 저장돼 있을 때만 Rust · 빈 게 있으면 409 → Python 이 채우기 시작
async fn trades_balance(State(s): State<Shared>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let g = |k: &str| q.get(k).and_then(|v| v.trim().parse::<i64>().ok());
    let (Some(y), Some(m), Some(n)) = (g("year"), g("month"), g("account_number")) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "year · month · account_number 가 필요해요");
    };
    match with_db(&s, move |c| trades::balance_before(c, y, m, n)).await {
        Ok(Ok(Some(v))) => Json(v).into_response(),
        Ok(Ok(None)) => err(StatusCode::CONFLICT, "저장 안 된 잔고가 있어요 - Python 이 채움"),
        Ok(Err(e)) => err(StatusCode::NOT_FOUND, &e),
        Err(r) => r,
    }
}

/// 📒 GET /rs/trades?year&month&account_number - 그 달 거래 목록 (src/trades.rs)
async fn trades_list(State(s): State<Shared>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let g = |k: &str| q.get(k).and_then(|v| v.trim().parse::<i64>().ok());
    let (Some(y), Some(m), Some(n)) = (g("year"), g("month"), g("account_number")) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "year · month · account_number 가 필요해요");
    };
    match with_db(&s, move |c| trades::list(c, y, m, n)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::NOT_FOUND, &e),
        Err(r) => r,
    }
}

fn app(state: Shared) -> Router {
    Router::new()
        .route("/rs/health", get(health))
        .route("/rs/backtest", get(backtest_list))
        .route("/rs/backtest/{key}", get(backtest_one))
        .route("/rs/trade-tags", get(trade_tags).put(trade_tags_replace))
        .route("/rs/trade-tags/usage", get(trade_tags_usage))
        .route("/rs/trade-notes", axum::routing::put(trade_note_update))
        .route("/rs/trade-tags/{id}", axum::routing::put(trade_tag_rename))
        .route("/rs/accounts/{number}/positions", get(positions))
        .route("/rs/debug/retrace", axum::routing::post(debug_retrace))
        .route("/rs/lock/state", axum::routing::post(lock_state))
        .route("/rs/trades", get(trades_list))
        .route("/rs/trades/balance-before", get(trades_balance))
        .route("/rs/trades/annual", get(trades_annual))
        .route("/rs/live/prefs", get(live_prefs).put(live_prefs_put))
        .route("/rs/live/drawings/{group}", get(live_drawings).put(live_drawings_put))
        .route("/rs/notes", get(notes_get).put(notes_put))
        .route("/rs/trade-groups/{group_id}", get(trade_group))
        .route("/rs/lock/loss-events", get(loss_events))
        .route("/rs/trade-notes/sources", get(note_sources))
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
    // 5단계: 스스로 도는 일 - ↩️ 1시간봉 되돌림 알림 (--py 가 있을 때만: 알림은 Python 서버로 넘김)
    if let Some(py) = arg("--py") {
        tokio::spawn(retrace::run(retrace::Job::new(data.clone(), http.clone(), py)));
    }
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
        assert_eq!(iso_utc(Some("2026-11-01 01:02:03.5".into())), json!("2026-11-01T01:02:03.500000+00:00"));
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
