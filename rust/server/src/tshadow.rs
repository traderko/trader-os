//! 🧾 체결 보고(EA → POST /trades) 그림자 - 1단계: Rust 는 아무것도 안 쓰고, Python 이 거래 기록을 어떻게 바꿀지 미리 계산해 두었다가
//!   Python 이 답한 뒤 DB 를 다시 읽어 맞춰 봄 (api/trade.py create_trade 의 기록 부분)
//!   같음 · 다름 수는 /update · 다르면 logs/rust_trades_shadow.log (앞으로 Rust 가 받아 저장하기 전에 오래 맞춰 봄)
//!   맞춰 보는 칸: ticket · symbol · position · volume · price_open · open_time · price_close · profit · close_time · commission · magic · account_id
//!   (SL/TP · 청산 이유 · 청산 직전 잔고 · 손실회피 · 묶음은 Python 이 뒤에서 따로 씀 - 안 봄)

use rusqlite::types::Value as Sv;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub static SAME: AtomicU64 = AtomicU64::new(0);
pub static DIFF: AtomicU64 = AtomicU64::new(0);
pub static SKIP: AtomicU64 = AtomicU64::new(0);
static SEEN: Mutex<Option<HashMap<String, f64>>> = Mutex::new(None);
const RECENT_SEC: f64 = 3600.0;
const COLS: &str = "ticket, symbol, position, volume, price_open, open_time, price_close, profit, close_time, commission, magic, account_id";

#[derive(Clone)]
pub struct Data {
    pub(crate) ticket: i64,
    pub(crate) position: String,
    pub(crate) symbol: String,
    pub(crate) volume: f64,
    pub(crate) price: f64,
    pub(crate) profit: f64,
    pub(crate) entry: String,
    pub(crate) time: i64,
    pub(crate) commission: f64,
    pub(crate) account_number: i64,
    pub(crate) broker_server: String,
    pub(crate) magic: i64,
    pub(crate) deal: i64,
}

fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn flt(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// TradeCreate 처럼 읽기 - 모양이 다르면 None (Python 은 422 → 그림자는 안 봄)
pub fn parse(b: &[u8]) -> Option<Data> {
    let v: Value = serde_json::from_slice(b).ok()?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|x| x.to_string());
    Some(Data {
        ticket: int(v.get("ticket")?)?,
        position: s("position")?,
        symbol: s("symbol")?,
        volume: flt(v.get("volume")?)?,
        price: flt(v.get("price")?)?,
        profit: flt(v.get("profit")?)?,
        entry: s("entry_type")?,
        time: int(v.get("time")?)?,
        commission: flt(v.get("commission")?)?,
        account_number: int(v.get("account_number")?)?,
        broker_server: s("broker_server")?,
        magic: match v.get("magic") { None => 0, Some(x) => int(x)? },
        deal: match v.get("deal") { None => 0, Some(x) => int(x)? },
    })
}

fn raw_key(d: &Data) -> String {
    format!("raw|{}|{}|{}|{}|{:.5}|{:.2}", d.account_number, d.ticket, d.entry, d.time, d.price, d.volume)
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn seen(d: &Data) -> bool {
    let now = now_s();
    let Ok(mut g) = SEEN.lock() else { return false };
    let m = g.get_or_insert_with(HashMap::new);
    m.retain(|_, t| now - *t <= RECENT_SEC);
    let key = if d.deal != 0 { format!("deal|{}|{}", d.account_number, d.deal) } else { raw_key(d) };
    m.contains_key(&key) || m.contains_key(&raw_key(d))
}

fn mark(d: &Data) {
    let now = now_s();
    if let Ok(mut g) = SEEN.lock() {
        let m = g.get_or_insert_with(HashMap::new);
        m.insert(raw_key(d), now);
        if d.deal != 0 {
            m.insert(format!("deal|{}|{}", d.account_number, d.deal), now);
        }
    }
}

/// 미리 계산한 결과
pub enum Expect {
    Dup,
    Fail(String),
    Row(Vec<Sv>),
}

pub struct Pending {
    pub data: Data,
    pub expect: Expect,
    pub before: Option<Vec<Sv>>,
}

/// SQLAlchemy(SQLite) 가 쓰는 날짜 모양 - UTC, 마이크로초 6자리
fn db_dt(utc_us: i64) -> String {
    let s = utc_us.div_euclid(1_000_000);
    let us = utc_us.rem_euclid(1_000_000);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{us:06}", r / 3600, r % 3600 / 60, r % 60)
}

fn row(c: &rusqlite::Connection, ticket: i64) -> rusqlite::Result<Vec<Vec<Sv>>> {
    let mut q = c.prepare(&format!("SELECT {COLS} FROM trades WHERE ticket = ?"))?;
    let n = COLS.split(',').count();
    let rows = q.query_map([ticket], |r| (0..n).map(|i| r.get::<_, Sv>(i)).collect::<rusqlite::Result<Vec<Sv>>>())?;
    rows.collect()
}

fn one_id(c: &rusqlite::Connection, sql: &str, p: &str) -> Result<i64, String> {
    let mut q = c.prepare(sql).map_err(|e| e.to_string())?;
    let ids: Vec<i64> = q.query_map([p], |r| r.get(0)).map_err(|e| e.to_string())?.filter_map(|x| x.ok()).collect();
    match ids.len() {
        1 => Ok(ids[0]),
        0 => Err("없음".into()),
        _ => Err("여러 개".into()),
    }
}

fn opt_int(v: i64) -> Sv {
    if v == 0 { Sv::Null } else { Sv::Integer(v) }
}

/// Python 이 받기 전에 - 지금 DB 로 Python 이 할 일을 계산
pub fn before(data_dir: &Path, d: Data) -> Option<Pending> {
    if seen(&d) {
        return Some(Pending { data: d, expect: Expect::Dup, before: None });
    }
    let c = rusqlite::Connection::open_with_flags(data_dir.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
    let fail = |w: String, d: Data| Some(Pending { data: d, expect: Expect::Fail(w), before: None });
    if let Err(e) = one_id(&c, "SELECT id FROM brokers WHERE server = ?", &d.broker_server) {
        return fail(format!("broker {e}"), d);
    }
    let aid = match one_id(&c, "SELECT id FROM accounts WHERE account_number = ?", &d.account_number.to_string()) {
        Ok(a) => a,
        Err(e) => return fail(format!("account {e}"), d),
    };
    let rows = row(&c, d.ticket).ok()?;
    if rows.len() > 1 {
        return fail("ticket 여러 개".into(), d);
    }
    let cur = rows.into_iter().next();
    let utc = crate::lock::from_wall_pub(d.time * 1_000_000);
    let t = Sv::Text(db_dt(utc));
    // 칸 순서: ticket symbol position volume price_open open_time price_close profit close_time commission magic account_id
    let exp = match (d.entry.as_str(), &cur) {
        ("OPEN", None) => Some(vec![Sv::Integer(d.ticket), Sv::Text(d.symbol.clone()), Sv::Text(d.position.clone()), Sv::Real(d.volume),
                                    Sv::Real(d.price), t, Sv::Null, Sv::Null, Sv::Null, Sv::Real(d.commission), opt_int(d.magic), Sv::Integer(aid)]),
        ("OPEN", Some(r)) => {
            let mut r = r.clone();
            if d.magic != 0 && matches!(r[10], Sv::Null | Sv::Integer(0)) {
                r[10] = Sv::Integer(d.magic);
            }
            Some(r)
        }
        ("CLOSE", None) => Some(vec![Sv::Integer(d.ticket), Sv::Text(d.symbol.clone()), Sv::Text(d.position.clone()), Sv::Real(d.volume),
                                     Sv::Null, Sv::Null, Sv::Real(d.price), Sv::Real(d.profit), t, Sv::Real(d.commission), Sv::Null, Sv::Integer(aid)]),
        ("CLOSE", Some(r)) => {
            let mut r = r.clone();
            let old = match r[9] {
                Sv::Real(x) => x,
                Sv::Integer(i) => i as f64,
                _ => return fail("commission 없음 (None + float)".into(), d),
            };
            r[6] = Sv::Real(d.price);
            r[7] = Sv::Real(d.profit);
            r[8] = t;
            r[9] = Sv::Real(old + d.commission);
            Some(r)
        }
        _ => None,      // OPEN · CLOSE 말고는 기록을 안 바꿈
    };
    let expect = match exp {
        Some(r) => Expect::Row(r),
        None => match &cur {
            Some(r) => Expect::Row(r.clone()),
            None => Expect::Row(vec![]),
        },
    };
    Some(Pending { data: d, expect, before: cur })
}

fn show(r: &[Sv]) -> String {
    let names: Vec<&str> = COLS.split(", ").collect();
    r.iter().enumerate().map(|(i, v)| format!("{}={}", names.get(i).unwrap_or(&"?"), match v {
        Sv::Null => "None".to_string(),
        Sv::Integer(x) => x.to_string(),
        Sv::Real(x) => format!("{x:?}"),
        Sv::Text(s) => format!("{s:?}"),
        Sv::Blob(_) => "blob".into(),
    })).collect::<Vec<_>>().join(" ")
}

fn same_val(a: &Sv, b: &Sv) -> bool {
    match (a, b) {
        (Sv::Real(x), Sv::Integer(y)) | (Sv::Integer(y), Sv::Real(x)) => *x == *y as f64,
        _ => a == b,
    }
}

fn log(logs: &Path, msg: &str) {
    let _ = std::fs::create_dir_all(logs);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(logs.join("rust_trades_shadow.log")) {
        let t = crate::lock::kst_iso(crate::tshadow::now_us());
        let _ = writeln!(f, "[{}] {msg}", &t[..19.min(t.len())]);
    }
}

pub fn now_us() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// Python 이 답한 뒤 - status · 답 본문 · 지금 DB 로 맞춰 봄
pub fn after(data_dir: &Path, p: Pending, status: u16, body: &[u8]) {
    let logs: PathBuf = data_dir.parent().unwrap_or(data_dir).join("logs");
    let ok = (200..300).contains(&status);
    let dup = serde_json::from_slice::<Value>(body).ok().and_then(|v| v.get("duplicate").and_then(|x| x.as_bool())).unwrap_or(false);
    let d = &p.data;
    let what = format!("#{} {} {} {}", d.ticket, d.entry, d.symbol, d.account_number);
    let res: Result<(), String> = match &p.expect {
        Expect::Dup => if ok && dup { Ok(()) } else { Err(format!("Rust=중복 · Python={status}{}", if dup { " 중복" } else { "" })) },
        Expect::Fail(w) => if !ok { Ok(()) } else { Err(format!("Rust=실패({w}) · Python={status}{}", if dup { " 중복" } else { "" })) },
        Expect::Row(exp) => {
            if !ok {
                Err(format!("Rust=저장 · Python={status}"))
            } else if dup {
                Err("Rust=저장 · Python=중복 (서버가 다시 켜져 기억이 다를 수 있음)".into())
            } else {
                let now = rusqlite::Connection::open_with_flags(data_dir.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
                    .ok().and_then(|c| { let _ = c.busy_timeout(std::time::Duration::from_secs(3)); row(&c, d.ticket).ok() });
                match now {
                    None => { SKIP.fetch_add(1, Ordering::SeqCst); return; }
                    Some(rows) => {
                        let got = rows.into_iter().next().unwrap_or_default();
                        if got.len() == exp.len() && got.iter().zip(exp.iter()).all(|(a, b)| same_val(a, b)) {
                            Ok(())
                        } else {
                            Err(format!("기록이 다름\n  전   {}\n  Rust {}\n  Py   {}", p.before.as_deref().map(show).unwrap_or("(없음)".into()), show(exp), show(&got)))
                        }
                    }
                }
            }
        }
    };
    if ok && !dup {
        mark(d);
    }
    match res {
        Ok(()) => { SAME.fetch_add(1, Ordering::SeqCst); }
        Err(e) => {
            DIFF.fetch_add(1, Ordering::SeqCst);
            log(&logs, &format!("{what}: {e}"));
        }
    }
}


// ── 2단계: Rust 가 받아 저장 (data/rust_trades.on 이 있을 때만 · 그림자가 오래 같은 뒤에 켬) ──
pub static RECORDED: AtomicU64 = AtomicU64::new(0);
static REC_LOCK: Mutex<()> = Mutex::new(());

pub fn enabled(data_dir: &Path) -> bool {
    data_dir.join("rust_trades.on").exists() && !data_dir.join("rust_trades_shadow.off").exists()
}

pub enum Rec {
    Dup,
    Fail(String),
    Saved(i64),
}

/// 거래 기록 저장 (api/trade.py create_trade 의 기록 부분과 같음) - 한 트랜잭션
pub fn record(data_dir: &Path, d: &Data) -> Rec {
    let _g = REC_LOCK.lock();
    if seen(d) {
        return Rec::Dup;
    }
    let run = || -> Result<Result<i64, String>, rusqlite::Error> {
        let mut c = rusqlite::Connection::open(data_dir.join("traderos.db"))?;
        c.busy_timeout(std::time::Duration::from_secs(5))?;
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Err(e) = one_id(&tx, "SELECT id FROM brokers WHERE server = ?", &d.broker_server) {
            return Ok(Err(format!("broker not found. server = {} ({e})", d.broker_server)));
        }
        let aid = match one_id(&tx, "SELECT id FROM accounts WHERE account_number = ?", &d.account_number.to_string()) {
            Ok(a) => a,
            Err(e) => return Ok(Err(format!("account not found. account_number = {} ({e})", d.account_number))),
        };
        let cur: Option<(i64, Option<f64>, Option<i64>)> = {
            let mut q = tx.prepare("SELECT id, commission, magic FROM trades WHERE ticket = ?")?;
            let rows: Vec<(i64, Option<f64>, Option<i64>)> = q.query_map([d.ticket], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.filter_map(|x| x.ok()).collect();
            if rows.len() > 1 {
                return Ok(Err("ticket 여러 개".into()));
            }
            rows.into_iter().next()
        };
        let t = db_dt(crate::lock::from_wall_pub(d.time * 1_000_000));
        let magic = if d.magic == 0 { None } else { Some(d.magic) };
        let id = match (d.entry.as_str(), cur) {
            ("OPEN", None) => {
                tx.execute("INSERT INTO trades (ticket, symbol, position, volume, price_open, open_time, commission, account_id, magic) VALUES (?,?,?,?,?,?,?,?,?)",
                           rusqlite::params![d.ticket, d.symbol, d.position, d.volume, d.price, t, d.commission, aid, magic])?;
                tx.last_insert_rowid()
            }
            ("OPEN", Some((id, _, m))) => {
                if d.magic != 0 && m.unwrap_or(0) == 0 {
                    tx.execute("UPDATE trades SET magic = ? WHERE id = ?", rusqlite::params![d.magic, id])?;
                }
                id
            }
            ("CLOSE", None) => {
                tx.execute("INSERT INTO trades (ticket, symbol, position, volume, profit, price_close, close_time, commission, account_id) VALUES (?,?,?,?,?,?,?,?,?)",
                           rusqlite::params![d.ticket, d.symbol, d.position, d.volume, d.profit, d.price, t, d.commission, aid])?;
                tx.last_insert_rowid()
            }
            ("CLOSE", Some((id, com, _))) => {
                let Some(com) = com else { return Ok(Err("commission 없음".into())) };
                tx.execute("UPDATE trades SET price_close = ?, profit = ?, close_time = ?, commission = ? WHERE id = ?",
                           rusqlite::params![d.price, d.profit, t, com + d.commission, id])?;
                id
            }
            _ => return Ok(Err(format!("모르는 entry_type {}", d.entry))),
        };
        tx.commit()?;
        Ok(Ok(id))
    };
    match run() {
        Ok(Ok(id)) => {
            mark(d);
            RECORDED.fetch_add(1, Ordering::SeqCst);
            Rec::Saved(id)
        }
        Ok(Err(e)) => Rec::Fail(e),
        Err(e) => Rec::Fail(format!("DB: {e}")),
    }
}

fn queue_path(data_dir: &Path) -> PathBuf {
    data_dir.join("rust_trade_events.jsonl")
}

/// 체결 보고 → Python TradeCreate 모양
pub fn data_json(d: &Data) -> Value {
    serde_json::json!({"ticket": d.ticket, "position": d.position, "symbol": d.symbol, "volume": d.volume, "price": d.price, "profit": d.profit,
        "entry_type": d.entry, "time": d.time, "commission": d.commission, "account_number": d.account_number, "broker_server": d.broker_server,
        "magic": d.magic, "deal": d.deal})
}

// ── 청산 정보 (api/trade.py _save_close_info 와 같게) - 청산 체결이면 Python 에게 부탁하기 전에 Rust 가 ──
const LOCK_CLOSE_MAGIC: i64 = 990099;
const LOSS_LIMIT_MAGIC: i64 = 990098;
const NOSL_MAGIC: i64 = 990097;
const NOAVG_MAGIC: i64 = 990096;

fn aid_of(data_dir: &Path, num: i64) -> Option<i64> {
    let c = rusqlite::Connection::open_with_flags(data_dir.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.query_row("SELECT id FROM accounts WHERE account_number = ?", [num.to_string()], |r| r.get(0)).ok()
}

fn num_of(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

/// 워커에게 마지막 SL/TP · 청산 이유를 물어 거래 기록에 (6초) - 알림이 이걸 쓰므로 Python 에게 부탁하기 전에
async fn close_info(data_dir: &Path, http: &reqwest::Client, aid: i64, trade_id: i64, d: &Data) {
    let url = format!("http://127.0.0.1:{}/close-info", crate::WORKER_PORT_BASE + aid);
    let info: Value = match tokio::time::timeout(std::time::Duration::from_secs(6), async {
        let r = http.get(url).query(&[("position", d.ticket.to_string())]).send().await.ok()?;
        if r.status().as_u16() != 200 { return None }
        r.json::<Value>().await.ok()
    }).await {
        Ok(Some(v)) if v.is_object() => v,
        _ => {
            eprintln!("[rs trade] #{} 청산 정보 못 받음", d.ticket);
            Value::Object(Default::default())
        }
    };
    let truthy = |k: &str| crate::pyfmt::truthy(info.get(k));
    let mut reason: Option<String> = match info.get("reason") { Some(Value::String(s)) if !s.is_empty() => Some(s.clone()), _ => None };
    reason = match d.magic {
        LOCK_CLOSE_MAGIC => Some("lock".into()),
        LOSS_LIMIT_MAGIC => Some("loss_limit".into()),
        NOSL_MAGIC => Some("nosl".into()),
        NOAVG_MAGIC => Some("noavg".into()),
        _ => reason,
    };
    let sl = if truthy("sl") { num_of(info.get("sl")) } else { None };
    let tp = if truthy("tp") { num_of(info.get("tp")) } else { None };
    let dd = data_dir.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || -> rusqlite::Result<()> {
        let c = rusqlite::Connection::open(dd.join("traderos.db"))?;
        c.busy_timeout(std::time::Duration::from_secs(10))?;
        if let Some(v) = sl { c.execute("UPDATE trades SET sl = ? WHERE id = ?", rusqlite::params![v, trade_id])?; }
        if let Some(v) = tp { c.execute("UPDATE trades SET tp = ? WHERE id = ?", rusqlite::params![v, trade_id])?; }
        if let Some(r) = reason { c.execute("UPDATE trades SET close_reason = ? WHERE id = ?", rusqlite::params![r, trade_id])?; }
        Ok(())
    }).await;
}

/// 청산 1초 전 잔고 → trades.balance_before (오래 걸릴 수 있어 뒤에서 · 알림은 안 기다림)
async fn balance_before(data_dir: PathBuf, http: reqwest::Client, aid: i64, trade_id: i64, d: Data) {
    let utc = crate::lock::from_wall_pub(d.time * 1_000_000);
    let before = crate::lock::kst_iso(utc - 1_000_000);
    let url = format!("http://127.0.0.1:{}/balance-at", crate::WORKER_PORT_BASE + aid);
    let r = http.get(url).query(&[("before_time", before)]).timeout(std::time::Duration::from_secs(120)).send().await;
    let bal = match r {
        Ok(r) if r.status().as_u16() == 200 => r.json::<Value>().await.ok().and_then(|v| num_of(v.get("balance"))).filter(|b| *b > 0.0),
        _ => None,
    };
    let Some(b) = bal else {
        eprintln!("[rs trade] #{} 청산 직전 잔고 못 받음", d.ticket);
        return;
    };
    let v = crate::settings::py_round(b, 2);
    let _ = tokio::task::spawn_blocking(move || -> rusqlite::Result<()> {
        let c = rusqlite::Connection::open(data_dir.join("traderos.db"))?;
        c.busy_timeout(std::time::Duration::from_secs(10))?;
        c.execute("UPDATE trades SET balance_before = ? WHERE id = ?", rusqlite::params![v, trade_id])?;
        Ok(())
    }).await;
}

/// Python 에게 '기록한 뒤 할 일' 부탁 - 못 하면 파일에 모아 뒀다가 (after_loop)
///   청산이면 먼저 Rust 가 청산 정보를 저장하고 done=["close_info"] 로 알림 (Python 은 그 일을 건너뜀)
static CLOSE_GEN: Mutex<Option<HashMap<i64, u64>>> = Mutex::new(None);
/// Python 에게 기록 뒤 할 일을 안 넘긴 수 (다 Rust 가 함)
pub static AFTER_SKIPPED: AtomicU64 = AtomicU64::new(0);

pub async fn tell_python(data_dir: &Path, http: &reqwest::Client, py: &str, d: &Data, trade_id: i64) {
    let dj = data_json(d);
    let mut ev = serde_json::json!({"data": dj, "trade_id": trade_id});
    if d.entry == "CLOSE" && !data_dir.join("rust_close_info.off").exists() {
        let dd = data_dir.to_path_buf();
        let num = d.account_number;
        if let Some(aid) = tokio::task::spawn_blocking(move || aid_of(&dd, num)).await.ok().flatten() {
            close_info(data_dir, http, aid, trade_id, d).await;
            tokio::spawn(balance_before(data_dir.to_path_buf(), http.clone(), aid, trade_id, d.clone()));
            ev["done"] = serde_json::json!(["close_info"]);
        }
    }
    // 😤 손실 직후 빠른 재진입 (api/trade.py _after 의 진입 쪽 - 지침 '손절 직후 재진입'이 켜져 있으면 그쪽이 자세히)
    if d.entry == "OPEN" && !data_dir.join("rust_notify.off").exists() {
        let dd = data_dir.to_path_buf();
        let (num, sym) = (d.account_number, d.symbol.clone());
        let at = crate::lock::from_wall_pub(d.time * 1_000_000);
        let hit = tokio::task::spawn_blocking(move || -> Option<bool> {
            let st = crate::settings::get(&dd).ok()?;
            let g = &st["guidelines"];
            let on = g.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true)
                && crate::pyfmt::truthy(g.get("rules").and_then(|r| r.get("revenge")).and_then(|r| r.get("enabled")));
            if on {
                return Some(false);
            }
            let aid = aid_of(&dd, num)?;
            let c = rusqlite::Connection::open_with_flags(dd.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
            let (p, ct): (Option<f64>, Option<String>) = match c.query_row(
                "SELECT profit, close_time FROM trades WHERE account_id = ? AND symbol = ? AND close_time IS NOT NULL ORDER BY close_time DESC LIMIT 1",
                rusqlite::params![aid, sym], |r| Ok((r.get(0)?, r.get(1)?))) {
                Ok(x) => x,
                Err(_) => return Some(false),
            };
            let ct = crate::an::db_us(&ct?)?;
            Some(p? < 0.0 && ((at - ct) as f64 / 1e6) < 180.0)
        }).await.ok().flatten();
        if let Some(h) = hit {
            if h {
                let nc = crate::notify::Ctx { data: data_dir, http, py };
                let (t, b) = ("감정매매 주의".to_string(), format!("{} 손실 직후 빠른 재진입 감지", d.symbol));
                if !crate::notify::push(&nc, &t, &b, &serde_json::json!({"type": "loss_reentry"}), None).await {
                    let _ = crate::notify::push_json(&http, &py, &serde_json::json!({"title": t, "body": b, "type": "loss_reentry"}), 30).await;
                }
            }
            let mut done: Vec<Value> = ev["done"].as_array().cloned().unwrap_or_default();
            done.push(serde_json::json!("reentry"));
            ev["done"] = Value::Array(done);
        }
    }
    // 📌 트레이딩 지침 - 진입 체결 직후 (src/gd.rs on_open) · 주기 확인을 Rust 가 맡고 있을 때만
    if d.entry == "OPEN" && crate::gd::can_open(data_dir) {
        let dd = data_dir.to_path_buf();
        let num = d.account_number;
        if let Some(aid) = tokio::task::spawn_blocking(move || aid_of(&dd, num)).await.ok().flatten() {
            let kst = crate::lock::from_wall_pub(d.time * 1_000_000);
            tokio::spawn(crate::gd::on_open(data_dir.to_path_buf(), http.clone(), py.to_string(), aid, d.account_number.to_string(), d.symbol.clone(), d.position.clone(), d.volume, kst));
            let mut done: Vec<Value> = ev["done"].as_array().cloned().unwrap_or_default();
            done.push(serde_json::json!("guide"));
            ev["done"] = Value::Array(done);
        }
    }
    // 🏷 진입 근거 추정 (src/tgu.rs)
    if d.entry == "OPEN" && crate::tgu::enabled(data_dir) {
        let dd = data_dir.to_path_buf();
        let num = d.account_number;
        if let Some(aid) = tokio::task::spawn_blocking(move || aid_of(&dd, num)).await.ok().flatten() {
            crate::tgu::on_open(data_dir.to_path_buf(), http.clone(), aid, trade_id, d.symbol.clone(), d.position.clone(), d.price, d.magic);
            let mut done: Vec<Value> = ev["done"].as_array().cloned().unwrap_or_default();
            done.push(serde_json::json!("guess"));
            ev["done"] = Value::Array(done);
        }
    }
    // ➕ 첫 진입 추가 리밋 (src/ad.rs on_open) - 주문을 거는 일 · 잠금 설정을 받아 뒀고 MT5 KTR 일 때만
    if d.entry == "OPEN" && crate::ad::can_open(data_dir) {
        let dd = data_dir.to_path_buf();
        let num = d.account_number;
        if let Some(aid) = tokio::task::spawn_blocking(move || aid_of(&dd, num)).await.ok().flatten() {
            crate::ad::on_open(data_dir.to_path_buf(), http.clone(), py.to_string(), aid, d.account_number.to_string(), d.symbol.clone(), d.position.clone(), d.magic);
            let mut done: Vec<Value> = ev["done"].as_array().cloned().unwrap_or_default();
            done.push(serde_json::json!("addon"));
            ev["done"] = Value::Array(done);
        }
    }
    // 🔒 잠금 강제청산 알림 (모아서 한 번) - 잠금 설정을 못 받았으면 Python
    if d.entry == "CLOSE" && d.magic == LOCK_CLOSE_MAGIC && !data_dir.join("rust_notify.off").exists() {
        let dd = data_dir.to_path_buf();
        let (num, dp) = (d.account_number, d.position.clone());
        let got = tokio::task::spawn_blocking(move || -> Option<(i64, String, String)> {
            let aid = aid_of(&dd, num)?;
            let why = crate::tn::lock_why(&dd, aid)?;
            let c = rusqlite::Connection::open_with_flags(dd.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
            let (pos, po): (Option<String>, Option<f64>) = c.query_row("SELECT position, price_open FROM trades WHERE id = ?", [trade_id], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
            let side = match pos { Some(p) if !p.is_empty() && po.is_some() => p, _ => if dp == "SELL" { "BUY".into() } else { "SELL".into() } };
            Some((aid, side, why))
        }).await.ok().flatten();
        if let Some((aid, side, why)) = got {
            crate::tn::forced_add(data_dir.to_path_buf(), http.clone(), py.to_string(), aid, trade_id, (d.symbol.clone(), side, d.volume, d.profit + d.commission, why));
            let mut done: Vec<Value> = ev["done"].as_array().cloned().unwrap_or_default();
            done.push(serde_json::json!("forced"));
            ev["done"] = Value::Array(done);
        }
    }
    // 🔔 체결 알림도 Rust 가 (src/tn.rs) - 잠금 강제청산(모아서 보냄) · 손실 한도 청산(워커가 요약)은 그대로 Python
    if !data_dir.join("rust_notify.off").exists() && d.magic != LOCK_CLOSE_MAGIC && !(d.entry == "CLOSE" && d.magic == LOSS_LIMIT_MAGIC) {
        let dd = data_dir.to_path_buf();
        let num = d.account_number;
        if let Some(aid) = tokio::task::spawn_blocking(move || aid_of(&dd, num)).await.ok().flatten() {
            let kst = crate::lock::from_wall_pub(d.time * 1_000_000);
            tokio::spawn(crate::tn::notify_trade(data_dir.to_path_buf(), http.clone(), py.to_string(), aid, d.account_number.to_string(), (trade_id, d.clone(), kst)));
            let mut done: Vec<Value> = ev["done"].as_array().cloned().unwrap_or_default();
            done.push(serde_json::json!("notify"));
            ev["done"] = Value::Array(done);
        }
    }
    // ➕ 청산 뒤 추가 리밋 정리 (services/addon.py on_close - 마지막 청산 뒤 3초 조용해지면 한 번) - Rust 가 리밋 정리를 맡고 있을 때
    if d.entry == "CLOSE" && crate::ad::RUNNING.load(Ordering::SeqCst) && crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) && !data_dir.join("rust_addon.off").exists() {
        let dd = data_dir.to_path_buf();
        let num = d.account_number;
        if let Some(aid) = tokio::task::spawn_blocking(move || aid_of(&dd, num)).await.ok().flatten() {
            let gen = {
                let mut g = CLOSE_GEN.lock().unwrap();
                let m = g.get_or_insert_with(HashMap::new);
                let e = m.entry(aid).or_insert(0);
                *e += 1;
                *e
            };
            let (dd, h2, p2) = (data_dir.to_path_buf(), http.clone(), py.to_string());
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let last = CLOSE_GEN.lock().unwrap().as_ref().and_then(|m| m.get(&aid).copied());
                if last == Some(gen) {
                    crate::ad::sweep(&dd, &h2, &p2, aid).await;
                }
            });
            let mut done: Vec<Value> = ev["done"].as_array().cloned().unwrap_or_default();
            done.push(serde_json::json!("addon_close"));
            ev["done"] = Value::Array(done);
        }
    }
    // Python 이 할 일이 남았나 (api/trade.py _after) - 다 Rust 가 했으면 부르지 않음
    let has = |k: &str| ev["done"].as_array().map(|a| a.iter().any(|x| x.as_str() == Some(k))).unwrap_or(false);
    let all_done = if d.entry == "OPEN" {
        ["reentry", "guide", "guess", "addon", "notify"].iter().all(|k| has(k))
    } else if d.entry == "CLOSE" {
        has("close_info") && has("addon_close") && (if d.magic == LOCK_CLOSE_MAGIC { has("forced") } else if d.magic == LOSS_LIMIT_MAGIC { true } else { has("notify") })
    } else {
        false
    };
    if all_done && !data_dir.join("rust_after_all.off").exists() {
        AFTER_SKIPPED.fetch_add(1, Ordering::SeqCst);
        return;
    }
    if crate::nopy() {
        // 🦀 Python 없이 켬 - 남은 일을 맡을 곳이 없음 (모아 두지 않음 · 기록만)
        let done: Vec<String> = ev["done"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let key = format!("AFTER {} (done {})", d.entry, done.join(","));
        if crate::front::MISSING.lock().map(|mut m| m.insert(key.clone())).unwrap_or(false) {
            println!("[rs trades] 🐍 Python 없이는 체결 뒤 일 일부를 못 함: {key}");
        }
        return;
    }
    let pending = std::fs::metadata(queue_path(data_dir)).map(|m| m.len() > 0).unwrap_or(false);
    if !pending && post_after(http, py, &ev).await {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(queue_path(data_dir)) {
        let _ = writeln!(f, "{ev}");
    }
}

async fn post_after(http: &reqwest::Client, py: &str, ev: &Value) -> bool {
    match http.post(format!("{py}/internal/trade-after")).json(ev).timeout(std::time::Duration::from_secs(60)).send().await {
        Ok(r) => r.status().is_success() || r.status().as_u16() == 404 || r.status().as_u16() == 422,     // 404 · 422 는 다시 보내도 같음 - 버림
        Err(_) => false,
    }
}

/// 모아 둔 부탁을 순서대로 다시 (10초마다)
pub async fn after_loop(data_dir: PathBuf, http: reqwest::Client, py: String) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        let p = queue_path(&data_dir);
        let Ok(s) = std::fs::read_to_string(&p) else { continue };
        let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.is_empty() {
            continue;
        }
        let mut done = 0;
        for l in &lines {
            let Ok(ev) = serde_json::from_str::<Value>(l) else { done += 1; continue };
            if !post_after(&http, &py, &ev).await {
                break;
            }
            done += 1;
        }
        let rest: Vec<&str> = lines[done..].to_vec();
        let _ = std::fs::write(&p, if rest.is_empty() { String::new() } else { rest.join("\n") + "\n" });
    }
}
