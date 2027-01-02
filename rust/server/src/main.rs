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
mod apply;
mod coll;
mod acct;
mod codef;
mod rc;
mod tgu;
mod tgp;
mod tpos;
mod tgrid;
mod misc;
mod report;
mod trades;
mod writes;
mod retrace;
mod fcm;
mod fx;
mod backup;
mod live;
mod tgbtn;
mod tgmt5;
mod tgmore;
mod pyhttp;
mod tgcfg;
mod fval;
mod dbmig;
mod etc;
mod help;
mod margin;
mod equity;
mod syms;
mod bob;
mod sess;
mod ow;
mod withdraw;
mod wallets;
mod front;
mod tshadow;
mod settings;
mod notify;
mod chart;
mod alerts;
mod pyfmt;
mod tg;
mod tgcmd;
mod tgset;
mod sv;
mod views;
mod matouch;
mod weather;
mod ktrbrief;
mod dbl;
mod fc;
mod rg;
mod zn;
mod sig;
mod et;
mod sc;
mod jn;
mod lc;
mod an;
mod gp;
mod lk;
mod en;
mod tn;
mod simu;
mod bars;
mod blog;
mod selflock;
mod tgtag;
mod tgphr;
mod cafe;
mod bankhook;
mod adminport;
mod lsnap;
mod ck;
mod sq;
mod mw;
mod tb;
mod sy;
mod lvl;
mod rr;
mod gd;
mod ad;
mod ev;
mod tgev;
mod tgx;
mod rp;
mod tgguide;
mod tgguidew;
mod cmp;
mod mt5;
mod mt5run;
mod saves;
mod admin;
mod lockx;
mod access;
mod srvinfo;
mod ea;
mod webfiles;
mod rupdate;
mod cond;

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
    if code == StatusCode::CONFLICT && msg.contains("Python") && !msg.contains("(그림)") && nopy() {
        let (c, m) = native_of(msg);
        return (c, Json(json!({ "detail": m }))).into_response();
    }
    (code, Json(json!({ "detail": msg }))).into_response()
}

/// 🦀 Python 없이 켰을 때 'Python 이' 대신 Rust 가 바로 하는 답 (예전 Python 도 이런 경우는 오류 - 입력이 이상함 · 워커 없음 · 설정 모양)
pub(crate) fn native_of(msg: &str) -> (StatusCode, &'static str) {
    let has = |w: &[&str]| w.iter().any(|x| msg.contains(x));
    if has(&["계좌"]) {
        (StatusCode::NOT_FOUND, "계좌를 찾을 수 없어요")
    } else if has(&["워커", "봉을", "MT5"]) {
        (StatusCode::SERVICE_UNAVAILABLE, "MT5 워커가 답하지 않아요 - 잠시 뒤 다시 해 주세요")
    } else if has(&["환율"]) {
        (StatusCode::SERVICE_UNAVAILABLE, "환율을 아직 못 받았어요 - 잠시 뒤 다시 해 주세요")
    } else if has(&["설정", "파일", "저장 실패", "못 읽음"]) {
        (StatusCode::INTERNAL_SERVER_ERROR, "설정 · 저장 파일을 읽거나 쓰지 못했어요")
    } else if has(&["주문 안 함"]) {
        (StatusCode::BAD_REQUEST, "주문 값을 확인해 주세요 (주문은 넣지 않았어요)")
    } else {
        (StatusCode::BAD_REQUEST, "보낸 값을 확인해 주세요 (처리할 수 없는 모양이에요)")
    }
}

/// 🦀 지킴이가 Python 서버 없이 켰나 (data/rust_nopy.on → sv.rs 가 TRADEROS_NOPY=1)
pub fn nopy() -> bool {
    std::env::var("TRADEROS_NOPY").map(|v| v == "1").unwrap_or(false)
}

async fn health(State(s): State<Shared>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "name": "traderos_server",
        "version": env!("TRADEROS_VER"),
        "uptime_s": s.started.elapsed().as_secs(),
        "pid": std::process::id(),
        "jobs": jobs(),
        "nopy": nopy(),
        "nopy_missing": front::MISSING.lock().map(|m| m.iter().cloned().collect::<Vec<_>>()).unwrap_or_default(),
        "tg_handled": tg::HANDLED.load(std::sync::atomic::Ordering::SeqCst),
        "lock_fallbacks": front::FALLBACKS.load(std::sync::atomic::Ordering::SeqCst),
        "lock_direct": lockx::DIRECT.load(std::sync::atomic::Ordering::SeqCst),
        "access": {"same": access::SAME.load(std::sync::atomic::Ordering::SeqCst), "diff": access::DIFF.load(std::sync::atomic::Ordering::SeqCst), "blocked": access::BLOCKED.load(std::sync::atomic::Ordering::SeqCst)},
        "lock_direct_off": lockx::OFF.load(std::sync::atomic::Ordering::SeqCst),
        "notify_sent": notify::SENT.load(std::sync::atomic::Ordering::SeqCst),
        "chart_font": chart::font_ok(),
        "trades_shadow": {"same": tshadow::SAME.load(std::sync::atomic::Ordering::SeqCst), "diff": tshadow::DIFF.load(std::sync::atomic::Ordering::SeqCst), "skip": tshadow::SKIP.load(std::sync::atomic::Ordering::SeqCst), "recorded": tshadow::RECORDED.load(std::sync::atomic::Ordering::SeqCst)},
        // Python 이 이 주소들은 Rust 에게 먼저 넘김 (main.py _RustFirst) - Rust 가 실패하면 Python 이 답함. Rust 쪽 주소는 앞에 /rs
        "routes": ROUTES.iter().chain(WATCH.iter()).chain(ONCE.iter()).collect::<Vec<_>>(),
        // 🧱 주문 주소 - Python 은 Rust 의 답(오류 포함)을 그대로 · Rust 가 409(아무것도 안 함)일 때만 Python 이 (main.py _RustFirst)
        //   그래서 이 주소의 Rust 처리는 워커에 주문을 보내기 전에만 409 를 낼 수 있음
        "once": ONCE,
        "watch": WATCH,
        "shadow": SHADOW,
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
        let mut v = rows.collect::<rusqlite::Result<Vec<Value>>>()?;
        // 근거 정렬 - 종류별 · 시간봉 없는 것 먼저 · 짧은 시간봉부터 · 이름순
        v.sort_by_cached_key(|g| (g["type"].as_str().unwrap_or("").to_string(), crate::tgtag::tag_key(g["name"].as_str().unwrap_or("")), g["id"].as_i64().unwrap_or(0)));
        Ok(v)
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
    front::remember_cfg(&cfg, &hl);   // 🚪 Python 이 다시 켜지는 동안 EA 잠금 확인에 쓸 설정
    lockx::check_cfg(&s.data, &cfg, &hl);   // 🔒 Rust 가 EA 잠금 확인을 직접 할 때 - 설정이 Python 과 같은지
    match with_db(&s, move |c| Ok(lock::state(&lock::Sqlite(c), aid, now, &cfg, &hl))).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::INTERNAL_SERVER_ERROR, &e),
        Err(r) => r,
    }
}

/// 🖼 차트 그림 (src/chart.rs) - Python 모듈이 재료를 주면 PNG · 못 그리면 409 (Python 이 matplotlib 으로)
async fn chart_route(State(s): State<Shared>, Path(kind): Path<String>, Json(v): Json<Value>) -> Response {
    if s.data.join("rust_chart.off").exists() {
        return err(StatusCode::CONFLICT, "꺼짐");
    }
    let r = tokio::task::spawn_blocking(move || match kind.as_str() {
        "oneway" => chart::oneway_png(&v),
        "double" => chart::double_png(v["label"].as_str().unwrap_or(""), v["tf"].as_str().unwrap_or(""), &v["ev"], &v["cs"]),
        "compound" => chart::compound_png(&v),
        "spec" => chart::spec_png(&v),
        _ => None,
    }).await.ok().flatten();
    match r {
        Some(b) => ([(axum::http::header::CONTENT_TYPE, "image/png")], b).into_response(),
        None => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// ⚙️ 설정 저장 (src/settings.rs) - {patch, expect?: Python 이 계산한 결과(저장 전 전체) 또는 {"error": 말}, dry?}
///   같으면 Rust 가 저장 → {"ok": true, "settings": …} · 확인 규칙에 걸리면 400 {"detail"} · 애매하면 409 {"fallback"} · Python 과 다르면 409 {"diff", "rust"}
async fn settings_update(State(s): State<Shared>, Json(v): Json<Value>) -> Response {
    let data = s.data.clone();
    let r = tokio::task::spawn_blocking(move || {
        let patch = v.get("patch").cloned().unwrap_or(Value::Null);
        let dry = v.get("dry").and_then(|x| x.as_bool()).unwrap_or(false);
        let exp = v.get("expect");
        let exp_err = exp.and_then(|e| e.get("error")).and_then(|x| x.as_str()).map(|x| x.to_string());
        let exp_val = exp.filter(|_| exp_err.is_none());
        match settings::update(&data, &patch, dry, exp_val) {
            Ok(st) => if exp_err.is_some() { Err((StatusCode::CONFLICT, json!({"diff": "Python=확인 실패 · Rust=통과"}))) } else { Ok(json!({"ok": true, "settings": st})) },
            Err(settings::E::Bad(m)) => match exp_err {
                Some(pe) if pe != m => Err((StatusCode::CONFLICT, json!({"diff": "확인 실패 말이 다름", "rust": m}))),
                None if exp.is_some() => Err((StatusCode::CONFLICT, json!({"diff": "Python=통과 · Rust=확인 실패", "rust": m}))),
                _ => Err((StatusCode::BAD_REQUEST, json!({"detail": m}))),
            },
            Err(settings::E::Unsure(m)) => Err((StatusCode::CONFLICT, json!({"fallback": m}))),
            Err(settings::E::Diff(rv)) => Err((StatusCode::CONFLICT, json!({"diff": "결과가 다름", "rust": rv}))),
        }
    }).await;
    match r {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err((c, v))) => (c, Json(v)).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"fallback": "작업 실패"}))).into_response(),
    }
}

/// 브로커 오프셋 (초) - 미국 서머타임 3시간 · 아니면 2시간
pub(crate) fn lock_broker_off_s(utc_s: i64) -> i64 {
    lock::broker_off(utc_s * 1_000_000) / 1_000_000
}

/// 스스로 하고 있는 일 - Python 은 이 목록에 있는 일을 쉼 (되돌림 알림 · 봇 메시지 받기)
fn jobs() -> Vec<&'static str> {
    let mut j = vec![];
    if retrace::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("retrace");
    }
    if tg::healthy() {
        j.push("telegram_poll");
    }
    if fx::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("fx");
    }
    if backup::claimed() {
        j.push("backup");
    }
    if equity::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("equity");
    }
    if bob::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("bob");
    }
    if ow::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("oneway");
    }
    if withdraw::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("withdraw");
    }
    if wallets::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("wallets");
    }
    if matouch::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("ma_touch");
    }
    if weather::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("weather");
    }
    if ktrbrief::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("ktr_brief");
    }
    if fc::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("forecast");
    }
    if rg::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("regime");
    }
    if zn::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) && chart::font_ok() {
        j.push("zones");
    }
    if et::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("edge_table");
    }
    if sc::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("scenario");
    }
    if jn::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) && chart::font_ok() {
        j.push("journal");
    }
    if mw::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("market_watch");
    }
    if tb::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("trade_balance");
    }
    if sy::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("syminfo");
    }
    if lvl::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("live");
    }
    if rr::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("reason_remind");
    }
    if gd::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("guidelines");
    }
    if ad::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("addon");
    }
    if ev::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("economic");
    }
    if dbl::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) && chart::font_ok() {
        j.push("double_pattern");
    }
    if notify::URGENT_RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst) {
        j.push("urgent");
    }
    j
}

/// 정문이 Rust 에게 바로 넘길 주소인가 - Some(주문 주소?) · None = Python 에게 (main.py _RustFirst route_for · once_for)
pub(crate) fn route_kind(method: &str, path: &str) -> Option<bool> {
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    let hit = |list: &[&str]| list.iter().any(|r| {
        let Some((m, p)) = r.split_once(' ') else { return false };
        let ps: Vec<&str> = p.trim_matches('/').split('/').collect();
        m == method && ps.len() == segs.len() && ps.iter().zip(&segs).all(|(a, b)| a == b || (a.starts_with('{') && a.ends_with('}') && !b.is_empty()))
    });
    if hit(&ONCE) {
        return Some(true);
    }
    if hit(&ROUTES) || hit(&WATCH) {
        return Some(false);
    }
    None
}

/// Rust 가 먼저 받는 주소 (원래 Python 주소 · 같은 답) - 더 옮길 때마다 여기 더함
/// 🧱 주문 주소 (주문을 넣는 것) - Rust 가 받으면 끝까지 Rust · 실패해도 Python 이 다시 하지 않음
const ONCE: [&str; 9] = ["POST /lock/confirm", "POST /lock/manual-lock", "POST /mt5/{account_id}/positions/{ticket}/close",
                          "POST /accounts/{account_number}/positions/set-sl", "POST /accounts/{account_number}/positions/set-tp",
                          "POST /accounts/{account_number}/grid/execute", "POST /accounts/{account_number}/grid/close",
                          "POST /live/{account_number}/close", "POST /live/{account_number}/market"];

const ROUTES: [&str; 146] = [
    "POST /accounts",
    "GET /admin/api/ping",
    "PATCH /accounts/{account_number}/mt5", "PATCH /accounts/{account_number}/default",
    "GET /trades/collect", "GET /mt5/positions/all",
    "POST /accounts/{account_number}/simulate-trades",
    "POST /market/sessions",
    "GET /trade-lock/phrases/random", "POST /trade-lock/phrases", "DELETE /trade-lock/phrases/{phrase_id}",
    "POST /hook/tv",
    "PUT /live/regime/cfg", "PUT /live/regime/manual",
    "GET /admin/api/wallets", "POST /admin/api/wallets/bank",
    "POST /admin/api/telegram/test", "GET /admin/api/telegram/updates", "GET /admin/api/update/downloads", "POST /admin/api/update/apply", "GET /admin/api/accounts/{id}/unlock-phrase",
    "POST /hook/bank",
    "GET /journal/post/analysis",
    "GET /journal/post",
    "POST /notes/img", "POST /trade-images/images",
    "PUT /live/forecast/mine",
    "PUT /live/forecast/cfg",
    "PATCH /accounts/{account_number}/label",
    "POST /trade-notes/copy", "POST /trade-tags",
    "POST /donations", "PUT /donations/{did}", "DELETE /donations/{did}", "DELETE /trade-images/{image_id}",
    "PUT /fx", "PUT /accounts/{account_number}/grid/ma120",
    "GET /zones/source", "PUT /zones/source", "GET /admin/api/zones/source", "PUT /admin/api/zones/source",
    "GET /signals/stats", "POST /signals/backfill", "GET /signals/bad", "PUT /signals/bad",
    "PUT /backtest/{key}/tags",
    "GET /admin/api/events",
    "PATCH /admin/api/phrases/{id}", "POST /admin/api/phrases", "POST /admin/api/phrases/to-guidelines", "POST /admin/api/phrases/defaults", "DELETE /admin/api/phrases/{id}", "POST /admin/api/accounts", "PATCH /admin/api/accounts/{id}", "DELETE /admin/api/accounts/{id}", "POST /admin/api/accounts/{id}/restart-mt5", "POST /admin/api/accounts/{id}/unlock", "POST /admin/api/accounts/{id}/loss-limit-release", "POST /admin/api/accounts/{id}/loss-limit-reset", "GET /admin/api/telegram/chats", "PUT /admin/api/wallets", "GET /symbols", "GET /debug-check", "GET /events/week", "GET /admin/api/accounts", "GET /admin/api/status", "GET /admin/api/update", "GET /admin/api/update/source", "PUT /admin/api/update/source",
    "PUT /admin/api/settings", "PUT /admin/api/no-avg", "PUT /admin/api/guidelines", "POST /admin/api/guidelines/to-phrases", "POST /admin/api/guidelines/test", "PUT /admin/api/alerts", "POST /admin/api/alerts/test", "GET /admin/api/access", "PUT /admin/api/access", "GET /admin/api/admin-remote", "PUT /admin/api/admin-remote",
    "GET /admin/api/settings", "GET /admin/api/settings/defaults", "GET /admin/api/guidelines", "GET /admin/api/phrases/defaults", "GET /admin/api/no-avg", "GET /admin/api/alerts",
    "GET /admin/api/logs", "GET /admin/api/logs/{name}", "GET /admin/api/brokers", "GET /admin/api/phrases",
    "GET /accounts/{account_number}/grid/detail",
    "POST /accounts/{account_number}/grid/plan",
    "POST /analysis/{account_number}/excursions",
    "GET /analysis/{account_number}",
    "GET /journal/chart/{key}",
    "GET /live/{account_number}/boxes",
    "GET /live/{account_number}/scenario",
    "GET /live/{account_number}/edge",
    "GET /accounts/{account_number}/simulate",
    "GET /live/{account_number}/at",
    "GET /live/{account_number}",
    "GET /accounts/{account_number}/grid/ktr-table",
    "GET /accounts/{account_number}/liquidation",
    "GET /accounts/{account_number}/risk-summary",
    "GET /accounts/{account_number}/grid/ktr", "GET /accounts/{account_number}/grid/ma120",
    "GET /journal/png/{key}", "GET /journal/note/{key}",
    "GET /journal",
    "GET /live/regime",
    "GET /live/retrace",
    "GET /journal/rank", "GET /journal/periods",
    "GET /live/{account_number}/check",
    "GET /backtest", "GET /backtest/{key}", "GET /trade-tags", "GET /trade-tags/usage",
    "GET /accounts/{number}/positions", "PUT /trade-tags/{id}",
    "GET /trades", "GET /trades/balance-before", "GET /trades/annual",
    "GET /live/prefs", "GET /live/drawings/{group}",
    "GET /notes", "GET /trade-groups/{group_id}",
    "GET /lock/loss-events", "GET /trade-notes/sources",
    "PUT /live/prefs", "PUT /live/drawings/{group}", "PUT /notes",
    "PUT /trade-tags", "PUT /trade-notes",
    // MT5 워커에게 그대로 묻는 것 (값이 계속 바뀌어 그림자로 맞춰 볼 수 없음 - 그대로 전달만)
    "GET /accounts/{account_number}/grid/list", "GET /rates",
    // 파일 · 워커 그대로
    "GET /notes/img/{name}", "GET /accounts/lots", "GET /mt5/{account_id}/positions", "GET /fx",
    // 근거 붙이기 · 빼기 · 지우기 (DB 만)
    "POST /trade-tags/apply", "DELETE /trade-tags/{tag_id}",
    "POST /trade-groups", "POST /trade-groups/remove", "POST /trade-groups/loss-aversion", "DELETE /trade-groups/{group_id}",
];

/// JSON 정수만 (Python pydantic 은 "5" · 5.0 도 받지만 그런 건 Python 에게)
fn strict_int(v: Option<&Value>) -> Option<i64> {
    v.and_then(|x| if x.is_i64() { x.as_i64() } else { None })
}

fn id_list(v: Option<&Value>) -> Option<Vec<i64>> {
    match v {
        None | Some(Value::Null) => Some(vec![]),
        Some(Value::Array(a)) => a.iter().map(|x| strict_int(Some(x))).collect(),
        _ => None,
    }
}

fn in_list(ids: &[i64]) -> String {
    if ids.is_empty() { "(NULL)".into() } else { format!("({})", ids.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")) }
}

/// 🏷 POST /rs/trade-tags/apply {trade_ids, tag_ids, remove_ids} - 여러 거래에 근거 더하기 · 빼기 (api/trade_tag.py apply_tags)
async fn trade_tags_apply(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(v)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let (Some(tr), Some(tg), Some(rm)) = (id_list(v.get("trade_ids")), id_list(v.get("tag_ids")), id_list(v.get("remove_ids"))) else {
        return err(StatusCode::CONFLICT, "모양이 애매해요 - Python 이 저장");
    };
    let r = with_db_write(&s, move |tx| {
        if !rm.is_empty() {
            tx.execute(&format!("DELETE FROM trade_tag_map WHERE trade_id IN {} AND tag_id IN {}", in_list(&tr), in_list(&rm)), [])?;
        }
        let have: std::collections::HashSet<(i64, i64)> = {
            let mut q = tx.prepare(&format!("SELECT trade_id, tag_id FROM trade_tag_map WHERE trade_id IN {} AND tag_id IN {}", in_list(&tr), in_list(&tg)))?;
            let v = q.query_map([], |r| Ok((r.get::<_, Option<i64>>(0)?.unwrap_or(-1), r.get::<_, Option<i64>>(1)?.unwrap_or(-1))))?.collect::<rusqlite::Result<_>>()?;
            v
        };
        if !have.is_empty() {
            tx.execute(&format!("UPDATE trade_tag_map SET auto = NULL WHERE trade_id IN {} AND tag_id IN {}", in_list(&tr), in_list(&tg)), [])?;
        }
        let mut added = 0;
        for t in &tr {
            for g in &tg {
                if !have.contains(&(*t, *g)) {
                    tx.execute("INSERT INTO trade_tag_map (trade_id, tag_id, auto) VALUES (?, ?, NULL)", [*t, *g])?;
                    added += 1;
                }
            }
        }
        Ok(Ok(json!({"ok": true, "added": added, "removed": !rm.is_empty()})))
    })
    .await;
    match r {
        Ok(v) => Json(v).into_response(),
        Err(r) => r,
    }
}

fn group_ids_of(tx: &rusqlite::Transaction, ids: &[i64]) -> rusqlite::Result<Vec<i64>> {
    let mut q = tx.prepare(&format!("SELECT group_id FROM trades WHERE id IN {}", in_list(ids)))?;
    let v = q.query_map([], |r| r.get::<_, Option<i64>>(0))?.collect::<rusqlite::Result<Vec<Option<i64>>>>()?;
    Ok(v.into_iter().flatten().filter(|g| *g != 0).collect())
}

/// api/trade_group.group_members - 거래들 + 그 묶음의 다른 거래
fn group_members(tx: &rusqlite::Transaction, ids: &[i64]) -> rusqlite::Result<Vec<i64>> {
    let gids = group_ids_of(tx, ids)?;
    if gids.is_empty() {
        return Ok(ids.to_vec());
    }
    let mut q = tx.prepare(&format!("SELECT id FROM trades WHERE group_id IN {}", in_list(&gids)))?;
    let more: Vec<i64> = q.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let all: std::collections::BTreeSet<i64> = ids.iter().copied().chain(more).collect();
    Ok(all.into_iter().collect())
}

/// 📦 POST /rs/trade-groups {trade_ids} - 묶기 (api/trade_group.make_group)
async fn group_make(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(v)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(raw) = id_list(v.get("trade_ids")) else { return err(StatusCode::CONFLICT, "Python 이") };
    let ids: Vec<i64> = raw.into_iter().collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if ids.len() < 2 {
        return err(StatusCode::BAD_REQUEST, "2건 이상 골라야 묶을 수 있습니다.");
    }
    let r = with_db_write(&s, move |tx| {
        let members = group_members(tx, &ids)?;
        let gid = *members.iter().min().unwrap_or(&0);
        let old: std::collections::BTreeSet<i64> = group_ids_of(tx, &members)?.into_iter().collect();
        tx.execute(&format!("UPDATE trades SET group_id = ? WHERE id IN {}", in_list(&members)), [gid])?;
        Ok(Ok(json!({"ok": true, "group_id": gid, "trade_ids": members, "merged": old.iter().filter(|g| **g != gid).count()})))
    }).await;
    match r { Ok(v) => Json(v).into_response(), Err(r) => r }
}

/// 📦 POST /rs/trade-groups/remove {trade_ids} - 묶음에서 빼기 (1건만 남은 묶음은 풂)
async fn group_remove(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(v)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(ids) = id_list(v.get("trade_ids")) else { return err(StatusCode::CONFLICT, "Python 이") };
    let r = with_db_write(&s, move |tx| {
        let gids: std::collections::BTreeSet<i64> = group_ids_of(tx, &ids)?.into_iter().collect();
        tx.execute(&format!("UPDATE trades SET group_id = NULL WHERE id IN {}", in_list(&ids)), [])?;
        for g in gids {
            let n: i64 = tx.query_row("SELECT COUNT(*) FROM trades WHERE group_id = ?", [g], |r| r.get(0))?;
            if n < 2 {
                tx.execute("UPDATE trades SET group_id = NULL WHERE group_id = ?", [g])?;
            }
        }
        Ok(Ok(json!({"ok": true})))
    }).await;
    match r { Ok(v) => Json(v).into_response(), Err(r) => r }
}

/// 🧠 POST /rs/trade-groups/loss-aversion {trade_ids, value} - yes · no · null (묶음이면 묶음 전체)
async fn group_loss_aversion(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(v)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let val: Option<String> = match v.get("value") {
        None | Some(Value::Null) => None,
        Some(Value::String(x)) if x == "yes" || x == "no" => Some(x.clone()),
        _ => return err(StatusCode::BAD_REQUEST, "value 는 yes · no · null 중 하나"),
    };
    let Some(raw) = id_list(v.get("trade_ids")) else { return err(StatusCode::CONFLICT, "Python 이") };
    let r = with_db_write(&s, move |tx| {
        let ids = group_members(tx, &raw)?;
        if ids.is_empty() {
            return Ok(Err((StatusCode::BAD_REQUEST, "거래를 고르세요".to_string())));
        }
        tx.execute(&format!("UPDATE trades SET loss_aversion = ? WHERE id IN {}", in_list(&ids)), [val])?;
        Ok(Ok(json!({"ok": true, "trades": ids.len()})))
    }).await;
    match r { Ok(v) => Json(v).into_response(), Err(r) => r }
}

/// 📦 DELETE /rs/trade-groups/{group_id} - 묶음 풀기
async fn group_delete(State(s): State<Shared>, Path(gid): Path<i64>) -> Response {
    let r = with_db_write(&s, move |tx| {
        let n = tx.execute("UPDATE trades SET group_id = NULL WHERE group_id = ?", [gid])?;
        Ok(Ok(json!({"ok": true, "trades": n})))
    }).await;
    match r { Ok(v) => Json(v).into_response(), Err(r) => r }
}

/// 🗑 DELETE /rs/trade-tags/{id}?merge_into= - 근거 지우기 (붙은 거래는 merge_into 로 옮김 · api/trade_tag.py remove_tag)
async fn trade_tag_delete(State(s): State<Shared>, Path(id): Path<i64>, axum::extract::Query(q): Q) -> Response {
    let merge: Option<i64> = match q.get("merge_into") {
        None => None,
        Some(x) => match x.trim().parse::<i64>() { Ok(v) => Some(v), Err(_) => return err(StatusCode::CONFLICT, "Python 이") },
    };
    let r = with_db_write(&s, move |tx| {
        let tids: Vec<i64> = {
            let mut q = tx.prepare("SELECT trade_id FROM trade_tag_map WHERE tag_id = ?")?;
            let v = q.query_map([id], |r| r.get::<_, Option<i64>>(0))?.collect::<rusqlite::Result<Vec<Option<i64>>>>()?;
            if v.iter().any(|x| x.is_none()) {
                return Ok(Err((StatusCode::CONFLICT, "Python 이".to_string())));
            }
            v.into_iter().flatten().collect()
        };
        let uniq: std::collections::BTreeSet<i64> = tids.iter().copied().collect();
        if let Some(m) = merge.filter(|m| *m != 0 && *m != id) {
            let exists: bool = tx.query_row("SELECT COUNT(*) FROM trade_tags WHERE id = ?", [m], |r| r.get::<_, i64>(0))? > 0;
            if !exists {
                return Ok(Err((StatusCode::CONFLICT, "Python 이".to_string())));   // 404 는 Python 이 같은 말로
            }
            let have: std::collections::HashSet<i64> = {
                let mut q = tx.prepare(&format!("SELECT trade_id FROM trade_tag_map WHERE tag_id = ? AND trade_id IN {}", in_list(&tids)))?;
                let v = q.query_map([m], |r| r.get::<_, Option<i64>>(0))?.collect::<rusqlite::Result<Vec<Option<i64>>>>()?;
                v.into_iter().flatten().collect()
            };
            for t in &uniq {
                if !have.contains(t) {
                    tx.execute("INSERT INTO trade_tag_map (trade_id, tag_id, auto) VALUES (?, ?, NULL)", [*t, m])?;
                }
            }
        }
        tx.execute("DELETE FROM trade_tag_map WHERE tag_id = ?", [id])?;
        tx.execute("DELETE FROM trade_tags WHERE id = ?", [id])?;
        Ok(Ok(json!({"ok": true, "trades": uniq.len(), "merged": merge.map(|m| m != 0).unwrap_or(false)})))
    })
    .await;
    match r {
        Ok(v) => Json(v).into_response(),
        Err(r) => r,
    }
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
///   없으면 새로 만듦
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
        let id = match id {
            Some(id) => {
                let sql = format!("UPDATE trade_notes SET {} WHERE id = ?", sets.iter().map(|(k, _)| format!("{k} = ?")).collect::<Vec<_>>().join(", "));
                let mut args: Vec<rusqlite::types::Value> = sets.into_iter().map(|(_, v)| v).collect();
                args.push(rusqlite::types::Value::Integer(id));
                tx.execute(&sql, rusqlite::params_from_iter(args))?;
                id
            }
            None => {
                // 새 메모 (TradeNote(**model_dump()) - 안 보낸 칸은 비움 · 만든 시각 = 지금)
                let get = |k: &str| sets.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone()).unwrap_or(rusqlite::types::Value::Null);
                let now = tgtag::db_now();
                tx.execute(
                    "INSERT INTO trade_notes (trade_id, time_frame, entry_reason, exit_reason, loss_reason, memo, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    rusqlite::params![get("trade_id"), get("time_frame"), get("entry_reason"), get("exit_reason"), get("loss_reason"), get("memo"), now, now],
                )?;
                tx.last_insert_rowid()
            }
        };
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
/// 🖼 노트 사진 (api/notes_router.get_img) - data/notes_img/<이름>
async fn notes_img(State(s): State<Shared>, Path(name): Path<String>) -> Response {
    let ok = !name.is_empty() && name.len() <= 80 && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) && !name.contains("..");
    let p = s.data.join("notes_img").join(&name);
    if !ok || !p.is_file() {
        return err(StatusCode::NOT_FOUND, "사진이 없어요");
    }
    let ct = match name.rsplit('.').next().map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => return err(StatusCode::CONFLICT, "Python 이"),
    };
    match tokio::fs::read(&p).await {
        Ok(b) => ([(axum::http::header::CONTENT_TYPE, ct), (axum::http::header::CACHE_CONTROL, "private, max-age=86400")], b).into_response(),
        Err(_) => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 📏 가격 사이 랏 (api/account_router.get_lots) - 워커 /lots 의 total_lots
async fn accounts_lots(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let Some(n) = q.get("account_number").and_then(|v| v.trim().parse::<i64>().ok()) else { return err(StatusCode::CONFLICT, "Python 이") };
    let f = |k: &str| -> Option<String> {
        match q.get(k) {
            None => Some("0.0".into()),
            Some(v) => v.trim().parse::<f64>().ok().filter(|x| x.is_finite()).map(backup::py_float),
        }
    };
    let (Some(a), Some(b)) = (f("start_price"), f("end_price")) else { return err(StatusCode::CONFLICT, "Python 이") };
    let sym = q.get("symbol").cloned().unwrap_or_else(|| "XAUUSD+".into());
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이") };
    match worker_get(&s, id, "/lots", &[("symbol", sym.as_str()), ("start_price", a.as_str()), ("end_price", b.as_str())]).await {
        Ok(v) => match v.get("total_lots") {
            Some(t) => Json(t.clone()).into_response(),
            None => err(StatusCode::CONFLICT, "워커 - Python 이"),
        },
        Err(_) => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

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

/// 📘 GET /rs/notes?book=me|… - {text, updated, book, books} · books = 웹 노트 버튼 [{key, icon, name}] (src/tgcmd.rs books)
async fn notes_get(State(s): State<Shared>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let (book, file) = writes::note_file(&s.data, q.get("book").map(|s| s.as_str()));
    let books: Vec<Value> = tgcmd::books(&s.data).iter().map(|b| json!({"key": b.key, "icon": b.icon, "name": b.name})).collect();
    let p = s.data.join(file);
    let (bytes, meta) = match (std::fs::read(&p), std::fs::metadata(&p)) {
        (Ok(b), Ok(m)) => (b, m),
        _ => return Json(json!({"text": tgcmd::note_default(&s.data, &book), "updated": Value::Null, "book": book, "books": books})).into_response(),
    };
    let Ok(text) = String::from_utf8(bytes) else { return err(StatusCode::INTERNAL_SERVER_ERROR, "노트 글자를 못 읽음") };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");      // Python 글자 파일 읽기와 같게
    let updated = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| {
        let k = d.as_secs() as i64 + 9 * 3600;
        let (y, m, dd) = lock::civil_from_days(k.div_euclid(86_400));
        let r = k.rem_euclid(86_400);
        format!("{y:04}-{m:02}-{dd:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
    });
    Json(json!({"text": text, "updated": updated, "book": book, "books": books})).into_response()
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

/// 🌒 그림자 - Python 이 답하고, 같은 요청을 Rust 도 받아 두 답이 같은지만 맞춰 봄 (main.py _RustFirst · 다르면 logs/rust_shadow_routes.log)
///   며칠 동안 다름 0 이면 ROUTES 로 옮김
const SHADOW: [&str; 0] = [];

/// 그림자에서 0 차이로 넘어온 주소 (v0.18.248) - Rust 가 먼저 답하고, Python 이 30초에 한 번 뒤에서 같은 답을 내 맞춰 봄
///   다르면(다시 물어도 다르면) 그 주소만 Python 으로 돌아감 + 텔레그램 알림 (services/rust_server.py watch_check)
const WATCH: [&str; 16] = [
    "GET /accounts/{account_number}/withdraw-rule", "GET /accounts", "GET /accounts/{account_number}/equity-drawdown",
    "GET /trades/{trade_id}", "GET /accounts/default", "GET /backtest/{key}/tags",
    "GET /trade-lock/phrases", "GET /guide", "GET /guide/{name}", "GET /donations",
    "GET /accounts/balance", "GET /accounts/balances",
    "GET /accounts/{account_number}/monthly-report", "GET /accounts/{account_number}/annual-report",
    "GET /live/forecast", "GET /market/sessions",
];

/// 📅 리포트 - 워커 4번 물어 계산 · 워커가 없으면(503) 409 → Python 이 (보관본 · 거래 기록)
async fn report_common(s: &Shared, n: &str, start: String, end: String, key: String, head: Value) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::UNPROCESSABLE_ENTITY, "계좌번호") };
    let id = match account_id(s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    let starting = match worker_get(s, id, "/balance-at", &[("before_time", start.as_str())]).await {
        Ok(v) => v,
        Err(e) if e.status() == StatusCode::SERVICE_UNAVAILABLE => return report_offline(s, id, &start, &end, &key, head).await,
        Err(e) => return e,
    };
    let ending = match worker_get(s, id, "/balance-at", &[("before_time", end.as_str())]).await { Ok(v) => v, Err(e) => return e };
    let range = [("start_time", start.as_str()), ("end_time", end.as_str())];
    let balances = match worker_get(s, id, "/balances", &range).await { Ok(v) => v, Err(e) => return e };
    let pnl = match worker_get(s, id, "/pnl-commission", &range).await { Ok(v) => v, Err(e) => return e };
    match report::build(&starting, &ending, &balances, &pnl) {
        Ok(data) => {
            report::save_cache(&s.data, id, &key, &data);
            let mut out = head;
            for (k, v) in data.as_object().unwrap() {
                out[k] = v.clone();
            }
            out["source"] = json!("mt5");
            Json(out).into_response()
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

/// 🏦 POST /rs/accounts {account_number, password, broker_id} - 예전 계좌 만들기 (account_router.create_account)
async fn account_create(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "JSON 모양이 아니에요") };
    let n = match b.get("account_number") { Some(Value::String(t)) => t.clone(), _ => return err(StatusCode::UNPROCESSABLE_ENTITY, "account_number 가 필요해요") };
    let Some(Value::String(pw)) = b.get("password") else { return err(StatusCode::UNPROCESSABLE_ENTITY, "password 가 필요해요") };
    let bid = match b.get("broker_id") {
        Some(Value::Number(x)) if x.is_i64() => x.as_i64().unwrap(),
        Some(Value::String(t)) if t.trim().parse::<i64>().is_ok() => t.trim().parse::<i64>().unwrap(),
        _ => return err(StatusCode::UNPROCESSABLE_ENTITY, "broker_id 는 숫자여야 해요"),
    };
    let Some(enc) = crate::wallets::fernet_encrypt(&s.data, pw) else { return err(StatusCode::INTERNAL_SERVER_ERROR, "비밀번호를 암호화하지 못했어요") };
    let r = with_db_write(&s, move |tx| {
        match tx.execute("INSERT INTO accounts (account_number, password_encrypted, broker_id, lock_enabled, is_default, archived) VALUES (?, ?, ?, 0, 0, 0)",
                         rusqlite::params![n, enc, bid]) {
            Ok(_) => Ok(Ok(())),
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => Ok(Err((StatusCode::BAD_REQUEST, "같은 계좌번호가 이미 있어요".to_string()))),
            Err(e) => Err(e),
        }
    })
    .await;
    match r {
        Ok(()) => Json(json!({"message": "account created"})).into_response(),
        Err(r) => r,
    }
}

/// 📅 워커가 없을 때 (account_router._report 503) - 보관본(report_cache) → 없으면 거래 기록의 손익 · 수수료 합
async fn report_offline(s: &Shared, id: i64, start: &str, end: &str, key: &str, head: Value) -> Response {
    let p = s.data.join("report_cache").join(id.to_string()).join(format!("{key}.json"));
    let cached = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let mut out = head;
    if let Some(Value::Object(m)) = cached.filter(|v| crate::pyfmt::truthy(Some(v))) {
        for (k, v) in m {
            out[k.as_str()] = v;
        }
        out["source"] = json!("cache");
        return Json(out).into_response();
    }
    // KST 시각 → DB 저장 모양 (UTC · 시간대 없이)
    let to_db = |iso: &str| -> String {
        // "YYYY-MM-01T00:00:00+09:00" → 하루 전 15:00 UTC
        let (y, m): (i64, i64) = (iso[0..4].parse().unwrap_or(1970), iso[5..7].parse().unwrap_or(1));
        let days = crate::lock::days_from_civil(y, m, 1) - 1;
        let (yy, mm, dd) = crate::lock::civil_from_days(days);
        format!("{yy:04}-{mm:02}-{dd:02} 15:00:00.000000")
    };
    let (a, b) = (to_db(start), to_db(end));
    let r = with_db(s, move |c| {
        let mut st = c.prepare("SELECT profit, commission FROM trades WHERE account_id = ? AND close_time IS NOT NULL AND close_time >= ? AND close_time < ?")?;
        let v = st.query_map(rusqlite::params![id, a, b], |r| Ok((r.get::<_, Option<f64>>(0)?, r.get::<_, Option<f64>>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    })
    .await;
    let rows = match r { Ok(v) => v, Err(e) => return e };
    // Python sum(x or 0) - 다 비었으면 int 0
    let sum = |f: &dyn Fn(&(Option<f64>, Option<f64>)) -> Option<f64>| -> Value {
        let xs: Vec<f64> = rows.iter().filter_map(|r| f(r).filter(|x| *x != 0.0)).collect();
        if xs.is_empty() { json!(0) } else { json!(xs.iter().fold(0.0, |a, b| a + b)) }
    };
    for (k, v) in [("starting_balance", json!(0)), ("ending_balance", Value::Null), ("deposit_total", json!(0)), ("withdrawal_total", json!(0)),
                   ("pnl", sum(&|r| r.0)), ("commission", sum(&|r| r.1)), ("deposits", json!([])), ("withdrawals", json!([])), ("source", json!("trades"))] {
        out[k] = v;
    }
    Json(out).into_response()
}

/// 📅 GET /rs/accounts/{n}/monthly-report?year&month
async fn monthly_report(State(s): State<Shared>, Path(n): Path<String>, axum::extract::Query(q): Q) -> Response {
    let Some((y, m)) = year_month(&q) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "year · month") };
    let (ny, nm) = next_month(y, m);
    report_common(&s, &n, kst_month_iso(y, m), kst_month_iso(ny, nm), format!("{y}-{m:02}"), json!({"year": y, "month": m})).await
}

/// 📅 GET /rs/accounts/{n}/annual-report?year
async fn annual_report(State(s): State<Shared>, Path(n): Path<String>, axum::extract::Query(q): Q) -> Response {
    let Some((y, _)) = year_month(&q) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "year") };
    report_common(&s, &n, kst_month_iso(y, 1), kst_month_iso(y + 1, 1), format!("{y}"), json!({"year": y})).await
}

/// 기본 계좌 id (is_default 하나) - /rates 에 계좌가 없을 때
async fn default_account_id(s: &Shared) -> Result<i64, Response> {
    let ids = with_db(s, |c| {
        let mut st = c.prepare("SELECT id FROM accounts WHERE is_default = 1")?;
        let v = st.query_map([], |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    })
    .await?;
    if ids.len() == 1 { Ok(ids[0]) } else { Err(err(StatusCode::CONFLICT, "기본 계좌가 없거나 여러 개")) }
}

/// 그 달 1일 00:00 한국 시간 "2026-01-01T00:00:00+09:00" (Python datetime(…, tzinfo=KST).isoformat())
fn kst_month_iso(year: i64, month: i64) -> String {
    format!("{year:04}-{month:02}-01T00:00:00+09:00")
}

fn next_month(year: i64, month: i64) -> (i64, i64) {
    if month == 12 { (year + 1, 1) } else { (year, month + 1) }
}

type Q = axum::extract::Query<std::collections::HashMap<String, String>>;

fn year_month(q: &std::collections::HashMap<String, String>) -> Option<(i64, i64)> {
    let g = |k: &str, d: i64| match q.get(k) { None => Some(d), Some(v) => v.trim().parse::<i64>().ok() };
    let (y, m) = (g("year", 2026)?, g("month", 1)?);
    if (1..=12).contains(&m) && (1..=9998).contains(&y) { Some((y, m)) } else { None }
}

/// 💰 GET /rs/accounts/balance?account_number&year&month - 그 달이 끝나기 직전 잔고 (워커 /balance-at)
/// 🧾 계좌 목록 (api/account_router.get_accounts) - 마지막 잔고는 평가금 기록(equity.db, Rust 가 쓸 때만)
async fn accounts_list(State(s): State<Shared>) -> Response {
    if !equity::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && !nopy() {
        return err(StatusCode::CONFLICT, "Python 이");     // 평가금을 Python 이 들고 있음 (Python 없이 켰으면 equity.db 마지막 값)
    }
    let data = s.data.clone();
    let r = with_db(&s, move |c| {
        let eq = rusqlite::Connection::open_with_flags(data.join("equity.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok();
        let mut q = c.prepare("SELECT a.id, a.account_number, a.broker_id, a.is_default, a.lock_enabled, a.archived, a.label, b.id, b.name, b.server
                               FROM accounts a LEFT JOIN brokers b ON b.id = a.broker_id ORDER BY a.archived, a.id")?;
        let b = |v: Option<i64>| v.map(|x| json!(x != 0)).unwrap_or(Value::Null);
        let rows = q.query_map([], |r| {
            let id: i64 = r.get(0)?;
            let last = eq.as_ref().and_then(|e| e.query_row("SELECT balance, equity, ts FROM equity WHERE account_id = ? ORDER BY ts DESC LIMIT 1", [id], |x| {
                Ok(json!({"balance": x.get::<_, rusqlite::types::Value>(0).map(sql_json)?, "equity": x.get::<_, rusqlite::types::Value>(1).map(sql_json)?, "ts": x.get::<_, rusqlite::types::Value>(2).map(sql_json)?}))
            }).ok()).unwrap_or(Value::Null);
            let bid: Option<i64> = r.get(7)?;
            Ok(json!({"id": id, "account_number": r.get::<_, rusqlite::types::Value>(1).map(sql_json)?, "broker_id": r.get::<_, Option<i64>>(2)?,
                      "is_default": b(r.get(3)?), "lock_enabled": b(r.get(4)?), "archived": r.get::<_, Option<i64>>(5)?.unwrap_or(0) != 0,
                      "label": r.get::<_, Option<String>>(6)?, "last": last,
                      "broker": match bid { Some(i) => json!({"id": i, "name": r.get::<_, Option<String>>(8)?, "server": r.get::<_, Option<String>>(9)?}), None => Value::Null }}))
        })?.collect::<rusqlite::Result<Vec<Value>>>()?;
        Ok(rows)
    }).await;
    match r {
        Ok(v) => Json(Value::Array(v)).into_response(),
        Err(e) => e,
    }
}

/// 📉 평가금 기준 최대 낙폭 (services/equity_log.drawdown) - 기록이 없으면 null
async fn equity_drawdown(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let (Ok(n), Some(f), Some(t)) = (n.trim().parse::<i64>(), q.get("from_ts").and_then(|v| v.trim().parse::<i64>().ok()), q.get("to_ts").and_then(|v| v.trim().parse::<i64>().ok())) else {
        return err(StatusCode::CONFLICT, "Python 이");
    };
    let aid = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이") };
    let data = s.data.clone();
    let r = tokio::task::spawn_blocking(move || equity_dd(&data, aid, f, t)).await;
    match r {
        Ok(Some(v)) => Json(v).into_response(),
        _ => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// services/equity_log.drawdown(aid, from, to) - 기록이 없으면 Some(null) · 읽기 실패는 None
pub(crate) fn equity_dd(data: &std::path::Path, aid: i64, f: i64, t: i64) -> Option<Value> {
    let p = data.join("equity.db");
    let c = rusqlite::Connection::open_with_flags(&p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(3)).ok()?;
    let mut q1 = c.prepare("SELECT ts, balance, equity, equity_min, equity_max FROM equity WHERE account_id=? AND ts>=? AND ts<? ORDER BY ts").ok()?;
    let rows: Vec<(i64, Option<f64>, Option<f64>, Option<f64>, Option<f64>)> = q1.query_map(rusqlite::params![aid, f, t], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
    if rows.is_empty() {
        return Some(Value::Null);
    }
    let mut q2 = c.prepare("SELECT ts, amount FROM flows WHERE account_id=? AND ts>=? AND ts<? ORDER BY ts").ok()?;
    let flows: Vec<(i64, Option<f64>)> = q2.query_map(rusqlite::params![aid, rows[0].0, t], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
    let (mut fi, mut cum) = (0usize, 0.0f64);
    let mut skip_until = -1i64;
    let (mut peak, mut peak_raw, mut peak_at): (Option<f64>, Option<f64>, Option<i64>) = (None, None, None);
    let mut worst: Option<(f64, Option<f64>, Option<f64>, f64, Option<i64>, i64)> = None;
    let (mut fl_min, mut fl_at, mut fl_pct): (f64, Option<i64>, Option<f64>) = (0.0, None, None);
    for (ts, bal, eq, lo, hi) in &rows {
        while fi < flows.len() && flows[fi].0 < ts + 60 {
            cum += flows[fi].1?;
            fi += 1;
            skip_until = ts + 60;
        }
        if *ts <= skip_until {
            continue;
        }
        let (bal, eq) = ((*bal)?, (*eq)?);
        let lo = lo.unwrap_or(eq);
        let hi = hi.unwrap_or(eq);
        if lo - bal < fl_min {
            fl_min = lo - bal;
            fl_at = Some(*ts);
            fl_pct = if bal != 0.0 && bal > 0.0 { Some((lo - bal) / bal) } else { None };
        }
        let (a_hi, a_lo) = (hi - cum, lo - cum);
        if peak.is_none() || a_hi > peak.unwrap() {
            peak = Some(a_hi);
            peak_raw = Some(hi);
            peak_at = Some(*ts);
        }
        let d = peak.unwrap() - a_lo;
        if d > 0.0 && worst.map(|w| d > w.0).unwrap_or(true) {
            let base = peak_raw.filter(|b| *b != 0.0 && *b > 0.0);
            worst = Some((d, base.map(|b| d / b), peak_raw, lo, peak_at, *ts));
        }
    }
    let mut out = json!({"since": rows[0].0, "minutes": rows.len(), "float_min": fl_min, "float_min_at": fl_at, "float_min_pct": fl_pct});
    let w = match worst {
        Some((a, p, pk, tr, pa, ta)) => json!({"amount": a, "pct": p, "peak": pk, "trough": tr, "peak_at": pa, "trough_at": ta}),
        None => json!({"amount": 0.0, "pct": 0.0, "peak": null, "trough": null, "peak_at": null, "trough_at": null}),
    };
    for (k, v) in w.as_object()?.clone() {
        out[k] = v;
    }
    Some(out)
}

fn sql_json(v: rusqlite::types::Value) -> Value {
    match v {
        rusqlite::types::Value::Null => Value::Null,
        rusqlite::types::Value::Integer(i) => json!(i),
        rusqlite::types::Value::Real(f) => json!(f),
        rusqlite::types::Value::Text(t) => json!(t),
        rusqlite::types::Value::Blob(_) => Value::Null,
    }
}

/// 💸 출금 규칙 (api/account_router.get_withdraw_rule - 계산은 src/withdraw.rs rule) · 못 하면 409 → Python
async fn withdraw_rule_route(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>) -> Response {
    let Ok(n) = n.trim().parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이") };
    match withdraw::rule(&s.data, &s.http, id).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

async fn account_balance(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let (Some(n), Some((y, m))) = (q.get("account_number").and_then(|v| v.trim().parse::<i64>().ok()), year_month(&q)) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "account_number · year · month");
    };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    let (ny, nm) = next_month(y, m);
    match worker_get(&s, id, "/balance-at", &[("before_time", kst_month_iso(ny, nm).as_str())]).await {
        Ok(v) => match v.get("balance") {
            Some(b) => Json(json!({"balance": b})).into_response(),
            None => err(StatusCode::BAD_GATEWAY, "워커 답에 balance 가 없음"),
        },
        Err(e) => e,
    }
}

/// 💰 GET /rs/accounts/balances?account_number&year&month - 그 달 입출금 (워커 /balances 그대로)
async fn account_balances(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let (Some(n), Some((y, m))) = (q.get("account_number").and_then(|v| v.trim().parse::<i64>().ok()), year_month(&q)) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "account_number · year · month");
    };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    let (ny, nm) = next_month(y, m);
    match worker_get(&s, id, "/balances", &[("start_time", kst_month_iso(y, m).as_str()), ("end_time", kst_month_iso(ny, nm).as_str())]).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => e,
    }
}

/// 🧱 GET /rs/accounts/{n}/grid/list - 구간매매 묶음 (워커 /grid/list 그대로)
async fn grid_list(State(s): State<Shared>, Path(n): Path<String>) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::UNPROCESSABLE_ENTITY, "계좌번호") };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    match worker_get(&s, id, "/grid/list", &[]).await {
        Ok(v) => Json(v).into_response(),
        Err(e) if e.status() == StatusCode::SERVICE_UNAVAILABLE => err(StatusCode::BAD_REQUEST, &format!("워커(account_id={id})에 연결할 수 없습니다.")),   // grid.GridError (400)
        Err(e) => e,
    }
}

/// 📈 GET /rs/rates?symbol&timeframe&from_ts&to_ts&is_kst&account - 봉 (워커 /rates 그대로 · api/rates.py)
async fn rates(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let (Some(sym), Some(tf), Some(f), Some(t)) = (q.get("symbol"), q.get("timeframe"), q.get("from_ts"), q.get("to_ts")) else {
        return err(StatusCode::UNPROCESSABLE_ENTITY, "symbol · timeframe · from_ts · to_ts");
    };
    let is_kst = match q.get("is_kst") { None => false, Some(v) => match fa_bool(Some(v)) { Some(b) => b, None => return err(StatusCode::UNPROCESSABLE_ENTITY, "is_kst") } };
    let id = match q.get("account") {
        None => match default_account_id(&s).await { Ok(v) => v, Err(e) => return e },
        Some(a) => match a.trim().parse::<i64>() {
            Ok(n) => match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e },
            Err(_) => return err(StatusCode::UNPROCESSABLE_ENTITY, "account"),
        },
    };
    let k = if is_kst { "true" } else { "false" };
    match worker_get(&s, id, "/rates", &[("symbol", sym.as_str()), ("timeframe", tf.as_str()), ("from_ts", f.as_str()), ("to_ts", t.as_str()), ("is_kst", k)]).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => e,
    }
}

/// 🔮 GET /rs/live/forecast - 오늘 장 예측 (src/views.rs) · 애매하면 409 → Python
async fn live_forecast(State(s): State<Shared>) -> Response {
    let data = s.data.clone();
    match tokio::task::spawn_blocking(move || views::forecast(&data)).await {
        Ok(Some(v)) => Json(v).into_response(),
        _ => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 📋 GET /rs/live/{account_number}/check?group= - 실시간 차트 아래 단타 점검표 (src/ck.rs) · 봉을 못 받으면 409 → Python
async fn live_check(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(g) = q.get("group").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    let mut now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") {
        if let Some(t) = q.get("_now").and_then(|x| x.parse::<f64>().ok()) {
            now = t;                                   // 시험용 시각
        }
    }
    match ck::web(&s.http, id, &g, now).await {
        Some((200, v)) => Json(v).into_response(),
        Some((c, v)) => (StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_REQUEST), Json(v)).into_response(),
        None => err(StatusCode::CONFLICT, "봉을 못 받음 - Python 이"),
    }
}

/// ↩️ GET /rs/live/retrace?group= - 1시간봉 되돌림 (src/retrace.rs web)
async fn live_retrace(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let Some(g) = q.get("group").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match retrace::web(s.data.clone(), s.http.clone(), &g, now).await {
        Ok(v) => Json(v).into_response(),
        Err((409, _)) => err(StatusCode::CONFLICT, "워커 - Python 이"),
        Err((c, m)) => err(StatusCode::from_u16(c).unwrap_or(StatusCode::NOT_FOUND), &m),
    }
}

/// 🧭 GET /rs/live/regime - 장 성격 상태판 (src/rg.rs board) · 봉을 못 받으면 409
async fn live_regime(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match rg::board(&s.data, &s.http, now).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 📒 GET /rs/journal?day=&account_number=&money= - 일지 탭 하루 묶음 목록 (src/jn.rs day_list_json)
async fn journal_day(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let Some(money) = q_bool(&q, "money") else { return err(StatusCode::CONFLICT, "Python 이") };
    let day = match q.get("day").map(|x| x.as_str()) {
        None | Some("") => None,
        Some(d) => match jn::parse_iso_day(d) { Some(x) => Some(x), None => return err(StatusCode::CONFLICT, "Python 이") },
    };
    let aid = match q_int(&q, "account_number", 0) {
        None => return err(StatusCode::CONFLICT, "Python 이"),
        Some(0) => None,
        Some(a) => match account_id(&s, a.to_string()).await { Ok(v) => Some(v), Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이 (500)") },
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    let data = s.data.clone();
    match tokio::task::spawn_blocking(move || jn::day_list_json(&data, day, aid, money, now)).await {
        Ok(Some(v)) => Json(v).into_response(),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 🖼 GET /rs/journal/png/{key}?money= - 그려 둔 일지 그림 (없거나 redraw 면 409 → Python 이 그림)
async fn journal_png(State(s): State<Shared>, axum::extract::Path(key): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let (Some(money), Some(redraw)) = (q_bool(&q, "money"), q_bool(&q, "redraw")) else { return err(StatusCode::CONFLICT, "Python 이") };
    if !redraw {
        if let Some(b) = jn::png_ready(&s.data, &key, money) {
            return ([(axum::http::header::CONTENT_TYPE, "image/png"), (axum::http::header::CACHE_CONTROL, "private, max-age=86400")], b).into_response();
        }
    }
    // 🦀 없으면 Rust 가 뒤에서 그림 (journal.png_status) - 그리는 동안 202
    let st = jn::png_status(&s.data, &s.http, &key, redraw, money);
    if let Some(e) = st.get("error").and_then(|x| x.as_str()) {
        return err(StatusCode::NOT_FOUND, e);
    }
    if st.get("pending").is_some() {
        return (StatusCode::ACCEPTED, Json(json!({"pending": true}))).into_response();
    }
    match jn::png_ready(&s.data, &key, money) {
        Some(b) => ([(axum::http::header::CONTENT_TYPE, "image/png"), (axum::http::header::CACHE_CONTROL, "private, max-age=86400")], b).into_response(),
        None => err(StatusCode::NOT_FOUND, "그림을 못 만들었어요"),
    }
}

/// 📝 GET /rs/journal/note/{key} - 묶음 설명 (요약이 없으면 Rust 가 그려서 · 그동안 202)
async fn journal_note(State(s): State<Shared>, axum::extract::Path(key): axum::extract::Path<String>) -> Response {
    let v = jn::note_web(&s.data, &s.http, &key);
    if let Some(e) = v.get("error").and_then(|x| x.as_str()) {
        return err(StatusCode::NOT_FOUND, e);
    }
    if v.get("pending").is_some() {
        return (StatusCode::ACCEPTED, Json(json!({"pending": true}))).into_response();
    }
    Json(v).into_response()
}

/// 📏 GET /rs/accounts/{번호}/grid/ktr?symbol=&source=&tf=&session= - 장 시작 KTR (src/sess.rs ktr_web · mt5 만)
async fn grid_ktr(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(sym) = q.get("symbol").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let src = if q.get("source").map(|x| x == "oanda").unwrap_or(false) { "oanda" } else { "mt5" };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이 (500)") };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    let tf = q.get("tf").cloned().unwrap_or_else(|| "2m".into());
    let session = q.get("session").cloned().unwrap_or_else(|| "auto".into());
    let Ok(st) = settings::get(&s.data) else { return err(StatusCode::CONFLICT, "설정 - Python 이") };
    match sess::ktr_web(&st, &s.http, id, &sym, src, &tf, &session, now).await {
        Ok(v) => Json(v).into_response(),
        Err((409, _)) => err(StatusCode::CONFLICT, "워커 - Python 이"),
        Err((c, m)) => err(StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_REQUEST), &m),
    }
}

/// 📊 GET /rs/accounts/{번호}/grid/ktr-table?symbol=&source= - 장 3개 × 시간봉 5개 KTR 표 (src/sess.rs ktr_table_web)
async fn grid_ktr_table(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(sym) = q.get("symbol").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let src = if q.get("source").map(|x| x == "oanda").unwrap_or(false) { "oanda" } else { "mt5" };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이 (500)") };
    let Ok(st) = settings::get(&s.data) else { return err(StatusCode::CONFLICT, "설정 - Python 이") };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match sess::ktr_table_src(&s.data, &s.http, &st, id, &sym, src, now).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 📈 GET /rs/live/{계좌}?group=&tf=&since= - 실시간 차트 봉 · 포지션 · 비중 (src/lsnap.rs)
async fn live_snap(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(g) = q.get("group").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(since) = q_int(&q, "since", 0) else { return err(StatusCode::CONFLICT, "Python 이") };
    let tf = q.get("tf").cloned().unwrap_or_else(|| "1m".into());
    if !lsnap::tf_ok(&tf) {
        return (StatusCode::BAD_REQUEST, Json(lsnap::tf_err())).into_response();
    }
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match lsnap::snap(&s.data, &s.http, id, &g, &tf, since, now).await {
        Some((200, v)) => Json(v).into_response(),
        Some((c, v)) => (StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_REQUEST), Json(v)).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 📅 GET /rs/live/{계좌}/at?group=&tf=&t= - 날짜로 이동 (src/lsnap.rs at)
async fn live_at(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(g) = q.get("group").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(t) = q_int(&q, "t", 0) else { return err(StatusCode::CONFLICT, "Python 이") };
    let tf = q.get("tf").cloned().unwrap_or_else(|| "1m".into());
    if !lsnap::tf_ok(&tf) {
        return (StatusCode::BAD_REQUEST, Json(lsnap::tf_err())).into_response();
    }
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match lsnap::at(&s.http, id, &g, &tf, t, now).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// FastAPI float 쿼리 (없으면 None) - 애매하면 Err
fn q_float(q: &std::collections::HashMap<String, String>, k: &str) -> Result<Option<f64>, ()> {
    match q.get(k) {
        None => Ok(None),
        Some(v) => {
            if v.is_empty() || !v.chars().all(|c| c.is_ascii_digit() || ".eE+-".contains(c)) {
                return Err(());
            }
            v.parse::<f64>().ok().filter(|x| x.is_finite()).map(Some).ok_or(())
        }
    }
}

/// 🧮 GET /rs/accounts/{번호}/simulate?symbol=&side=&volume=&price_open=&price_close=&hold_min= (src/simu.rs)
async fn simulate(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let (Some(sym), Some(side)) = (q.get("symbol").cloned(), q.get("side").cloned()) else { return err(StatusCode::CONFLICT, "Python 이") };
    let (Ok(Some(vol)), Ok(Some(po)), Ok(Some(pc)), Ok(hold)) = (q_float(&q, "volume"), q_float(&q, "price_open"), q_float(&q, "price_close"), q_float(&q, "hold_min")) else {
        return err(StatusCode::CONFLICT, "Python 이");
    };
    if !(vol > 0.0 && po > 0.0 && pc > 0.0) {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이 (500)") };
    let num = n.to_string();
    let anum = match with_db(&s, move |c| c.query_row("SELECT account_number FROM accounts WHERE account_number = ?1", [num], |r| r.get::<_, String>(0))).await { Ok(v) => v, Err(e) => return e };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    let sq = simu::Q { symbol: sym, side, volume: vol, price_open: po, price_close: pc, hold_min: hold };
    match simu::run(&s.data, &s.http, id, &anum, &sq, now).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 📊 GET /rs/live/{계좌}/edge?group=&tf= - 실시간 차트 위 우위표 (src/et.rs web)
async fn live_edge(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(g) = q.get("group").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let tf = q.get("tf").cloned().unwrap_or_else(|| "1h".into());
    if !lsnap::tf_ok(&tf) {
        return (StatusCode::BAD_REQUEST, Json(lsnap::tf_err())).into_response();
    }
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match et::web(&s.data, &s.http, id, &g, &tf, now).await {
        Some((200, v)) => Json(v).into_response(),
        Some((c, v)) => (StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_REQUEST), Json(v)).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 🧭 GET /rs/live/{계좌}/scenario?group= - 실시간 차트 아래 오늘 시나리오 (src/sc.rs web)
async fn live_scenario(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(g) = q.get("group").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match sc::web(&s.data, &s.http, id, &g, now).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 📦 GET /rs/live/{계좌}/boxes?group=&tf= - 실시간 차트 매물대 · 시가박스 · 주요 가격선 (src/jn.rs live_boxes)
async fn live_boxes(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(g) = q.get("group").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let tf = q.get("tf").cloned().unwrap_or_else(|| "1m".into());
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(e) => return e };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match jn::live_boxes(&s.data, &s.http, id, &g, &tf, now).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 📈 GET /rs/journal/chart/{key}?tf=&money= - 일지 탭 조작 차트 데이터 (src/jn.rs chart_json)
async fn journal_chart(State(s): State<Shared>, axum::extract::Path(key): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Some(money) = q_bool(&q, "money") else { return err(StatusCode::CONFLICT, "Python 이") };
    let tf = q.get("tf").cloned().unwrap_or_else(|| "5m".into());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match jn::chart_json(&s.data, &s.http, &key, &tf, money, now).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => err(StatusCode::CONFLICT, "워커 - Python 이"),
        Err((c, m)) => err(StatusCode::from_u16(c).unwrap_or(StatusCode::NOT_FOUND), &m),
    }
}

/// 📊 GET /rs/analysis/{번호}?from_ts=&to_ts=&tf=&refresh= - 분석 탭 (src/an.rs) · 오래 걸리면 {pending, progress}
async fn analysis(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let (Some(Some(f)), Some(Some(t)), Some(refresh)) = (q.get("from_ts").map(|_| q_int(&q, "from_ts", 0)), q.get("to_ts").map(|_| q_int(&q, "to_ts", 0)), q_bool(&q, "refresh")) else {
        return err(StatusCode::CONFLICT, "Python 이");
    };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이 (500)") };
    let tf = q.get("tf").cloned().unwrap_or_else(|| "5m".into());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match an::get(&s.data, &s.http, id, f, t, &tf, refresh, now).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 📊 POST /rs/analysis/{번호}/excursions body {rows} - TV 코드용 최대 평가이익 · 손실 (src/an.rs) · 오래 걸리면 {pending, progress}
async fn analysis_ex(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q, body: axum::body::Bytes) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let Ok(rows) = an::parse_rows(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이") };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match an::excursions(&s.data, &s.http, id, rows, now).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 🧱 POST /rs/accounts/{번호}/grid/plan - 구간매매 미리보기 (주문 안 함 · src/gp.rs) · 120이평 구간 · 애매하면 409
async fn grid_plan(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, body: axum::body::Bytes) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이") };
    match gp::make_plan(&s.data, &s.http, id, &body).await {
        Ok(p) => Json(Value::Object(p)).into_response(),
        Err(gp::GE::Invalid(m, data)) => {
            let mut o = serde_json::Map::new();
            o.insert("invalid".into(), json!(m));
            for (k, v) in data {
                o.insert(k, v);
            }
            Json(Value::Object(o)).into_response()
        }
        Err(gp::GE::Err(m)) => (StatusCode::BAD_REQUEST, Json(json!({"detail": m}))).into_response(),
        Err(gp::GE::Py) => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 🧱 POST /rs/accounts/{번호}/grid/execute - 구간매매 주문 (src/gp.rs execute) · ONCE 주소 - 주문을 보내기 전에만 409
async fn grid_execute(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, body: axum::body::Bytes) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    if !body.is_object() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    match gp::execute(&s.data, &s.http, &py_base(), &n.to_string(), &body).await {
        gp::Ex::Ok(v) => Json(v).into_response(),
        gp::Ex::Status(c, m) => (StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_REQUEST), Json(json!({"detail": m}))).into_response(),
        gp::Ex::Py => err(StatusCode::CONFLICT, "Python 이 (아직 주문 안 함)"),
    }
}

/// 🧱 주문 닫기 · 시장가 (ONCE 주소 - src/gp.rs) - 워커에 보내기 전에만 409
async fn order_post(s: Shared, n: String, body: axum::body::Bytes, which: &str) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    if !body.is_object() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let num = n.to_string();
    let r = match which {
        "grid_close" => gp::grid_close(&s.data, &s.http, &num, &body).await,
        "set_sl" => gp::set_sltp(&s.data, &s.http, &num, "sl", &body).await,
        "set_tp" => gp::set_sltp(&s.data, &s.http, &num, "tp", &body).await,
        "live_close" => gp::live_close(&s.data, &s.http, &num, &body).await,
        _ => gp::live_market(&s.data, &s.http, &num, &body).await,
    };
    match r {
        gp::Ex::Ok(v) => Json(v).into_response(),
        gp::Ex::Status(c, m) => (StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_REQUEST), Json(json!({"detail": m}))).into_response(),
        gp::Ex::Py => err(StatusCode::CONFLICT, "Python 이 (아직 주문 안 함)"),
    }
}

/// 🔓 POST /rs/lock/confirm · /rs/lock/manual-lock (ONCE 주소 - src/lk.rs) - 쓰기 전에만 409
async fn lock_write(s: Shared, body: axum::body::Bytes, which: &str) -> Response {
    let Ok(body) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let py = py_base();
    let r = if which == "confirm" { lk::confirm(&s.data, &s.http, &py, &body).await } else { lk::manual(&s.data, &s.http, &py, &body).await };
    match r {
        lk::Out::Ok(v) => Json(v).into_response(),
        lk::Out::Status(c, m) => (StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_REQUEST), Json(json!({"detail": m}))).into_response(),
        lk::Out::Py => err(StatusCode::CONFLICT, "Python 이 (아직 안 씀)"),
    }
}

/// 🧱 GET /rs/accounts/{번호}/grid/detail?magic= - 구간매매 묶음 상세 (src/gp.rs detail) · 애매하면 409
async fn grid_detail(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(m) = q.get("magic").filter(|v| { let t = v.strip_prefix('-').unwrap_or(v); !t.is_empty() && t.len() < 16 && t.chars().all(|c| c.is_ascii_digit()) }).and_then(|v| v.parse::<i64>().ok()) else {
        return err(StatusCode::CONFLICT, "Python 이");
    };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이") };
    match gp::detail(&s.data, &s.http, id, m).await {
        Ok(v) => Json(v).into_response(),
        Err(gp::GE::Err(m)) => (StatusCode::BAD_REQUEST, Json(json!({"detail": m}))).into_response(),
        Err(_) => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 📡 GET · PUT /rs/zones/source (웹 · 관리자) - 텔레그램 알림원 server(MT5) · tv · both
async fn zones_source_get(State(s): State<Shared>) -> Response {
    Json(json!({"source": zn::source(&s.data)})).into_response()
}

async fn zones_source_put(State(s): State<Shared>, Json(v): Json<Value>) -> Response {
    match v["source"].as_str().filter(|x| ["server", "tv", "both"].contains(x)) {
        Some(x) => {
            zn::set_source(&s.data, x);
            Json(json!({"source": zn::source(&s.data)})).into_response()
        }
        None => err(StatusCode::BAD_REQUEST, "source 는 server · tv · both"),
    }
}

/// 📍 GET /rs/zones/compute?aid=&group=&days=&fresh= - 매물대 (Rust 가 기억한 결과를 Python 도 같이 쓰게 · zones.compute 모양)
async fn zones_compute(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let (Some(Some(aid)), Some(g), Some(Some(days))) = (q.get("aid").map(|x| x.parse::<i64>().ok()), q.get("group").cloned(), q.get("days").map(|x| x.parse::<i64>().ok())) else {
        return err(StatusCode::CONFLICT, "Python 이");
    };
    let fresh = q.get("fresh").map(|x| x == "1").unwrap_or(false);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match zn::compute(&s.http, aid, &g, now, days, fresh).await {
        Ok(r) => Json(zn::r_json(&r, &g, days, zn::cache_at(&g, days).unwrap_or(now))).into_response(),
        Err(_) => err(StatusCode::CONFLICT, "봉을 못 받음 - Python 이"),
    }
}

/// 🖥 POST /rs/mt5/launch · /rs/mt5/restart {account_id, terminal_path} - 터미널 pid · 실패면 500 {detail} · 꺼져 있으면 409
async fn mt5_job(s: Shared, v: Value, restart: bool) -> Response {
    if !mt5run::enabled(&s.data) {
        return err(StatusCode::CONFLICT, "rust_mt5 꺼짐");
    }
    let (Some(aid), Some(tp)) = (v["account_id"].as_i64(), v["terminal_path"].as_str().map(std::path::PathBuf::from)) else {
        return err(StatusCode::BAD_REQUEST, "account_id · terminal_path 가 필요합니다");
    };
    let d = s.data.clone();
    match tokio::task::spawn_blocking(move || if restart { mt5run::restart(&d, aid, &tp) } else { mt5run::launch(&d, aid, &tp) }).await {
        Ok(Ok(pid)) => Json(json!({"pid": pid})).into_response(),
        Ok(Err(e)) if e.starts_with("PY:") => err(StatusCode::CONFLICT, &e),     // Python 이 직접
        Ok(Err(e)) => err(StatusCode::INTERNAL_SERVER_ERROR, &e),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "MT5 작업이 멈췄습니다"),
    }
}

/// 🧱 GET /rs/accounts/{번호}/grid/ma120 - 120이평 구간 기본값 (grid.ma120_cfg)
async fn grid_ma120(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>) -> Response {
    if n.parse::<i64>().is_err() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let Ok(st) = settings::get(&s.data) else { return err(StatusCode::CONFLICT, "설정 - Python 이") };
    let all = match st.get("ma120_grid") {
        None | Some(Value::Null) => json!({}),
        Some(v) if !pyfmt::truthy(Some(v)) => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => return err(StatusCode::CONFLICT, "Python 이"),
    };
    let mut out = serde_json::Map::new();
    for (g, step, nn) in [("gold", 10.0, 6), ("nasdaq", 100.0, 5)] {
        let mut b = json!({"step": step, "n": nn, "lot": null});
        match all.get(g) {
            None | Some(Value::Null) => {}
            Some(v) if !pyfmt::truthy(Some(v)) => {}
            Some(Value::Object(m)) => {
                for (k, v) in m {
                    if ["step", "n", "lot"].contains(&k.as_str()) {
                        b[k.as_str()] = v.clone();
                    }
                }
            }
            _ => return err(StatusCode::CONFLICT, "Python 이"),
        }
        out.insert(g.into(), b);
    }
    Json(Value::Object(out)).into_response()
}

/// ⚖️ GET /rs/accounts/{번호}/risk-summary - 증거금 · 실제 레버리지 (api/account_router.get_risk_summary · RiskSummary)
async fn risk_summary(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이 (500)") };
    let info = match worker_get(&s, id, "/account-info", &[]).await { Ok(v) => v, Err(e) => return e };
    let num = |k: &str| -> Option<f64> { match info.get(k) { Some(Value::Number(x)) => x.as_f64(), _ => None } };
    let (Some(balance), Some(equity), Some(margin), Some(free), Some(lev), Some(profit)) =
        (num("balance"), num("equity"), num("margin"), num("margin_free"), num("leverage"), num("profit")) else { return err(StatusCode::CONFLICT, "Python 이") };
    if lev.fract() != 0.0 || !lev.is_finite() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let util = if equity > 0.0 { margin / equity * 100.0 } else { 0.0 };
    let level = if margin > 0.0 { match num("margin_level") { Some(v) => Some(v), None => return err(StatusCode::CONFLICT, "Python 이") } } else { None };
    let eq_s = match &info["equity"] { Value::Number(x) if x.is_i64() || x.is_u64() => x.to_string(), _ => backup::py_float(equity) };
    let lr = match worker_get(&s, id, "/real-leverage", &[("equity", eq_s.as_str())]).await { Ok(v) => v, Err(e) => return e };
    let Some(real) = lr.get("real_leverage").and_then(|x| x.as_f64()) else { return err(StatusCode::CONFLICT, "Python 이") };
    let risk = if util < 50.0 { "safe" } else if util < 80.0 { "warning" } else { "danger" };
    Json(json!({"balance": balance, "equity": equity, "margin": margin, "margin_free": free,
                "margin_utilization_pct": settings::py_round(util, 2), "margin_level_pct": level.map(|v| settings::py_round(v, 2)),
                "real_leverage": settings::py_round(real, 2), "nominal_leverage": lev as i64, "risk_level": risk, "profit": profit})).into_response()
}

/// Python float(x) - 숫자 · None · False 만 (그 밖은 None → Python 에게)
fn pf_num(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) => Some(0.0),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

/// services/risk.stop_out_room → (견딜 손실, 스탑아웃 %) · Err = 애매
fn stop_out_room(info: &Value) -> Result<Option<(f64, f64)>, ()> {
    let or0 = |k: &str| -> Result<f64, ()> { match info.get(k) { Some(v) if pyfmt::truthy(Some(v)) => pf_num(Some(v)).ok_or(()), _ => Ok(0.0) } };
    let (eq, used) = (or0("equity")?, or0("margin")?);
    if used <= 0.0 || eq <= 0.0 {
        return Ok(None);
    }
    let so = or0("margin_so_so")?;
    let mode = match info.get("margin_so_mode") { Some(v) if pyfmt::truthy(Some(v)) => match v { Value::Number(n) => n.as_f64().ok_or(())?.trunc() as i64, Value::Bool(_) => 1, _ => return Err(()) }, _ => 0 };
    if mode == 1 {
        return Ok(Some((eq - so, so)));
    }
    let so = if so != 0.0 { so } else { 50.0 };
    Ok(Some((eq - used * so / 100.0, so)))
}

/// 🧯 GET /rs/accounts/{번호}/liquidation - 종목별 강제청산까지 (services/risk.py liquidation)
async fn liquidation(State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>) -> Response {
    let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let id = match account_id(&s, n.to_string()).await { Ok(v) => v, Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이 (500)") };
    let info = match worker_get(&s, id, "/account-info", &[]).await { Ok(v) => v, Err(e) => return e };
    let positions = match worker_get(&s, id, "/positions-all", &[]).await { Ok(v) => v, Err(e) => return e };
    let Ok(r) = stop_out_room(&info) else { return err(StatusCode::CONFLICT, "Python 이") };
    let mut items: Vec<(f64, Value)> = vec![];
    if let Some((room, so)) = r {
        let Some(ps) = positions.as_array() else { return err(StatusCode::CONFLICT, "Python 이") };
        struct D { sym: String, pp: f64, lots: f64, now: Value, digits: Value }
        let mut by: Vec<D> = vec![];
        for p in ps {
            if !pyfmt::truthy(p.get("contract_size")) {
                continue;
            }
            let Some(Value::String(sym)) = p.get("symbol") else { return err(StatusCode::CONFLICT, "Python 이") };
            let (Some(cs), Some(vol)) = (pf_num(p.get("contract_size")), p.get("volume").and_then(|v| if v.is_null() { None } else { pf_num(Some(v)) })) else { return err(StatusCode::CONFLICT, "Python 이") };
            if by.iter().all(|d| &d.sym != sym) {
                let now = match p.get("price_current") { Some(v) if pyfmt::truthy(Some(v)) => v.clone(), _ => p.get("price_open").cloned().unwrap_or(Value::Null) };
                by.push(D { sym: sym.clone(), pp: 0.0, lots: 0.0, now, digits: p.get("digits").cloned().unwrap_or(Value::Null) });
            }
            let d = by.iter_mut().find(|d| &d.sym == sym).unwrap();
            let t0 = match p.get("type") { Some(Value::Number(x)) => x.as_f64() == Some(0.0), Some(Value::Bool(false)) => true, _ => false };
            let sign = if t0 { 1.0 } else { -1.0 };
            d.pp += sign * vol * cs;
            d.lots += sign * vol;
        }
        for d in by {
            if d.pp.abs() < 1e-12 || !pyfmt::truthy(Some(&d.now)) {
                continue;
            }
            let Some(now) = (match &d.now { Value::Number(x) => x.as_f64(), _ => None }) else { return err(StatusCode::CONFLICT, "Python 이") };
            let pts = room.max(0.0) / d.pp.abs();
            let long_ = d.pp > 0.0;
            let price = if long_ { now - pts } else { now + pts };
            items.push((-d.pp.abs(), json!({"symbol": d.sym, "side": if long_ { "BUY" } else { "SELL" }, "lots": d.lots.abs(), "per_point": d.pp.abs(),
                                            "points": pts, "pct": pts / now * 100.0, "price": price, "now": d.now, "digits": d.digits, "so": so, "room": room})));
        }
        items.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    }
    Json(json!({"stop_out_pct": r.map(|x| x.1), "room": r.map(|x| x.0), "items": items.into_iter().map(|x| x.1).collect::<Vec<_>>()})).into_response()
}

/// FastAPI int 쿼리 (없으면 기본) - 애매하면 None
fn q_int(q: &std::collections::HashMap<String, String>, k: &str, d: i64) -> Option<i64> {
    match q.get(k) {
        None => Some(d),
        Some(v) => {
            let t = v.strip_prefix('-').unwrap_or(v);
            if t.is_empty() || t.len() > 15 || !t.chars().all(|c| c.is_ascii_digit()) { None } else { v.parse().ok() }
        }
    }
}

fn q_bool(q: &std::collections::HashMap<String, String>, k: &str) -> Option<bool> {
    match q.get(k).map(|v| v.as_str()) {
        None | Some("false") | Some("0") => Some(false),
        Some("true") | Some("1") => Some(true),
        _ => None,
    }
}

/// 🏆 GET /rs/journal/rank?days=&account_number=&n=&money= - 잘한 · 잘못한 묶음 (src/jn.rs rank_json) · 봉을 못 받으면 409
async fn journal_rank(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let (Some(days), Some(n), Some(money)) = (q_int(&q, "days", 30), q_int(&q, "n", 10), q_bool(&q, "money")) else { return err(StatusCode::CONFLICT, "Python 이") };
    let aid = match q_int(&q, "account_number", 0) {
        None => return err(StatusCode::CONFLICT, "Python 이"),
        Some(0) => None,
        Some(a) => match account_id(&s, a.to_string()).await { Ok(v) => Some(v), Err(_) => return err(StatusCode::CONFLICT, "없는 계좌 - Python 이 (500)") },
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    match jn::rank_json(&s.data, &s.http, days, aid, n, money, now).await {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 📈 GET /rs/journal/periods?days=&account_number=&money= - 잘한 시기 · 못한 시기 (src/jn.rs periods_json)
async fn journal_periods(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let (Some(days), Some(money)) = (q_int(&q, "days", 90), q_bool(&q, "money")) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "days · money 가 숫자 · 참거짓이 아님") };
    let aid = match q_int(&q, "account_number", 0) {
        None => return err(StatusCode::UNPROCESSABLE_ENTITY, "account_number 가 숫자가 아님"),
        Some(0) => None,
        Some(a) => match account_id(&s, a.to_string()).await { Ok(v) => Some(v), Err(_) => return err(StatusCode::NOT_FOUND, "없는 계좌") },
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { q.get("_now").and_then(|x| x.parse().ok()).unwrap_or(now) } else { now };
    let data = s.data.clone();
    match tokio::task::spawn_blocking(move || jn::periods_json(&data, days, aid, money, now)).await {
        Ok(Some(v)) => Json(v).into_response(),
        _ => err(StatusCode::INTERNAL_SERVER_ERROR, "시기를 계산하지 못했어요"),
    }
}

/// 🕰 GET /rs/market/sessions?account_number= - 받은 거래 시간 · 3일 안 종료 (src/views.rs)
async fn market_sessions(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let Some(n) = q.get("account_number").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let data = s.data.clone();
    match tokio::task::spawn_blocking(move || views::market_sessions(&data, &n)).await {
        Ok(Some(v)) => Json(v).into_response(),
        _ => err(StatusCode::CONFLICT, "워커 - Python 이"),
    }
}

/// 💱 GET /rs/fx - 웹 원화 표시 (api/fx_router.py get_fx · services/fx.py info) - 환율은 Rust 가 받은 것
///   {krw, krw_balance, krw_sltp, rate, source, ts} · 환율이 아직 없으면 409 → Python 이 받아 봄
///   Python fx._from_rust 도 이 주소에서 rate · source · ts 를 읽음
async fn fx_get(State(s): State<Shared>) -> Response {
    let (r, src, ts) = match fx::rate() {
        Some((r, src, ts)) if nopy() || (r > 500.0 && r < 5000.0) => (json!(r), src, ts),
        None if nopy() => (Value::Null, "", 0.0),       // fx.info() - 아직 못 받았으면 rate null
        None => return err(StatusCode::CONFLICT, "환율 없음 - Python 이"),
        Some(_) => return err(StatusCode::CONFLICT, "환율이 이상함 - Python 이"),
    };
    let data = s.data.clone();
    let st = match tokio::task::spawn_blocking(move || settings::get(&data)).await {
        Ok(Ok(v)) => v,
        _ => return err(StatusCode::CONFLICT, "설정 - Python 이"),
    };
    let d = &st["display"];
    if !(d.is_object() || !pyfmt::truthy(Some(d))) {
        return err(StatusCode::CONFLICT, "설정 모양 - Python 이");
    }
    let on = pyfmt::truthy(d.get("krw"));
    let bal = pyfmt::truthy(d.get("krw_balance"));
    let sltp = on && d.get("krw_sltp").map(|v| pyfmt::truthy(Some(v))).unwrap_or(true);
    let ts = ts as i64;
    Json(json!({"krw": on, "krw_balance": bal, "krw_sltp": sltp, "rate": r, "source": src, "ts": if ts == 0 { Value::Null } else { json!(ts) }})).into_response()
}

/// 💱 PUT /rs/fx {krw, krw_balance, krw_sltp} - 원화 표시 켜기 · 끄기 (api/fx_router.py put_fx) · 환율이 없으면 Python (받아 와야 함)
async fn fx_put(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let mut d = serde_json::Map::new();
    for k in ["krw", "krw_balance", "krw_sltp"] {
        match b.get(k) {
            None | Some(Value::Null) => {}
            Some(Value::Bool(x)) => { d.insert(k.into(), json!(x)); }
            Some(_) => return err(StatusCode::CONFLICT, "Python 이"),
        }
    }
    if (fx::rate().is_none() && !nopy()) || s.data.join("rust_save.off").exists() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    if !d.is_empty() {
        let (data, patch) = (s.data.clone(), json!({"display": d}));
        match tokio::task::spawn_blocking(move || settings::update(&data, &patch, false, None)).await {
            Ok(Ok(_)) => {}
            Ok(Err(settings::E::Bad(m))) => return err(StatusCode::INTERNAL_SERVER_ERROR, &m),
            _ => return err(StatusCode::CONFLICT, "Python 이"),
        }
    }
    fx_get(State(s)).await
}

/// 🧱 PUT /rs/accounts/{n}/grid/ma120 {group, step, n, lot} - 120이평 구간 기본값 (services/grid.py ma120_save)
async fn ma120_put(State(s): State<Shared>, Path(n): Path<String>, body: axum::body::Bytes) -> Response {
    if n.trim().parse::<i64>().is_err() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let g = match b.get("group") { Some(v) if pyfmt::truthy(Some(v)) => settings::py_str(v), _ => String::new() };
    let base = match g.as_str() { "gold" => json!({"step": 10.0, "n": 6, "lot": null}), "nasdaq" => json!({"step": 100.0, "n": 5, "lot": null}), _ => return err(StatusCode::BAD_REQUEST, "골드 · 나스닥만 됩니다") };
    let mut patch = serde_json::Map::new();
    for k in ["step", "n", "lot"] {
        let Some(v) = b.get(k) else { continue };
        if v.is_null() || v == &json!("") {
            patch.insert(k.into(), Value::Null);
            continue;
        }
        let x = if k == "n" { match pyfmt::int(v) { Some(Ok(i)) => json!(i), _ => return err(StatusCode::CONFLICT, "Python 이") } }
                else { match pyfmt::float(v) { Some(Ok(f)) => json!(f), _ => return err(StatusCode::CONFLICT, "Python 이") } };
        patch.insert(k.into(), x);
    }
    if s.data.join("rust_save.off").exists() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let data = s.data.clone();
    let r = tokio::task::spawn_blocking(move || -> Result<Value, settings::E> {
        let st = settings::get(&data)?;
        let mut allc = match st.get("ma120_grid") { Some(Value::Object(m)) => m.clone(), Some(v) if pyfmt::truthy(Some(v)) => return Err(settings::E::Unsure("모양".into())), _ => serde_json::Map::new() };
        let mut cur = match allc.get(&g) { Some(Value::Object(m)) => m.clone(), Some(v) if pyfmt::truthy(Some(v)) => return Err(settings::E::Unsure("모양".into())), _ => serde_json::Map::new() };
        for (k, v) in patch {
            cur.insert(k, v);
        }
        allc.insert(g.clone(), Value::Object(cur));
        let saved = settings::update(&data, &json!({"ma120_grid": allc}), false, None)?;
        let mine = saved["ma120_grid"][&g].as_object().cloned().unwrap_or_default();
        let mut out = base.as_object().cloned().unwrap_or_default();
        for (k, v) in mine {
            if out.contains_key(&k) {
                out.insert(k, v);
            }
        }
        Ok(Value::Object(out))
    }).await;
    match r {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(settings::E::Bad(m))) => err(StatusCode::INTERNAL_SERVER_ERROR, &m),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 📊 GET /rs/mt5/positions/all - 워커마다 /positions (api/mt5_gateway_router.py positions_all) · {계좌id: 포지션 | {error}}
async fn mt5_positions_all(State(s): State<Shared>) -> Response {
    let d = s.data.clone();
    let ids: Vec<i64> = tokio::task::spawn_blocking(move || -> Vec<i64> {
        let Ok(c) = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
        let Ok(mut q) = c.prepare("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id") else { return vec![] };
        q.query_map([], |r| r.get(0)).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
    }).await.unwrap_or_default();
    let futs: Vec<_> = ids.iter().map(|aid| {
        let http = s.http.clone();
        let aid = *aid;
        tokio::spawn(async move {
            let url = format!("http://127.0.0.1:{}/positions", WORKER_PORT_BASE + aid);
            let v = match http.get(&url).timeout(std::time::Duration::from_secs(5)).send().await {
                Ok(r) => r.json::<Value>().await.unwrap_or_else(|e| json!({"error": e.to_string()})),
                Err(e) => json!({"error": e.to_string()}),
            };
            (aid.to_string(), v)
        })
    }).collect();
    let mut o = serde_json::Map::new();
    for f in futs {
        if let Ok((k, v)) = f.await {
            o.insert(k, v);
        }
    }
    Json(Value::Object(o)).into_response()
}

/// 📊 GET /rs/mt5/{account_id}/positions - 워커에게 그대로 (api/mt5_gateway_router.py positions) · 워커가 안 되면 409 → Python
async fn mt5_positions(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let Some(id) = Some(id.as_str()).filter(|x| !x.is_empty() && x.len() < 10 && x.bytes().all(|b| b.is_ascii_digit())).and_then(|x| x.parse::<i64>().ok()) else {
        return err(StatusCode::CONFLICT, "Python 이");
    };
    match worker_get(&s, id, "/positions", &[]).await {
        Ok(v) => Json(v).into_response(),
        Err(e) if e.status() == StatusCode::SERVICE_UNAVAILABLE => err(StatusCode::NOT_FOUND, &format!("account_id={id}에 대한 워커가 없습니다.")),
        Err(e) => e,
    }
}

/// 📒 GET /rs/trades/{trade_id}
async fn trade_one(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<i64>() else { return err(StatusCode::UNPROCESSABLE_ENTITY, "거래 번호가 숫자가 아니에요") };
    match with_db(&s, move |c| trades::one(c, id)).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => err(StatusCode::NOT_FOUND, &format!("trade not found: {id}")),
        Err(r) => r,
    }
}

/// 👤 GET /rs/accounts/default - {account_number, broker_id, is_default} (AccountOut)
async fn account_default(State(s): State<Shared>) -> Response {
    let r = with_db(&s, |c| {
        let mut st = c.prepare("SELECT account_number, broker_id, is_default FROM accounts WHERE is_default = 1")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<i64>>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
    .await;
    match r {
        Ok(rows) if rows.len() == 1 => match &rows[0] {
            (Some(n), Some(b), Some(d)) => Json(json!({"account_number": n, "broker_id": b, "is_default": *d != 0})).into_response(),
            _ => err(StatusCode::INTERNAL_SERVER_ERROR, "기본 계좌 값이 비어 있어요"),
        },
        Ok(r) if r.is_empty() => err(StatusCode::INTERNAL_SERVER_ERROR, "no default account set"),
        Ok(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "기본 계좌가 여러 개예요"),
        Err(r) => r,
    }
}

/// 📊 GET /rs/backtest/{key}/tags - {tags, names} (api/backtest_router.py _tags_load)
async fn backtest_tags(State(s): State<Shared>, Path(key): Path<String>) -> Response {
    if !valid_key(&key) {
        return err(StatusCode::BAD_REQUEST, "이름이 잘못됐어요");
    }
    let p = s.data.join("backtest").join(format!("{key}.tags.json"));
    let empty = json!({"tags": {}, "names": []});
    let Ok(b) = std::fs::read(&p) else { return Json(empty).into_response() };
    let Ok(Value::Object(d)) = serde_json::from_slice::<Value>(&b) else { return err(StatusCode::CONFLICT, "파일이 애매함 - Python 이 답함") };
    let or = |k: &str, dflt: Value| match d.get(k) {
        Some(v) if !matches!(v, Value::Null | Value::Bool(false)) && v != &json!({}) && v != &json!([]) && v != &json!("") && v != &json!(0) => v.clone(),
        _ => dflt,
    };
    Json(json!({"tags": or("tags", json!({})), "names": or("names", json!([]))})).into_response()
}

/// json.dump(ensure_ascii=False) 모양 (", " · ": ")
pub(crate) fn py_dumps(v: &Value) -> String {
    match v {
        Value::Array(a) => format!("[{}]", a.iter().map(py_dumps).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, x)| format!("{}: {}", Value::String(k.clone()), py_dumps(x))).collect::<Vec<_>>().join(", ")),
        Value::Number(n) if n.is_f64() => backup::py_float(n.as_f64().unwrap_or(0.0)),
        o => o.to_string(),
    }
}

/// 📊 PUT /rs/backtest/{key}/tags {id, tags:[…]} - 그 거래의 내 태그 바꾸기 (api/backtest_router.py put_tags)
async fn backtest_tags_put(State(s): State<Shared>, Path(key): Path<String>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let (Some(Value::String(id)), Some(Value::Array(tl))) = (b.get("id"), b.get("tags")) else { return err(StatusCode::CONFLICT, "Python 이") };
    if tl.iter().any(|t| !t.is_string()) {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    if !valid_key(&key) {
        return err(StatusCode::BAD_REQUEST, "이름이 잘못됐어요");
    }
    let _g = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = s.data.join("backtest");
    let p = dir.join(format!("{key}.tags.json"));
    let (mut tags, mut names) = (serde_json::Map::new(), Vec::<Value>::new());
    if let Ok(bs) = std::fs::read(&p) {
        match serde_json::from_slice::<Value>(&bs) {
            Ok(Value::Object(d)) => {
                match d.get("tags") { Some(Value::Object(m)) => tags = m.clone(), Some(v) if crate::pyfmt::truthy(Some(v)) => return err(StatusCode::CONFLICT, "Python 이"), _ => {} }
                match d.get("names") { Some(Value::Array(a)) => names = a.clone(), Some(v) if crate::pyfmt::truthy(Some(v)) => return err(StatusCode::CONFLICT, "Python 이"), _ => {} }
            }
            Ok(_) => return err(StatusCode::CONFLICT, "Python 이"),
            Err(_) => {}
        }
    }
    let mut out: Vec<String> = vec![];
    for t in tl.iter().filter_map(|x| x.as_str()) {
        let st = t.trim_matches(crate::tgset::py_space);
        if st.is_empty() {
            continue;
        }
        let c: String = st.chars().take(30).collect();
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out.truncate(20);
    let id: String = id.chars().take(60).collect();
    if out.is_empty() {
        tags.shift_remove(&id);
    } else {
        tags.insert(id, json!(out));
    }
    for t in &out {
        if !names.contains(&json!(t)) {
            names.push(json!(t));
        }
    }
    let d = json!({"tags": tags, "names": names});
    let _ = std::fs::create_dir_all(&dir);
    let tmp = dir.join(format!("{key}.tags.json.tmp"));
    if std::fs::write(&tmp, py_dumps(&d)).is_err() || std::fs::rename(&tmp, &p).is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "저장 실패");
    }
    Json(d).into_response()
}

/// 🔑 GET /rs/trade-lock/phrases?type=checkin|consec_loss - 켜진 확인 문구 (session 은 Python 이 - 지금 구간을 봐야 함)
/// 확인 문구 묶음 (api/trade_lock_phrase_router.py _types_for · _prefer) - (id, phrase, is_active, phrase_type, weight)
async fn phrase_rows(s: &Shared, q: &std::collections::HashMap<String, String>) -> Result<(String, Vec<Value>), Response> {
    let t = q.get("type").cloned().unwrap_or_else(|| "checkin".into());
    let types: Vec<String> = match t.as_str() {
        "checkin" => vec!["checkin".into()],
        "consec_loss" => vec!["consec_loss".into(), "checkin".into()],
        "session" if s.data.join("rust_lockphr.on").exists() => {
            let mut v = vec!["session".to_string()];
            for i in q.get("session_ids").map(|x| x.as_str()).unwrap_or("").split(',') {
                let i = i.trim_matches(tgset::py_space);
                if !i.is_empty() && i != "event" {
                    v.push(format!("session:{i}"));
                }
            }
            let Some((cfg, hl)) = lockx::my_cfg(&s.data) else { return Err(err(StatusCode::CONFLICT, "Python 이")) };
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0);
            let ev = with_db(s, move |c| Ok(lock::session_event_day(&lock::Sqlite(c), &cfg, &hl, now))).await?;
            if ev {
                v.push("session:event".into());
            }
            v
        }
        _ => return Err(err(StatusCode::CONFLICT, "이 종류는 Python 이 답함")),
    };
    let rows = with_db(s, move |c| {
        let mut st = c.prepare(&format!("SELECT id, phrase, is_active, phrase_type, weight FROM trade_lock_phrases WHERE is_active = 1 AND phrase_type IN ({}) ORDER BY id", vec!["?"; types.len()].join(",")))?;
        let rows = st.query_map(rusqlite::params_from_iter(types.iter()), |r| Ok(json!({
            "id": r.get::<_, i64>(0)?, "phrase": r.get::<_, String>(1)?, "is_active": r.get::<_, i64>(2)? != 0, "phrase_type": r.get::<_, String>(3)?,
            "weight": r.get::<_, Option<i64>>(4)?,
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }).await?;
    let own: Vec<Value> = if t == "consec_loss" { rows.iter().filter(|p| p["phrase_type"] == "consec_loss").cloned().collect() } else { vec![] };
    Ok((t, if own.is_empty() { rows } else { own }))
}

fn phrase_out(p: &Value) -> Value {
    json!({"id": p["id"], "phrase": p["phrase"], "is_active": p["is_active"], "phrase_type": p["phrase_type"]})
}

/// 🔒 GET /rs/trade-lock/phrases?type=&session_ids=
async fn lock_phrases(State(s): State<Shared>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    match phrase_rows(&s, &q).await {
        Ok((_, rows)) => Json(Value::Array(rows.iter().map(phrase_out).collect())).into_response(),
        Err(r) => r,
    }
}

/// 🔒 GET /rs/trade-lock/phrases/random - 중요도(★)가 높을수록 자주 (data/rust_lockphr.on 일 때만)
async fn lock_phrase_random(State(s): State<Shared>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    if !s.data.join("rust_lockphr.on").exists() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let (t, rows) = match phrase_rows(&s, &q).await { Ok(x) => x, Err(r) => return r };
    let items: Vec<(String, Value)> = rows.iter().map(|p| (p["phrase"].as_str().unwrap_or("").to_string(), p["weight"].clone())).collect();
    let Some(chosen) = tgp::pick(&items) else {
        return err(StatusCode::NOT_FOUND, &format!("등록된 확인 문구가 없습니다. (type={t})"));
    };
    match rows.iter().find(|p| p["phrase"].as_str() == Some(chosen.as_str())) {
        Some(p) => Json(phrase_out(p)).into_response(),
        None => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 🔒 POST /rs/trade-lock/phrases {phrase, phrase_type}
async fn lock_phrase_add(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    if !s.data.join("rust_lockphr.on").exists() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let Some(Value::String(phrase)) = body.get("phrase").cloned() else { return err(StatusCode::CONFLICT, "Python 이") };
    let pt = match body.get("phrase_type") { None => "checkin".to_string(), Some(Value::String(x)) => x.clone(), _ => return err(StatusCode::CONFLICT, "Python 이") };
    if !(["checkin", "consec_loss", "session"].contains(&pt.as_str()) || pt.starts_with("session:")) {
        return err(StatusCode::BAD_REQUEST, "phrase_type은 checkin, consec_loss, session, session:<구간id> 중 하나여야 합니다.");
    }
    let (ph, pt2) = (phrase.clone(), pt.clone());
    let path = s.data.join("traderos.db");
    let id = tokio::task::spawn_blocking(move || -> Option<i64> {
        let c = rusqlite::Connection::open(&path).ok()?;
        c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
        c.execute("INSERT INTO trade_lock_phrases (phrase, phrase_type, is_active, created_at) VALUES (?, ?, 1, CURRENT_TIMESTAMP)", rusqlite::params![ph, pt2]).ok()?;
        Some(c.last_insert_rowid())
    }).await.ok().flatten();
    let Some(id) = id else { return err(StatusCode::BAD_REQUEST, "같은 문구가 이미 있어요") };
    if pt == "checkin" {
        if let Ok(st) = settings::get(&s.data) {
            if crate::pyfmt::truthy(st["guidelines"].get("sync_phrases")) {
                let (s3, ph) = (s.clone(), phrase.clone());
                let _ = tokio::task::spawn_blocking(move || admin::add_texts_pub(&s3, &[(ph, None)])).await;
            }
        }
    }
    Json(json!({"id": id, "phrase": phrase, "is_active": true, "phrase_type": pt})).into_response()
}

/// 🔒 DELETE /rs/trade-lock/phrases/{id} - 끄기 (지우지 않음)
async fn lock_phrase_del(State(s): State<Shared>, axum::extract::Path(id): axum::extract::Path<String>) -> Response {
    if !s.data.join("rust_lockphr.on").exists() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let Ok(id) = id.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let path = s.data.join("traderos.db");
    let n = tokio::task::spawn_blocking(move || -> Option<usize> {
        let c = rusqlite::Connection::open(&path).ok()?;
        c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
        c.execute("UPDATE trade_lock_phrases SET is_active = 0 WHERE id = ?", [id]).ok()
    }).await.ok().flatten();
    match n {
        Some(n) => Json(json!({"deactivated": n > 0})).into_response(),
        None => err(StatusCode::CONFLICT, "Python 이"),
    }
}

fn guide_name_ok(n: &str) -> bool {
    (1..=40).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

pub(crate) fn guide_read(n: &str) -> Option<String> {
    if !guide_name_ok(n) {
        return None;
    }
    let b = std::fs::read(std::path::Path::new("docs").join("guide").join(format!("{n}.md"))).ok()?;
    String::from_utf8(b).ok().map(|t| t.replace("\r\n", "\n").replace('\r', "\n"))
}

fn guide_title(text: &str, n: &str) -> String {
    text.lines().find(|l| l.starts_with("# ")).map(|l| l[2..].trim().to_string()).unwrap_or_else(|| n.to_string())
}

pub(crate) const GITHUB_GUIDE: &str = "https://github.com/traderko/trader-os/blob/main/docs/guide/";

/// 📖 GET /rs/guide - 목차 (api/guide_router.py pages)
async fn guide_list() -> Response {
    Json(json!({"pages": guide_pages().into_iter().map(|(n, t)| json!({"name": n, "title": t})).collect::<Vec<_>>(), "github": GITHUB_GUIDE})).into_response()
}

/// 가이드 목차 [(이름, 제목)] - README 처음 화면 · README 에 링크된 순서 · 나머지 이름순
pub(crate) fn guide_pages() -> Vec<(String, String)> {
    let Ok(rd) = std::fs::read_dir(std::path::Path::new("docs").join("guide")) else { return vec![] };
    let mut files: Vec<String> = rd.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).filter(|f| f.ends_with(".md")).map(|f| f[..f.len() - 3].to_string()).collect();
    files.sort();
    let idx = guide_read("README").unwrap_or_default();
    let mut order: Vec<String> = Vec::new();
    let mut rest = idx.as_str();
    while let Some(i) = rest.find("](") {
        rest = &rest[i + 2..];
        let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
        if !name.is_empty() && rest[name.len()..].starts_with(".md") && files.contains(&name) && !order.contains(&name) {
            order.push(name);
        }
    }
    for f in &files {
        if !order.contains(f) && f != "README" {
            order.push(f.clone());
        }
    }
    let mut out = Vec::new();
    if files.iter().any(|f| f == "README") {
        out.push(("README".to_string(), "가이드 처음 화면".to_string()));
    }
    for n in order {
        let t = guide_title(&guide_read(&n).unwrap_or_default(), &n);
        out.push((n, t));
    }
    out
}

/// 📖 GET /rs/guide/{name}
async fn guide_page(Path(name): Path<String>) -> Response {
    match guide_read(&name) {
        Some(t) => Json(json!({"name": name, "title": guide_title(&t, &name), "markdown": t, "github": format!("{GITHUB_GUIDE}{name}.md")})).into_response(),
        None => err(StatusCode::NOT_FOUND, "문서가 없습니다"),
    }
}

/// Python round(x, 2) - 10진 글자로 반올림 (짝수 반올림은 아주 드문 경우라 그림자로 확인)
fn round2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap_or(x)
}

/// json.dump(indent=1, ensure_ascii=False) 모양
fn py_dumps_indent(v: &Value, ind: usize) -> String {
    let pad = " ".repeat(ind + 1);
    let end = " ".repeat(ind);
    match v {
        Value::Array(a) if !a.is_empty() => format!("[\n{}\n{end}]", a.iter().map(|x| format!("{pad}{}", py_dumps_indent(x, ind + 1))).collect::<Vec<_>>().join(",\n")),
        Value::Object(m) if !m.is_empty() => format!("{{\n{}\n{end}}}", m.iter().map(|(k, x)| format!("{pad}{}: {}", Value::String(k.clone()), py_dumps_indent(x, ind + 1))).collect::<Vec<_>>().join(",\n")),
        Value::Number(n) if n.is_f64() => backup::py_float(n.as_f64().unwrap_or(0.0)),
        o => o.to_string(),
    }
}

pub(crate) static DON_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// donation.clean → Ok(정리한 것) · Err(Some(400 글)) · Err(None) = Python 에게
pub(crate) fn donation_clean(b: &serde_json::Map<String, Value>) -> Result<serde_json::Map<String, Value>, Option<String>> {
    let Some(Value::String(at)) = b.get("at") else { return Err(None) };
    let amount = match b.get("amount") { Some(Value::Number(n)) => n.as_f64().ok_or(None)?, _ => return Err(None) };
    if !(amount > 0.0) {
        return Err(None);                                  // pydantic gt=0 → 422 (Python 이)
    }
    let cur = match b.get("cur") { None => "KRW".to_string(), Some(Value::String(c)) => c.clone(), _ => return Err(None) };
    let memo = match b.get("memo") { None => String::new(), Some(Value::String(m)) => m.clone(), _ => return Err(None) };
    let at: String = at.trim_matches(crate::tgset::py_space).replace(' ', "T").chars().take(16).collect();
    let bs = at.as_bytes();
    let canon = bs.len() == 16 && bs[4] == b'-' && bs[7] == b'-' && bs[10] == b'T' && bs[13] == b':'
        && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15].iter().all(|i| bs[*i].is_ascii_digit());
    if !canon {
        if at.chars().any(|c| c.is_ascii_digit()) && at.contains('T') {
            return Err(None);                              // 한 자리 월 · 일 같은 모양 - strptime 이 받을 수도 (Python 이)
        }
        return Err(Some("날짜 · 시각을 확인해 주세요 (예: 2026-12-17 01:30)".into()));
    }
    let n = |a: usize, b: usize| at[a..b].parse::<i64>().unwrap_or(-1);
    let (y, mo, d, h, mi) = (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16));
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(y >= 1 && (1..=12).contains(&mo) && d >= 1 && d <= dim[(mo.clamp(1, 12) - 1) as usize] && (0..24).contains(&h) && (0..60).contains(&mi)) {
        return Err(Some("날짜 · 시각을 확인해 주세요 (예: 2026-12-17 01:30)".into()));
    }
    if !cur.is_ascii() {
        return Err(None);
    }
    let cur = cur.to_ascii_uppercase();
    if cur != "KRW" && cur != "USD" {
        return Err(Some("돈 단위는 원(KRW) 또는 달러(USD)".into()));
    }
    let amt = settings::py_round(amount, if cur == "KRW" { 0 } else { 2 });
    if amt <= 0.0 {
        return Err(Some("금액은 0보다 커야 해요".into()));
    }
    let memo: String = memo.trim_matches(crate::tgset::py_space).chars().take(200).collect();
    let mut o = serde_json::Map::new();
    o.insert("at".into(), json!(at));
    o.insert("amount".into(), json!(amt));
    o.insert("cur".into(), json!(cur));
    o.insert("memo".into(), json!(memo));
    Ok(o)
}

pub(crate) fn donation_rows(data: &std::path::Path) -> Vec<Value> {
    match std::fs::read(data.join("donations.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Array(a)) => a,
        _ => vec![],
    }
}

pub(crate) fn donation_save(data: &std::path::Path, rows: &[Value]) -> bool {
    let p = data.join("donations.json");
    let tmp = data.join("donations.json.tmp");
    std::fs::write(&tmp, py_dumps_indent(&Value::Array(rows.to_vec()), 0)).is_ok() && std::fs::rename(&tmp, &p).is_ok()
}

/// 💝 POST /rs/donations {at, amount, cur, memo} · PUT /rs/donations/{id} · DELETE /rs/donations/{id} (api/donation_router.py)
async fn donation_add(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let c = match donation_clean(&b) { Ok(c) => c, Err(Some(m)) => return err(StatusCode::BAD_REQUEST, &m), Err(None) => return err(StatusCode::CONFLICT, "Python 이") };
    let mut idb = [0u8; 6];
    if getrandom::getrandom(&mut idb).is_err() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let mut row = serde_json::Map::new();
    row.insert("id".into(), json!(idb.iter().map(|x| format!("{x:02x}")).collect::<String>()));
    row.extend(c);
    let _g = DON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut rows = donation_rows(&s.data);
    rows.push(Value::Object(row.clone()));
    if !donation_save(&s.data, &rows) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "저장 실패");
    }
    Json(Value::Object(row)).into_response()
}

async fn donation_edit(State(s): State<Shared>, Path(did): Path<String>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let c = match donation_clean(&b) { Ok(c) => c, Err(Some(m)) => return err(StatusCode::BAD_REQUEST, &m), Err(None) => return err(StatusCode::CONFLICT, "Python 이") };
    let _g = DON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut rows = donation_rows(&s.data);
    for r in rows.iter_mut() {
        if r.get("id").and_then(|v| v.as_str()) == Some(did.as_str()) {
            let Value::Object(m) = r else { continue };
            for (k, v) in &c {
                m.insert(k.clone(), v.clone());
            }
            let out = r.clone();
            if !donation_save(&s.data, &rows) {
                return err(StatusCode::INTERNAL_SERVER_ERROR, "저장 실패");
            }
            return Json(out).into_response();
        }
    }
    err(StatusCode::NOT_FOUND, "그 기록이 없어요")
}

async fn donation_del(State(s): State<Shared>, Path(did): Path<String>) -> Response {
    let _g = DON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let rows = donation_rows(&s.data);
    let left: Vec<Value> = rows.iter().filter(|r| r.get("id").and_then(|v| v.as_str()) != Some(did.as_str())).cloned().collect();
    if left.len() == rows.len() {
        return err(StatusCode::NOT_FOUND, "그 기록이 없어요");
    }
    if !donation_save(&s.data, &left) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "저장 실패");
    }
    Json(json!({"deleted": did})).into_response()
}

/// 📋 POST /rs/trade-notes/copy {src_id, dst_ids, kind} - 다른 거래의 근거 복사 (services/reason_copy.py copy)
async fn note_copy(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(src) = b.get("src_id").and_then(|v| v.as_i64()) else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(Value::Array(dl)) = b.get("dst_ids") else { return err(StatusCode::CONFLICT, "Python 이") };
    let Some(dst) = dl.iter().map(|v| v.as_i64()).collect::<Option<Vec<i64>>>() else { return err(StatusCode::CONFLICT, "Python 이") };
    let kind = match b.get("kind") { None | Some(Value::Null) => String::new(), Some(Value::String(k)) => k.clone(), _ => return err(StatusCode::CONFLICT, "Python 이") };
    if dst.is_empty() {
        return err(StatusCode::BAD_REQUEST, "받을 거래가 없어요");
    }
    let data = s.data.clone();
    match tokio::task::spawn_blocking(move || { let db = tgtag::open(&data)?; tgtag::copy(&db, &kind, src, &dst) }).await {
        Ok(Some((names, texts))) => Json(json!({"tags": names, "texts": texts})).into_response(),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 🏷 POST /rs/trade-tags {name, type} - 근거 만들기 (api/trade_tag.py create_tag)
async fn tag_create(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let (Some(Value::String(name)), Some(Value::String(ty))) = (b.get("name"), b.get("type")) else { return err(StatusCode::CONFLICT, "Python 이") };
    if !["entry", "exit", "loss"].contains(&ty.as_str()) {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let name = name.trim_matches(crate::tgset::py_space).to_string();
    if name.is_empty() {
        return err(StatusCode::BAD_REQUEST, "근거 이름을 넣으세요.");
    }
    let (data, ty) = (s.data.clone(), ty.clone());
    let r = tokio::task::spawn_blocking(move || -> Option<Result<Value, String>> {
        let db = tgtag::open(&data)?;
        if db.query_row("SELECT id FROM trade_tags WHERE name = ? AND type = ?", [&name, &ty], |_| Ok(())).is_ok() {
            return Some(Err(format!("'{name}' 근거가 이미 있습니다.")));
        }
        let now = tgtag::db_now();
        db.execute("INSERT INTO trade_tags (name, type, created_at) VALUES (?, ?, ?)", rusqlite::params![name, ty, now]).ok()?;
        let id = db.last_insert_rowid();
        Some(Ok(json!({"id": id, "created_at": format!("{}+00:00", now.replacen(' ', "T", 1)), "name": name, "type": ty})))
    }).await;
    match r {
        Ok(Some(Ok(v))) => Json(v).into_response(),
        Ok(Some(Err(m))) => err(StatusCode::BAD_REQUEST, &m),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 🏷 PATCH /rs/accounts/{n}/label {label} - 계좌 이름 (api/account_router.py set_account_label · services/account.py clean_label)
async fn account_label(State(s): State<Shared>, Path(n): Path<String>, body: axum::body::Bytes) -> Response {
    if n.is_empty() || n.len() > 18 || !n.bytes().all(|b| b.is_ascii_digit()) {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let num = n.parse::<i64>().map(|x| x.to_string()).unwrap_or_default();
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let raw = match b.get("label") { None | Some(Value::Null) => String::new(), Some(Value::String(t)) => t.clone(), _ => return err(StatusCode::CONFLICT, "Python 이") };
    let t: String = raw.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ").chars().take(20).collect();
    let label = if t.is_empty() { None } else { Some(t) };
    let data = s.data.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<Option<String>> {
        let db = tgtag::open(&data)?;
        let mut q = db.prepare("SELECT id, account_number FROM accounts WHERE account_number = ?").ok()?;
        let rows: Vec<(i64, String)> = q.query_map([&num], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
        drop(q);
        match rows.len() {
            0 => Some(None),
            1 => {
                db.execute("UPDATE accounts SET label = ? WHERE id = ?", rusqlite::params![label, rows[0].0]).ok()?;
                Some(Some(rows[0].1.clone()))
            }
            _ => None,
        }
    }).await;
    match r {
        Ok(Some(Some(an))) => {
            let lb = b.get("label").and_then(|v| v.as_str()).map(|raw| raw.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ").chars().take(20).collect::<String>()).filter(|x| !x.is_empty());
            Json(json!({"account_number": an, "label": lb})).into_response()
        }
        Ok(Some(None)) => err(StatusCode::NOT_FOUND, &format!("account not found: {num_disp}", num_disp = n.trim_start_matches('0').parse::<i64>().unwrap_or(0))),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// services/forecast.py cfg()
fn forecast_cfg_of(st: &Value) -> Value {
    let raw = st.get("forecast").filter(|v| pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    let en = pyfmt::truthy(raw.get("enabled"));
    let groups = match raw.get("groups") { Some(Value::Array(a)) => Value::Array(a.iter().map(|g| json!(settings::py_str(g))).collect()), _ => json!(["nasdaq", "gold"]) };
    json!({"enabled": en, "groups": groups})
}

/// 🔮 PUT /rs/live/forecast/cfg {enabled, groups} (services/forecast.py save_cfg)
async fn forecast_cfg_put(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let b = match serde_json::from_slice::<Value>(&body) { Ok(Value::Object(m)) => m, Ok(Value::Null) => serde_json::Map::new(), _ => return err(StatusCode::CONFLICT, "Python 이") };
    if s.data.join("rust_save.off").exists() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let data = s.data.clone();
    let r = tokio::task::spawn_blocking(move || -> Result<Value, settings::E> {
        let st = settings::get(&data)?;
        if st.get("forecast").map(|v| pyfmt::truthy(Some(v)) && !v.is_object()).unwrap_or(false) {
            return Err(settings::E::Unsure("모양".into()));
        }
        let mut cur = forecast_cfg_of(&st);
        for k in ["enabled", "groups"] {
            if let Some(v) = b.get(k) {
                cur[k] = v.clone();
            }
        }
        let saved = settings::update(&data, &json!({"forecast": cur}), false, None)?;
        Ok(forecast_cfg_of(&saved))
    }).await;
    match r {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(settings::E::Bad(m))) => err(StatusCode::INTERNAL_SERVER_ERROR, &m),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 🔮 PUT /rs/live/forecast/mine {group, size?, shape?, dir?, note?} (api/live_router.py forecast_mine)
async fn forecast_mine_put(State(s): State<Shared>, body: axum::body::Bytes) -> Response {
    let Ok(Value::Object(b)) = serde_json::from_slice::<Value>(&body) else { return err(StatusCode::CONFLICT, "Python 이") };
    let g = match b.get("group") { Some(v) if pyfmt::truthy(Some(v)) => settings::py_str(v), _ => String::new() };
    let mut patch = vec![];
    for (k, allowed) in [("size", ["big", "mid", "small"]), ("shape", ["trend", "mid", "box"]), ("dir", ["up", "down", "none"])] {
        match b.get(k) {
            Some(Value::String(v)) if allowed.contains(&v.as_str()) => patch.push((k.to_string(), v.clone())),
            Some(Value::Array(_)) | Some(Value::Object(_)) => return err(StatusCode::CONFLICT, "Python 이"),
            _ => {}
        }
    }
    let note = match b.get("note") { None | Some(Value::Null) => None, Some(Value::String(n)) => Some(n.clone()), _ => return err(StatusCode::CONFLICT, "Python 이") };
    let data = s.data.clone();
    match tokio::task::spawn_blocking(move || fc::set_mine(&data, &g, &patch, note.as_deref())).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(Some(m))) => err(StatusCode::BAD_REQUEST, &m),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// ntpath.splitext(파일 이름)[1] (윈도 서버 - / 와 \ 둘 다 폴더 구분)
fn win_ext(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let lead = base.len() - base.trim_start_matches('.').len();
    match base[lead..].rfind('.') {
        Some(i) => base[lead + i..].to_string(),
        None => String::new(),
    }
}

fn uuid4() -> Option<String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).ok()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Some(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
}

/// 🖼 POST /rs/notes/img (file) - 노트에 넣을 사진 (api/notes_router.py upload_img)
async fn notes_img_post(State(s): State<Shared>, mut mp: axum::extract::Multipart) -> Response {
    let mut got: Option<(String, Vec<u8>)> = None;
    while let Ok(Some(f)) = mp.next_field().await {
        if f.name() == Some("file") && got.is_none() {
            let fname = f.file_name().unwrap_or("").to_string();
            let Ok(b) = f.bytes().await else { return err(StatusCode::CONFLICT, "Python 이") };
            got = Some((fname, b.to_vec()));
        }
    }
    let Some((fname, data)) = got else { return err(StatusCode::CONFLICT, "Python 이") };
    let mut ext = win_ext(&fname).to_lowercase();
    if ext.is_empty() {
        ext = ".png".into();
    }
    if ![".png", ".jpg", ".jpeg", ".webp", ".gif"].contains(&ext.as_str()) {
        return err(StatusCode::BAD_REQUEST, "사진(png · jpg · webp · gif)만 넣을 수 있어요");
    }
    if data.len() > 10 * 1024 * 1024 {
        return err(StatusCode::BAD_REQUEST, "10MB 넘는 사진은 못 넣어요");
    }
    let dir = s.data.join("notes_img");
    let _ = std::fs::create_dir_all(&dir);
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let name = format!("n{ms}{ext}");
    if std::fs::write(dir.join(&name), &data).is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "저장 실패");
    }
    Json(json!({"name": name, "md": format!("![사진](img:{name})")})).into_response()
}

/// 🖼 DELETE /rs/trade-images/{id} - 거래 사진 하나 지우기 (api/trade_image.py 는 오류로 못 지웠음 - 기록 · 파일 같이)
async fn trade_image_del(State(s): State<Shared>, Path(id): Path<i64>) -> Response {
    let data = s.data.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<Option<Value>> {
        let c = rusqlite::Connection::open(data.join("traderos.db")).ok()?;
        c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
        let row = c.query_row("SELECT id, trade_id, file_path FROM trade_images WHERE id = ?", [id],
                              |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?))).ok();
        let Some((iid, tid, fp)) = row else { return Some(None) };
        c.execute("DELETE FROM trade_images WHERE id = ?", [iid]).ok()?;
        if let Some(f) = &fp {
            let root = data.parent().unwrap_or(&data).to_path_buf();
            let p = root.join(f);
            if p.starts_with(root.join("uploads")) && !f.contains("..") {
                let _ = std::fs::remove_file(p);
            }
        }
        Some(Some(json!({"id": iid, "trade_id": tid, "file_path": fp})))
    }).await.ok().flatten();
    match r {
        Some(Some(v)) => Json(v).into_response(),
        Some(None) => err(StatusCode::NOT_FOUND, "Note not found"),
        None => err(StatusCode::INTERNAL_SERVER_ERROR, "지우지 못했어요"),
    }
}

/// 🖼 POST /rs/trade-images/images (trade_id, files…) - 거래 사진 (api/trade_image.py upload_images)
async fn trade_images_post(State(s): State<Shared>, mut mp: axum::extract::Multipart) -> Response {
    let mut tid: Option<String> = None;
    let mut files: Vec<(String, Vec<u8>)> = vec![];
    while let Ok(Some(f)) = mp.next_field().await {
        match f.name() {
            Some("trade_id") => { let Ok(t) = f.text().await else { return err(StatusCode::CONFLICT, "Python 이") }; tid = Some(t); }
            Some("files") => {
                let fname = f.file_name().unwrap_or("").to_string();
                let Ok(b) = f.bytes().await else { return err(StatusCode::CONFLICT, "Python 이") };
                files.push((fname, b.to_vec()));
            }
            _ => {}
        }
    }
    let Some(tid) = tid.and_then(|t| { let t = t.trim().to_string(); if !t.is_empty() && t.len() < 12 && t.bytes().all(|b| b.is_ascii_digit()) { t.parse::<i64>().ok() } else { None } }) else { return err(StatusCode::CONFLICT, "Python 이") };
    if files.is_empty() || files.iter().any(|(n, _)| n.contains(['/', '\\', ':']) || n.contains("..")) {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let data = s.data.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<usize> {
        let db = tgtag::open(&data)?;
        db.query_row("SELECT 1 FROM trades WHERE id = ?", [tid], |_| Ok(())).ok()?;
        let root = data.parent().unwrap_or(&data).to_path_buf();
        let rel_dir = format!("uploads/trade_{tid}");
        std::fs::create_dir_all(root.join(&rel_dir)).ok()?;
        let tx = db.unchecked_transaction().ok()?;
        for (n, b) in &files {
            let rel = format!("{rel_dir}/{}_{n}", uuid4()?);
            std::fs::write(root.join(&rel), b).ok()?;
            tx.execute("INSERT INTO trade_images (trade_id, file_path, created_at) VALUES (?, ?, ?)", rusqlite::params![tid, rel, tgtag::db_now()]).ok()?;
        }
        tx.commit().ok()?;
        Some(files.len())
    }).await;
    match r {
        Ok(Some(n)) => Json(json!({"count": n})).into_response(),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// ✍ 카페 글 - 날짜 · 계좌 (api/journal_router.py _range · _aids) · None = Python 에게
async fn cafe_args(s: &Shared, q: &std::collections::HashMap<String, String>) -> Result<(i64, i64, Vec<Option<i64>>), Response> {
    let (Some(a), Some(b)) = (q.get("start"), q.get("end")) else { return Err(err(StatusCode::CONFLICT, "Python 이")) };
    let (Some(a), Some(b)) = (jn::parse_iso_day(a), jn::parse_iso_day(b)) else { return Err(err(StatusCode::CONFLICT, "Python 이")) };
    let num = |x: &str| -> Option<i64> { let t = x.trim(); if !t.is_empty() && t.len() < 18 && t.bytes().all(|c| c.is_ascii_digit()) { t.parse().ok() } else { None } };
    let mut nums: Vec<i64> = vec![];
    if let Some(acs) = q.get("accounts").filter(|x| !x.is_empty()) {
        for x in acs.split(',') {
            if x.trim().chars().all(|c| c.is_ascii_digit()) && !x.trim().is_empty() {
                nums.push(num(x).ok_or_else(|| err(StatusCode::CONFLICT, "Python 이"))?);
            } else if x.trim().chars().any(|c| c.is_numeric()) {
                return Err(err(StatusCode::CONFLICT, "Python 이"));
            }
        }
    }
    if nums.is_empty() {
        let an = match q.get("account_number") { None => 0, Some(v) => num(v).ok_or_else(|| err(StatusCode::CONFLICT, "Python 이"))? };
        if an == 0 {
            return Ok((a, b, vec![None]));
        }
        nums.push(an);
    }
    let mut ids = vec![];
    for n in nums {
        ids.push(Some(account_id(s, n.to_string()).await.map_err(|_| err(StatusCode::CONFLICT, "없는 계좌 - Python 이"))?));
    }
    Ok((a, b, ids))
}

/// ✍ GET /rs/journal/post?start&end&account_number&accounts (services/cafe_post.py post)
async fn cafe_post(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let (a, b, ids) = match cafe_args(&s, &q).await { Ok(v) => v, Err(e) => return e };
    let data = s.data.clone();
    match tokio::task::spawn_blocking(move || cafe::post(&data, a, b, &ids)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(Some(m))) => err(StatusCode::BAD_REQUEST, &m),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// ✍ GET /rs/journal/post/analysis (services/cafe_post.py analysis) - 묶음 요약(data/journal/*.r.json)이 있는 것만
async fn cafe_analysis(State(s): State<Shared>, axum::extract::Query(q): Q) -> Response {
    let (a, b, ids) = match cafe_args(&s, &q).await { Ok(v) => v, Err(e) => return e };
    let data = s.data.clone();
    match tokio::task::spawn_blocking(move || cafe::analysis(&data, a, b, &ids)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(Some(m))) => err(StatusCode::BAD_REQUEST, &m),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 🏦 POST /rs/hook/bank?token&name&acct - 폰 은행 알림 (src/bankhook.rs)
/// 🕐 POST /rs/market/sessions - SessionReporter EA 가 보낸 브로커 거래 시간 (services/market_watch.py put_sessions)
async fn market_sessions_put(State(s): State<Shared>, Json(v): Json<Value>) -> Response {
    let Value::Object(b) = v else { return err(StatusCode::CONFLICT, "Python 이") };
    let an = match b.get("account_number") { Some(x) if crate::pyfmt::truthy(Some(x)) => match x { Value::String(t) => t.clone(), Value::Number(_) => settings::py_str(x), _ => return err(StatusCode::CONFLICT, "Python 이") }, _ => String::new() };
    let syms = match b.get("symbols") { Some(Value::Object(m)) => m.clone(), Some(x) if !crate::pyfmt::truthy(Some(x)) => serde_json::Map::new(), None => serde_json::Map::new(), _ => return err(StatusCode::CONFLICT, "Python 이") };
    let int = |x: &Value| -> Option<i64> { match x { Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)), Value::String(_) => crate::pyfmt::int(x)?.ok(), _ => None } };
    let mut parsed = vec![];
    for (sym, wins) in &syms {
        let Value::Array(ws) = wins else { return err(StatusCode::CONFLICT, "Python 이") };
        let mut w: Vec<[i64; 2]> = vec![];
        for p in ws {
            let Some([a, b]) = p.as_array().map(|x| x.as_slice()) else { return err(StatusCode::CONFLICT, "Python 이") };
            let (Some(a), Some(b)) = (int(a), int(b)) else { return err(StatusCode::CONFLICT, "Python 이") };
            if b > a {
                w.push([a, b]);
            }
        }
        w.sort();
        let mut out: Vec<[i64; 2]> = vec![];
        for [a, b] in w {
            match out.last_mut() { Some(l) if a - l[1] <= 60 => l[1] = l[1].max(b), _ => out.push([a, b]) }
        }
        parsed.push((format!("{an}|{sym}"), out));
    }
    let path = s.data.join("market_sessions.json");
    let _g = SESS_LOCK.lock().await;
    let mut cur: serde_json::Map<String, Value> = match std::fs::read(&path) {
        Err(_) => serde_json::Map::new(),
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) { Ok(Value::Object(m)) => m, Ok(_) => return err(StatusCode::CONFLICT, "Python 이"), Err(_) => serde_json::Map::new() },
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    for (k, w) in parsed {
        cur.insert(k, json!({"w": w, "at": now}));
    }
    let Some(txt) = saves::dumps_ascii(&Value::Object(cur)) else { return err(StatusCode::CONFLICT, "Python 이") };
    let tmp = s.data.join("market_sessions.json.tmp");
    if std::fs::write(&tmp, txt).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    Json(json!({"ok": true, "symbols": syms.len()})).into_response()
}

static SESS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 🧱 POST /rs/mt5/{계좌id}/positions/{티켓}/close - 워커에게 그대로 (api/mt5_gateway_router.py close_position) · data/rust_close.on 일 때만
async fn mt5_close(State(s): State<Shared>, Path((aid, ticket)): Path<(String, String)>) -> Response {
    if !s.data.join("rust_close.on").exists() {
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let (Ok(aid), Ok(ticket)) = (aid.parse::<i64>(), ticket.parse::<i64>()) else { return err(StatusCode::CONFLICT, "Python 이") };
    let on = with_db(&s, move |c| Ok(c.query_row("SELECT lock_enabled FROM accounts WHERE id = ?", [aid], |r| r.get::<_, bool>(0)).unwrap_or(false))).await;
    match on {
        Ok(true) => {}
        Ok(false) => return err(StatusCode::NOT_FOUND, &format!("account_id={aid}에 대한 워커가 없습니다.")),
        Err(_) => return err(StatusCode::CONFLICT, "Python 이"),
    }
    let url = format!("http://127.0.0.1:{}/positions/{ticket}/close", WORKER_PORT_BASE + aid);
    let r = match s.http.post(url).timeout(std::time::Duration::from_secs(10)).send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() => return err(StatusCode::SERVICE_UNAVAILABLE, &format!("워커(account_id={aid})에 연결할 수 없습니다.")),
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response(),
    };
    let code = r.status().as_u16();
    let text = r.text().await.unwrap_or_default();
    if code != 200 {
        return err(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY), &text);
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(v) => Json(v).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response(),
    }
}

/// 📍 POST /rs/hook/tv?token= - 트레이딩뷰 웹훅 (바로 답하고 알림은 뒤에서 - src/zn.rs tv_hook)
async fn hook_tv(State(s): State<Shared>, axum::extract::Query(q): Q, body: axum::body::Bytes) -> Response {
    let head: String = String::from_utf8_lossy(&body).chars().take(120).collect();
    if s.data.join("rust_tv.off").exists() {
        zn::tv_log(&s.data, &format!("Python 으로 넘김 (rust_tv.off) | {head}"));
        return err(StatusCode::CONFLICT, "Python 이");
    }
    let secret = zn::tv_secret(&s.data);
    let tok = q.get("token").cloned().unwrap_or_default();
    let same = secret.len() == tok.len() && secret.bytes().zip(tok.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    if secret.is_empty() || !same {
        // token 값은 적지 않음 - 있었는지 · 길이만
        let why = if secret.is_empty() { "서버에 token 이 없음 (/매물대 웹훅 먼저)".to_string() } else if tok.is_empty() { "주소에 token 이 없음".to_string() } else { format!("token 이 틀림 (보낸 것 {}자)", tok.chars().count()) };
        zn::tv_log(&s.data, &format!("거절 - {why} | {head}"));
        return err(StatusCode::FORBIDDEN, "token 이 맞지 않습니다");
    }
    zn::tv_log(&s.data, &format!("받음 | {head}"));
    let raw: String = String::from_utf8_lossy(&body).chars().take(4000).collect();
    let (data, http, py) = (s.data.clone(), s.http.clone(), py_base());
    let dnow: Option<f64> = q.get("_now").and_then(|x| x.parse().ok());
    if dnow.is_some() && std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") {
        notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);     // 시험: 알림 모양 확인된 것으로
    }
    tokio::spawn(async move {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { dnow.unwrap_or(now) } else { now };
        zn::tv_hook(&data, &http, &py, &raw, now).await;
    });
    Json(json!({"ok": true, "queued": true})).into_response()
}

async fn hook_bank(State(s): State<Shared>, axum::extract::Query(q): Q, body: axum::body::Bytes) -> Response {
    let data = s.data.clone();
    let b = body.to_vec();
    match tokio::task::spawn_blocking(move || bankhook::hook(&data, &q, &b)).await {
        Ok(bankhook::Out::Ok(v)) => {
            if v["ok"] == json!(true) {
                if !crate::nopy() { let _ = s.http.post(format!("{}/internal/wallet-cache-clear", py_base())).timeout(std::time::Duration::from_secs(3)).send().await; }
            }
            Json(v).into_response()
        }
        Ok(bankhook::Out::Status(c, m)) => err(StatusCode::from_u16(c).unwrap_or(StatusCode::FORBIDDEN), &m),
        _ => err(StatusCode::CONFLICT, "Python 이"),
    }
}

/// 💝 GET /rs/donations - {rows (최근 순), now, total {month, year, all}, count} (services/donation.py)
async fn donations(State(s): State<Shared>) -> Response {
    match donations_value(&s.data) {
        Some(v) => Json(v).into_response(),
        None => err(StatusCode::CONFLICT, "파일이 애매함 - Python 이 답함"),
    }
}

/// 기부 기록 계산 (웹 · 텔레그램 /기부 같이 씀) - 애매하면 None
pub(crate) fn donations_value(data: &std::path::Path) -> Option<Value> {
    let rows: Vec<Value> = match std::fs::read(data.join("donations.json")) {
        Err(_) => vec![],
        Ok(b) => match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Array(a)) => a,
            Ok(_) => vec![],
            Err(_) => return None,
        },
    };
    // 모든 줄이 {at: 글자, cur: 글자, amount: 숫자} 일 때만 (아니면 Python 이 - 오류 모양까지 같게)
    for r in &rows {
        if !(r.get("at").map(|v| v.is_string()).unwrap_or(false) && r.get("cur").map(|v| v.is_string()).unwrap_or(false) && r.get("amount").map(|v| v.is_number()).unwrap_or(false)) {
            return None;
        }
    }
    let mut sorted = rows.clone();
    sorted.sort_by(|a, b| b["at"].as_str().unwrap_or("").cmp(a["at"].as_str().unwrap_or("")));   // 안정 정렬 · 최근 순 (Python sorted reverse=True 와 같음)
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let (y, m, d) = lock::civil_from_days(now.div_euclid(86_400));
    let r = now.rem_euclid(86_400);
    let now_s = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}", r / 3600, r % 3600 / 60);
    let sums = |prefix: &str| {
        let mut out = serde_json::Map::new();
        for r in &sorted {
            if r["at"].as_str().unwrap().starts_with(prefix) {
                let c = r["cur"].as_str().unwrap().to_string();
                let prev = out.get(&c).and_then(|v| v.as_f64()).unwrap_or(0.0);
                out.insert(c, json!(round2(prev + r["amount"].as_f64().unwrap_or(0.0))));
            }
        }
        Value::Object(out)
    };
    let total = json!({"month": sums(&format!("{y:04}-{m:02}")), "year": sums(&format!("{y:04}")), "all": sums("")});
    Some(json!({"rows": sorted, "now": now_s, "total": total, "count": rows.len()}))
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
    let partial = nopy();
    match with_db(&s, move |c| trades::balance_before(c, y, m, n, partial)).await {
        Ok(Ok(Some(mut v))) => {
            if let Some(aid) = v.as_object_mut().and_then(|o| o.remove("account_id")).and_then(|x| x.as_i64()) {
                tb::kick(&s.data, &s.http, aid);
            }
            Json(v).into_response()
        }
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
        .route("/rs/trade-tags", get(trade_tags).put(trade_tags_replace).post(tag_create))
        .route("/rs/trade-tags/usage", get(trade_tags_usage))
        .route("/rs/trade-notes", axum::routing::put(trade_note_update))
        .route("/rs/trade-tags/{id}", axum::routing::put(trade_tag_rename).delete(trade_tag_delete))
        .route("/rs/trade-tags/apply", axum::routing::post(trade_tags_apply))
        .route("/rs/trade-groups", axum::routing::post(group_make))
        .route("/rs/trade-groups/remove", axum::routing::post(group_remove))
        .route("/rs/trade-groups/loss-aversion", axum::routing::post(group_loss_aversion))
        .route("/rs/accounts/{number}/positions", get(positions))
        .route("/rs/debug/retrace", axum::routing::post(debug_retrace))
        .route("/rs/lock/state", axum::routing::post(lock_state))
        .route("/rs/ea/{id}", get(|State(s): State<Shared>, Path(id): Path<i64>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>| async move {
            let started = q.get("started").and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
            Json(json!({"on": ea::on(&s.data), "state": ea::state(&s.data, id, started), "version_info": ea::version_info(&s.data, id)}))
        }))
        .route("/rs/update/apply", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            let src = v.get("source").and_then(|x| x.as_str()).unwrap_or("관리 화면").to_string();
            match rupdate::start_apply(&s.data, &s.http, &py_base(), &src) {
                Ok(()) => Json(json!({"ok": true})).into_response(),
                Err(e) => err(StatusCode::BAD_REQUEST, &e),
            }
        }))
        .route("/rs/lock/off", axum::routing::post(|| async { lockx::turn_off("Python 이 Rust 판단과 다르다고 함"); "ok" }))
        .route("/rs/settings/update", axum::routing::post(settings_update))
        .route("/rs/chart/{kind}", axum::routing::post(chart_route))
        .route("/rs/settings/defaults", get(|| async { Json(settings::defaults().clone()) }))
        .route("/rs/trades", get(trades_list))
        .route("/rs/trades/{trade_id}", get(trade_one))
        .route("/rs/accounts/default", get(account_default))
        .route("/rs/backtest/{key}/tags", get(backtest_tags).put(backtest_tags_put))
        .route("/rs/trade-lock/phrases", get(lock_phrases).post(lock_phrase_add))
        .route("/rs/trade-lock/phrases/random", get(lock_phrase_random))
        .route("/rs/trade-lock/phrases/{id}", axum::routing::delete(lock_phrase_del))
        .route("/rs/guide", get(guide_list))
        .route("/rs/guide/{name}", get(guide_page))
        .route("/rs/donations", get(donations).post(donation_add))
        .route("/rs/live/forecast/cfg", axum::routing::put(forecast_cfg_put))
        .route("/rs/live/forecast/mine", axum::routing::put(forecast_mine_put))
        .route("/rs/journal/post", get(cafe_post))
        .route("/rs/hook/bank", axum::routing::post(hook_bank))
        .route("/rs/journal/post/analysis", get(cafe_analysis))
        .route("/rs/notes/img", axum::routing::post(notes_img_post).layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024)))
        .route("/rs/trade-images/images", axum::routing::post(trade_images_post).layer(axum::extract::DefaultBodyLimit::max(256 * 1024 * 1024)))
        .route("/rs/accounts/{account_number}/label", axum::routing::patch(account_label))
        .route("/rs/donations/{did}", axum::routing::put(donation_edit).delete(donation_del))
        .route("/rs/trade-images/{id}", axum::routing::delete(trade_image_del))
        .route("/rs/accounts/balance", get(account_balance))
        .route("/rs/accounts/{number}/withdraw-rule", get(withdraw_rule_route))
        .route("/rs/accounts", get(accounts_list).post(account_create))
        .route("/rs/accounts/{number}/equity-drawdown", get(equity_drawdown))
        .route("/rs/accounts/balances", get(account_balances))
        .route("/rs/accounts/{number}/grid/list", get(grid_list))
        .route("/rs/rates", get(rates))
        .route("/rs/accounts/{number}/monthly-report", get(monthly_report))
        .route("/rs/accounts/{number}/annual-report", get(annual_report))
        .route("/rs/trades/balance-before", get(trades_balance))
        .route("/rs/trades/annual", get(trades_annual))
        .route("/rs/live/prefs", get(live_prefs).put(live_prefs_put))
        .route("/rs/live/drawings/{group}", get(live_drawings).put(live_drawings_put))
        .route("/rs/notes", get(notes_get).put(notes_put))
        .route("/rs/notes/img/{name}", get(notes_img))
        .route("/rs/accounts/lots", get(accounts_lots))
        .route("/rs/trade-groups/{group_id}", get(trade_group).delete(group_delete))
        .route("/rs/lock/loss-events", get(loss_events))
        .route("/rs/trade-notes/sources", get(note_sources))
        .route("/rs/trade-notes/copy", axum::routing::post(note_copy))
        .route("/rs/fx", get(fx_get).put(fx_put))
        .route("/rs/mt5/{account_id}/positions", get(mt5_positions))
        .route("/rs/mt5/positions/all", get(mt5_positions_all))
        .route("/rs/live/forecast", get(live_forecast))
        .route("/rs/journal/rank", get(journal_rank))
        .route("/rs/journal/periods", get(journal_periods))
        .route("/rs/live/retrace", get(live_retrace))
        .route("/rs/live/regime", get(live_regime))
        .route("/rs/hook/tv", axum::routing::post(hook_tv))
        .route("/rs/mt5/{aid}/positions/{ticket}/close", axum::routing::post(mt5_close))
        .route("/rs/trades/collect", get(|State(s): State<Shared>, axum::extract::Query(q): Q| async move {
            if s.data.join("rust_collect.off").exists() {
                return err(StatusCode::CONFLICT, "Python 이");
            }
            match coll::collect(&s.data, &s.http, &q).await {
                coll::Out::Ok(v) => Json(v).into_response(),
                coll::Out::Status(c, m) => err(StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_GATEWAY), &m),
                coll::Out::Raw500 => (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response(),
                coll::Out::Py => err(StatusCode::CONFLICT, "Python 이"),
            }
        }))
        .route("/rs/accounts/{n}/mt5", axum::routing::patch(|State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, axum::extract::Query(q): Q| async move {
            let (Ok(n), Some(on)) = (n.parse::<i64>(), fa_bool(q.get("on"))) else { return err(StatusCode::CONFLICT, "Python 이") };
            match acct::set_mt5(&s.data, &s.http, n, on).await {
                acct::Web::Ok(v) => Json(v).into_response(),
                acct::Web::Err(c, m) => err(StatusCode::from_u16(c).unwrap_or(StatusCode::CONFLICT), &m),
                acct::Web::Py => err(StatusCode::CONFLICT, "Python 이"),
            }
        }))
        .route("/rs/accounts/{n}/default", axum::routing::patch(|State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>| async move {
            let Ok(n) = n.parse::<i64>() else { return err(StatusCode::CONFLICT, "Python 이") };
            match acct::set_default(&s.data, &s.http, n).await {
                acct::Web::Ok(v) => Json(v).into_response(),
                acct::Web::Err(c, m) => err(StatusCode::from_u16(c).unwrap_or(StatusCode::CONFLICT), &m),
                acct::Web::Py => err(StatusCode::CONFLICT, "Python 이"),
            }
        }))
        .route("/rs/admin/api/ping", get(|State(s): State<Shared>, headers: axum::http::HeaderMap| async move {
            // 관리 화면이 열려 있다는 표시 (admin_router.ping) - 이 PC 에서 연 것이면 시각을 남김 (서버가 다시 켜질 때 브라우저를 또 열지 않게 - admin_app.py)
            let local = headers.get("x-admin-local").and_then(|v| v.to_str().ok()) == Some("1");
            if local {
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
                let _ = std::fs::write(s.data.join("admin_page_seen.txt"), t.to_string());
            }
            Json(json!({"ok": true, "remote": !local})).into_response()
        }))
        .route("/rs/acct/run", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if !acct::on(&s.data) {
                return err(StatusCode::CONFLICT, "rust_acct 꺼짐");
            }
            let Some(aid) = v["account_id"].as_i64() else { return err(StatusCode::BAD_REQUEST, "account_id") };
            let act = v["action"].as_str().unwrap_or("").to_string();
            if !["start", "stop", "restart_terminal"].contains(&act.as_str()) {
                return err(StatusCode::BAD_REQUEST, "action");
            }
            let r = acct::run_tracked(&s.data, &s.http, aid, &act).await;
            match r {
                Ok(x) => Json(json!({"ok": true, "r": x})).into_response(),
                Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e),
            }
        }))
        .route("/rs/accounts/{n}/simulate-trades", axum::routing::post(|State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, Json(v): Json<Value>| async move {
            if n.parse::<i64>().is_err() {
                return err(StatusCode::CONFLICT, "Python 이");
            }
            let n = n.parse::<i64>().unwrap().to_string();
            match simu::simulate_trades(&s.data, &s.http, &n, &v).await {
                simu::Sim::Ok(x) => Json(x).into_response(),
                simu::Sim::Bad(m) => err(StatusCode::BAD_REQUEST, m),
                simu::Sim::Py => err(StatusCode::CONFLICT, "Python 이"),
            }
        }))
        .route("/rs/live/regime/cfg", axum::routing::put(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            let d = s.data.clone();
            match tokio::task::spawn_blocking(move || rg::save_cfg(&d, &v)).await.ok().flatten() {
                Some(c) => Json(c).into_response(),
                None => err(StatusCode::CONFLICT, "Python 이"),
            }
        }))
        .route("/rs/live/regime/manual", axum::routing::put(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            let now = if std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1") { v.get("_now").and_then(|x| x.as_f64()).unwrap_or(now) } else { now };
            match rg::manual_put(&s.data, &s.http, &v, now).await {
                rg::Manual::Ok(c) => Json(c).into_response(),
                rg::Manual::Bad => (StatusCode::BAD_REQUEST, Json(json!({"detail": "종목 · 판단을 확인하세요"}))).into_response(),
                rg::Manual::Py => err(StatusCode::CONFLICT, "Python 이"),
            }
        }))
        .route("/rs/live/{account_number}", get(live_snap))
        .route("/rs/zones/compute", get(zones_compute))
        .route("/rs/zones/source", get(zones_source_get).put(zones_source_put))
        .route("/rs/signals/bad", get(|State(s): State<Shared>| async move { Json(json!({"mode": sig::bad_mode(&s.data), "n": sig::BAD_N})).into_response() })
            .put(|State(s): State<Shared>, Json(v): Json<Value>| async move {
                match v["mode"].as_str().filter(|m| ["mark", "quiet", "skip"].contains(m)) {
                    Some(m) => {
                        sig::set_bad_mode(&s.data, m);
                        Json(json!({"mode": sig::bad_mode(&s.data), "n": sig::BAD_N})).into_response()
                    }
                    None => err(StatusCode::BAD_REQUEST, "mode 는 mark · quiet · skip"),
                }
            }))
        .route("/rs/signals/stats", get(|State(s): State<Shared>, axum::extract::Query(q): Q| async move {
            let days = q.get("days").and_then(|x| x.parse::<f64>().ok()).unwrap_or(30.0).clamp(1.0, 365.0);
            let g = q.get("group").filter(|x| !x.is_empty() && x.as_str() != "all").cloned();
            let src = q.get("src").filter(|x| x.as_str() == "live" || x.as_str() == "back").cloned();
            let sess = q.get("sess").filter(|x| ["asia", "europe", "us"].contains(&x.as_str())).cloned();
            let ev = q.get("ev").filter(|x| x.as_str() == "near" || x.as_str() == "far").cloned();
            let conf = q.get("conf").filter(|x| x.as_str() == "multi" || x.as_str() == "single").cloned();
            Json(sig::stats_f(&s.data, days, g.as_deref(), src.as_deref(), sess.as_deref(), ev.as_deref(), conf.as_deref())).into_response()
        }))
        .route("/rs/signals/backfill", axum::routing::post(|State(s): State<Shared>, body: axum::body::Bytes| async move {
            let days = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v["days"].as_i64()).unwrap_or(30).clamp(1, 90);
            let (d, h) = (s.data.clone(), s.http.clone());
            tokio::spawn(async move {
                match sig::backfill(&d, &h, days).await {
                    Ok(n) => { sig::log(&d, &format!("백필 {days}일 - {n}개")); sig::score_once(&d, &h).await; }
                    Err(e) => sig::log(&d, &format!("백필 실패 - {e}")),
                }
            });
            Json(json!({"started": true, "days": days})).into_response()
        }))
        .route("/rs/admin/api/zones/source", get(zones_source_get).put(zones_source_put))
        .route("/rs/live/{account_number}/edge", get(live_edge))
        .route("/rs/live/{account_number}/boxes", get(live_boxes))
        .route("/rs/journal/chart/{key}", get(journal_chart))
        .route("/rs/analysis/{account_number}", get(analysis))
        .route("/rs/accounts/{account_number}/grid/plan", axum::routing::post(grid_plan))
        .route("/rs/accounts/{account_number}/grid/detail", get(grid_detail))
        .route("/rs/accounts/{account_number}/grid/execute", axum::routing::post(grid_execute))
        .route("/rs/accounts/{account_number}/grid/close", axum::routing::post(|State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, b: axum::body::Bytes| async move { order_post(s, n, b, "grid_close").await }))
        .route("/rs/accounts/{account_number}/positions/set-sl", axum::routing::post(|State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, b: axum::body::Bytes| async move { order_post(s, n, b, "set_sl").await }))
        .route("/rs/accounts/{account_number}/positions/set-tp", axum::routing::post(|State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, b: axum::body::Bytes| async move { order_post(s, n, b, "set_tp").await }))
        .route("/rs/lock/confirm", axum::routing::post(|State(s): State<Shared>, b: axum::body::Bytes| async move { lock_write(s, b, "confirm").await }))
        .route("/rs/lock/manual-lock", axum::routing::post(|State(s): State<Shared>, b: axum::body::Bytes| async move { lock_write(s, b, "manual").await }))
        .route("/rs/live/{account_number}/close", axum::routing::post(|State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, b: axum::body::Bytes| async move { order_post(s, n, b, "live_close").await }))
        .route("/rs/live/{account_number}/market", axum::routing::post(|State(s): State<Shared>, axum::extract::Path(n): axum::extract::Path<String>, b: axum::body::Bytes| async move { order_post(s, n, b, "market").await }))
        .route("/rs/analysis/{account_number}/excursions", axum::routing::post(analysis_ex))
        .route("/rs/live/{account_number}/scenario", get(live_scenario))
        .route("/rs/accounts/{account_number}/simulate", get(simulate))
        .route("/rs/live/{account_number}/at", get(live_at))
        .route("/rs/journal", get(journal_day))
        .route("/rs/accounts/{account_number}/liquidation", get(liquidation))
        .route("/rs/accounts/{account_number}/risk-summary", get(risk_summary))
        .route("/rs/accounts/{account_number}/grid/ktr", get(grid_ktr))
        .route("/rs/accounts/{account_number}/grid/ma120", get(grid_ma120).put(ma120_put))
        .route("/rs/accounts/{account_number}/grid/ktr-table", get(grid_ktr_table))
        .route("/rs/journal/png/{key}", get(journal_png))
        .route("/rs/journal/note/{key}", get(journal_note))
        .route("/rs/live/{account_number}/check", get(live_check))
        .route("/rs/market/sessions", get(market_sessions).post(market_sessions_put))
        .route("/rs/debug/trade-after", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            // 🧾 시험용: EA 체결 보고 모양 + trade_id → tshadow::tell_python (청산 정보 · Python 에게 부탁)
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let tid = v["trade_id"].as_i64().unwrap_or(0);
            let Some(d) = tshadow::parse(v["ea"].to_string().as_bytes()) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "모양") };
            tshadow::tell_python(&s.data, &s.http, &py_base(), &d, tid).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/entry-note", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let (aid, sym, side, px, now) = (v["aid"].as_i64().unwrap_or(1), v["symbol"].as_str().unwrap_or(""), v["side"].as_str().unwrap_or(""), v["price"].as_f64().unwrap_or(0.0), v["now"].as_f64().unwrap_or(0.0));
            let r = match v["kind"].as_str() {
                Some("week_low") => en::week_low(&s.data, &s.http, aid, sym, side, px, now).await,
                Some("countertrend") => en::countertrend(&s.data, &s.http, aid, sym, side, px, now).await,
                Some("zones") => zn::entry_note(&s.data, &s.http, aid, sym, side, px, v["vol"].as_f64().unwrap_or(0.0), v["cs"].as_f64(), v["bal"].as_f64().unwrap_or(0.0), now).await,
                Some("edge_check") => et::warn_note(&s.data, &s.http, aid, sym, side, now).await,
                Some("avoid_zone") => en::avoid_zone(&s.data, &s.http, aid, sym, side, px, now).await,
                Some("size_rule") => en::size_rule(&s.data, aid, sym, side, v["vol"].as_f64().unwrap_or(0.0), v["positions"].as_array().map(|a| a.as_slice()).unwrap_or(&[])),
                _ => None,
            };
            Json(json!(r)).into_response()
        }))
        .route("/rs/debug/trade-msg", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let Some(d) = tshadow::parse(v["ea"].to_string().as_bytes()) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "모양") };
            let kst = crate::lock::from_wall_pub(d.time * 1_000_000);
            let r = tn::trade_message(&s.data, &s.http, v["aid"].as_i64().unwrap_or(1), v["num"].as_str().unwrap_or("1"), v["trade_id"].as_i64().unwrap_or(0), &d, kst).await;
            Json(json!(r.map(|(a, b, c)| json!([a, b, c])))).into_response()
        }))
        .route("/rs/debug/trade-group", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let mut items: Vec<tn::Item> = vec![];
            for it in v["items"].as_array().cloned().unwrap_or_default() {
                let Some(d) = tshadow::parse(it["ea"].to_string().as_bytes()) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "모양") };
                let kst = crate::lock::from_wall_pub(d.time * 1_000_000);
                items.push((it["trade_id"].as_i64().unwrap_or(0), d, kst));
            }
            let aid = v["aid"].as_i64().unwrap_or(1);
            if v["what"] == "sim" {
                let ms: Vec<f64> = v["mults"].as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).collect()).unwrap_or_default();
                return Json(json!(tn::mult_lines(&s.data, &s.http, aid, &items, &ms).await)).into_response();
            }
            let r = tn::group_message(&s.data, &s.http, aid, v["num"].as_str().unwrap_or("1"), &items).await;
            Json(json!(r.map(|(a, b, c)| json!([a, b, c])))).into_response()
        }))
        .route("/rs/debug/guide-open", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            if v["reset"].as_bool().unwrap_or(false) { gd::reset_open(); }
            if let Some(a) = v["script"].as_array() { gd::script(a.iter().filter_map(|x| x.as_f64()).collect()); }
            gd::on_open(s.data.clone(), s.http.clone(), py_base(), v["aid"].as_i64().unwrap_or(1), v["num"].as_str().unwrap_or("1").into(),
                        v["symbol"].as_str().unwrap_or("").into(), v["side"].as_str().unwrap_or("").into(), v["volume"].as_f64().unwrap_or(0.0), v["now"].as_i64().unwrap_or(0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/tag-apply", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let ids: Vec<i64> = v["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
            let names: Vec<String> = v["names"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let d = s.data.clone();
            let _ = tokio::task::spawn_blocking(move || tgu::apply_pub(&d, &ids, &names)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/tag-guess", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            if v["apply"].as_bool().unwrap_or(false) {
                tgu::on_open(s.data.clone(), s.http.clone(), v["aid"].as_i64().unwrap_or(1), v["trade_id"].as_i64().unwrap_or(0), v["symbol"].as_str().unwrap_or("").into(),
                             v["side"].as_str().unwrap_or("").into(), v["price"].as_f64().unwrap_or(0.0), v["magic"].as_i64().unwrap_or(0));
                return Json(json!({"ok": true})).into_response();
            }
            let r = tgu::guess_pub(&s.data, &s.http, v["aid"].as_i64().unwrap_or(1), v["symbol"].as_str().unwrap_or(""), v["buy"].as_bool().unwrap_or(true), v["price"].as_f64().unwrap_or(0.0)).await;
            Json(json!(r)).into_response()
        }))
        .route("/rs/debug/addon-eval", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            ad::eval_pub(&s.data, &s.http, &py_base(), v["aid"].as_i64().unwrap_or(1), v["num"].as_str().unwrap_or("1"), v["symbol"].as_str().unwrap_or(""), v["side"].as_str().unwrap_or("")).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/addon-btn", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let r = ad::button(&s.data, &s.http, &py_base(), v["d"].as_str().unwrap_or(""), v["cid"].as_str().unwrap_or(""), &v["mid"]).await;
            Json(json!({"answer": r, "keys": ad::prop_keys()})).into_response()
        }))
        .route("/rs/tg/pending", axum::routing::post(|Json(v): Json<Value>| async move {
            // Python 이 '입력 기다리는 중'을 넣고 뺄 때 (services/telegram_live.py _Pending) - 같은 PC 안에서만 (8200)
            let cid = v["cid"].as_str().unwrap_or("").to_string();
            if cid.is_empty() { return err(StatusCode::UNPROCESSABLE_ENTITY, "cid"); }
            tgp::mirror(&cid, &v["entry"]);
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/tg-pending", axum::routing::get(|| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            Json(tgp::dump()).into_response()
        }))
        .route("/rs/debug/tgp", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let base = std::env::var("TRADEROS_TG_API").unwrap_or_default();
            let pt = tgp::Tg { data: &s.data, http: &s.http, py: &py_base(), tg: &s.http, base: &base, token: "TEST" };
            let cid = v["cid"].as_str().unwrap_or("-1");
            let did = match v["act"].as_str().unwrap_or("") {
                "start" => tgp::start_unlock(&pt, cid, v["aid"].as_i64()).await,
                "cancel" => tgp::cancel(&pt, cid).await,
                _ => tgp::on_text(&pt, cid, v["text"].as_str().unwrap_or(""), v["date"].as_i64().unwrap_or(0)).await,
            };
            Json(json!({"did": did, "pending": tgp::get(cid)})).into_response()
        }))
        .route("/rs/debug/tpos", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            if !v["observe"].is_null() { tn::observe(v["aid"].as_i64().unwrap_or(1), &v["observe"]); return Json(json!({"ok": true})).into_response(); }
            let base = std::env::var("TRADEROS_TG_API").unwrap_or_default();
            let st = settings::get(&s.data).unwrap_or(Value::Null);
            let py = py_base();
            let c = tpos::Ctx { data: &s.data, http: &s.http, py: &py, tg: &s.http, base: &base, token: "TEST", st: &st };
            let cid = v["cid"].as_str().unwrap_or("-1");
            let ans = match v["act"].as_str().unwrap_or("") {
                "btn" => json!(tpos::button(&c, cid, v["d"].as_str().unwrap_or("")).await),
                "calc" => json!(tpos::calc(&c, cid, v["d"].as_str().unwrap_or("")).await),
                "show" => { tpos::show(&c, cid).await; Value::Null }
                _ => {
                    let pt = tgp::Tg { data: &s.data, http: &s.http, py: &py, tg: &s.http, base: &base, token: "TEST" };
                    json!(tgp::on_text(&pt, cid, v["text"].as_str().unwrap_or(""), 0).await)
                }
            };
            Json(json!({"answer": ans, "pending": tgp::get(cid)})).into_response()
        }))
        .route("/rs/admin/api/logs", get(admin::logs))
        .route("/rs/admin/api/events", get(admin::events))
        .route("/rs/events/week", get(admin::events))
        .route("/rs/symbols", get(admin::symbols))
        .route("/rs/debug-check", get(|| async { Json(json!({"debug_mode": true})) }))
        .route("/rs/admin/api/settings", get(admin::settings).put(admin::settings_put))
        .route("/rs/admin/api/guidelines/to-phrases", axum::routing::post(admin::guidelines_to_phrases))
        .route("/rs/admin/api/guidelines/test", axum::routing::post(admin::guidelines_test))
        .route("/rs/admin/api/alerts/test", axum::routing::post(admin::alerts_test))
        .route("/rs/admin/api/access", get(admin::access_get).put(admin::access_put))
        .route("/rs/admin/api/admin-remote", get(admin::admin_remote_get).put(admin::admin_remote_put))
        .route("/rs/admin/api/settings/defaults", get(admin::settings_defaults))
        .route("/rs/admin/api/guidelines", get(admin::guidelines).put(admin::guidelines_put))
        .route("/rs/admin/api/phrases/defaults", get(admin::phrase_defaults).post(admin::phrase_defaults_put))
        .route("/rs/admin/api/no-avg", get(admin::no_avg).put(admin::no_avg_put))
        .route("/rs/admin/api/alerts", get(admin::alerts).put(admin::alerts_put))
        .route("/rs/admin/api/logs/{name}", get(admin::log_read))
        .route("/rs/admin/api/brokers", get(admin::brokers))
        .route("/rs/admin/api/phrases", get(admin::phrases).post(admin::phrase_add))
        .route("/rs/admin/api/phrases/{id}", axum::routing::patch(admin::phrase_weight).delete(admin::phrase_delete))
        .route("/rs/admin/api/phrases/to-guidelines", axum::routing::post(admin::phrases_to_guidelines))
        .route("/rs/admin/api/accounts", get(admin::accounts_list).post(admin::account_add))
        .route("/rs/admin/api/telegram/test", axum::routing::post(admin::telegram_test))
        .route("/rs/admin/api/telegram/updates", get(admin::telegram_updates))
        .route("/rs/admin/api/update/downloads", get(admin::update_downloads))
        .route("/rs/admin/api/update/apply", axum::routing::post(admin::update_apply))
        .route("/rs/admin/api/accounts/{id}/unlock-phrase", get(admin::unlock_phrase))
        .route("/rs/admin/api/status", get(admin::status))
        .route("/rs/admin/api/accounts/{id}", axum::routing::patch(admin::account_edit).delete(admin::account_delete))
        .route("/rs/admin/api/accounts/{id}/restart-mt5", axum::routing::post(admin::account_restart))
        .route("/rs/admin/api/accounts/{id}/unlock", axum::routing::post(admin::account_unlock))
        .route("/rs/admin/api/accounts/{id}/loss-limit-release", axum::routing::post(admin::loss_release))
        .route("/rs/admin/api/accounts/{id}/loss-limit-reset", axum::routing::post(admin::loss_reset))
        .route("/rs/admin/api/telegram/chats", get(admin::telegram_chats))
        .route("/rs/admin/api/wallets", axum::routing::put(admin::wallets_put).get(admin::wallets_get))
        .route("/rs/admin/api/wallets/bank", axum::routing::post(admin::wallets_bank))
        .route("/rs/admin/api/update", get(admin::update_summary))
        .route("/rs/admin/api/update/source", get(admin::update_source_get).put(admin::update_source_put))
        .route("/rs/mt5/config", axum::routing::post(|State(s): State<Shared>| async move {
            // 🖥 config.ini · 프리셋 만들기 (src/mt5.rs) - data/rust_mt5.on 이 없으면 409 → Python 이 직접
            if !mt5run::enabled(&s.data) { return err(StatusCode::CONFLICT, "rust_mt5 꺼짐"); }
            let d = s.data.clone();
            match tokio::task::spawn_blocking(move || mt5::generate_configs(&d)).await {
                Ok(Ok(v)) => Json(json!({"ok": true, "accounts": v})).into_response(),
                Ok(Err(e)) => err(StatusCode::CONFLICT, &e),
                Err(_) => err(StatusCode::CONFLICT, "실패"),
            }
        }))
        .route("/rs/mt5/launch", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move { mt5_job(s, v, false).await }))
        .route("/rs/mt5/restart", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move { mt5_job(s, v, true).await }))
        .route("/rs/mt5/alive", get(|axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>| async move {
            let pid: u32 = q.get("pid").and_then(|x| x.parse().ok()).unwrap_or(0);
            let a = pid != 0 && tokio::task::spawn_blocking(move || mt5run::alive(pid)).await.unwrap_or(false);
            Json(json!({"alive": a})).into_response()
        }))
        .route("/rs/debug/savereal", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            Json(match saves::local(&s.data, &v) { saves::Saved::Ok(v) => v, saves::Saved::Bad(m) => json!({"bad": m}), saves::Saved::Py => json!({"py": true}) }).into_response()
        }))
        .route("/rs/debug/save", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            Json(saves::dry(&s.data, &v)).into_response()
        }))
        .route("/rs/debug/mt5", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let p = |k: &str| std::path::PathBuf::from(v[k].as_str().unwrap_or(""));
            let root = mt5::terminal_root();
            let r = match v["act"].as_str().unwrap_or("") {
                "gen" => match mt5::generate_configs(&s.data) { Ok(x) => json!(x), Err(e) => json!({"err": e}) },
                "prepare" => { mt5::prepare(&s.data, 1, &p("data_dir"), &p("terminal_dir"), v["running"].as_bool().unwrap_or(false), &root); json!(true) }
                "find" => json!(mt5::find_data_dir(&p("terminal_dir"), &root).map(|x| x.to_string_lossy().to_string())),
                "ready" => json!([mt5::webrequest_ready(&p("data_dir")), mt5::has_webrequest_donor(&p("data_dir"), &root)]),
                "session_text" => json!(mt5::session_chart_text(v["symbol"].as_str().unwrap_or(""), &[], v["ms"].as_i64().unwrap_or(0))),
                _ => json!(null),
            };
            Json(json!({"r": r})).into_response()
        }))
        .route("/rs/debug/bars", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let st = settings::get(&s.data).unwrap_or(Value::Null);
            let Some((days, groups, fine)) = bars::parse(&st, v["arg"].as_str().unwrap_or("")) else { return Json(Value::Null).into_response() };
            let mut out = vec![];
            if v["build"].as_bool() == Some(true) {
                let sets: Vec<Vec<String>> = if fine { groups.iter().map(|g| vec![g.clone()]).collect() } else { vec![groups.clone()] };
                for gs in sets {
                    out.push(match bars::build(&s.data, &s.http, days, &gs, if fine { &bars::FINE_P } else { &bars::TFS_P }).await {
                        Ok((z, l)) => json!({"zip": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, z), "lines": l}),
                        Err(e) => json!({"err": crate::tg::command_error_text(&e)}),
                    });
                }
            }
            Json(json!({"days": days, "groups": groups, "fine": fine, "out": out})).into_response()
        }))
        .route("/rs/debug/wxcmd", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            Json(json!({"out": weather::cmd(&s.data, &s.http, v["arg"].as_str().unwrap_or("")).await})).into_response()
        }))
        .route("/rs/debug/wxbtn", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let base = std::env::var("TRADEROS_TG_API").unwrap_or_default();
            Json(json!({"ans": weather::button(&s.data, &s.http, &s.http, &base, "T", "777", v["d"].as_str().unwrap_or(""), &v["msg"]).await})).into_response()
        }))
        .route("/rs/debug/notes", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            Json(json!({"out": tgcmd::notes_cmd(&s.data, v["arg"].as_str().unwrap_or(""))})).into_response()
        }))
        .route("/rs/debug/ktr7", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let base = std::env::var("TRADEROS_TG_API").unwrap_or_default();
            let mid = v.get("mid").cloned().filter(|x| !x.is_null());
            Json(json!({"ok": ktrbrief::cmd(&s.data, &s.http, &s.http, &base, "T", "777", v["arg"].as_str().unwrap_or(""), mid).await})).into_response()
        }))
        .route("/rs/debug/flows", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            let py = py_base();
            equity::flows_local(&s.data, &s.http, &py, v["d"].as_array().cloned().unwrap_or_default().as_slice(), v["w"].as_array().cloned().unwrap_or_default().as_slice()).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/rgstats", axum::routing::post(|State(s): State<Shared>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let d = s.data.clone();
            let v = tokio::task::spawn_blocking(move || rg::stats_compute(&d)).await.ok().flatten();
            Json(json!({"out": v})).into_response()
        }))
        .route("/rs/debug/size", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            Json(json!({"text": en::cmd_size(&s.data, v["arg"].as_str().unwrap_or(""))})).into_response()
        }))
        .route("/rs/debug/fcm", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let r = fcm::send(&s.data, &s.http, v["title"].as_str().unwrap_or(""), v["body"].as_str().unwrap_or(""), v["payload"].as_str().unwrap_or("{}")).await;
            Json(match r { fcm::Sent::Ok => json!({"ok": true}), fcm::Sent::Before(e) => json!({"before": e}), fcm::Sent::After(e) => json!({"after": e}) }).into_response()
        }))
        .route("/rs/debug/batch", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            blog::debug_set(&v);
            Json(json!(blog::report(&settings::get(&s.data).unwrap_or(Value::Null)))).into_response()
        }))
        .route("/rs/debug/lvmenu", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let d = v["data"].as_str().unwrap_or("");
            if d.is_empty() { return Json(json!(tgset::live_menu(&settings::get(&s.data).unwrap_or(Value::Null)))).into_response(); }
            Json(json!(tgset::lv_button(&s.data, d).await)).into_response()
        }))
        .route("/rs/debug/tgset", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            if v["lv"].as_bool() == Some(true) { lvl::RUNNING.store(true, std::sync::atomic::Ordering::SeqCst); notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst); }
            let tg = reqwest::Client::new();
            let py = py_base();
            let ctx = tgset::Ctx { data: &s.data, http: &s.http, py: &py, tg: &tg, base: v["base"].as_str().unwrap_or(""), token: "T", chat: "555" };
            Json(json!(tgset::handle(&ctx, v["text"].as_str().unwrap_or(""), v["arg"].as_str().unwrap_or(""), true).await)).into_response()
        }))
        .route("/rs/debug/lk", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            if let Some(c) = v.get("cfg") { front::remember_cfg(c, &[]); }
            let py = py_base();
            if let Some(d) = v["button"].as_str() {
                return Json(match selflock::button(&s.data, &s.http, &py, d).await {
                    None => Value::Null,
                    Some(selflock::Btn::Send(t, k)) => json!(["send", t, k]),
                    Some(selflock::Btn::Edit(t, k, a)) => json!(["edit", t, k, a]),
                    Some(selflock::Btn::Nothing) => json!(["nothing"]),
                }).into_response();
            }
            Json(json!(selflock::cmd(&s.data, v["arg"].as_str().unwrap_or("")))).into_response()
        }))
        .route("/rs/debug/updbtn", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let py = py_base();
            Json(match rupdate::tg_button(&s.data, &s.http, &py, v["data"].as_str().unwrap_or("")) {
                None => Value::Null,
                Some(b) => json!({"answer": b.answer, "send": b.send, "edit": b.edit}),
            }).into_response()
        }))
        .route("/rs/debug/tgtag", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let py = py_base();
            let tg = reqwest::Client::new();
            let base = v["base"].as_str().unwrap_or("").to_string();
            let c = tgtag::Ctx { data: &s.data, http: &s.http, py: &py, tg: &tg, base: &base, token: "T" };
            let cid = v["cid"].as_str().unwrap_or("555").to_string();
            if let Some(t) = v["text"].as_str() {
                let p = tgp::get(&cid).unwrap_or(Value::Null);
                if p["type"].as_str() != Some("tag") { return Json(json!({"skip": true})).into_response(); }
                tgtag::text(&c, &cid, &p, t).await;
                return Json(json!({"pending": tgp::get(&cid)})).into_response();
            }
            let a = tgtag::button(&c, &cid, v["data"].as_str().unwrap_or(""), &v["mid"]).await;
            Json(json!({"answer": a, "pending": tgp::get(&cid)})).into_response()
        }))
        .route("/rs/debug/tgphr", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            if let Some(c) = v.get("cfg") { front::remember_cfg(c, &[]); }
            let py = py_base();
            let tg = reqwest::Client::new();
            let base = v["base"].as_str().unwrap_or("").to_string();
            let c = tgtag::Ctx { data: &s.data, http: &s.http, py: &py, tg: &tg, base: &base, token: "T" };
            let cid = "555";
            if let Some(t) = v["text"].as_str() {
                let p = tgp::get(cid).unwrap_or(Value::Null);
                if p["type"].as_str() != Some("phr") { return Json(json!({"skip": true})).into_response(); }
                let did = tgphr::text(&c, cid, &p, t).await;
                return Json(json!({"did": did, "pending": tgp::get(cid)})).into_response();
            }
            let a = tgphr::button(&c, cid, v["data"].as_str().unwrap_or(""), &v["mid"]).await;
            Json(json!({"answer": a, "pending": tgp::get(cid)})).into_response()
        }))
        .route("/rs/debug/cond", get(|State(s): State<Shared>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            Json(json!(cond::view(&s.data))).into_response()
        }))
        .route("/rs/debug/offer", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            Json(rupdate::offer_debug(&s.data, v["current"].as_str().unwrap_or(""), &v["latest"])).into_response()
        }))
        .route("/rs/debug/access", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let mut h = axum::http::HeaderMap::new();
            for x in v["headers"].as_array().cloned().unwrap_or_default() {
                if let (Some(k), Some(val)) = (x[0].as_str(), x[1].as_str()) {
                    if let (Ok(k), Ok(val)) = (axum::http::HeaderName::from_bytes(k.as_bytes()), axum::http::HeaderValue::from_str(val)) { h.append(k, val); }
                }
            }
            Json(json!({"r": access::decide(&s.data, &h, v["path"].as_str().unwrap_or("/"))})).into_response()
        }))
        .route("/rs/debug/wallet", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let base = std::env::var("TRADEROS_TG_API").unwrap_or_default();
            let py = py_base();
            let r = wallets::cmd(&s.data, &s.http, &py, &s.http, &base, "TEST", v["cid"].as_str().unwrap_or("-1"), v["arg"].as_str().unwrap_or("")).await;
            Json(json!({"r": r})).into_response()
        }))
        .route("/rs/debug/tgrid", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let base = std::env::var("TRADEROS_TG_API").unwrap_or_default();
            let st = settings::get(&s.data).unwrap_or(Value::Null);
            let py = py_base();
            let c = tgrid::Ctx { data: &s.data, http: &s.http, py: &py, tg: &s.http, base: &base, token: "TEST", st: &st };
            let cid = v["cid"].as_str().unwrap_or("-1");
            let arg = v["arg"].as_str().unwrap_or("");
            let r = match v["act"].as_str().unwrap_or("") {
                "grid" => json!(tgrid::cmd_grid(&c, cid, arg).await),
                "grids" => { tgrid::cmd_grids(&c, cid).await; json!(true) }
                "ktr" => json!(tgrid::ktr_table(&c, cid, arg, None).await),
                "wiz" => json!(tgrid::wiz_start(&c, cid).await),
                "ma120" => json!(tgrid::cmd_ma120(&c, cid, arg).await),
                "m120" => json!(tgrid::ma120_button(&c, cid, arg).await),
                "wbtn" => json!(tgrid::wiz_button(&c, cid, arg, &v["mid"]).await),
                "wtext" => {
                    let pt = tgp::Tg { data: &s.data, http: &s.http, py: &py, tg: &s.http, base: &base, token: "TEST" };
                    json!(tgp::on_text(&pt, cid, arg, 0).await)
                }
                _ => json!(tgrid::button(&c, cid, arg, &v["mid"]).await),
            };
            Json(json!({"r": r})).into_response()
        }))
        .route("/rs/debug/reason-chart", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") { return err(StatusCode::NOT_FOUND, "debug 아님"); }
            let mut items: Vec<tn::Item> = vec![];
            for it in v["items"].as_array().cloned().unwrap_or_default() {
                let Some(d) = tshadow::parse(it["ea"].to_string().as_bytes()) else { return err(StatusCode::UNPROCESSABLE_ENTITY, "모양") };
                let kst = crate::lock::from_wall_pub(d.time * 1_000_000);
                items.push((it["trade_id"].as_i64().unwrap_or(0), d, kst));
            }
            let notes: Vec<String> = v["notes"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let b = if v["buttons"].is_null() { None } else { Some(v["buttons"].clone()) };
            rc::post(s.data.clone(), s.http.clone(), py_base(), v["aid"].as_i64().unwrap_or(1), items, v["title"].as_str().unwrap_or("").into(),
                     v["body"].as_str().unwrap_or("").into(), b, notes).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/sessions", axum::routing::post(|Json(v): Json<Value>| async move {
            let ts: Vec<f64> = v["t"].as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).collect()).unwrap_or_default();
            Json(json!(ts.iter().map(|t| json!({"asia": sess::session_open("asia", *t), "euro": sess::session_open("euro", *t), "us": sess::session_open("us", *t), "cur": sess::current_session(*t)})).collect::<Vec<_>>()))
        }))
        .route("/rs/debug/oneway-check", axum::routing::post(|State(s): State<Shared>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();   // 시험용 - 평소엔 없음
            }
            ow::check_once(&s.data, &s.http, &py_base()).await;
            Json(json!({"ok": true, "lines": ow::live_lines(&Value::Null, &[])})).into_response()
        }))
        .route("/rs/debug/withdraw", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();   // 시험용 - 평소엔 없음
            }
            if let Some(aid) = v["rule"].as_i64() {
                return Json(withdraw::rule(&s.data, &s.http, aid).await.unwrap_or(Value::Null)).into_response();
            }
            withdraw::check_once(&s.data, &s.http, &py_base()).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/wallets", axum::routing::post(|State(s): State<Shared>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();   // 시험용 - 평소엔 없음
            }
            wallets::check_once(&s.data, &s.http, &py_base()).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/notify", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();   // 시험용 - 평소엔 없음
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            let pyb = py_base();
            if v["mode"].as_str() == Some("urgent") {
                notify::urgent_once(&s.data, &s.http, &pyb).await;
                return Json(json!({"handled": true})).into_response();
            }
            let c = notify::Ctx { data: &s.data, http: &s.http, py: &pyb };
            let ok = match v["mode"].as_str() {
                Some("push") => notify::push(&c, v["title"].as_str().unwrap_or(""), v["body"].as_str().unwrap_or(""), &v["payload"], v.get("buttons").filter(|b| !b.is_null())).await,
                Some("photo") => {
                    let png = chart::oneway_png(&v["chart"]);
                    notify::push_photo(&c, v["title"].as_str().unwrap_or(""), v["body"].as_str().unwrap_or(""), &v["payload"], None, png.as_deref()).await
                }
                Some("html") => notify::html(&c, v["kind"].as_str(), v["text"].as_str().unwrap_or(""), &v["markup"]).await,
                _ => notify::simple_html(&c, v["kind"].as_str().unwrap_or(""), v["text"].as_str().unwrap_or("")).await,
            };
            Json(json!({"handled": ok})).into_response()
        }))
        .route("/rs/debug/matouch", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["reset"].as_bool().unwrap_or(false) {
                matouch::reset();
            }
            let n = matouch::check_at(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"sent": n})).into_response()
        }))
        .route("/rs/debug/weather", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["mode"].as_str() == Some("loop") {
                weather::check_once(&s.data, &s.http, &py_base()).await;
                return Json(json!({"ok": true})).into_response();
            }
            Json(json!({"text": weather::weather_text(v["place"].as_str().unwrap_or(""), &v["d"], v["today"].as_str().unwrap_or(""))})).into_response()
        }))
        .route("/rs/debug/ktrbrief", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            ktrbrief::check_once(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/double", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            if v["reset"].as_bool().unwrap_or(false) {
                dbl::reset();
            }
            let n = dbl::check_once(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"sent": n})).into_response()
        }))
        .route("/rs/debug/forecast", axum::routing::post(|State(s): State<Shared>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            fc::check_once(&s.data, &s.http, &py_base()).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/regime", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            if v["reset"].as_bool().unwrap_or(false) {
                rg::reset();
                ow::reset_ktr_cache();
            }
            rg::check_once(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0), v["wall"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/edge", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["reset"].as_bool().unwrap_or(false) {
                et::reset();
                zn::reset();
            }
            if v.get("cs").is_some() {
                return Json(et::debug_rows(&v)).into_response();
            }
            if let Some(a) = v["sd"].as_array() {
                let w: Vec<f64> = a.iter().filter_map(|x| x.as_f64()).collect();
                return Json(json!({"sd": et::pstdev(&w)})).into_response();
            }
            et::check_once(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0), v["wall"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/scenario", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["reset"].as_bool().unwrap_or(false) {
                sc::reset();
                zn::reset();
            }
            sc::check_once(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0), v["wall"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/journal", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["reset"].as_bool().unwrap_or(false) {
                jn::reset();
                zn::reset();
            }
            if v.get("osc").is_some() {
                return Json(jn::debug_osc(&v["osc"])).into_response();
            }
            if let Some(tk) = v["tickets"].as_array() {
                let tk: Vec<i64> = tk.iter().filter_map(|x| x.as_i64()).collect();
                return Json(jn::debug_build(&s.data, &s.http, v["aid"].as_i64().unwrap_or(1), v["group"].as_str().unwrap_or(""), &tk,
                                            v["from"].as_f64().unwrap_or(0.0), v["to"].as_f64().unwrap_or(0.0), v["now"].as_f64().unwrap_or(0.0)).await).into_response();
            }
            jn::check_once(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/market", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["reset"].as_bool().unwrap_or(false) {
                mw::reset();
            }
            mw::check_once(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0), v["wall"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/balance", axum::routing::post(|State(s): State<Shared>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            tb::check_once(&s.data, &s.http).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/syminfo", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            sy::check_once(&s.data, &s.http, v["now"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/zones", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["reset"].as_bool().unwrap_or(false) {
                zn::reset();
            }
            zn::check_once(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0), v["wall"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/chart", axum::routing::post(|Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            match chart::oneway_png(&v) {
                Some(b) => ([(axum::http::header::CONTENT_TYPE, "image/png")], b).into_response(),
                None => (axum::http::StatusCode::CONFLICT, "").into_response(),
            }
        }))
        .route("/rs/debug/equity-flows", axum::routing::post(|Json(v): Json<Value>| async move { Json(equity::debug(&v)) }))
        .route("/rs/live/build", get(|State(s): State<Shared>| async move {
            match live::build(&s.data, &s.http, &py_base()).await {
                Ok(v) => Json(v).into_response(),
                Err(e) => (axum::http::StatusCode::SERVICE_UNAVAILABLE, e).into_response(),
            }
        }))
        .route("/rs/live/force", axum::routing::post(|| async move {
            lvl::force();
            Json(json!({"ok": true}))
        }))
        .route("/rs/debug/live", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            if v["reset"].as_bool().unwrap_or(false) {
                lvl::reset(&s.data);
            }
            lvl::tick(&s.data, &s.http, &py_base(), v["force"].as_bool().unwrap_or(false)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/guide/margin-entry", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if !(gd::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst)) {
                return (axum::http::StatusCode::CONFLICT, "").into_response();
            }
            let now = v["now"].as_f64().filter(|_| std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1"))
                .unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0));
            gd::margin_entry(&s.data, &s.http, &py_base(), v["aid"].as_i64().unwrap_or(0), v["acc"].as_str().unwrap_or(""), v["entry"].as_str().unwrap_or(""), now).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/addon/sweep", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if !(ad::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst)) {
                return (axum::http::StatusCode::CONFLICT, "").into_response();
            }
            let aid = v["aid"].as_i64().unwrap_or(0);
            tokio::spawn(async move { ad::sweep(&s.data, &s.http, &py_base(), aid).await });
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/guide", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            gd::RUNNING.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["reset"].as_bool().unwrap_or(false) {
                gd::reset();
            }
            if let Some(a) = v["script"].as_array() {
                gd::script(a.iter().filter_map(|x| x.as_f64()).collect());
            }
            if v["tick"].as_bool().unwrap_or(true) {
                gd::tick(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0)).await;
            }
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/addon", axum::routing::post(|State(s): State<Shared>, Json(_v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            ad::RUNNING.store(true, std::sync::atomic::Ordering::SeqCst);
            ad::tick(&s.data, &s.http, &py_base()).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/debug/decide", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            let u = json!({"update_id": 1, "message": {"message_id": 1, "chat": {"id": 777}, "text": v["text"]}});
            match tgcmd::decide(&s.data, &u, "777", true) {
                Some((c, t, kb)) => Json(json!({"chat": c, "text": t, "markup": kb})).into_response(),
                None => Json(Value::Null).into_response(),
            }
        }))
        .route("/rs/debug/tgx", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            if v["reset"].as_bool().unwrap_or(false) {
                et::reset();
                zn::reset();
                ow::reset_ktr_cache();
            }
            match tgx::handle(&s.data, &s.http, v["text"].as_str().unwrap_or(""), v["arg"].as_str().unwrap_or(""), v["now"].as_f64()).await {
                Some(m) => Json(json!(m.into_iter().map(|(t, k)| json!([t, k])).collect::<Vec<_>>())).into_response(),
                None => Json(Value::Null).into_response(),
            }
        }))
        .route("/rs/debug/btn", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            if v["fp"].as_bool().unwrap_or(false) {
                notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
                gd::RUNNING.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            if let Some(t) = v["now"].as_f64() {
                if ow::TEST_NOW.swap(t.to_bits(), std::sync::atomic::Ordering::SeqCst) != t.to_bits() {
                    ow::reset_ktr_cache();
                }
            }
            if let Some(a) = v["script"].as_array() {
                gd::reset();
                gd::script(a.iter().filter_map(|x| x.as_f64()).collect());
            }
            match tgbtn::handle(&s.data, &s.http, &py_base(), v["data"].as_str().unwrap_or(""), true).await {
                Some(b) => Json(json!({"answer": b.answer, "edit": b.edit.map(|(t, k)| json!([t, k]))})).into_response(),
                None => Json(Value::Null).into_response(),
            }
        }))
        .route("/rs/debug/media", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            match tgx::handle_media(&s.data, &s.http, v["text"].as_str().unwrap_or(""), v["arg"].as_str().unwrap_or(""), v["now"].as_f64()).await {
                Some(m) => Json(json!(m.into_iter().map(|(t, p, _)| json!([t, p.map(|p| { use sha2::Digest; sha2::Sha256::digest(&p).iter().map(|b| format!("{b:02x}")).collect::<String>() })])).collect::<Vec<_>>())).into_response(),
                None => Json(Value::Null).into_response(),
            }
        }))
        .route("/rs/debug/tgev", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            let bad: Vec<&str> = v["bad"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
            match tgev::view_test(&s.data, v["key_only"].as_bool().unwrap_or(false), v["now"].as_f64().unwrap_or(0.0), &bad) {
                Some((t, kb)) => Json(json!({"text": t, "markup": kb})).into_response(),
                None => Json(Value::Null).into_response(),
            }
        }))
        .route("/rs/econ/health", get(|| async move { Json(ev::health()) }))
        .route("/rs/debug/econ", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["reset"].as_bool().unwrap_or(false) {
                ev::reset();
            }
            let now = v["now"].as_f64().unwrap_or(0.0);
            match v["what"].as_str().unwrap_or("") {
                "check" => ev::check(&s.data, &s.http, &py_base(), now).await,
                "ff" => ev::check_ff(&s.data, &s.http, &py_base(), now).await,
                "due" => ev::fire_due(&s.data, &s.http, &py_base(), now).await,
                _ => {}
            }
            Json(json!({"health": ev::health(), "jobs": ev::jobs_dbg()})).into_response()
        }))
        .route("/rs/debug/reason", axum::routing::post(|State(s): State<Shared>, Json(v): Json<Value>| async move {
            if std::env::var("TRADEROS_DEBUG").ok().as_deref() != Some("1") {
                return (axum::http::StatusCode::NOT_FOUND, "").into_response();
            }
            notify::ALERT_FP_OK.store(true, std::sync::atomic::Ordering::SeqCst);
            if v["reset"].as_bool().unwrap_or(false) {
                rr::reset();
            }
            rr::check_once(&s.data, &s.http, &py_base(), v["now"].as_f64().unwrap_or(0.0)).await;
            Json(json!({"ok": true})).into_response()
        }))
        .route("/rs/live/render", axum::routing::post(|body: axum::body::Bytes| async move {
            match serde_json::from_slice::<Value>(&body) {
                Ok(v) => { let (t, kb) = live::render(&v); Json(json!({"text": t, "markup": kb})).into_response() }
                Err(e) => (axum::http::StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
            }
        }))
        .with_state(state)
}

/// Python 서버 주소 (--py · 없으면 기본 8000)
fn py_base() -> String {
    arg("--py").unwrap_or_else(|| "http://127.0.0.1:8000".into())
}

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

#[tokio::main]
async fn main() {
    // 🧭 지킴이 (start.bat) - Rust 서버 · Python · 워커를 켜고 지켜봄 (src/sv.rs)
    // ⬆️ 업데이트 적용만 하고 끝 (src/apply.rs) - start.bat: data\update\apply_rs.exe --apply-update --root .
    if std::env::args().any(|a| a == "--apply-update") {
        let root = PathBuf::from(arg("--root").unwrap_or_else(|| ".".into()));
        std::process::exit(apply::run(&root));
    }
    // 🗄 DB 준비만 하고 끝 (src/dbmig.rs) - traderos_server --db-boot --data data
    if std::env::args().any(|a| a == "--db-boot") {
        let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data".into()));
        let code = match dbmig::run(&data) {
            dbmig::Boot::Ok(m) => { println!("[db] {m}"); 0 }
            dbmig::Boot::Behind(v) => { println!("[db] alembic 버전 {v} 이 마지막({})보다 앞 - Python db.boot 로 먼저 올려야 함", dbmig::ALEMBIC_HEAD); 2 }
            dbmig::Boot::Err(e) => { println!("[db] 실패: {e}"); 1 }
        };
        std::process::exit(code);
    }
    if std::env::args().any(|a| a == "--supervise") {
        std::process::exit(sv::main().await);
    }
    let port: u16 = arg("--port").and_then(|p| p.parse().ok()).unwrap_or(8200);
    front::RS_PORT.store(port, std::sync::atomic::Ordering::SeqCst);
    let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data".into()));
    // 연결을 다시 쓰지 않음 - Python 이 오류(500) 답 뒤 닫은 연결로 다음 부탁(알림 · 저장)이 끊기던 것 (이 PC 안이라 새로 잇는 비용은 거의 없음)
    let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)).pool_max_idle_per_host(0).build().expect("http client");
    // 5단계: 스스로 도는 일 - ↩️ 1시간봉 되돌림 알림 (--py 가 있을 때만: 알림은 Python 서버로 넘김)
    if let Some(py) = arg("--py") {
        tokio::spawn(retrace::run(retrace::Job::new(data.clone(), http.clone(), py.clone())));
        // 💱 원화 환율 (src/fx.rs) - Python 은 이 값을 받아 씀
        tokio::spawn(fx::run(http.clone()));
        // 💾 매일 자동 백업 (src/backup.rs) - Rust 가 봇을 받고 있을 때만 맡음
        tokio::spawn(backup::run_loop(data.clone()));
        // ⬆️ 업데이트 확인 · 받기 · 적용 (src/rupdate.rs) - data/rust_update.on 일 때만 일함
        tokio::spawn(rupdate::run(data.clone(), http.clone(), py.clone()));
        tokio::spawn(blog::lag_watch());
        // 📈 평가금 1분 기록 (src/equity.rs) - data/rust_equity.off 가 있으면 안 함
        tokio::spawn(equity::run(data.clone(), http.clone(), py.clone()));
        // 📈 돌파캔들(BOB) (src/bob.rs) - data/rust_bob.off 가 있으면 안 함
        tokio::spawn(bob::run(data.clone(), http.clone(), py.clone()));
        // 📏 원웨이 장 알림 (src/ow.rs) - data/rust_oneway.off 가 있으면 안 함
        tokio::spawn(ow::run(data.clone(), http.clone(), py.clone()));
        // 💸 출금 알림 (src/withdraw.rs) - data/rust_withdraw.off 가 있으면 안 함
        tokio::spawn(withdraw::run(data.clone(), http.clone(), py.clone()));
        // 🧾 Rust 가 받아 저장한 체결의 '기록한 뒤 할 일' 을 Python 에게 다시 (src/tshadow.rs - 모아 둔 것만)
        tokio::spawn(tshadow::after_loop(data.clone(), http.clone(), py.clone()));
        // 🔁 긴급 알림 다시 보내기 (src/notify.rs) - data/rust_urgent.off 가 있으면 안 함
        tokio::spawn(notify::urgent_loop(data.clone(), http.clone(), py.clone()));
        // 📥 지갑 입금 알림 (src/wallets.rs) - data/rust_wallets.off 가 있으면 안 함
        tokio::spawn(wallets::run(data.clone(), http.clone(), py.clone()));
        // 🎯 3분 · 5분 120이평 터치 알림 (src/matouch.rs) - data/rust_ma_touch.off 가 있으면 안 함
        tokio::spawn(matouch::run(data.clone(), http.clone(), py.clone()));
        // 🌤 아침 날씨 (src/weather.rs) - data/rust_weather.off 가 있으면 안 함
        tokio::spawn(weather::run(data.clone(), http.clone(), py.clone()));
        // 📏 장 시작 KTR 브리핑 (src/ktrbrief.rs) - data/rust_ktr_brief.off 가 있으면 안 함
        tokio::spawn(ktrbrief::run(data.clone(), http.clone(), py.clone()));
        // 📉📈 더블탑 · 더블바텀 (src/dbl.rs) - data/rust_double.off 가 있으면 안 함
        tokio::spawn(dbl::run(data.clone(), http.clone(), py.clone()));
        // 🔮 오늘 장 예측 계산 · 채점 · 아침 메시지 (src/fc.rs) - data/rust_forecast.off 가 있으면 안 함
        tokio::spawn(fc::run(data.clone(), http.clone(), py.clone()));
        // 🧭 장 성격 신호 · 브리핑 (src/rg.rs) - data/rust_regime.off 가 있으면 안 함
        tokio::spawn(rg::run(data.clone(), http.clone(), py.clone()));
        // 🧱 120이평 구간: 2개 이상 체결되면 첫 진입 TP 도 첫 진입가로 - 일괄 익절 (src/gp.rs) - data/rust_ma120_tp.off 가 있으면 안 함
        tokio::spawn(gp::ma120_tp_loop(data.clone(), http.clone()));
        // 📍 매물대 지지 · 저항 도착 알림 (src/zn.rs) - data/rust_zones.off 가 있으면 안 함
        tokio::spawn(zn::run(data.clone(), http.clone(), py.clone()));
        tokio::spawn(sig::run(data.clone(), http.clone(), py.clone()));
        // 📊 더캔이지추격깨 우위표 (src/et.rs) - data/rust_edge.off 가 있으면 안 함
        tokio::spawn(et::run(data.clone(), http.clone(), py.clone()));
        // 🧭 아침 시나리오 카드 (src/sc.rs) - data/rust_scenario.off 가 있으면 안 함
        tokio::spawn(sc::run(data.clone(), http.clone(), py.clone()));
        // 📒 자동 매매일지 (src/jn.rs) - data/rust_journal.off 가 있으면 안 함
        tokio::spawn(jn::run(data.clone(), http.clone(), py.clone()));
        // 📅 휴장 · 조기 종료 · 시세 멈춤 · MT5 끊김 알림 (src/mw.rs) - data/rust_market.off 가 있으면 안 함
        tokio::spawn(mw::run(data.clone(), http.clone(), py.clone()));
        // 💰 거래별 청산 직전 잔고 채우기 (src/tb.rs) - data/rust_balance.off 가 있으면 안 함
        tokio::spawn(tb::run(data.clone(), http.clone()));
        // 📐 종목 1랏 증거금 · 1포인트 손익 저장 (src/sy.rs) - data/rust_syminfo.off 가 있으면 안 함
        tokio::spawn(sy::run(data.clone(), http.clone()));
        // 📊 텔레그램 실시간 현황 메시지 고치기 (src/lvl.rs) - data/rust_live.off 가 있으면 안 함
        tokio::spawn(lvl::run(data.clone(), http.clone(), py.clone()));
        // 🏷 근거 알림 (src/rr.rs) - data/rust_reason.off 가 있으면 안 함
        tokio::spawn(rr::run(data.clone(), http.clone(), py.clone()));
        // 📌 트레이딩 지침 주기 확인 (src/gd.rs) - data/rust_guide.off 가 있으면 안 함
        tokio::spawn(gd::run(data.clone(), http.clone(), py.clone()));
        // 📅 경제지표 일정 받기 · 발표 전 알림 (src/ev.rs) - data/rust_econ.off 가 있으면 안 함
        tokio::spawn(ev::run(data.clone(), http.clone(), py.clone()));
        // ➕ 추가 리밋 정리 (src/ad.rs) - data/rust_addon.off 가 있으면 안 함
        tokio::spawn(ad::run(data.clone(), http.clone(), py.clone()));
        // 💬 텔레그램 봇 메시지 받기 (src/tg.rs) - data/rust_tg.off 파일이 있으면 안 함 (Python 이 계속 받음)
        if !data.join("rust_tg.off").exists() {
            tokio::spawn(tg::run(http.clone(), py, data.clone()));
        }
    }
    // 🚪 정문 (--front 0.0.0.0:8000 --front-to http://127.0.0.1:8001) - 받은 요청을 Python 에게 (src/front.rs)
    if let (Some(bind), Some(to)) = (arg("--front"), arg("--front-to")) {
        tokio::spawn(front::serve(bind, to, data.clone()));
    }
    // 🛠 관리 화면 :8100 (src/adminport.rs) - data/rust_admin_port.on 일 때만 (Python 관리 앱은 8101 로)
    tokio::spawn(adminport::run(data.clone()));
    // 🧭 잠금 켠 계좌의 MT5 · 워커 (src/acct.rs) - data/rust_acct.on 일 때만 (Python 은 그때 직접 안 켬)
    tokio::spawn(acct::boot(data.clone(), reqwest::Client::new()));
    if nopy() {
        tokio::spawn(rg::stats_loop(data.clone()));      // 장 성격 과거 통계 (Python regime.stats_loop 대신)
    }
    srvinfo::mark_start();
    acct::started_at();
    let _ = lockx::DATA.set(data.clone());
    let state = Arc::new(AppState { data, started: Instant::now(), http });
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[rs] {addr} 에서 못 엶: {e}");
            std::process::exit(1);
        }
    };
    println!("[rs] 🦀 traderos_server {} - http://{addr}", env!("TRADEROS_VER"));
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
