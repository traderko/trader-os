//! 📐 종목 1랏 증거금 · 1포인트 손익 저장 (services/analysis.py syminfo_loop 와 같은 일) - 6시간마다
//!   잠금을 켠 계좌마다 최근 60일 거래한 종목 → 워커 /calc (1랏 · 1포인트) → data/analysis.db syminfo (하루 지난 것만 다시)
//!   data/rust_syminfo.off 가 있으면 안 함

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const EVERY_SEC: u64 = 6 * 3600;

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn canon(s: &str) -> Option<String> {
    let us = crate::lock::parse_kst(s)? + 9 * 3_600_000_000;
    let sec = us.div_euclid(1_000_000);
    let f = us.rem_euclid(1_000_000);
    let (y, m, d) = crate::lock::civil_from_days(sec.div_euclid(86400));
    let r = sec.rem_euclid(86400);
    Some(format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{f:06}", r / 3600, r % 3600 / 60, r % 60))
}

fn todo(data: &Path, wall: f64) -> Vec<(i64, String, f64)> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let accs: Vec<i64> = c.prepare("SELECT id FROM accounts WHERE lock_enabled IS NOT 0").and_then(|mut q| q.query_map([], |r| r.get(0)).map(|it| it.filter_map(|x| x.ok()).collect())).unwrap_or_default();
    let since = {
        let us = ((wall - 60.0 * 86400.0) * 1e6).round() as i64;
        let sec = us.div_euclid(1_000_000);
        let f = us.rem_euclid(1_000_000);
        let (y, m, d) = crate::lock::civil_from_days(sec.div_euclid(86400));
        let r = sec.rem_euclid(86400);
        format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{f:06}", r / 3600, r % 3600 / 60, r % 60)
    };
    let mut out = vec![];
    for aid in accs {
        let rows: Vec<(Option<String>, Option<String>)> = c.prepare("SELECT trades.symbol, max(trades.close_time) FROM trades WHERE trades.account_id = ? AND trades.close_time IS NOT NULL AND trades.close_time >= ? GROUP BY trades.symbol")
            .and_then(|mut q| q.query_map(rusqlite::params![aid, since], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(|x| x.ok()).collect())).unwrap_or_default();
        for (sym, last) in rows {
            let Some(last) = last.and_then(|l| canon(&l)) else { continue };
            let px: Option<f64> = c.query_row("SELECT trades.price_close FROM trades WHERE trades.account_id = ? AND trades.symbol IS ? AND trades.close_time = ? LIMIT 1",
                                              rusqlite::params![aid, sym, last], |r| r.get(0)).ok().flatten();
            if let (Some(sym), Some(px)) = (sym, px) {
                if !sym.is_empty() && px != 0.0 {
                    out.push((aid, sym, px));
                }
            }
        }
    }
    out
}

async fn sym_info(data: &Path, http: &reqwest::Client, aid: i64, sym: &str, price: f64, wall: f64) {
    let db = data.join("analysis.db");
    if let Ok(c) = rusqlite::Connection::open(&db) {
        let at: Option<f64> = c.query_row("SELECT at FROM syminfo WHERE account_id=? AND symbol=?", rusqlite::params![aid, sym], |r| r.get(0)).ok();
        if matches!(at, Some(a) if wall - a < 24.0 * 3600.0) {
            return;
        }
    }
    let url = format!("http://127.0.0.1:{}/calc", crate::WORKER_PORT_BASE + aid);
    let q = [("symbol", sym.to_string()), ("side", "BUY".into()), ("volume", "1".into()), ("price_open", crate::backup::py_float(price)), ("price_close", crate::backup::py_float(price + 1.0))];
    let Ok(r) = http.get(url).query(&q).timeout(std::time::Duration::from_secs(20)).send().await else { return };
    if !r.status().is_success() {
        return;
    }
    let Ok(v) = r.json::<Value>().await else { return };
    let f = |k: &str| match &v[k] { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse().ok(), Value::Bool(b) => Some(*b as i64 as f64), _ => None };
    let (Some(pv), Some(margin)) = (f("profit"), f("margin")) else { return };
    if !(pv > 0.0 && margin > 0.0) {
        return;
    }
    if let Ok(c) = rusqlite::Connection::open(&db) {
        let _ = c.busy_timeout(std::time::Duration::from_secs(5));
        let _ = c.execute("CREATE TABLE IF NOT EXISTS syminfo (account_id INTEGER, symbol TEXT, pv REAL, margin REAL, ref REAL, at REAL, PRIMARY KEY (account_id, symbol))", []);
        let _ = c.execute("INSERT OR REPLACE INTO syminfo VALUES (?,?,?,?,?,?)", rusqlite::params![aid, sym, pv, margin, price, wall]);
    }
}

pub async fn check_once(data: &Path, http: &reqwest::Client, wall: f64) {
    for (aid, sym, px) in todo(data, wall) {
        sym_info(data, http, aid, &sym, px, wall).await;
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client) {
    if data.join("rust_syminfo.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_SY_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(90))).await;
    loop {
        check_once(&data, &http, now_s()).await;
        tokio::time::sleep(std::time::Duration::from_secs(EVERY_SEC)).await;
    }
}
