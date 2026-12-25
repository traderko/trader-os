//! 💰 거래별 청산 직전 잔고(trades.balance_before) 채우기 (services/trade_balance.py loop 와 같은 일) - 10분마다 계좌마다
//!   빈 청산 거래 중 가장 이른 것 1초 전 잔고(MT5 /balance-at)에서 시작해 입출금 · 먼저 청산된 거래 손익을 청산 순서대로 더함
//!   웹이 빈 거래를 보면 Python 이 바로 한 번 더 채움 (kick) - 같은 값을 '빈 칸만' 쓰므로 둘이 겹쳐도 괜찮음
//!   data/rust_balance.off 가 있으면 안 함

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const FIRST_DELAY_SEC: u64 = 60;
const EVERY_SEC: u64 = 600;
const MT5_TIMEOUT_SEC: u64 = 185;

fn db_us(s: &str) -> Option<i64> {
    Some(crate::lock::parse_kst(s)? + 9 * 3_600_000_000)
}

/// SQLAlchemy 가 넣는 날짜 글자 (UTC, 마이크로초까지)
fn sql_dt(us: i64) -> String {
    let s = us.div_euclid(1_000_000);
    let f = us.rem_euclid(1_000_000);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{f:06}", r / 3600, r % 3600 / 60, r % 60)
}

fn iso(us: i64) -> String {
    let s = us.div_euclid(1_000_000);
    let f = us.rem_euclid(1_000_000);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let base = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60);
    if f != 0 { format!("{base}.{f:06}+00:00") } else { format!("{base}+00:00") }
}

async fn wget(http: &reqwest::Client, aid: i64, path: &str, q: &[(&str, String)]) -> Result<Value, String> {
    let url = format!("http://127.0.0.1:{}{path}", crate::WORKER_PORT_BASE + aid);
    let r = http.get(url).query(q).timeout(std::time::Duration::from_secs(MT5_TIMEOUT_SEC)).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("{} {}", r.status().as_u16(), r.text().await.unwrap_or_default()));
    }
    r.json::<Value>().await.map_err(|e| e.to_string())
}

/// 한 계좌 채우기 → 채운 개수
pub async fn fill(data: &Path, http: &reqwest::Client, aid: i64) -> Result<usize, String> {
    let rows: Vec<(i64, i64, f64, f64, Option<f64>)>;
    let (first, last);
    {
        let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| e.to_string())?;
        let f: Option<String> = c.query_row("SELECT close_time FROM trades WHERE account_id = ? AND close_time IS NOT NULL AND balance_before IS NULL ORDER BY close_time LIMIT 1",
                                            [aid], |r| r.get(0)).ok();
        let Some(f) = f else { return Ok(0) };
        first = db_us(&f).ok_or("시각")?;
        let mut q = c.prepare("SELECT id, close_time, profit, commission, balance_before FROM trades WHERE account_id = ? AND close_time IS NOT NULL AND close_time >= ? \
                               ORDER BY close_time, ticket").map_err(|e| e.to_string())?;
        let it = q.query_map(rusqlite::params![aid, sql_dt(first)], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, Option<f64>>(3)?, r.get::<_, Option<f64>>(4)?))
        }).map_err(|e| e.to_string())?;
        let mut v = vec![];
        for x in it {
            let (id, ct, p, cm, bb) = x.map_err(|e| e.to_string())?;
            v.push((id, db_us(&ct).ok_or("시각")?, p.unwrap_or(0.0), cm.unwrap_or(0.0), bb));
        }
        rows = v;
        let Some(l) = rows.last() else { return Ok(0) };
        last = l.1;
    }
    let start = first - 1_000_000;
    let b0 = wget(http, aid, "/balance-at", &[("before_time", iso(start))]).await?;
    let fl = wget(http, aid, "/balances", &[("start_time", iso(start)), ("end_time", iso(last + 60_000_000))]).await?;
    let arr = |k: &str| fl.get(k).and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let (deps, wds, _) = crate::report::drop_failed(&arr("deposits"), &arr("withdrawals"));
    let amt = |f: &Value| match f.get("amount") { Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0).abs(), _ => 0.0 };
    let mut ev: Vec<(i64, f64)> = vec![];
    for f in &deps {
        if let Some(t) = crate::report::parse_time(f.get("time")) {
            ev.push((t, amt(f)));
        }
    }
    for f in &wds {
        if let Some(t) = crate::report::parse_time(f.get("time")) {
            ev.push((t, -amt(f)));
        }
    }
    ev.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap()));
    let mut bal = match &b0["balance"] { Value::Number(n) => n.as_f64().ok_or("잔고")?, Value::String(s) => s.trim().parse::<f64>().map_err(|e| e.to_string())?, _ => return Err("잔고".into()) };
    let mut fi = 0;
    let mut new: Vec<(i64, f64)> = vec![];
    for (id, ct, p, cm, bb) in &rows {
        while fi < ev.len() && ev[fi].0 <= *ct {
            bal += ev[fi].1;
            fi += 1;
        }
        match bb {
            Some(b) if *b != 0.0 => bal = *b,
            _ => {
                if bal > 0.0 {
                    new.push((*id, crate::settings::py_round(bal, 2)));
                }
            }
        }
        bal += p + cm;
    }
    if !new.is_empty() {
        let mut c = rusqlite::Connection::open(data.join("traderos.db")).map_err(|e| e.to_string())?;
        let _ = c.busy_timeout(std::time::Duration::from_secs(10));
        let tx = c.transaction().map_err(|e| e.to_string())?;
        for (id, v) in &new {
            tx.execute("UPDATE trades SET balance_before = ? WHERE trades.id = ? AND trades.balance_before IS NULL", rusqlite::params![v, id]).map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        eprintln!("[rs balance] account={aid} 청산 직전 잔고 {}건 채움", new.len());
    }
    Ok(new.len())
}

fn account_ids(data: &Path) -> Vec<i64> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT id FROM accounts WHERE archived IS 0 ORDER BY id") else { return vec![] };
    q.query_map([], |r| r.get::<_, i64>(0)).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

static BUSY: std::sync::Mutex<Option<(std::collections::HashSet<i64>, std::collections::HashSet<i64>)>> = std::sync::Mutex::new(None);

/// trade_balance.kick(force=True) - 뒤에서 채우기 시작 (채우는 중이면 끝난 뒤 한 번 더)
pub fn kick(data: &Path, http: &reqwest::Client, aid: i64) {
    {
        let mut g = BUSY.lock().unwrap();
        let (busy, again) = g.get_or_insert_with(Default::default);
        if busy.contains(&aid) {
            again.insert(aid);
            return;
        }
        busy.insert(aid);
    }
    let (d, h) = (data.to_path_buf(), http.clone());
    tokio::spawn(async move {
        loop {
            BUSY.lock().unwrap().as_mut().map(|x| x.1.remove(&aid));
            if let Err(e) = fill(&d, &h, aid).await {
                if !e.starts_with("503") {
                    eprintln!("[rs balance] account={aid} 모으기 뒤 채우기 실패: {e}");
                }
            }
            let mut g = BUSY.lock().unwrap();
            let x = g.as_mut().unwrap();
            if !x.1.contains(&aid) {
                x.0.remove(&aid);
                break;
            }
        }
    });
}

pub async fn check_once(data: &Path, http: &reqwest::Client) {
    for aid in account_ids(data) {
        if let Err(e) = fill(data, http, aid).await {
            if !e.starts_with("503") && !e.contains("error sending request") {
                eprintln!("[rs balance] account={aid} 실패: {e}");
            }
        }
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client) {
    if data.join("rust_balance.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_TB_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(FIRST_DELAY_SEC))).await;
    loop {
        check_once(&data, &http).await;
        tokio::time::sleep(std::time::Duration::from_secs(EVERY_SEC)).await;
    }
}
