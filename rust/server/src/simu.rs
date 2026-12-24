//! 🧮 청산 시뮬레이션 (services/simulate.py simulate 와 같게) - 웹 GET /accounts/{번호}/simulate
//!   손익 · 증거금은 워커 /calc · 수수료 = 최근 청산 50건 랏당 평균 · 오늘 누적 = 거래일 시작(뉴욕 18:00)부터
use serde_json::{json, Value};
use std::path::Path;

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

fn fc(v: f64, d: usize, plus: bool) -> String {
    crate::live::fc(v, d, plus)
}

fn num(v: Option<&Value>) -> Option<Option<f64>> {
    match v {
        None | Some(Value::Null) => Some(None),
        Some(Value::Number(n)) => Some(n.as_f64()),
        _ => None,
    }
}

fn price(v: f64, digits: Option<i64>) -> String {
    let d = match digits { Some(d) if (0..=20).contains(&d) => d as usize, Some(_) => 2, None => if v.abs() >= 100.0 { 2 } else if v.abs() < 10.0 { 5 } else { 3 } };
    fc(v, d, false)
}

fn hold(minutes: f64) -> String {
    let m = (minutes.trunc() as i64).max(0);
    let (d, rem) = (m / 1440, m % 1440);
    let (h, m) = (rem / 60, rem % 60);
    if d != 0 { format!("{d}일 {h}시간") } else if h != 0 { format!("{h}시간 {m}분") } else { format!("{m}분") }
}

fn ny_to_utc(day: i64, h: i64, m: i64) -> i64 {
    let local = day * 86400 + h * 3600 + m * 60;
    if crate::views::us_dst_pub(local + 4 * 3600) { local + 4 * 3600 } else { local + 5 * 3600 }
}

fn sql_dt(t: i64) -> String {
    let (y, m, d) = crate::lock::civil_from_days(t.div_euclid(86400));
    let r = t.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.000000", r / 3600, r % 3600 / 60, r % 60)
}

pub struct Q {
    pub symbol: String,
    pub side: String,
    pub volume: f64,
    pub price_open: f64,
    pub price_close: f64,
    pub hold_min: Option<f64>,
}

/// (상태, JSON) · None = Python 이 (애매한 값 · 워커 실패)
pub async fn run(data: &Path, http: &reqwest::Client, aid: i64, account_number: &str, q: &Q, now: f64) -> Option<Value> {
    let side = if q.side.to_uppercase().starts_with('B') { "BUY" } else { "SELL" };
    let url = format!("http://127.0.0.1:{}/calc", crate::WORKER_PORT_BASE + aid);
    let pf = crate::backup::py_float;
    let r = http.get(url).query(&[("symbol", q.symbol.clone()), ("side", side.to_string()), ("volume", pf(q.volume)), ("price_open", pf(q.price_open)), ("price_close", pf(q.price_close))])
        .timeout(std::time::Duration::from_secs(30)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let r: Value = r.json().await.ok()?;
    let name = r.get("symbol")?.as_str()?.to_string();
    let digits: Option<i64> = match r.get("digits") { None | Some(Value::Null) => None, Some(Value::Number(n)) if n.is_i64() => n.as_i64(), _ => return None };
    if digits.map(|d| !(0..=20).contains(&d)).unwrap_or(false) {
        return None;
    }
    let profit = match r.get("profit") { Some(v) if crate::pyfmt::truthy(Some(v)) => num(Some(v))??, _ => 0.0 };
    // 수수료 · 오늘 누적 (DB)
    let path = data.join("traderos.db");
    let name2 = name.clone();
    let start = {
        let t = now.floor() as i64;
        let off = if crate::views::us_dst_pub(t) { -4 * 3600 } else { -5 * 3600 };
        let td = (t + off + 6 * 3600).div_euclid(86400);
        ny_to_utc(td - 1, 18, 0)
    };
    let (fees, today) = tokio::task::spawn_blocking(move || -> Option<(Vec<(Option<f64>, Option<f64>)>, Vec<(Option<f64>, Option<f64>)>)> {
        let c = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let mut q1 = c.prepare("SELECT trades.commission, trades.volume \nFROM trades \nWHERE trades.account_id = ? AND trades.symbol = ? AND trades.close_time IS NOT NULL ORDER BY trades.close_time DESC\n LIMIT ? OFFSET ?").ok()?;
        let a: Vec<(Option<f64>, Option<f64>)> = q1.query_map(rusqlite::params![aid, name2, 50, 0], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
        let mut q2 = c.prepare("SELECT trades.profit, trades.commission \nFROM trades \nWHERE trades.account_id = ? AND trades.close_time IS NOT NULL AND trades.close_time >= ?").ok()?;
        let b: Vec<(Option<f64>, Option<f64>)> = q2.query_map(rusqlite::params![aid, sql_dt(start)], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
        Some((a, b))
    }).await.ok()??;
    let lots = fsum(fees.iter().map(|x| x.1.unwrap_or(0.0)));
    let rate = if lots != 0.0 { fsum(fees.iter().map(|x| x.0.unwrap_or(0.0))) / lots } else { 0.0 };
    let fee = rate * q.volume;
    let net = profit + fee;
    let total = fsum(today.iter().map(|(p, c)| p.unwrap_or(0.0) + c.unwrap_or(0.0))) + net;
    let wins = today.iter().filter(|(p, c)| p.unwrap_or(0.0) + c.unwrap_or(0.0) > 0.0).count() + (net > 0.0) as usize;
    let (icon, word) = if net > 0.0 { ("✅", "익절") } else if net < 0.0 { ("🔴", "손절") } else { ("⚪", "본전") };
    let mv = if side == "BUY" { q.price_close - q.price_open } else { q.price_open - q.price_close };
    let title = format!("{icon} {word} · {name} {side} {}lot  {}", crate::pyfmt::g(q.volume), fc(net, 2, true));
    let lines = vec![
        format!("{} → {} ({}){}", price(q.price_open, digits), price(q.price_close, digits), fc(mv, 2, true),
                match q.hold_min { Some(h) if h != 0.0 => format!(" · 보유 {}", hold(h)), _ => String::new() }),
        format!("손익 {} · 수수료 {} · 계좌 {account_number}", fc(profit, 2, true), fc(fee, 2, true)),
        format!("오늘 누적 {} ({}건 · 승 {wins})", fc(total, 2, true), today.len() + 1),
    ];
    let bal = num(r.get("balance"))?;
    let margin = num(r.get("margin"))?;
    let free = num(r.get("margin_free"))?;
    let mut extra = vec![];
    if let Some(b) = bal.filter(|b| *b != 0.0) {
        extra.push(format!("잔고 {} → {} ({:+.2}%)", fc(b, 2, false), fc(b + net, 2, false), net / b * 100.0));
    }
    if let Some(m) = margin {
        let lev = match r.get("leverage") {
            Some(v) if crate::pyfmt::truthy(Some(v)) => match v { Value::Number(n) if n.is_i64() => format!(" · 레버리지 1:{n}"), Value::Number(n) => format!(" · 레버리지 1:{}", crate::backup::py_float(n.as_f64()?)), _ => return None },
            _ => String::new(),
        };
        extra.push(format!("필요 증거금 {}{}{lev}", fc(m, 2, false), match free { Some(f) => format!(" · 여유 증거금 {} → 진입 후 {}", fc(f, 2, false), fc(f - m, 2, false)), None => String::new() }));
    }
    if let (Some(m), Some(f)) = (margin, free) {
        if m != 0.0 && q.volume != 0.0 {
            let step = match r.get("volume_step") { Some(v) if crate::pyfmt::truthy(Some(v)) => num(Some(v))??, _ => 0.01 };
            let max_lot = (f / (m / q.volume) / step).trunc() * step;
            extra.push(format!("여유 증거금으로 최대 {max_lot:.2}랏 (1랏당 증거금 {})", fc(m / q.volume, 2, false)));
        }
    }
    let g = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
    Some(json!({"symbol": name, "side": side, "volume": q.volume, "price_open": q.price_open, "price_close": q.price_close,
                "profit": profit, "fee": fee, "fee_per_lot": rate, "net": net, "margin": g("margin"), "margin_free": g("margin_free"),
                "balance": g("balance"), "leverage": g("leverage"), "digits": g("digits"), "contract_size": g("contract_size"),
                "volume_min": g("volume_min"), "volume_step": g("volume_step"), "today_total": total, "title": title, "lines": lines, "extra": extra}))
}
