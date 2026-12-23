//! 📄 파일만 읽어 답하는 화면들 (Python 과 같은 답 - 애매하면 None → 409 → Python 이)
//!   GET /live/forecast   오늘 장 예측 (api/live_router.py forecast_view · services/forecast.py view)
//!   GET /market/sessions 받은 거래 시간 · 앞으로 3일 안 종료 (api/market_router.py · services/market_watch.py closes)

use crate::pyfmt::truthy;
use serde_json::{json, Map, Value};
use std::path::Path;

fn load_json(p: &Path) -> Result<Option<Value>, ()> {
    match std::fs::read(p) {
        Err(_) => Ok(None),                        // 없음 → Python 도 기본값
        Ok(b) => {
            let s = std::str::from_utf8(&b).map_err(|_| ())?;
            serde_json::from_str::<Value>(s).map(Some).map_err(|_| ())   // 못 읽으면 Python 에게 (NaN 등)
        }
    }
}

// ── 🔮 오늘 장 예측 ──
const SIZE_KR: &str = r#"{"big": "큰 장", "mid": "보통", "small": "작은 장"}"#;
const SHAPE_KR: &str = r#"{"trend": "추세일", "mid": "보통", "box": "박스일"}"#;
const DIR_KR: &str = r#"{"up": "상승", "down": "하락", "none": "모름"}"#;
pub const COND_KR_PUB: &str = COND_KR;
const COND_KR: &str = r#"{
    "r1:narrow": "어제 폭이 좁았음 (평소 0.7배 미만)", "r1:wide": "어제 폭이 넓었음 (평소 1.5배 이상)", "r1:norm": "어제 폭 보통",
    "nr7": "어제 NR7 (7일 중 가장 좁음)", "inside": "어제 인사이드 데이", "t1": "어제 추세일",
    "w:above": "어제 종가가 지난주 고가 위", "w:below": "어제 종가가 지난주 저가 아래", "w:in": "어제 종가가 지난주 범위 안",
    "wk:used": "이번 주 이미 평소 주 폭만큼 움직임", "ma:above": "20일 이평 위", "ma:below": "20일 이평 아래",
    "dow:0": "월요일", "dow:1": "화요일", "dow:2": "수요일", "dow:3": "목요일", "dow:4": "금요일"
}"#;

fn dflt_groups() -> Value {
    json!([
        {"key": "gold", "label": "골드", "icon": "🧈", "point": 100, "names": ["XAUUSD", "GOLD"]},
        {"key": "nasdaq", "label": "나스닥", "icon": "🗽", "point": 1, "names": ["NAS100", "US100", "USTEC", "USTECH", "NDX100", "NQ100"]},
        {"key": "oil", "label": "오일", "icon": "🛢️", "point": 100, "names": ["USOIL", "USOUSD", "XTIUSD", "WTI", "CRUDE"]},
        {"key": "btc", "label": "비트", "icon": "₿", "point": 1, "names": ["BTCUSD", "BITCOIN", "BTC"]},
    ])
}

/// symbols.groups() (그대로의 모양)
fn sym_groups(st: &Value) -> Vec<Value> {
    match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|g| g.is_object() && truthy(g.get("key")) && truthy(g.get("names"))) => a.clone(),
        _ => dflt_groups().as_array().unwrap().clone(),
    }
}

/// _glabel - None = 애매 (key 가 글자가 아님 등)
pub fn glabel_pub(st: &Value, g: &str) -> Option<Value> {
    glabel(st, g)
}

fn glabel(st: &Value, g: &str) -> Option<Value> {
    for x in sym_groups(st) {
        match &x["key"] {
            Value::String(k) if k == g => return Some(x.get("label").cloned().unwrap_or_else(|| json!(g))),
            Value::String(_) => {}
            _ => return None,
        }
    }
    Some(json!(g))
}

fn tally(days: &Map<String, Value>, group: &str) -> Option<Value> {
    let ks = ["size", "shape", "dir"];
    let mut out: Vec<(&str, [[i64; 2]; 3])> = vec![("auto", [[0; 2]; 3]), ("mine", [[0; 2]; 3])];
    for (key, row) in days {
        if !key.ends_with(&format!("|{group}")) {
            continue;
        }
        let row = row.as_object()?;
        for (w, arr) in out.iter_mut() {
            let r = match row.get(*w) {
                None => continue,
                Some(v) if !truthy(Some(v)) => continue,
                Some(Value::Object(o)) => o,
                _ => return None,
            };
            let sc = match r.get("score") {
                None => continue,
                Some(v) if !truthy(Some(v)) => continue,
                Some(Value::Object(o)) => o,
                _ => return None,
            };
            for (k, v) in sc {
                let i = ks.iter().position(|x| x == k)?;
                if !v.is_null() {
                    arr[i][1] += 1;
                    arr[i][0] += truthy(Some(v)) as i64;
                }
            }
        }
    }
    let mut m = Map::new();
    for (w, arr) in out {
        let mut o = Map::new();
        for (i, k) in ks.iter().enumerate() {
            o.insert(k.to_string(), json!(arr[i]));
        }
        m.insert(w.to_string(), Value::Object(o));
    }
    Some(Value::Object(m))
}

pub fn forecast(data: &Path) -> Option<Value> {
    let st = crate::settings::get(data).ok()?;
    // cfg()
    let raw = match st.get("forecast") {
        None => Value::Object(Map::new()),
        Some(v) if !truthy(Some(v)) => Value::Object(Map::new()),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => return None,
    };
    let enabled = raw.get("enabled").map(|v| truthy(Some(v))).unwrap_or(false);
    let groups: Vec<String> = match raw.get("groups") {
        Some(Value::Array(a)) => {
            let mut v = vec![];
            for x in a {
                match x {
                    Value::String(s) => v.push(s.clone()),
                    _ => return None,        // str(1.0) 같은 건 Python 에게
                }
            }
            v
        }
        _ => vec!["nasdaq".into(), "gold".into()],
    };
    let d = match load_json(&data.join("forecast.json")).ok()? {
        Some(v) => v,
        None => json!({"days": {}, "stats": {}}),
    };
    let out = forecast_view(data, &st, &d, &groups)?;
    Some(json!({
        "cfg": {"enabled": enabled, "groups": groups},
        "groups": out,
        "size": serde_json::from_str::<Value>(SIZE_KR).unwrap(),
        "shape": serde_json::from_str::<Value>(SHAPE_KR).unwrap(),
        "dir": serde_json::from_str::<Value>(DIR_KR).unwrap(),
        "cond": serde_json::from_str::<Value>(COND_KR).unwrap(),
    }))
}


/// forecast.view(d, groups) - {group: {label, day, auto, mine, bt, from, days, tally}}
pub fn forecast_view(_data: &Path, st: &Value, d: &Value, groups: &[String]) -> Option<Map<String, Value>> {
    let d = d.as_object()?;
    let empty = Map::new();
    let days = match d.get("days") {
        None => &empty,
        Some(Value::Object(o)) => o,
        _ => return None,
    };
    let stats = match d.get("stats") {
        None => None,
        Some(Value::Object(o)) => Some(o),
        _ => return None,
    };
    let mut out = Map::new();
    for g in groups {
        // today_key
        let mut ks: Vec<&String> = vec![];
        for (k, row) in days {
            if k.ends_with(&format!("|{g}")) {
                if row.as_object()?.contains_key("auto") {
                    ks.push(k);
                }
            }
        }
        ks.sort();
        let k = ks.last().cloned();
        let row = match k {
            Some(k) => days.get(k)?.as_object()?.clone(),
            None => Map::new(),
        };
        let gst = match stats.and_then(|s| s.get(g)) {
            None => Map::new(),
            Some(v) if !truthy(Some(v)) => Map::new(),
            Some(Value::Object(o)) => o.clone(),
            _ => return None,
        };
        let get = |m: &Map<String, Value>, key: &str| m.get(key).cloned().unwrap_or(Value::Null);
        out.insert(g.clone(), json!({
            "label": glabel(st, g)?,
            "day": k.map(|k| json!(k.split('|').next().unwrap_or(""))).unwrap_or(Value::Null),
            "auto": get(&row, "auto"), "mine": get(&row, "mine"),
            "bt": get(&gst, "bt"), "from": get(&gst, "from"), "days": get(&gst, "days"),
            "tally": tally(days, g)?,
        }));
    }
    Some(out)
}

// ── 🕰 거래 시간 ──
/// 미국 동부 시각 (zoneinfo America/New_York - 2007년 뒤 규칙) → (요일 월=0, 시, 분)
fn ny(ts: i64) -> (i64, i64, i64) {
    let off = if us_dst(ts) { -4 } else { -5 };
    let t = ts + off * 3600;
    let days = t.div_euclid(86400);
    let r = t.rem_euclid(86400);
    ((days + 3).rem_euclid(7), r / 3600, r % 3600 / 60)        // 1970-01-01 = 목요일(3)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn year_of(ts: i64) -> i64 {
    let z = ts.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + if m <= 2 { 1 } else { 0 }
}

/// n 번째 일요일 (그 달) 의 날 수
fn nth_sunday(y: i64, m: i64, n: i64) -> i64 {
    let first = days_from_civil(y, m, 1);
    let wd = (first + 3).rem_euclid(7);           // 월=0
    first + (6 - wd).rem_euclid(7) + 7 * (n - 1)
}

pub fn us_dst_pub(ts: i64) -> bool {
    us_dst(ts)
}

fn us_dst(ts: i64) -> bool {
    let y = year_of(ts - 5 * 3600);
    let start = nth_sunday(y, 3, 2) * 86400 + 7 * 3600;      // 동부 02:00 (EST) = 07:00 UTC
    let end = nth_sunday(y, 11, 1) * 86400 + 6 * 3600;       // 동부 02:00 (EDT) = 06:00 UTC
    ts >= start && ts < end
}

fn hfrac(h: i64, m: i64) -> f64 {
    h as f64 + m as f64 / 60.0
}

fn close_kind(end: i64, start_next: Option<i64>) -> &'static str {
    let (wd, h, m) = ny(end);
    let gap = start_next.map(|s| s - end).unwrap_or(1_000_000_000);
    let hh = hfrac(h, m);
    if gap <= 90 * 60 && 16.0 <= hh && hh <= 18.1 {
        return "daily";
    }
    if wd == 4 && hh >= 15.9 && gap <= 3 * 86400 {
        return "weekend";
    }
    if wd == 4 && gap > 36 * 3600 && hh >= 15.9 {
        return "weekend";
    }
    "unusual"
}

fn closes(w: &[(i64, i64)], now: f64, ahead: f64) -> Vec<Value> {
    let mut out = vec![];
    let Some(last) = w.last() else { return out };
    for (i, (_a, b)) in w.iter().enumerate() {
        let bf = *b as f64;
        if bf < now || bf > now + ahead {
            continue;
        }
        let nxt = w.get(i + 1).map(|x| x.0);
        if *b >= last.1 && nxt.is_none() && ny(*b).0 != 4 {
            continue;
        }
        out.push(json!({"end": b, "reopen": nxt, "kind": close_kind(*b, nxt)}));
    }
    out
}

pub fn market_sessions(data: &Path, account_number: &str) -> Option<Value> {
    let d = match load_json(&data.join("market_sessions.json")).ok()? {
        Some(v) => v,
        None => json!({}),
    };
    let d = d.as_object()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    let mut out = Map::new();
    for (key, s) in d {
        let (an, sym) = key.split_once('|')?;
        if an != account_number {
            continue;
        }
        let s = s.as_object()?;
        let mut w = vec![];
        for x in s.get("w")?.as_array()? {
            let a = x.as_array()?;
            if a.len() != 2 {
                return None;
            }
            w.push((a[0].as_i64()?, a[1].as_i64()?));
        }
        let at = s.get("at")?;
        if !at.is_number() {
            return None;
        }
        out.insert(sym.to_string(), json!({"updated": at, "closes": closes(&w, now, 3.0 * 86400.0)}));
    }
    Some(json!({"account_number": account_number, "symbols": out}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dst() {
        // 2026-03-08 07:00 UTC 부터 여름 시각 · 2026-11-01 06:00 UTC 까지
        assert!(!us_dst(1772953199));
        assert!(us_dst(1772953200));
        assert!(us_dst(1793512799));
        assert!(!us_dst(1793512800));
    }
}
