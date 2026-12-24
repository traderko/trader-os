//! 📈 실시간 차트 한 번 받기 (api/live_router.py snap 과 같게) - GET /live/{계좌}?group=&tf=&since=
//!   봉 · 그 종목 포지션 · 비중 · 묶음 손실 경고 · 봉을 못 받거나 값이 애매하면 None → Python
use serde_json::{json, Value};
use std::path::Path;

pub const TF: [(&str, &str, i64); 15] = [
    ("1m", "M1", 60), ("2m", "M2", 120), ("3m", "M3", 180), ("5m", "M5", 300), ("10m", "M10", 600), ("15m", "M15", 900),
    ("30m", "M30", 1800), ("1h", "H1", 3600), ("2h", "H2", 7200), ("3h", "H3", 10800),
    ("4h", "H4", 14400), ("8h", "H8", 28800), ("1d", "D1", 86400), ("1w", "W1", 604800), ("1M", "MN1", 2592000),
];
const OLDEST: f64 = 946684800.0;
const FIRST: i64 = 600;

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

fn py_float_of(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) => Some(0.0),
        Some(Value::Bool(b)) => Some(*b as i64 as f64),
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

/// float(x or 0)
fn or0(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(x) if crate::pyfmt::truthy(Some(x)) => py_float_of(Some(x)),
        _ => Some(0.0),
    }
}

/// live_router._rates
pub async fn rates(http: &reqwest::Client, aid: i64, group: &str, tf: &str, start: f64, end: f64, count: i64) -> Option<Vec<Value>> {
    let code = TF.iter().find(|x| x.0 == tf)?.1;
    let start = start.max(OLDEST);
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let mut q: Vec<(&str, String)> = vec![("symbol", group.to_string()), ("timeframe", code.to_string()),
                                          ("from_ts", crate::sess::iso_utc(start)), ("to_ts", crate::sess::iso_utc(end))];
    if count != 0 {
        q.push(("count", count.to_string()));
    }
    let r = http.get(url).query(&q).timeout(std::time::Duration::from_secs(20)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let rows: Value = r.json().await.ok()?;
    let mut out: Vec<(i64, Value)> = vec![];
    for x in rows.as_array()? {
        let c = or0(x.get("close"))?;
        let o = or0(x.get("open"))?;
        let o = if o != 0.0 { o } else { c };
        let t = match x.get("time") { Some(Value::Number(n)) => n.as_f64()?.trunc() as i64, _ => return None };
        let h = match x.get("high") { Some(Value::Number(n)) => n.as_f64()?, _ => return None };
        let l = match x.get("low") { Some(Value::Number(n)) => n.as_f64()?, _ => return None };
        out.push((t, json!({"time": t, "open": o, "high": h, "low": l, "close": c})));
    }
    out.sort_by_key(|x| x.0);
    Some(out.into_iter().map(|x| x.1).collect())
}

fn g(x: f64) -> String {
    crate::pyfmt::g(x)
}

/// live_router.risk
fn risk(group: &str, pos: &[Value], balance: f64, cs: f64, pct: f64, limit: f64) -> Value {
    let step = match group { "gold" => Some(10.0), "nasdaq" => Some(100.0), "oil" => Some(1.0), _ => None };
    let mut warn: Vec<String> = vec![];
    let pnl = fsum(pos.iter().map(|p| p["profit"].as_f64().unwrap_or(0.0)));
    let loss_pct = if balance > 0.0 && pnl < 0.0 { crate::settings::py_round(-pnl / balance * 100.0, 2) } else { 0.0 };
    let mut out = json!({"balance": balance, "pct": pct, "limit": limit, "step": step, "warn": [],
                       "pnl": if pos.is_empty() { json!(0) } else { json!(crate::settings::py_round(pnl, 2)) }, "loss_pct": loss_pct});
    if let Some(st) = step {
        if balance > 0.0 && cs > 0.0 {
            let unit = balance * pct / 100.0 / (st * cs);
            out["unit"] = json!(crate::settings::py_round(unit, 4));
            for side in ["BUY", "SELL"] {
                let v = fsum(pos.iter().filter(|p| p["side"] == side).map(|p| p["vol"].as_f64().unwrap_or(0.0)));
                if v != 0.0 {
                    let x = v / unit;
                    out[side.to_lowercase()] = json!({"vol": crate::settings::py_round(v, 2), "x": crate::settings::py_round(x, 2),
                                                      "step_pct": crate::settings::py_round(v * st * cs / balance * 100.0, 2)});
                    if x > 1.5 {
                        warn.push(format!("{} {}lot = {}% 기준의 {:.1}배", if side == "BUY" { "매수" } else { "매도" }, g(v), g(pct), x));
                    }
                }
            }
        }
    }
    if loss_pct >= limit {
        warn.push(format!("묶음 손실 {loss_pct:.1}% - 한도 {}% 를 넘었어요", g(limit)));
    } else if loss_pct >= limit * 0.8 {
        warn.push(format!("묶음 손실 {loss_pct:.1}% - 한도 {}% 가까이", g(limit)));
    }
    out["warn"] = json!(warn);
    out
}

/// size_rule.cfg()["pct"] - 애매하면 None
fn size_pct(st: &Value) -> Option<f64> {
    let raw = match st.get("size_rule") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_object()?.clone(),
        _ => serde_json::Map::new(),
    };
    let p = match raw.get("pct") {
        None => 1.0,
        Some(Value::Null) => return Some(1.0),
        Some(Value::Bool(b)) => *b as i64 as f64,
        Some(Value::Number(n)) => n.as_f64()?,
        Some(_) => return None,
    };
    if p.is_nan() {
        return None;
    }
    Some(p.max(0.1).min(10.0))
}

/// live_router._limit (auto_sl 묶음 한도) - Python 은 무엇이 틀려도 10
fn limit(st: &Value) -> Option<f64> {
    let raw = match st.get("auto_sl") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => match v.as_object() { Some(o) => o.clone(), None => return Some(10.0) },
        _ => serde_json::Map::new(),
    };
    let gp = match raw.get("group_pct") {
        None | Some(Value::Null) => 5.0,
        Some(Value::Bool(b)) => (*b as i64 as f64).clamp(0.0, 100.0),
        Some(Value::Number(n)) => {
            let x = n.as_f64()?;
            if x.is_nan() { return None } else { x.max(0.0).min(100.0) }
        }
        Some(Value::Array(_)) | Some(Value::Object(_)) => 5.0,
        Some(Value::String(_)) => return None,
    };
    let mode = raw.get("mode").and_then(|v| v.as_str()) == Some("group");
    Some(if mode && gp != 0.0 { gp } else { 10.0 })
}

/// equity_log.latest 의 잔고 - Some(0) = 기록 없음 · None = 애매 (Python 은 오류)
fn balance(data: &Path, aid: i64) -> Option<f64> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("equity.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return Some(0.0) };
    let r: rusqlite::Result<rusqlite::types::Value> = c.query_row("SELECT balance FROM equity WHERE account_id = ? ORDER BY ts DESC LIMIT 1", [aid], |r| r.get(0));
    match r {
        Ok(rusqlite::types::Value::Real(f)) => Some(f),
        Ok(rusqlite::types::Value::Integer(i)) => Some(i as f64),
        Ok(_) => None,
        Err(rusqlite::Error::QueryReturnedNoRows) => Some(0.0),
        Err(_) => Some(0.0),
    }
}

pub fn tf_ok(tf: &str) -> bool {
    TF.iter().any(|x| x.0 == tf)
}

pub fn tf_err() -> Value {
    json!({"detail": format!("tf 는 {}", TF.iter().map(|x| x.0).collect::<Vec<_>>().join(" · "))})
}

fn point(st: &Value, group: &str) -> Option<f64> {
    let custom = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => Some(a.clone()),
        _ => None,
    };
    let p = match custom {
        Some(a) => a.iter().find(|x| x["key"].as_str() == Some(group)).and_then(|x| x.get("point").cloned()),
        None => match group { "gold" | "oil" => Some(json!(100)), "nasdaq" | "btc" => Some(json!(1)), _ => None },
    };
    or0(p.as_ref())
}

/// GET /live/{계좌} - (상태, JSON) · None = Python 이
pub async fn snap(data: &Path, http: &reqwest::Client, aid: i64, group: &str, tf: &str, since: i64, now: f64) -> Option<(u16, Value)> {
    let Some(&(_, _, sec)) = TF.iter().find(|x| x.0 == tf) else {
        return Some((400, json!({"detail": format!("tf 는 {}", TF.iter().map(|x| x.0).collect::<Vec<_>>().join(" · "))})));
    };
    let st = crate::settings::get(data).ok()?;
    let cs = if since != 0 {
        rates(http, aid, group, tf, (since - sec) as f64, now + 60.0, 0).await?
    } else {
        rates(http, aid, group, tf, now - sec as f64, now + 60.0, FIRST).await?
    };
    let mut pos: Vec<Value> = vec![];
    let mut csize: Option<f64> = None;
    let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + aid);
    let got: Option<Value> = match http.get(url).timeout(std::time::Duration::from_secs(5)).send().await {
        Ok(r) if r.status().is_success() => Some(r.json().await.ok()?),
        _ => None,                                   // Python: 포지션 실패는 빼고 그림
    };
    if let Some(v) = got {
        let list = match v { Value::Null => vec![], Value::Array(a) => a, _ => return None };
        for p in list {
            let sym = match p.get("symbol") { None | Some(Value::Null) => String::new(), Some(Value::String(s)) => s.clone(), _ => return None };
            if crate::syms::group_of(&st, &sym).as_deref() != Some(group) {
                continue;
            }
            if crate::pyfmt::truthy(p.get("contract_size")) {
                csize = Some(py_float_of(p.get("contract_size"))?);
            }
            let t0 = match p.get("type") { Some(Value::Number(x)) => x.as_f64() == Some(0.0), Some(Value::Bool(false)) => true, _ => false };
            pos.push(json!({"ticket": p.get("ticket")?, "symbol": p.get("symbol")?, "side": if t0 { "BUY" } else { "SELL" },
                            "vol": or0(p.get("volume"))?, "open": or0(p.get("price_open"))?, "sl": or0(p.get("sl"))?, "tp": or0(p.get("tp"))?,
                            "profit": or0(p.get("profit"))?}));
        }
    }
    let bal = balance(data, aid)?;
    let cs_ = match csize { Some(c) if c != 0.0 => c, _ => point(&st, group)? };
    let rk = risk(group, &pos, bal, cs_, size_pct(&st)?, limit(&st)?);
    let label = match group { "gold" => "골드", "nasdaq" => "나스닥", "oil" => "오일", "btc" => "비트", o => o };
    Some((200, json!({"group": group, "label": label, "tf": tf, "now": now as i64, "digits": if group == "gold" || group == "oil" { 2 } else { 1 },
                      "candles": cs, "positions": pos, "risk": rk})))
}

/// GET /live/{계좌}/at?group=&tf=&t= - 📅 날짜로 이동 (live_router.at) · None = Python 이
pub async fn at(http: &reqwest::Client, aid: i64, group: &str, tf: &str, t: i64, now: f64) -> Option<Value> {
    let sec = TF.iter().find(|x| x.0 == tf)?.2;
    let (before_n, after_n) = (450i64, 300i64);
    let t0 = if t != 0 { t as f64 } else { now };
    let t = (t0.max(OLDEST + (sec * before_n * 2) as f64)).min(now).trunc() as i64;
    let gap = if sec < 86400 { 3.0 * 86400.0 } else { 0.0 };
    let before = rates(http, aid, group, tf, t as f64 - (before_n * sec) as f64 * 1.3 - gap, (t + 1) as f64, 0).await?;
    let after = if (t as f64) < now - sec as f64 {
        rates(http, aid, group, tf, (t + 1) as f64, (now + 60.0).min(t as f64 + (after_n * sec) as f64 * 1.3 + gap), 0).await?
    } else {
        vec![]
    };
    let mut seen: std::collections::BTreeMap<i64, Value> = std::collections::BTreeMap::new();
    for c in before.into_iter().chain(after) {
        seen.insert(c["time"].as_i64()?, c);
    }
    let cs: Vec<Value> = seen.into_values().collect();
    let i = cs.iter().position(|c| c["time"].as_i64().unwrap_or(0) > t).unwrap_or(cs.len());
    let lo = i.saturating_sub(before_n as usize);
    let hi = (i + after_n as usize).min(cs.len());
    Some(json!({"group": group, "tf": tf, "t": t, "candles": cs[lo..hi]}))
}
