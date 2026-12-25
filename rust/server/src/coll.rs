//! 📥 GET /trades/collect - MT5 거래 기록 모으기 (api/trade.py collect 와 같게)
//!   워커 /collect 가 준 거래를 trades 에 넣거나(새 티켓) 고침(있는 티켓) · 새로 들어오거나 손익이 바뀐 청산이 있으면
//!   그 뒤 청산 직전 잔고를 비우고 다시 채움 (src/tb.rs)
//!   시각 모양이 애매하면(시간대 없음 등) 아무것도 안 쓰고 Python 에게
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

pub enum Out {
    Ok(Value),
    Status(u16, String),
    Raw500,
    Py,
}

/// datetime.fromisoformat (시간대 있는 것만) → (UTC 마이크로초, isoformat())
fn parse_aware(s: &str) -> Option<(i64, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})[T ](\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,6}))?)?(Z|[+-]\d{2}:\d{2})$").unwrap());
    let c = re.captures(s)?;
    let n = |i: usize| -> i64 { c.get(i).map(|m| m.as_str().parse().unwrap_or(0)).unwrap_or(0) };
    let (y, mo, d, h, mi, se) = (n(1), n(2), n(3), n(4), n(5), n(6));
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    let frac = c.get(7).map(|m| format!("{:0<6}", m.as_str())).unwrap_or_else(|| "000000".into());
    let us: i64 = frac.parse().ok()?;
    let tz = c.get(8)?.as_str();
    let off_s = if tz == "Z" { 0 } else {
        let sign = if tz.starts_with('-') { -1 } else { 1 };
        sign * (tz[1..3].parse::<i64>().ok()? * 3600 + tz[4..6].parse::<i64>().ok()? * 60)
    };
    let days = crate::lock::days_from_civil(y, mo, d);
    if crate::lock::civil_from_days(days) != (y, mo, d) {
        return None;                                    // 2월 30일 같은 날짜
    }
    let local = days * 86400 + h * 3600 + mi * 60 + se;
    let utc_us = (local - off_s) * 1_000_000 + us;
    let tzs = if tz == "Z" { "+00:00".to_string() } else { tz.to_string() };
    let base = format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{se:02}");
    let iso = if us != 0 { format!("{base}.{us:06}{tzs}") } else { format!("{base}{tzs}") };
    Some((utc_us, iso))
}

fn sql_dt(us: i64) -> String {
    let s = us.div_euclid(1_000_000);
    let f = us.rem_euclid(1_000_000);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{f:06}", r / 3600, r % 3600 / 60, r % 60)
}

/// DB 날짜 글자(UTC) → 마이크로초
fn db_us(s: &str) -> Option<i64> {
    let (a, b) = s.split_once('.').unwrap_or((s, ""));
    let a = a.replace('T', " ");
    let (day, time) = a.split_once(' ')?;
    let dp: Vec<i64> = day.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let tp: Vec<i64> = time.split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    if dp.len() != 3 || tp.len() < 2 {
        return None;
    }
    let frac: i64 = if b.is_empty() { 0 } else { format!("{:0<6}", &b[..b.len().min(6)]).parse().ok()? };
    Some((crate::lock::days_from_civil(dp[0], dp[1], dp[2]) * 86400 + tp[0] * 3600 + tp[1] * 60 + tp.get(2).copied().unwrap_or(0)) * 1_000_000 + frac)
}

/// SQLite 에 넣는 값 - JSON 숫자는 정수면 정수 그대로 (SQLAlchemy Float 도 int 는 int 로 넣음)
fn sv(v: &Value) -> Option<rusqlite::types::Value> {
    use rusqlite::types::Value as S;
    Some(match v {
        Value::Null => S::Null,
        Value::Bool(b) => S::Integer(*b as i64),
        Value::Number(n) => match n.as_i64() { Some(i) => S::Integer(i), None => S::Real(n.as_f64()?) },
        Value::String(s) => S::Text(s.clone()),
        _ => return None,
    })
}

struct T {
    out: Value,                       // 답에 넣을 모양 (시각은 isoformat)
    ticket: i64,
    vals: Vec<rusqlite::types::Value>,
    close_us: Option<i64>,
    profit: Option<f64>,
    comm: Option<f64>,
}

pub async fn collect(data: &Path, http: &reqwest::Client, q: &HashMap<String, String>) -> Out {
    let int_q = |k: &str, d: i64| -> Option<i64> { match q.get(k) { None => Some(d), Some(x) => x.trim().parse().ok() } };
    let (Some(num), Some(sy), Some(sm), Some(sd), Some(ey), Some(em), Some(ed)) = (
        q.get("account_number").and_then(|x| x.trim().parse::<i64>().ok()), int_q("start_year", 2025), int_q("start_month", 1), int_q("start_day", 1),
        int_q("end_year", 2027), int_q("end_month", 1), int_q("end_day", 1)) else { return Out::Py };
    let d0 = data.to_path_buf();
    let aid = tokio::task::spawn_blocking(move || -> Option<i64> {
        let c = rusqlite::Connection::open_with_flags(d0.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        c.query_row("SELECT id FROM accounts WHERE account_number = ?", [num.to_string()], |r| r.get(0)).ok()
    }).await.ok().flatten();
    let Some(aid) = aid else { return Out::Py };
    let url = format!("http://127.0.0.1:{}/collect", crate::WORKER_PORT_BASE + aid);
    let qs = [("start_year", sy), ("start_month", sm), ("start_day", sd), ("end_year", ey), ("end_month", em), ("end_day", ed)];
    let r = match http.get(url).query(&qs).timeout(std::time::Duration::from_secs(10)).send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() => return Out::Status(503, format!("워커(account_id={aid})에 연결할 수 없습니다.")),
        Err(_) => return Out::Raw500,
    };
    let code = r.status().as_u16();
    let text = r.text().await.unwrap_or_default();
    if code != 200 {
        return Out::Status(code, text);
    }
    let Ok(raw) = serde_json::from_str::<Value>(&text) else { return Out::Raw500 };
    if !crate::pyfmt::truthy(Some(&raw)) {
        return Out::Ok(json!({"trades": [], "total": 0, "inserted": 0, "updated": 0}));
    }
    let Value::Array(rows) = raw else { return Out::Py };
    // 다 읽을 수 있을 때만 씀 (하나라도 애매하면 Python 이)
    let mut ts: Vec<T> = vec![];
    for t in &rows {
        let Value::Object(m) = t else { return Out::Py };
        let g = |k: &str| -> Option<Value> { m.get(k).cloned() };
        let Some(ticket) = g("ticket").and_then(|v| v.as_i64()) else { return Out::Py };
        let mut dt = |k: &str| -> Option<(Value, rusqlite::types::Value, Option<i64>)> {
            match m.get(k)? {
                Value::Null => Some((Value::Null, rusqlite::types::Value::Null, None)),
                Value::String(s) => {
                    let (us, iso) = parse_aware(s)?;
                    Some((json!(iso), rusqlite::types::Value::Text(sql_dt(us)), Some(us)))
                }
                _ => None,
            }
        };
        let (Some(ot), Some(ct)) = (dt("open_time"), dt("close_time")) else { return Out::Py };
        let keys = ["symbol", "position", "volume", "price_open", "price_close", "profit", "commission", "account_id"];
        if keys.iter().any(|k| !m.contains_key(*k)) {
            return Out::Py;
        }
        let magic = match m.get("magic") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.clone(), _ => Value::Null };
        let mut out = Map::new();
        out.insert("ticket".into(), m["ticket"].clone());
        out.insert("symbol".into(), m["symbol"].clone());
        out.insert("position".into(), m["position"].clone());
        out.insert("volume".into(), m["volume"].clone());
        out.insert("price_open".into(), m["price_open"].clone());
        out.insert("price_close".into(), m["price_close"].clone());
        out.insert("profit".into(), m["profit"].clone());
        out.insert("open_time".into(), ot.0.clone());
        out.insert("close_time".into(), ct.0.clone());
        out.insert("commission".into(), m["commission"].clone());
        out.insert("account_id".into(), m["account_id"].clone());
        out.insert("magic".into(), magic.clone());
        let mut vals = vec![rusqlite::types::Value::Integer(ticket)];
        for k in ["symbol", "position", "volume", "price_open", "price_close", "profit"] {
            let Some(v) = sv(&m[k]) else { return Out::Py };
            vals.push(v);
        }
        vals.push(ot.1);
        vals.push(ct.1);
        for v in [&m["commission"], &m["account_id"], &magic] {
            let Some(v) = sv(v) else { return Out::Py };
            vals.push(v);
        }
        let numf = |v: &Value| -> Option<Option<f64>> { match v { Value::Null => Some(None), Value::Number(n) => Some(n.as_f64()), _ => None } };
        let (Some(profit), Some(comm)) = (numf(&m["profit"]), numf(&m["commission"])) else { return Out::Py };
        ts.push(T { out: Value::Object(out), ticket, vals, close_us: ct.2, profit, comm });
    }
    // 쓰기 (한 번에)
    let d1 = data.to_path_buf();
    let res = tokio::task::spawn_blocking(move || -> Result<(i64, i64, Vec<Value>), String> {
        let mut c = rusqlite::Connection::open(d1.join("traderos.db")).map_err(|e| e.to_string())?;
        c.busy_timeout(std::time::Duration::from_secs(10)).map_err(|e| e.to_string())?;
        let tx = c.transaction().map_err(|e| e.to_string())?;
        // 모으기 전 상태 (티켓 → 청산 시각 · 손익 · 수수료)
        let mut before: HashMap<i64, (Option<i64>, Option<f64>, Option<f64>)> = HashMap::new();
        {
            let mut q = tx.prepare("SELECT ticket, close_time, profit, commission FROM trades WHERE account_id = ?").map_err(|e| e.to_string())?;
            let rows = q.query_map([aid], |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, Option<f64>>(3)?)))
                .map_err(|e| e.to_string())?;
            for x in rows {
                let (t, ct, p, cm) = x.map_err(|e| e.to_string())?;
                if let Some(t) = t {
                    before.insert(t, (ct.as_deref().and_then(db_us), p, cm));
                }
            }
        }
        let (mut ins, mut upd) = (0i64, 0i64);
        for chunk in ts.chunks(1000) {
            // 이 묶음 중 이미 있는 티켓 (묶음을 넣기 전에 셈 - Python 과 같게)
            for t in chunk {
                let exists: bool = tx.query_row("SELECT 1 FROM trades WHERE ticket = ?", [t.ticket], |_| Ok(())).is_ok();
                if exists { upd += 1 } else { ins += 1 }
            }
            for t in chunk {
            tx.execute("INSERT INTO trades (ticket, symbol, position, volume, price_open, price_close, profit, open_time, close_time, commission, account_id, magic) \
                        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT (ticket) DO UPDATE SET volume = excluded.volume, price_open = excluded.price_open, \
                        price_close = excluded.price_close, profit = excluded.profit, open_time = excluded.open_time, close_time = excluded.close_time, \
                        commission = excluded.commission, account_id = excluded.account_id, magic = coalesce(excluded.magic, trades.magic)",
                       rusqlite::params_from_iter(t.vals.iter())).map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        // 새로 들어왔거나 청산 시각 · 손익 · 수수료가 바뀐 청산 중 가장 이른 시각 → 그 뒤 청산 직전 잔고 비움
        let same = |a: Option<f64>, b: Option<f64>| match (a, b) { (None, None) => true, (Some(x), Some(y)) => (x - y).abs() < 0.005, _ => false };
        let mut changed: Option<i64> = None;
        for t in &ts {
            let Some(ct) = t.close_us else { continue };
            let old = before.get(&t.ticket);
            if let Some((Some(_), p, cm)) = old {
                if same(*p, t.profit) && same(*cm, t.comm) {
                    continue;
                }
            }
            let m = match old.and_then(|o| o.0) { Some(o) => ct.min(o), None => ct };
            if changed.map(|x| m < x).unwrap_or(true) {
                changed = Some(m);
            }
        }
        if let Some(ch) = changed {
            let _ = c.execute("UPDATE trades SET balance_before = NULL WHERE account_id = ? AND close_time IS NOT NULL AND close_time >= ?", rusqlite::params![aid, sql_dt(ch)]);
        }
        Ok((ins, upd, ts.into_iter().map(|t| t.out).collect()))
    }).await;
    let (ins, upd, outs) = match res {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => {
            eprintln!("[rs collect] 저장 실패: {e}");
            return Out::Raw500;
        }
        Err(_) => return Out::Raw500,
    };
    crate::tb::kick(data, http, aid);
    Out::Ok(json!({"trades": outs, "total": ins + upd, "inserted": ins, "updated": upd}))
}
