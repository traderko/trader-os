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

/// 🌐 OANDA 시세 (services/grid.py _candles_oanda_sync) - 글은 Python GridError 와 같게
async fn candles_oanda(st: &Value, http: &reqwest::Client, group: &str, tf: &str, start: f64, end: f64) -> Result<Vec<Candle>, String> {
    let inst = match group { "gold" => "XAU_USD", "nasdaq" => "NAS100_USD", "oil" => "WTICO_USD", "btc" => "BTC_USD", _ => return Err(format!("OANDA 종목 이름을 모릅니다: {group}")) };
    let cfg = st.get("oanda").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    let token = match cfg.get("token") { Some(Value::String(t)) => t.trim().to_string(), _ => String::new() };
    if token.is_empty() {
        return Err("OANDA API 토큰이 없습니다. 관리 화면 → 텔레그램 탭 아래 'OANDA'에서 넣으세요.".into());
    }
    let base = match cfg.get("env").and_then(|v| v.as_str()) { Some("live") => "https://api-fxtrade.oanda.com/v3", _ => "https://api-fxpractice.oanda.com/v3" };
    let base = std::env::var("TRADEROS_OANDA_API").unwrap_or_else(|_| base.to_string());   // 시험용으로만 바꿈
    let z = |t: f64| { let x = iso_utc(t.floor()); format!("{}Z", &x[..19]) };
    let r = http.get(format!("{base}/instruments/{inst}/candles")).bearer_auth(&token).timeout(std::time::Duration::from_secs(10))
        .query(&[("granularity", tf_code(tf).to_string()), ("price", "M".into()), ("from", z(start)), ("to", z(end))]).send().await
        .map_err(|e| format!("OANDA 연결 실패: {}", e.without_url().to_string().replace(&token, "***")))?;
    let code = r.status().as_u16();
    if code == 401 {
        return Err("OANDA 토큰이 맞지 않습니다 (연습/실계좌 환경도 확인하세요).".into());
    }
    let text = r.text().await.unwrap_or_default();
    if code != 200 {
        return Err(format!("OANDA 응답 {code}: {}", text.chars().take(200).collect::<String>()));
    }
    let v: Value = serde_json::from_str(&text).map_err(|_| "OANDA 답을 읽지 못했습니다".to_string())?;
    let f = |x: &Value| -> Option<f64> { match x { Value::String(s) => s.trim().parse().ok(), Value::Number(n) => n.as_f64(), _ => None } };
    let mut out = vec![];
    for c in v.get("candles").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
        let ts = c["time"].as_str().unwrap_or("");
        let head = ts.split('.').next().unwrap_or("").replace('Z', "");
        // parse_kst 는 한국 시각으로 읽음 → UTC 글이라 9시간을 되돌림
        let t = (crate::lock::parse_kst(&head).ok_or("OANDA 시각을 읽지 못했습니다")? + 9 * 3_600_000_000).div_euclid(1_000_000);
        let m = &c["mid"];
        let (Some(h), Some(l), Some(cl), Some(o)) = (f(&m["h"]), f(&m["l"]), f(&m["c"]), f(&m["o"])) else { return Err("OANDA 봉을 읽지 못했습니다".into()) };
        out.push(Candle { t, h, l, c: Some(cl), o: Some(o) });
    }
    out.sort_by_key(|c| c.t);
    Ok(out)
}

/// grid._candles - 시세 고르기 (mt5 · oanda) · 글은 GridError 와 같게
pub async fn candles_src(st: &Value, http: &reqwest::Client, aid: i64, group: &str, src: &str, tf: &str, start: f64, end: f64) -> Result<Vec<Candle>, String> {
    if src == "oanda" {
        return candles_oanda(st, http, group, tf, start, end).await;
    }
    candles(http, aid, group, tf, start, end).await.map_err(|e| format!("MT5 봉을 받지 못했습니다: {e}"))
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

fn kst_iso(t: i64) -> String {
    let x = t + 9 * 3600;
    let (y, m, d) = crate::lock::civil_from_days(x.div_euclid(86400));
    let r = x.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+09:00", r / 3600, r % 3600 / 60, r % 60)
}

/// 웹 GET /accounts/{번호}/grid/ktr (grid.compute_ktr · mt5 만) - Err((상태, 글)) · 409 = Python 이
pub async fn ktr_web(st: &Value, http: &reqwest::Client, aid: i64, symbol: &str, src: &str, tf: &str, session: &str, now: f64) -> Result<Value, (u16, String)> {
    if !["2m", "5m", "10m", "1h", "2h"].contains(&tf) {
        return Err((400, "시간봉은 2m, 5m, 10m, 1h, 2h 중 하나입니다.".into()));
    }
    let sid = match SESSIONS.iter().find(|x| x.0 == session && session != "auto") {
        Some(x) => x.0,
        None => current_session(now).ok_or((409, String::new()))?,
    };
    let opened = session_open(sid, now).ok_or((409, String::new()))?;
    let (s, e) = window(opened, tf, now);
    let cs = match candles_src(st, http, aid, symbol, src, tf, s, e).await {
        Ok(c) => c,
        Err(m) if src == "oanda" || crate::nopy() => return Err((400, m)),
        Err(_) => return Err((409, String::new())),
    };
    let mins = tf_min(tf) * 60;
    let idx = (0..cs.len()).rev().find(|&i| cs[i].t <= opened && opened < cs[i].t + mins).or_else(|| cs.iter().position(|c| c.t >= opened));
    let Some(idx) = idx else {
        let o = opened + 9 * 3600;
        let (_, mo, d) = crate::lock::civil_from_days(o.div_euclid(86400));
        let r = o.rem_euclid(86400);
        return Err((400, format!("{} 시작({mo:02}/{d:02} {:02}:{:02}) 봉을 아직 찾지 못했습니다.", session_name(sid), r / 3600, r % 3600 / 60)));
    };
    let mut used = vec![&cs[idx]];
    if sid == "asia" {
        if idx == 0 {
            return Err((400, "아시아장 직전 봉을 찾지 못했습니다.".into()));
        }
        used.insert(0, &cs[idx - 1]);
    }
    let hi = used.iter().map(|c| c.h).fold(f64::NEG_INFINITY, |a, b| if b > a { b } else { a });
    let lo = used.iter().map(|c| c.l).fold(f64::INFINITY, |a, b| if b < a { b } else { a });
    Ok(json!({"ktr": hi - lo, "session": sid, "session_name": session_name(sid), "open": kst_iso(opened), "tf": tf, "source": src,
              "high": hi, "low": lo, "candles": used.iter().map(|c| json!({"time": kst_iso(c.t), "high": c.h, "low": c.l})).collect::<Vec<_>>()}))
}

fn sql_us(us: i64) -> String {
    const U: i64 = 1_000_000;
    let (y, m, d) = crate::lock::civil_from_days(us.div_euclid(86400 * U));
    let r = us.rem_euclid(86400 * U);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:06}", r / (3600 * U), r / (60 * U) % 60, r / U % 60, r % U)
}

struct Slot {
    ts: i64,
    names: Vec<String>,
    name: String,
    pending: bool,
}

/// grid.key_event_slots - 못 읽으면 빈 목록 (Python 도 실패하면 [])
fn key_event_slots(data: &std::path::Path, st: &Value, now: f64) -> Vec<Slot> {
    let words: Vec<String> = match st.get("events").and_then(|e| if crate::pyfmt::truthy(Some(e)) { Some(e) } else { None }) {
        None => vec![],
        Some(Value::Object(e)) => match e.get("highlight") {
            Some(v) if crate::pyfmt::truthy(Some(v)) => match v.as_array() {
                Some(a) => match a.iter().map(|w| w.as_str().map(String::from)).collect::<Option<Vec<_>>>() { Some(ws) => ws.into_iter().filter(|w| !w.trim().is_empty()).collect(), None => return vec![] },
                None => return vec![],
            },
            _ => vec![],
        },
        Some(_) => return vec![],
    };
    let now_us = (now * 1e6).round() as i64;
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT economic_events.event_name, economic_events.event_time \nFROM economic_events \nWHERE economic_events.event_time >= ? AND economic_events.event_time <= ? ORDER BY economic_events.event_time") else { return vec![] };
    let rows: Vec<(Option<String>, String)> = match q.query_map(rusqlite::params![sql_us(now_us - 86400 * 1_000_000), sql_us(now_us + 86400 * 1_000_000)], |r| Ok((r.get(0)?, r.get(1)?))) {
        Ok(r) => r.filter_map(|x| x.ok()).collect(),
        Err(_) => return vec![],
    };
    let mut slots: Vec<Slot> = vec![];
    for (name, t) in rows {
        let name = name.unwrap_or_default().replace("[FF] ", "").trim_matches(crate::tgset::py_space).to_string();
        let low = name.to_lowercase();
        if !words.iter().any(|w| low.contains(&w.to_lowercase())) {
            continue;
        }
        let Some(k) = crate::lock::parse_kst(&t) else { return vec![] };
        let ts = (k + 9 * 3600 * 1_000_000).div_euclid(1_000_000).div_euclid(60) * 60;
        match slots.iter_mut().find(|s| s.ts == ts) {
            Some(s) => {
                if !s.names.contains(&name) {
                    s.names.push(name);
                }
            }
            None => slots.push(Slot { ts, names: vec![name], name: String::new(), pending: false }),
        }
    }
    for s in slots.iter_mut() {
        let first = s.names[0].to_lowercase();
        let hit = words.iter().find(|w| first.contains(&w.to_lowercase())).cloned().unwrap_or_else(|| s.names[0].clone());
        s.name = if s.names.len() > 1 { format!("{hit} 외 {}", s.names.len() - 1) } else { hit };
        s.pending = s.ts as f64 > now;
    }
    slots.sort_by_key(|s| s.ts);
    let past: Vec<Slot> = { let p: Vec<&Slot> = slots.iter().filter(|s| !s.pending).collect(); p[p.len().saturating_sub(2)..].iter().map(|s| Slot { ts: s.ts, names: s.names.clone(), name: s.name.clone(), pending: false }).collect() };
    let ahead = slots.iter().find(|s| s.pending).map(|s| Slot { ts: s.ts, names: s.names.clone(), name: s.name.clone(), pending: true });
    past.into_iter().chain(ahead).collect()
}

fn hm_md(t: i64) -> String {
    let o = t + 9 * 3600;
    let (_, mo, d) = crate::lock::civil_from_days(o.div_euclid(86400));
    let r = o.rem_euclid(86400);
    format!("{mo:02}/{d:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
}

/// 웹 GET /accounts/{번호}/grid/ktr-table (grid.ktr_table · mt5 만) - 봉을 못 받으면 None → Python
pub async fn ktr_table_web(data: &std::path::Path, http: &reqwest::Client, st: &Value, aid: i64, group: &str, now: f64) -> Option<Value> {
    ktr_table_src(data, http, st, aid, group, "mt5", now).await
}

/// grid.ktr_table (mt5 · oanda) - 시간봉마다 봉을 못 받으면 errors 에 (토큰 문제면 그만) · mt5 는 Python 이 있으면 None → Python
pub async fn ktr_table_src(data: &std::path::Path, http: &reqwest::Client, st: &Value, aid: i64, group: &str, src: &str, now: f64) -> Option<Value> {
    const TFS: [&str; 5] = ["2m", "5m", "10m", "1h", "2h"];
    let opens: Vec<(&str, i64)> = SESSIONS.iter().map(|x| Some((x.0, session_open(x.0, now)?))).collect::<Option<_>>()?;
    let events = key_event_slots(data, st, now);
    let mut cells = serde_json::Map::new();
    for (sid, _) in &opens {
        cells.insert(sid.to_string(), json!({}));
    }
    for ev in &events {
        cells.insert(format!("ev{}", ev.ts), json!({}));
    }
    let ev_times: Vec<i64> = events.iter().filter(|e| !e.pending).map(|e| e.ts).collect();
    let all: Vec<i64> = opens.iter().map(|x| x.1).chain(ev_times.iter().copied()).collect();
    let (mn, mx) = (*all.iter().min()?, *all.iter().max()?);
    let omax = opens.iter().map(|x| x.1).max()?;
    let mut errors = serde_json::Map::new();
    for tf in TFS {
        let mins = tf_min(tf) * 60;
        let span = mins as f64;
        let (s, e) = (mn as f64 - 3.0 * 86400.0 - span * 3.0, now.min(mx as f64 + span * 3.0));
        let cs = match candles_src(st, http, aid, group, src, tf, s, e).await {
            Ok(c) => c,
            Err(_) if src == "mt5" && !crate::nopy() => return None,
            Err(m) => {
                let stop = m.contains("토큰") || m.contains("OANDA 연결");
                errors.insert(tf.to_string(), json!(m));
                if stop { break; }
                continue;
            }
        };
        for (sid, opened) in &opens {
            let idx = (0..cs.len()).rev().find(|&i| cs[i].t <= *opened && *opened < cs[i].t + mins).or_else(|| cs.iter().position(|c| c.t >= *opened));
            let cell = match idx {
                None => json!({"error": format!("{} 시작({}) 봉을 아직 찾지 못했습니다.", session_name(sid), hm_md(*opened))}),
                Some(0) if *sid == "asia" => json!({"error": "아시아장 직전 봉을 찾지 못했습니다."}),
                Some(i) => {
                    let used: Vec<&Candle> = if *sid == "asia" { vec![&cs[i - 1], &cs[i]] } else { vec![&cs[i]] };
                    let hi = used.iter().map(|c| c.h).fold(f64::NEG_INFINITY, |a, b| if b > a { b } else { a });
                    let lo = used.iter().map(|c| c.l).fold(f64::INFINITY, |a, b| if b < a { b } else { a });
                    json!({"ktr": hi - lo, "high": hi, "low": lo})
                }
            };
            cells[*sid][tf] = cell;
        }
        // 하루 ATR (grid._atr_from)
        let nb = 14.max(1440 / tf_min(tf)) as usize;
        let done: Vec<&Candle> = cs.iter().filter(|c| ((c.t + mins) as f64) <= omax as f64).collect();
        let use_ = &done[done.len().saturating_sub(nb + 1)..];
        if use_.len() >= 15 {
            let trs: Vec<f64> = use_.windows(2).map(|w| match w[0].c { None => w[1].h - w[1].l, Some(pc) => w[1].h.max(pc) - w[1].l.min(pc) }).collect();
            let a = crate::live::fsum(trs.iter().copied()) / trs.len() as f64;
            if !cells.contains_key("atr") {
                cells.insert("atr".into(), json!({}));
            }
            cells["atr"][tf] = json!({"ktr": a, "bars": trs.len()});
        }
        for ev in events.iter().filter(|e| !e.pending) {
            let c = cs.iter().find(|c| c.t <= ev.ts && ev.ts < c.t + mins);
            cells[&format!("ev{}", ev.ts)][tf] = match c {
                None => json!({"error": "발표 봉을 아직 찾지 못했습니다."}),
                Some(c) => json!({"ktr": c.h - c.l, "high": c.h, "low": c.l, "live": now < (c.t + mins) as f64}),
            };
        }
    }
    Some(json!({"symbol": group, "source": src, "current": current_session(now)?,
                "sessions": opens.iter().map(|(sid, o)| json!({"id": sid, "name": session_name(sid), "open": kst_iso(*o)})).collect::<Vec<_>>(),
                "events": events.iter().map(|e| json!({"id": format!("ev{}", e.ts), "name": e.name, "names": e.names, "time": kst_iso(e.ts), "pending": e.pending})).collect::<Vec<_>>(),
                "tfs": TFS, "cells": cells, "errors": errors, "atr_bars": {"2m": 720, "5m": 288, "10m": 144, "1h": 24, "2h": 14}}))
}
