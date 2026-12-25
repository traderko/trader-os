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

// ── 📊 POST /accounts/{n}/simulate-trades (services/simulate.py simulate_trades) ──

pub enum Sim {
    Ok(Value),
    Bad(&'static str),
    Py,
}

fn to_int(x: &Value) -> Option<i64> {
    match x {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::String(_) => crate::pyfmt::int(x)?.ok(),
        _ => None,
    }
}

/// float(x) - None = TypeError/ValueError (400)
fn to_float(x: &Value) -> Option<f64> {
    match x {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::String(_) => crate::pyfmt::float(x)?.ok(),
        _ => None,
    }
}

struct T {
    sym: String,
    side: Option<String>,
    vol: f64,
    po: f64,
    profit: Option<f64>,
    comm: Option<f64>,
    ot: String,
    ct: String,
}

/// DB 시각 → 비교용 (마이크로초까지 채움)
fn tkey(s: &str) -> String {
    let t = s.replace('T', " ");
    let (a, b) = t.split_once('.').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((t.clone(), String::new()));
    format!("{a}.{:0<6}", b.chars().take(6).collect::<String>())
}

pub async fn simulate_trades(data: &Path, http: &reqwest::Client, account_number: &str, body: &Value) -> Sim {
    let Value::Object(b) = body else { return Sim::Py };
    let (d0, an0) = (data.to_path_buf(), account_number.to_string());
    let has = tokio::task::spawn_blocking(move || -> Option<bool> {
        let c = rusqlite::Connection::open_with_flags(d0.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        Some(c.query_row("SELECT 1 FROM accounts WHERE account_number = ?", [&an0], |_| Ok(())).is_ok())
    }).await.ok().flatten();
    if has != Some(true) {
        return Sim::Py;                                 // 없는 계좌 - Python 이 (예전과 같은 오류)
    }
    let ids: Vec<i64> = match b.get("trade_ids") {
        Some(Value::Array(a)) => match a.iter().map(to_int).collect::<Option<Vec<_>>>() { Some(v) => v.into_iter().take(2000).collect(), None => return Sim::Py },
        Some(v) if crate::pyfmt::truthy(Some(v)) => return Sim::Py,
        _ => vec![],
    };
    let mraw: Vec<Value> = match b.get("mults") {
        Some(Value::Array(a)) if !a.is_empty() => a.clone(),
        Some(v) if crate::pyfmt::truthy(Some(v)) => return Sim::Py,
        _ => vec![json!(2), json!(5), json!(10)],
    };
    let mut mults = vec![];
    for x in &mraw {
        let Some(f) = to_float(x) else { return Sim::Bad("배수는 숫자로 넣어 주세요.") };
        if 0.0 < f && f <= 1000.0 {
            mults.push(f);
        }
    }
    mults.truncate(6);
    if ids.is_empty() {
        return Sim::Bad("거래를 하나 이상 고르세요.");
    }
    let (d, an, idv) = (data.to_path_buf(), account_number.to_string(), ids.clone());
    let got = tokio::task::spawn_blocking(move || -> Option<Option<(i64, Vec<T>)>> {
        let c = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let aid: Option<i64> = c.query_row("SELECT id FROM accounts WHERE account_number = ?", [&an], |r| r.get(0)).ok();
        let Some(aid) = aid else { return Some(None) };
        let mut uniq = idv.clone();
        uniq.sort();
        uniq.dedup();
        let mut out = vec![];
        for ch in uniq.chunks(500) {
            let sql = format!("SELECT symbol, position, volume, price_open, profit, commission, open_time, close_time FROM trades WHERE account_id = ? AND id IN ({}) ORDER BY id",
                              vec!["?"; ch.len()].join(","));
            let mut q = c.prepare(&sql).ok()?;
            let mut params: Vec<i64> = vec![aid];
            params.extend(ch);
            let rows = q.query_map(rusqlite::params_from_iter(params.iter()), |r| Ok((
                r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, Option<f64>>(3)?,
                r.get::<_, Option<f64>>(4)?, r.get::<_, Option<f64>>(5)?, r.get::<_, Option<String>>(6)?, r.get::<_, Option<String>>(7)?))).ok()?
                .collect::<Result<Vec<_>, _>>().ok()?;
            for (sym, side, vol, po, profit, comm, ot, ct) in rows {
                let (Some(ot), Some(ct)) = (ot, ct) else { continue };
                out.push(T { sym: sym?, side, vol: vol?, po: po?, profit, comm, ot, ct });
            }
        }
        Some(Some((aid, out)))
    }).await.ok().flatten();
    let Some(Some((aid, mut trades))) = got else { return Sim::Py };
    if trades.is_empty() {
        return Sim::Ok(json!({"count": 0, "results": []}));
    }
    trades.sort_by(|a, b| tkey(&a.ct).cmp(&tkey(&b.ct)));
    let net = |t: &T| t.profit.unwrap_or(0.0) + t.comm.unwrap_or(0.0);
    let info = match crate::gd::wget(http, aid, "/account-info", 4).await { Some(v @ Value::Object(_)) => v, Some(_) => return Sim::Py, None => json!({}) };
    if info.as_object().map(|m| !m.is_empty()).unwrap_or(false) {
        crate::equity::observe(aid, &info);
    }
    let bal = info.get("balance").cloned().unwrap_or(Value::Null);
    let free = info.get("margin_free").cloned().unwrap_or(Value::Null);
    // 종목별 1랏 증거금
    let mut syms: Vec<String> = trades.iter().map(|t| t.sym.clone()).collect();
    syms.sort();
    syms.dedup();
    let mut per_lot = serde_json::Map::new();
    for sym in &syms {
        let ts: Vec<&T> = trades.iter().filter(|t| &t.sym == sym).collect();
        let vs = fsum(ts.iter().map(|t| t.vol));
        if vs == 0.0 {
            return Sim::Py;
        }
        let avg = fsum(ts.iter().map(|t| t.po * t.vol)) / vs;
        let side = ts[0].side.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "BUY".into());
        let url = format!("http://127.0.0.1:{}/calc", crate::WORKER_PORT_BASE + aid);
        let q = [("symbol", sym.clone()), ("side", side), ("volume", "1".into()), ("price_open", crate::backup::py_float(avg))];
        let m = tokio::time::timeout(std::time::Duration::from_secs(4), async {
            let r = http.get(&url).query(&q).send().await.ok()?;
            if r.status().as_u16() != 200 {
                return None;
            }
            r.json::<Value>().await.ok()
        }).await.ok().flatten();
        let v = match m { Some(Value::Object(o)) => o.get("margin").cloned().unwrap_or(Value::Null), Some(_) => return Sim::Py, None => Value::Null };
        per_lot.insert(sym.clone(), v);
    }
    let lot_of = |s: &str| -> Option<f64> { per_lot.get(s).and_then(|v| if v.is_null() { Some(0.0) } else { v.as_f64() }) };
    let mut events: Vec<(String, i32, f64, f64)> = vec![];
    for t in &trades {
        let Some(pl) = lot_of(&t.sym) else { return Sim::Py };
        let m = pl * t.vol;
        events.push((tkey(&t.ot), 1, t.vol, m));
        events.push((tkey(&t.ct), -1, t.vol, m));
    }
    events.sort_by(|a, b| (a.0.as_str(), a.1).cmp(&(b.0.as_str(), b.1)));
    let (mut cl, mut cm, mut pl_, mut pm) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for (_, dd, v, m) in &events {
        cl += *dd as f64 * v;
        cm += *dd as f64 * m;
        pl_ = pl_.max(cl);
        pm = pm.max(cm);
    }
    let margin_known = trades.iter().all(|t| crate::pyfmt::truthy(per_lot.get(&t.sym)));
    let (mut eq, mut peak, mut dd) = (0.0f64, 0.0f64, 0.0f64);
    for t in &trades {
        eq += net(t);
        peak = peak.max(eq);
        dd = dd.max(peak - eq);
    }
    let total = fsum(trades.iter().map(net));
    let worst = trades.iter().map(net).fold(f64::INFINITY, f64::min);
    let best = trades.iter().map(net).fold(f64::NEG_INFINITY, f64::max);
    let lots = fsum(trades.iter().map(|t| t.vol));
    let prof = fsum(trades.iter().map(|t| t.profit.unwrap_or(0.0)));
    let fee = fsum(trades.iter().map(|t| t.comm.unwrap_or(0.0)));
    let bal_f = if crate::pyfmt::truthy(Some(&bal)) { match bal.as_f64() { Some(x) => Some(x), None => return Sim::Py } } else { None };
    let used = info.get("margin").cloned().unwrap_or(Value::Null);
    let mut ks = vec![1.0];
    ks.extend(mults.iter().copied().filter(|x| *x != 1.0));
    let mut results = vec![];
    for k in ks {
        let mut r = serde_json::Map::new();
        r.insert("k".into(), json!(k));
        r.insert("lots".into(), json!(lots * k));
        r.insert("net".into(), json!(total * k));
        r.insert("profit".into(), json!(prof * k));
        r.insert("fee".into(), json!(fee * k));
        r.insert("max_dd".into(), json!(dd * k));
        r.insert("worst".into(), json!(worst * k));
        r.insert("best".into(), json!(best * k));
        r.insert("peak_lots".into(), json!(pl_ * k));
        r.insert("peak_margin".into(), if margin_known { json!(pm * k) } else { Value::Null });
        if let Some(bf) = bal_f {
            r.insert("pct".into(), json!(total * k / bf * 100.0));
            r.insert("dd_pct".into(), json!(dd * k / bf * 100.0));
        }
        if margin_known && !free.is_null() {
            let (Some(fr), Some(us)) = (free.as_f64(), if crate::pyfmt::truthy(Some(&used)) { used.as_f64() } else { Some(0.0) }) else { return Sim::Py };
            r.insert("margin_ok".into(), json!(pm * k <= fr + us));
        }
        results.push(Value::Object(r));
    }
    let (first, last) = (&trades[0], &trades[trades.len() - 1]);
    Sim::Ok(json!({
        "count": trades.len(), "skipped": ids.len() as i64 - trades.len() as i64,
        "wins": trades.iter().filter(|t| net(t) > 0.0).count(), "losses": trades.iter().filter(|t| net(t) < 0.0).count(),
        "symbols": syms, "from": crate::iso_utc_pub(Some(first.ot.clone())), "to": crate::iso_utc_pub(Some(last.ct.clone())),
        "balance": bal, "margin_free": free, "margin_used": used, "margin_per_lot": per_lot, "results": results,
    }))
}
