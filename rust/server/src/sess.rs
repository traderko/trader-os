//! 🕐 장 시작 시각 · KTR (services/grid.py · services/market_time.py 와 같음) - 초 단위 유닉스 시각
//!   아시아 브로커 01:00 · 미장 브로커 16:30 (브로커 = 뉴욕 + 7시간) · 유로장은 런던 08:00

use serde_json::{json, Value};

pub const SESSIONS: [(&str, &str, i64, i64); 3] = [("asia", "아시아장", 1, 0), ("euro", "유로장", 10, 0), ("us", "미장", 16, 30)];
pub const TIMEFRAMES: [(&str, &str, i64); 5] = [("2m", "M2", 2), ("5m", "M5", 5), ("10m", "M10", 10), ("1h", "H1", 60), ("2h", "H2", 120)];

pub fn tf_min(tf: &str) -> i64 {
    TIMEFRAMES.iter().find(|x| x.0 == tf).map(|x| x.2).unwrap_or(2)
}

pub fn tf_code(tf: &str) -> &'static str {
    TIMEFRAMES.iter().find(|x| x.0 == tf).map(|x| x.1).unwrap_or("M2")
}

pub fn session_name(sid: &str) -> &'static str {
    SESSIONS.iter().find(|x| x.0 == sid).map(|x| x.1).unwrap_or("")
}

fn boff(utc_s: i64) -> i64 {
    crate::lock::broker_off(utc_s * 1_000_000) / 1_000_000
}

fn bst(day: i64) -> bool {
    let (y, _, _) = crate::lock::civil_from_days(day);
    crate::lock::last_sunday(y, 3) <= day && day < crate::lock::last_sunday(y, 10)
}

/// 런던 날짜의 08:00 (유닉스 초)
fn euro_open_on(day: i64) -> i64 {
    day * 86400 + if bst(day) { 7 * 3600 } else { 8 * 3600 }
}

/// now 이전 가장 최근의 그 장 시작
pub fn session_open(sid: &str, now: f64) -> Option<i64> {
    let nf = now.floor() as i64;
    if sid == "euro" {
        // 런던 날짜 - 영국 서머타임은 3월 · 10월 마지막 일요일 01:00 UTC 에 바뀜
        let (y, _, _) = crate::lock::civil_from_days(nf.div_euclid(86400));
        let on = crate::lock::last_sunday(y, 3) * 86400 + 3600 <= nf && nf < crate::lock::last_sunday(y, 10) * 86400 + 3600;
        let ld = (nf + if on { 3600 } else { 0 }).div_euclid(86400);
        for i in 0..9 {
            let day = ld - i;
            if crate::lock::weekday(day) >= 5 {
                continue;
            }
            let t = euro_open_on(day);
            if (t as f64) <= now {
                return Some(t);
            }
        }
        return None;
    }
    let (_, _, hh, mm) = SESSIONS.iter().find(|x| x.0 == sid)?;
    let b = now + boff(nf) as f64;               // 브로커 벽시계 (초)
    let bd = (b.floor() as i64).div_euclid(86400);
    for i in 0..8 {
        let day = bd - i;
        if crate::lock::weekday(day) >= 5 {
            continue;
        }
        let t = day * 86400 + hh * 3600 + mm * 60;
        if (t as f64) <= b {
            return Some(t - boff(t));   // 벽시계 → 진짜 시각 (평일이라 서머타임 바뀌는 때와 안 겹침)
        }
    }
    None
}

/// 가장 최근에 시작한 장 (같으면 앞의 것)
pub fn current_session(now: f64) -> Option<&'static str> {
    let mut best: Option<(&str, i64)> = None;
    for (sid, _, _, _) in SESSIONS {
        let t = session_open(sid, now)?;
        if best.map(|b| t > b.1).unwrap_or(true) {
            best = Some((sid, t));
        }
    }
    best.map(|b| b.0)
}

#[derive(Clone, Debug)]
pub struct Candle {
    pub t: i64,
    pub h: f64,
    pub l: f64,
    pub c: Option<f64>,
    pub o: Option<f64>,
}

impl Candle {
    pub fn json(&self) -> Value {
        json!({"t": self.t, "h": self.h, "l": self.l, "c": self.c, "o": self.o})
    }
}

pub fn iso_utc(t: f64) -> String {
    let s = t.floor() as i64;
    let us = ((t - t.floor()) * 1e6).round() as i64;
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let base = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60);
    if us > 0 && us < 1_000_000 { format!("{base}.{us:06}+00:00") } else { format!("{base}+00:00") }
}

/// 워커 /rates → 봉 (시간순) - 못 받으면 Err (Python GridError)
pub async fn candles(http: &reqwest::Client, aid: i64, group: &str, tf: &str, start: f64, end: f64) -> Result<Vec<Candle>, String> {
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = http.get(url).query(&[("symbol", group), ("timeframe", tf_code(tf)), ("from_ts", &iso_utc(start)), ("to_ts", &iso_utc(end))])
        .send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("워커 {}", r.status()));
    }
    let rows: Vec<Value> = r.json().await.map_err(|e| e.to_string())?;
    let f = |v: &Value| match v { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse().ok(), Value::Bool(b) => Some(*b as i64 as f64), _ => None };
    let mut out = vec![];
    for x in rows {
        let t = f(&x["time"]).ok_or("time")?.trunc() as i64;
        let h = f(&x["high"]).ok_or("high")?;
        let l = f(&x["low"]).ok_or("low")?;
        let c = match &x["close"] { Value::Null => 0.0, v => f(v).ok_or("close")? };
        let o = match &x["open"] { Value::Null => 0.0, v => f(v).ok_or("open")? };
        out.push(Candle { t, h, l, c: (c != 0.0).then_some(c), o: (o != 0.0).then_some(o) });
    }
    out.sort_by_key(|c| c.t);
    Ok(out)
}

/// grid._window
pub fn window(opened: i64, tf: &str, now: f64) -> (f64, f64) {
    let span = (tf_min(tf) * 60) as f64;
    (opened as f64 - 3.0 * 86400.0 - span * 3.0, now.min(opened as f64 + span * 3.0))
}

/// grid._ktr_from → KTR (못 구하면 None)
pub fn ktr_from(cs: &[Candle], sid: &str, opened: i64, tf: &str) -> Option<f64> {
    let mins = tf_min(tf) * 60;
    let idx = (0..cs.len()).rev().find(|&i| cs[i].t <= opened && opened < cs[i].t + mins).or_else(|| cs.iter().position(|c| c.t >= opened))?;
    let mut used = vec![&cs[idx]];
    if sid == "asia" {
        if idx == 0 {
            return None;
        }
        used.insert(0, &cs[idx - 1]);
    }
    let hi = used.iter().map(|c| c.h).fold(f64::MIN, f64::max);
    let lo = used.iter().map(|c| c.l).fold(f64::MAX, f64::min);
    Some(hi - lo)
}
