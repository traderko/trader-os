//! 📅 휴장 · 조기 종료 · 시세 멈춤 · MT5 끊김 알림 (services/market_watch.py loop 의 _check_account 와 같은 일)
//!   20초마다 계좌마다: MT5 응답 (끊김 · 다시 연결) · 거래 시간(EA)과 CME 휴일 시간표 · 지난번 실제 시각 · 브로커 공지로 미리 알림 ·
//!   미국 휴일 날짜 알림 · 보유 종목 시세 멈춤 · 재개
//!   읽는 파일: data/market_sessions.json (EA 가 Python 으로 보냄) · data/broker_hours.json (Python 이 6시간마다 받아 둠)
//!   쓰는 파일: data/market_learned.json (휴일 실제 멈춤 시각) · data/rust_market.off 가 있으면 안 함

use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const POLL_SEC: u64 = 20;
const DOWN_SEC: f64 = 120.0;
const STALE_SEC: f64 = 300.0;

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

// ══ 날짜 · 시간대 ══
fn us_dst(ts: i64) -> bool {
    crate::views::us_dst_pub(ts)
}

/// 뉴욕 벽시계 (초) - ts 는 진짜 시각
fn ny_wall(ts: f64) -> f64 {
    let t = ts.floor() as i64;
    ts + if us_dst(t) { -4.0 * 3600.0 } else { -5.0 * 3600.0 }
}

/// (날짜 일 수, 요일 월=0, 시+분/60, 시, 분)
fn ny(ts: f64) -> (i64, i64, f64, i64, i64) {
    let w = ny_wall(ts);
    let wi = w.floor() as i64;
    let day = wi.div_euclid(86400);
    let r = wi.rem_euclid(86400);
    let (h, m) = (r / 3600, r % 3600 / 60);
    (day, crate::lock::weekday(day), h as f64 + m as f64 / 60.0, h, m)
}

fn ny_local(wall: i64) -> i64 {
    if us_dst(wall + 4 * 3600) { wall + 4 * 3600 } else { wall + 5 * 3600 }
}

fn ct_local(wall: i64) -> i64 {
    if us_dst(wall + 5 * 3600 - 3600) { wall + 5 * 3600 } else { wall + 6 * 3600 }
}

fn ct(d: i64, h: i64, m: i64) -> i64 {
    ct_local(d * 86400 + h * 3600 + m * 60)
}

fn ymd(d: i64) -> (i64, i64, i64) {
    crate::lock::civil_from_days(d)
}

fn day_of(y: i64, m: i64, d: i64) -> i64 {
    crate::lock::days_from_civil(y, m, d)
}

fn iso(d: i64) -> String {
    let (y, m, dd) = ymd(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

fn hm(ts: f64) -> String {
    let s = ts.floor() as i64 + 9 * 3600;
    let (_, m, d) = ymd(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{m:02}/{d:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
}

// ══ 미국 휴일 ══
fn nth(y: i64, m: i64, wd: i64, n: i64) -> i64 {
    let d = day_of(y, m, 1);
    let d = d + (wd - crate::lock::weekday(d)).rem_euclid(7);
    d + 7 * (n - 1)
}

fn last(y: i64, m: i64, wd: i64) -> i64 {
    let d = if m < 12 { day_of(y, m + 1, 1) - 1 } else { day_of(y, 12, 31) };
    d - (crate::lock::weekday(d) - wd).rem_euclid(7)
}

fn observed(d: i64) -> i64 {
    match crate::lock::weekday(d) { 5 => d - 1, 6 => d + 1, _ => d }
}

fn easter(y: i64) -> i64 {
    let (a, b, c) = (y % 19, y / 100, y % 100);
    let (d, e) = (b / 4, b % 4);
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let (i, k) = (c / 4, c % 4);
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    day_of(y, (h + l - 7 * m + 114) / 31, (h + l - 7 * m + 114) % 31 + 1)
}

fn us_holidays(y: i64) -> Vec<(i64, &'static str)> {
    let mut hd: Vec<(i64, &'static str)> = vec![];
    let put = |hd: &mut Vec<(i64, &'static str)>, d: i64, n: &'static str| {
        if let Some(x) = hd.iter_mut().find(|x| x.0 == d) { x.1 = n } else { hd.push((d, n)) }
    };
    put(&mut hd, observed(day_of(y, 1, 1)), "새해");
    put(&mut hd, nth(y, 1, 0, 3), "마틴 루터 킹 데이");
    put(&mut hd, nth(y, 2, 0, 3), "대통령의 날");
    put(&mut hd, easter(y) - 2, "성금요일");
    put(&mut hd, last(y, 5, 0), "메모리얼 데이");
    put(&mut hd, observed(day_of(y, 6, 19)), "준틴스");
    put(&mut hd, observed(day_of(y, 7, 4)), "독립기념일");
    put(&mut hd, nth(y, 9, 0, 1), "노동절");
    put(&mut hd, nth(y, 11, 3, 4), "추수감사절");
    put(&mut hd, observed(day_of(y, 12, 25)), "크리스마스");
    let tg = nth(y, 11, 3, 4);
    put(&mut hd, tg + 1, "추수감사절 다음 날 (조기 종료)");
    let xe = day_of(y, 12, 24);
    if crate::lock::weekday(xe) < 5 && !hd.iter().any(|x| x.0 == xe) {
        hd.push((xe, "크리스마스 이브 (조기 종료)"));
    }
    hd
}

/// us_holidays(d.year).get(d)
fn hol(d: i64) -> Option<&'static str> {
    let (y, _, _) = ymd(d);
    us_holidays(y).into_iter().find(|x| x.0 == d).map(|x| x.1)
}

// ══ CME 휴일 시간표 ══
fn asset_class(symbol: &str) -> Option<&'static str> {
    let s = symbol.to_uppercase();
    if ["BRENT", "UKO", "XBR", "BTC", "ETH"].iter().any(|w| s.contains(w)) {
        return None;
    }
    let classes: [(&str, &[&str]); 3] = [
        ("index", &["NAS", "US100", "USTEC", "NDX", "NQ", "US500", "SPX", "SP500", "ES", "US30", "DJ", "WS30", "US2000", "RUSSELL"]),
        ("metal", &["XAU", "XAG", "GOLD", "SILVER", "XPT", "XPD"]),
        ("energy", &["USO", "WTI", "XTI", "CRUDE", "CL", "NGAS", "XNG", "NATGAS"]),
    ];
    for (cls, words) in classes {
        if words.iter().any(|w| w.len() >= 3 && (s.starts_with(w) || s.contains(w))) || words.iter().any(|w| w.len() < 3 && s.starts_with(w)) {
            return Some(cls);
        }
    }
    None
}

fn reopen_after(d: i64) -> i64 {
    if crate::lock::weekday(d) == 4 { ct(d + 2, 17, 0) } else { ct(d, 17, 0) }
}

const MONDAY_HOL: [&str; 4] = ["마틴 루터 킹 데이", "대통령의 날", "메모리얼 데이", "노동절"];

#[derive(Clone, Debug)]
struct Close {
    end: i64,
    reopen: Option<i64>,
    name: Option<String>,
    source: &'static str,
    kind: &'static str,
}

fn cme_schedule(d: i64, cls: &str) -> Option<(i64, i64, &'static str)> {
    let name = hol(d)?;
    if !["index", "metal", "energy"].contains(&cls) {
        return None;
    }
    let idx = cls == "index";
    if MONDAY_HOL.contains(&name) || name == "추수감사절" {
        return Some((if idx { ct(d, 12, 0) } else { ct(d, 13, 30) }, ct(d, 17, 0), name));
    }
    if name.starts_with("추수감사절 다음 날") {
        return Some((if idx { ct(d, 12, 15) } else { ct(d, 13, 45) }, reopen_after(d), name));
    }
    if name.starts_with("크리스마스 이브") {
        let (y, _, _) = ymd(d);
        let xmas = observed(day_of(y, 12, 25));
        return Some((if idx { ct(d, 12, 15) } else { ct(d, 12, 45) }, reopen_after(xmas), name));
    }
    if name == "크리스마스" || name == "새해" {
        let prev = d - if crate::lock::weekday(d) == 0 { 3 } else { 1 };
        if name == "크리스마스" && hol(prev).map(|n| n.starts_with("크리스마스 이브")).unwrap_or(false) {
            return None;
        }
        return Some((ct(prev, 16, 0), reopen_after(d), name));
    }
    None
}

// ══ 파일 ══
struct Files {
    sessions: Map<String, Value>,
    sessions_mt: Option<std::time::SystemTime>,
    learned: Option<Map<String, Value>>,
    hours: Map<String, Value>,
    hours_mt: Option<std::time::SystemTime>,
}

static FILES: Mutex<Option<Files>> = Mutex::new(None);

fn read_obj(p: &Path) -> Map<String, Value> {
    match std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn refresh_files(data: &Path) {
    let mut g = FILES.lock().unwrap();
    let f = g.get_or_insert_with(|| Files { sessions: Map::new(), sessions_mt: None, learned: None, hours: Map::new(), hours_mt: None });
    let sp = data.join("market_sessions.json");
    let m = mtime(&sp);
    if m != f.sessions_mt || m.is_none() {
        f.sessions = read_obj(&sp);
        f.sessions_mt = m;
    }
    let hp = data.join("broker_hours.json");
    let m = mtime(&hp);
    if m != f.hours_mt || m.is_none() {
        f.hours = read_obj(&hp);
        f.hours_mt = m;
    }
    if f.learned.is_none() {
        f.learned = Some(read_obj(&data.join("market_learned.json")));
    }
}

fn sessions_all() -> Vec<(String, Value)> {
    FILES.lock().unwrap().as_ref().map(|f| f.sessions.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
}

fn win_of(v: &Value) -> Vec<(i64, i64)> {
    v["w"].as_array().map(|a| a.iter().filter_map(|x| Some((x[0].as_f64()? as i64, x[1].as_f64()? as i64))).collect()).unwrap_or_default()
}

fn sessions_for(an: &str, sym: &str, wall: f64) -> Option<Vec<(i64, i64)>> {
    let g = FILES.lock().unwrap();
    let s = g.as_ref()?.sessions.get(&format!("{an}|{sym}"))?.clone();
    if wall - s["at"].as_f64().unwrap_or(0.0) > 36.0 * 3600.0 {
        return None;
    }
    Some(win_of(&s))
}

fn learned_get(k: &str) -> Option<Value> {
    FILES.lock().unwrap().as_ref()?.learned.as_ref()?.get(k).cloned()
}

// ══ 종료 종류 ══
fn close_kind(end: i64, start_next: Option<i64>) -> &'static str {
    let (_, wd, hh, _, _) = ny(end as f64);
    let gap = start_next.map(|s| s - end).unwrap_or(1_000_000_000);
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

fn closes(w: &[(i64, i64)], now: f64, ahead: f64) -> Vec<Close> {
    let mut out = vec![];
    let Some(&(_, wlast)) = w.last() else { return out };
    for (i, &(_, b)) in w.iter().enumerate() {
        if (b as f64) < now || (b as f64) > now + ahead {
            continue;
        }
        let nxt = w.get(i + 1).map(|x| x.0);
        if b >= wlast && nxt.is_none() && ny(b as f64).1 != 4 {
            continue;
        }
        out.push(Close { end: b, reopen: nxt, name: None, source: "ea", kind: close_kind(b, nxt) });
    }
    out
}

fn in_session(w: &[(i64, i64)], ts: f64) -> Option<bool> {
    if w.is_empty() || ts < (w[0].0 - 3600) as f64 || ts > w[w.len() - 1].1 as f64 {
        return None;
    }
    Some(w.iter().any(|&(a, b)| a as f64 <= ts && ts < b as f64))
}

fn heuristic_open(ts: f64) -> bool {
    let (_, wd, h, _, _) = ny(ts);
    if wd == 5 || (wd == 4 && h >= 16.9) || (wd == 6 && h < 18.2) {
        return false;
    }
    !(16.9 <= h && h < 18.2)
}

fn halt_kind(w: Option<&[(i64, i64)]>, last_tick: f64, now: f64) -> &'static str {
    if let Some(w) = w.filter(|w| !w.is_empty()) {
        for (i, &(_, b)) in w.iter().enumerate() {
            if (b as f64 - last_tick).abs() <= STALE_SEC + 120.0 && b as f64 <= now {
                return close_kind(b, w.get(i + 1).map(|x| x.0));
            }
        }
        match in_session(w, now) {
            Some(false) => return "unusual",
            Some(true) => return "unexpected",
            None => {}
        }
    }
    if heuristic_open(now) {
        return "unexpected";
    }
    let (_, wd, h, _, _) = ny(now);
    if wd == 5 || wd == 6 || (wd == 4 && h >= 16.9) { "weekend" } else { "daily" }
}

// ══ 실제 멈춘 시각 기억 ══
fn py_round(x: f64) -> f64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 { 2.0 * (x / 2.0).round() } else { r }
}

fn learn(data: &Path, an: &str, symbol: &str, halt_ts: i64, reopen_ts: i64) -> Option<&'static str> {
    let d = ny(halt_ts as f64).0;
    let mut name = hol(d);
    let cls = asset_class(symbol);
    if name.is_none() {
        if let Some(cls) = cls {
            for dd in [d + 1, d + 3] {
                if let Some(s) = cme_schedule(dd, cls) {
                    if (s.0 - halt_ts).abs() <= 3 * 3600 {
                        name = Some(s.2);
                        break;
                    }
                }
            }
        }
    }
    let name = name?;
    let h0 = py_round(halt_ts as f64 / 60.0) * 60.0;
    let r0 = py_round(reopen_ts as f64 / 60.0) * 60.0;
    let (day, _, _, h, m) = ny(h0);
    let (y, _, _) = ymd(day);
    let mut g = FILES.lock().unwrap();
    let f = g.as_mut()?;
    let l = f.learned.get_or_insert_with(Map::new);
    l.insert(format!("{an}|{symbol}|{name}"), json!({"halt": format!("{h:02}:{m:02}"), "minutes": crate::zn::floordiv_pub(r0 - h0, 60.0) as i64, "year": y}));
    let tmp = data.join("market_learned.json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(&Value::Object(l.clone())) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, data.join("market_learned.json"));
        }
    }
    Some(name)
}

// ══ 브로커 공지 (services/broker_hours.py closes_for) ══
fn bkey(s: &str) -> String {
    s.to_uppercase().chars().filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).collect()
}

fn parse_status(s: &str) -> Option<(bool, Option<String>)> {
    let low = s.trim().to_lowercase();
    static R1: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static R2: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let r1 = R1.get_or_init(|| regex::Regex::new(r"(?:early\s+closed?|조기\s*마감)\D{0,3}(\d{1,2}):(\d{2})").unwrap());
    let r2 = R2.get_or_init(|| regex::Regex::new(r"(\d{1,2}):(\d{2})\s*조기\s*마감").unwrap());
    if let Some(m) = r1.captures(&low).or_else(|| r2.captures(&low)) {
        let h: i64 = m[1].parse().ok()?;
        return Some((false, Some(format!("{h:02}:{}", &m[2]))));
    }
    if ["closed", "휴장", "닫은", "운영 종료", "휴장일"].contains(&low.as_str()) {
        return Some((true, None));
    }
    None
}

struct BClose {
    end: i64,
    day: String,
    name: String,
    closed: bool,
}

fn closes_for(broker: &str, cls: &str, now: f64, ahead: f64) -> Vec<BClose> {
    let names: &[&str] = match (broker, cls) {
        ("infinox", "gold") => &["GOLD"],
        ("infinox", "nasdaq") => &["NAS100"],
        ("infinox", "oil") => &["USOUSD", "CL-OIL"],
        ("hantec", "gold") => &["XAU/XAG", "XAU / XAG", "GOLD FUTURES"],
        ("hantec", "nasdaq") => &["US100", "INDICES FUTURES"],
        ("hantec", "oil") => &["USOIL", "USOIL FUTURES"],
        _ => &[],
    };
    let want: Vec<String> = names.iter().map(|n| bkey(n)).collect();
    if want.is_empty() {
        return vec![];
    }
    let g = FILES.lock().unwrap();
    let Some(f) = g.as_ref() else { return vec![] };
    let Some(days) = f.hours.get(broker).and_then(|b| b.get("days")).and_then(|d| d.as_object()) else { return vec![] };
    let mut out = vec![];
    for (ds, day) in days {
        let parts: Vec<&str> = ds.split('-').collect();
        if parts.len() != 3 || parts[0].len() != 4 || parts[1].len() != 2 || parts[2].len() != 2 {
            continue;
        }
        let (Ok(y), Ok(m), Ok(dd)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>(), parts[2].parse::<i64>()) else { continue };
        if !(1..=12).contains(&m) || !(1..=31).contains(&dd) {
            continue;
        }
        let d = day_of(y, m, dd);
        let rows = day.get("rows").and_then(|r| r.as_object());
        let st = want.iter().find_map(|k| rows.and_then(|r| r.get(k)).cloned());
        let Some(st) = st else { continue };
        let Some(p) = parse_status(&crate::settings::py_str(&st)) else { continue };
        let end = if p.0 {
            ny_local(d * 86400 - 7 * 3600)
        } else {
            let c = p.1.unwrap();
            let (hh, mm) = c.split_once(':').unwrap();
            let (hh, mm): (i64, i64) = (hh.parse().unwrap_or(0), mm.parse().unwrap_or(0));
            ny_local(d * 86400 + (hh - 7) * 3600 + mm * 60)
        };
        if now <= end as f64 && end as f64 <= now + ahead {
            out.push(BClose { end, day: ds.clone(), name: day.get("name").map(crate::settings::py_str).filter(|s| !s.is_empty() && s != "None").unwrap_or_default(), closed: p.0 });
        }
    }
    out.sort_by_key(|c| c.end);
    out
}

fn broker_closes(st: &Value, broker: &str, symbol: &str, cls: &str, now: f64, ahead: f64) -> Vec<Close> {
    if broker.is_empty() {
        return vec![];
    }
    let Some(g) = crate::syms::group_of(st, symbol) else { return vec![] };
    let mut out = vec![];
    for c in closes_for(broker, &g, now, ahead) {
        let nyd = ny(c.end as f64).0;
        let mut sch = None;
        for dd in [nyd, nyd + 1] {
            if let Some(s) = cme_schedule(dd, cls) {
                if (s.0 - c.end).abs() <= 3 * 3600 {
                    sch = Some(s);
                    break;
                }
            }
        }
        let name = match sch { Some(s) => s.2.to_string(), None => if !c.name.is_empty() { c.name.clone() } else if c.closed { "휴장".into() } else { "조기 마감".into() } };
        out.push(Close { end: c.end, reopen: sch.map(|s| s.1), name: Some(name), source: "broker", kind: "unusual" });
    }
    out
}

fn broker_day_lines(broker: &str, d: i64, now: f64) -> String {
    if broker.is_empty() {
        return String::new();
    }
    let mut out = vec![];
    for (key, label) in [("nasdaq", "나스닥"), ("gold", "골드"), ("oil", "오일")] {
        for c in closes_for(broker, key, now - 6.0 * 3600.0, 3.0 * 86400.0) {
            if c.day == iso(d) {
                out.push(format!("· {label} {} {}", hm(c.end as f64), if c.closed { "휴장" } else { "조기 마감" }));
                break;
            }
        }
    }
    out.join("\n")
}

fn predicted_closes(st: &Value, an: &str, symbol: &str, now: f64, ahead: f64, broker: &str) -> Vec<Close> {
    let Some(cls) = asset_class(symbol) else { return vec![] };
    let mut out = vec![];
    let mut seen: Vec<i64> = vec![];
    for c in broker_closes(st, broker, symbol, cls, now, ahead) {
        seen.push(c.end);
        out.push(c);
    }
    let today = ny(now).0;
    for k in 0..5 {
        let d = today + k;
        let sch = cme_schedule(d, cls);
        let name = hol(d);
        let lr = name.and_then(|n| learned_get(&format!("{an}|{symbol}|{n}")));
        let c = if let Some(lr) = lr {
            let base = match sch { Some(s) => ny(s.0 as f64).0, None => d };
            let hs = crate::settings::py_str(&lr["halt"]);
            let (hh, mm) = hs.split_once(':').map(|(a, b)| (a.trim().parse::<i64>().unwrap_or(0), b.trim().parse::<i64>().unwrap_or(0))).unwrap_or((0, 0));
            let end = ny_local(base * 86400 + hh * 3600 + mm * 60);
            let mins = lr["minutes"].as_i64().unwrap_or(0);
            Some(Close { end, reopen: Some(end + mins * 60), name: name.map(String::from), source: "learned", kind: "unusual" })
        } else {
            sch.map(|s| Close { end: s.0, reopen: Some(s.1), name: Some(s.2.to_string()), source: "cme", kind: "unusual" })
        };
        let Some(c) = c else { continue };
        if seen.iter().any(|x| (c.end - x).abs() <= 3 * 3600) {
            continue;
        }
        if now <= c.end as f64 && c.end as f64 <= now + ahead && !seen.contains(&c.end) {
            seen.push(c.end);
            out.push(c);
        }
    }
    out
}

// ══ 상태 ══
#[derive(Default)]
struct Health {
    ok: Option<f64>,
    down: Option<f64>,
    alerted: bool,
    err: String,
}

#[derive(Clone)]
struct Halt {
    since: i64,
    price: f64,
    kind: &'static str,
}

struct TickSt {
    t: i64,
    mid: f64,
    halt: Option<Halt>,
}

#[derive(Default)]
struct State {
    sent: HashMap<String, f64>,
    health: HashMap<i64, Health>,
    ticks: HashMap<(i64, String), TickSt>,
    recent: HashMap<i64, (f64, HashSet<String>)>,
    broker: HashMap<i64, String>,
}

static ST: Mutex<Option<State>> = Mutex::new(None);

pub fn reset() {
    *ST.lock().unwrap() = None;
    *FILES.lock().unwrap() = None;
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = ST.lock().unwrap();
    f(g.get_or_insert_with(State::default))
}

async fn send(data: &Path, http: &reqwest::Client, py: &str, key: &str, title: &str, body: &str, kind: &str, wall: f64) {
    let dup = with(|s| {
        if s.sent.contains_key(key) {
            return true;
        }
        s.sent.insert(key.to_string(), wall);
        s.sent.retain(|_, v| wall - *v <= 4.0 * 86400.0);
        false
    });
    if dup {
        return;
    }
    let kind = if !kind.is_empty() { kind.to_string() } else if key.starts_with("down|") { "mt5_down".into() } else if key.starts_with("up|") { "mt5_up".into() } else { "market".into() };
    let nc = crate::notify::Ctx { data, http, py };
    if !crate::notify::tg_send(&nc, title, body, &kind).await {
        let _ = http.post(format!("{py}/internal/push")).json(&json!({"title": title, "body": body, "type": kind})).send().await;
    }
    eprintln!("[rs market] {title} | {body}");
}

fn accounts(data: &Path) -> Vec<(i64, String)> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT id, account_number FROM accounts WHERE archived IS 0 ORDER BY id") else { return vec![] };
    q.query_map([], |r| {
        let n: rusqlite::types::Value = r.get(1)?;
        let n = match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, rusqlite::types::Value::Real(f) => crate::backup::py_float(f), _ => "None".into() };
        Ok((r.get::<_, i64>(0)?, n))
    }).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

fn sql_dt(t: f64) -> String {
    let mut s = t.floor() as i64;
    let mut f = py_round((t - t.floor()) * 1e6) as i64;
    if f >= 1_000_000 {
        s += 1;
        f -= 1_000_000;
    }
    let (y, m, d) = ymd(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{f:06}", r / 3600, r % 3600 / 60, r % 60)
}

fn refresh_recent(data: &Path, aid: i64, wall: f64) -> bool {
    if with(|s| s.recent.get(&aid).map(|r| wall - r.0 < 600.0).unwrap_or(false)) {
        return true;
    }
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return false };
    let Ok(mut q) = c.prepare("SELECT DISTINCT trades.symbol FROM trades WHERE trades.account_id = ? AND trades.open_time >= ?") else { return false };
    let Ok(rows) = q.query_map(rusqlite::params![aid, sql_dt(wall - 30.0 * 86400.0)], |r| r.get::<_, Option<String>>(0)) else { return false };
    let syms: HashSet<String> = rows.filter_map(|x| x.ok().flatten()).collect();
    with(|s| s.recent.insert(aid, (wall, syms)));
    true
}

async fn broker_of(http: &reqwest::Client, aid: i64) -> String {
    if let Some(b) = with(|s| s.broker.get(&aid).cloned()) {
        return b;
    }
    let url = format!("http://127.0.0.1:{}/account-info", crate::WORKER_PORT_BASE + aid);
    let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(5), http.get(url).send()).await else { return String::new() };
    if !r.status().is_success() {
        return String::new();
    }
    let Ok(info) = r.json::<Value>().await else { return String::new() };
    let s = |k: &str| match info.get(k) { Some(Value::Null) | None => String::new(), Some(v) if !crate::pyfmt::truthy(Some(v)) => String::new(), Some(v) => crate::settings::py_str(v) };
    let name = format!("{} {}", s("company"), s("server")).to_lowercase();
    let b = if name.contains("infinox") || name.contains("ix capital") { "infinox" } else if name.contains("hantec") { "hantec" } else { "" }.to_string();
    with(|st| st.broker.insert(aid, b.clone()));
    b
}

fn pos_line(ps: &[Value]) -> String {
    let mut by: Vec<(&str, f64)> = vec![];
    let mut pl = 0.0;
    for p in ps {
        let t = match &p["type"] { Value::Number(n) => n.as_f64().unwrap_or(0.0) as i64, Value::Bool(b) => *b as i64, Value::String(s) => s.trim().parse().unwrap_or(0), _ => 0 };
        let side = if t == 0 { "BUY" } else { "SELL" };
        let v = p["volume"].as_f64().unwrap_or(0.0);
        match by.iter_mut().find(|x| x.0 == side) {
            Some(x) => x.1 += v,
            None => by.push((side, v)),
        }
        pl += p["profit"].as_f64().unwrap_or(0.0) + p["swap"].as_f64().unwrap_or(0.0);
    }
    format!("{} · 평가 {}", by.iter().map(|(s, v)| format!("{s} {}랏", crate::pyfmt::g(*v))).collect::<Vec<_>>().join(" · "), crate::live::fc(pl, 2, true))
}

fn err_text(e: &str) -> String {
    e.chars().take(120).collect()
}

#[allow(clippy::too_many_arguments)]
async fn check_account(data: &Path, http: &reqwest::Client, py: &str, st: &Value, aid: i64, an: &str, now: f64, wall: f64) {
    let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + aid);   // /positions 는 종목이 꼭 있어야 해서 (422)
    let res: Result<Vec<Value>, String> = match tokio::time::timeout(std::time::Duration::from_secs(8), http.get(&url).send()).await {
        Err(_) => Err("TimeoutError".into()),
        Ok(Err(e)) => Err(if e.is_connect() { format!("워커(account_id={aid})에 연결할 수 없습니다.") } else { "ReadError".into() }),
        Ok(Ok(r)) => {
            if !r.status().is_success() {
                Err(r.text().await.unwrap_or_default())
            } else {
                match r.json::<Value>().await { Ok(Value::Array(a)) => Ok(a), Ok(Value::Null) => Ok(vec![]), Ok(_) => Err("type".into()), Err(_) => Err("JSONDecodeError".into()) }
            }
        }
    };
    let positions = match res {
        Err(e) => {
            let alert = with(|s| {
                let hl = s.health.entry(aid).or_default();
                if hl.ok.is_none() {
                    return None;
                }
                let down = *hl.down.get_or_insert(now);
                hl.err = err_text(if e.is_empty() { "TimeoutError" } else { &e });
                if !hl.alerted && now - down >= DOWN_SEC {
                    hl.alerted = true;
                    return Some((down, hl.err.clone()));
                }
                None
            });
            if let Some((down, err)) = alert {
                send(data, http, py, &format!("down|{an}|{}", down as i64), &format!("⚠️ 계좌 {an} MT5 응답 없음 ({}분째)", crate::zn::floordiv_pub(now - down, 60.0) as i64),
                     &format!("MT5가 꺼졌거나 다시 켜지는 중이에요. 그동안 텔레그램 명령어 · 체결 · 잠금 알림이 안 될 수 있어요.\n({err})\n다시 연결되면 알려 드릴게요."), "", wall).await;
            }
            return;
        }
        Ok(p) => p,
    };
    let up = with(|s| {
        let hl = s.health.entry(aid).or_default();
        let r = if hl.alerted { Some(hl.down) } else { None };
        hl.ok = Some(now);
        hl.down = None;
        hl.alerted = false;
        r
    });
    if let Some(down) = up {
        let mins = down.map(|d| crate::zn::floordiv_pub(now - d, 60.0) as i64).unwrap_or(0);
        send(data, http, py, &format!("up|{an}|{}", down.unwrap_or(now) as i64), &format!("✅ 계좌 {an} MT5 다시 연결됨"),
             &format!("약 {mins}분 동안 응답이 없었어요. 그동안 보낸 명령어는 다시 보내 주세요."), "", wall).await;
    }
    let mut held: Vec<(String, Vec<Value>)> = vec![];
    for p in positions {
        let sym = crate::settings::py_str(&p["symbol"]);
        match held.iter_mut().find(|x| x.0 == sym) {
            Some(x) => x.1.push(p),
            None => held.push((sym, vec![p])),
        }
    }
    let is_held = |s: &str| held.iter().any(|x| x.0 == s);
    let held_of = |s: &str| held.iter().find(|x| x.0 == s).map(|x| x.1.clone()).unwrap_or_default();
    let recent: HashSet<String> = with(|s| s.recent.get(&aid).map(|r| r.1.clone()).unwrap_or_default());
    // 1) 거래 시간 (EA)
    refresh_files(data);
    let mut have_sessions = false;
    let mut upcoming: Vec<(String, Close)> = vec![];
    for (key, s) in sessions_all() {
        let Some((k_an, sym)) = key.split_once('|') else { continue };
        if k_an != an || wall - s["at"].as_f64().unwrap_or(0.0) > 36.0 * 3600.0 {
            continue;
        }
        have_sessions = true;
        for c in closes(&win_of(&s), now, 18.0 * 3600.0) {
            if c.kind == "unusual" && (is_held(sym) || recent.contains(sym)) {
                upcoming.push((sym.to_string(), c));
            }
        }
    }
    // 1-1) CME · 지난번 실제 · 브로커 공지
    let broker = broker_of(http, aid).await;
    let mut syms: Vec<String> = held.iter().map(|x| x.0.clone()).collect();
    for r in &recent {
        if !syms.contains(r) {
            syms.push(r.clone());
        }
    }
    for sym in &syms {
        for c in predicted_closes(st, an, sym, now, 18.0 * 3600.0, &broker) {
            if !upcoming.iter().any(|(x, y)| x == sym && (y.end - c.end).abs() <= 1800) {
                upcoming.push((sym.clone(), c));
            }
        }
    }
    let fresh: Vec<(String, Close)> = with(|s| upcoming.iter().filter(|(sym, c)| !s.sent.contains_key(&format!("plan|{an}|{sym}|{}", c.end))).cloned().collect());
    if !fresh.is_empty() {
        with(|s| {
            for (sym, c) in &fresh {
                s.sent.insert(format!("plan|{an}|{sym}|{}", c.end), wall);
            }
        });
        let src = |x: &str| match x { "cme" => " · CME 기준 예상", "learned" => " · 지난번 실제 시각", "broker" => " · 브로커 공지", _ => "" };
        let lines: Vec<String> = fresh.iter().map(|(sym, c)| {
            format!("· {sym} {} 종료 → {} 재개{}{}", hm(c.end as f64), c.reopen.map(|r| hm(r as f64)).unwrap_or("?".into()),
                    match &c.name { Some(n) if !n.is_empty() => format!(" ({n}{})", src(c.source)), _ => src(c.source).to_string() },
                    if is_held(sym) { format!("\n   보유: {}", pos_line(&held_of(sym))) } else { String::new() })
        }).collect();
        let foot = format!("한국 시간 · {}", if fresh.iter().all(|(_, c)| c.source == "ea") { "브로커 MT5 거래 시간 기준" }
                                                 else if fresh.iter().all(|(_, c)| c.source == "ea" || c.source == "broker") { "브로커 홈페이지 휴장 공지 기준" }
                                                 else { "CME 예상은 브로커와 몇 분 다를 수 있어요" });
        send(data, http, py, &format!("planmsg|{an}|{}", crate::backup::py_float(now)), &format!("📅 휴장 · 조기 종료 예정 (계좌 {an})"), &format!("{}\n{foot}", lines.join("\n")), "", wall).await;
    }
    // 1-2) 포지션 · 최근 거래 없는 종목군
    let mut mine: HashSet<Option<String>> = HashSet::new();
    for (x, _) in &upcoming {
        mine.insert(crate::syms::group_of(st, x));
    }
    for x in &syms {
        mine.insert(crate::syms::group_of(st, x));
    }
    let mut info: Vec<(&str, Close)> = vec![];
    for (key, label, rep) in [("nasdaq", "나스닥", "NAS100"), ("gold", "골드", "XAUUSD"), ("oil", "오일", "USOIL")] {
        if mine.contains(&Some(key.to_string())) {
            continue;
        }
        for c in predicted_closes(st, an, rep, now, 18.0 * 3600.0, &broker) {
            let k = format!("planinfo|{}|{key}|{}", if broker.is_empty() { an } else { &broker }, c.end);
            if with(|s| if s.sent.contains_key(&k) { false } else { s.sent.insert(k.clone(), wall); true }) {
                info.push((label, c));
            }
        }
    }
    if !info.is_empty() {
        let src = |x: &str| match x { "cme" => "CME 기준 예상", "learned" => "지난번 실제 시각", "broker" => "브로커 공지", _ => "" };
        let lines: Vec<String> = info.iter().map(|(label, c)| {
            let nm = c.name.clone().unwrap_or_default();
            format!("· {label} {} 종료 → {} 재개 ({nm}{}{})", hm(c.end as f64), c.reopen.map(|r| hm(r as f64)).unwrap_or("?".into()), if nm.is_empty() { "" } else { " · " }, src(c.source))
        }).collect();
        let who = match broker.as_str() { "infinox" => "인피녹스".to_string(), "hantec" => "한텍".to_string(), _ => format!("계좌 {an}") };
        send(data, http, py, &format!("planinfomsg|{}|{}", if broker.is_empty() { an } else { &broker }, crate::backup::py_float(now)), &format!("📅 휴장 · 조기 종료 예정 ({who} · 포지션 없음)"),
             &format!("{}\n한국 시간 · 이 종목들은 지금 포지션이 없어요. 진입하면 멈추기 직전 알림도 드려요", lines.join("\n")), "market_info", wall).await;
    }
    for (sym, c) in &upcoming {
        if !is_held(sym) {
            continue;
        }
        let left = c.end as f64 - now;
        for mins in [15.0, 60.0] {
            if left <= mins * 60.0 {
                send(data, http, py, &format!("pre|{an}|{sym}|{}|{}", c.end, mins as i64), &format!("⏰ {sym} {}분 뒤 거래 종료 (계좌 {an})", crate::zn::floordiv_pub(left, 60.0) as i64 + 1),
                     &format!("{} 종료 → {} 재개\n보유: {}\n재개 때 가격이 튈 수 있어요 (손절도 재개 가격으로 체결될 수 있음)", hm(c.end as f64), c.reopen.map(|r| hm(r as f64)).unwrap_or("?".into()), pos_line(&held_of(sym))),
                     "", wall).await;
                break;
            }
        }
    }
    // 2) 미국 휴일
    let plan_days: Vec<i64> = upcoming.iter().map(|(_, c)| ny(c.end as f64).0).collect();
    let kst_h = (now.floor() as i64 + 9 * 3600).rem_euclid(86400) / 3600;
    if kst_h >= 9 {
        let today = ny(now).0;
        for d in [today, today + 1] {
            let Some(name) = hol(d) else { continue };
            if plan_days.contains(&d) {
                continue;
            }
            let bl = broker_day_lines(&broker, d, now);
            let (_, m, dd) = ymd(d);
            let held_txt = if held.is_empty() { String::new() } else { format!("\n보유: {}", held.iter().map(|(s, ps)| format!("{s} {}", pos_line(ps))).collect::<Vec<_>>().join(", ")) };
            send(data, http, py, &format!("hol|{an}|{}", iso(d)), &format!("📅 미국 휴일: {name} ({m:02}/{dd:02}, 미국 날짜)"),
                 &format!("계좌 {an} · 지수 · 금 · 유가가 평소보다 일찍 멈추거나 쉴 수 있어요. {}{held_txt}{}",
                          if bl.is_empty() { "정확한 시간은 브로커 공지를 확인하세요.".to_string() } else { format!("브로커 공지 (한국 시간):\n{bl}") },
                          if have_sessions { "\n(브로커 MT5 거래 시간에는 이 날 휴장 표시가 없어요 - 멈추면 시세 멈춤 알림이 가요)" } else { "\n(MT5에 SessionReporter EA를 붙이면 브로커 거래 시간으로 정확히 알려 드려요)" }),
                 if held.is_empty() { "market_info" } else { "" }, wall).await;
            break;
        }
    }
    // 3) 시세 멈춤 · 재개
    if held.is_empty() {
        with(|s| s.ticks.retain(|k, _| k.0 != aid));
        return;
    }
    let names: Vec<&str> = held.iter().map(|x| x.0.as_str()).collect();
    let turl = format!("http://127.0.0.1:{}/ticks", crate::WORKER_PORT_BASE + aid);
    let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(8), http.get(&turl).query(&[("symbols", names.join(","))]).send()).await else { return };
    if !r.status().is_success() {
        return;
    }
    let Ok(ticks) = r.json::<Value>().await else { return };
    for (sym, ps) in &held {
        let tk = &ticks[sym.as_str()];
        if !crate::pyfmt::truthy(Some(tk)) {
            continue;
        }
        let f = |k: &str| match &tk[k] { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse().ok(), _ => None };
        let (Some(tt), Some(bid), Some(ask)) = (f("time"), f("bid"), f("ask")) else { return };
        let t = tt.trunc() as i64;
        let mid = (bid + ask) / 2.0;
        let w = sessions_for(an, sym, wall);
        let key = (aid, sym.clone());
        let (st_t, _st_mid, st_halt) = with(|s| {
            let e = s.ticks.entry(key.clone()).or_insert(TickSt { t, mid, halt: None });
            (e.t, e.mid, e.halt.clone())
        });
        let tf = t as f64;
        if t > st_t && now - tf < STALE_SEC {
            if let Some(h) = &st_halt {
                if (h.kind == "unusual" || h.kind == "unexpected") && now - h.since as f64 > 600.0 {
                    if let Some(n) = learn(data, an, sym, h.since, t) {
                        eprintln!("[rs market] {an} {sym} {n} 실제 멈춤 {} ~ {} 기억", hm(h.since as f64), hm(tf));
                    }
                }
                if h.kind != "daily" && now - h.since as f64 > 600.0 {
                    let gap = mid - h.price;
                    let pct = if h.price != 0.0 { gap / h.price * 100.0 } else { 0.0 };
                    let why = match h.kind { "weekend" => "주말 뒤", "unusual" => "휴장 · 조기 종료 뒤", "unexpected" => "멈춤 뒤", _ => "" };
                    send(data, http, py, &format!("re|{an}|{sym}|{}", h.since), &format!("▶ {sym} 거래 재개 · {why} (계좌 {an})"),
                         &format!("멈추기 전 {} → 지금 {}  ({}, {:+.2}%)\n보유: {}", crate::live::fc(h.price, 2, false), crate::live::fc(mid, 2, false), crate::live::fc(gap, 2, true), pct, pos_line(ps)), "", wall).await;
                }
            }
            with(|s| if let Some(e) = s.ticks.get_mut(&key) { e.t = t; e.mid = mid; e.halt = None; });
            continue;
        }
        if t > st_t {
            with(|s| if let Some(e) = s.ticks.get_mut(&key) { e.t = t; e.mid = mid; });
        }
        if now - tf < STALE_SEC || st_halt.is_some() {
            continue;
        }
        let mut kind = halt_kind(w.as_deref(), tf, now);
        if kind == "unexpected" && predicted_closes(st, an, sym, tf - 3600.0, 2.0 * 3600.0, &broker).iter().any(|c| ((c.end - t).abs() as f64) <= STALE_SEC + 600.0) {
            kind = "unusual";
        }
        let cur_mid = with(|s| s.ticks.get(&key).map(|e| e.mid).unwrap_or(mid));
        let price = if cur_mid != 0.0 { cur_mid } else { mid };
        with(|s| if let Some(e) = s.ticks.get_mut(&key) { e.halt = Some(Halt { since: t, price, kind }); });
        if kind == "unexpected" {
            send(data, http, py, &format!("halt|{an}|{sym}|{t}"), &format!("⏸ {sym} 시세 멈춤 ({}분째, 계좌 {an})", crate::zn::floordiv_pub(now - tf, 60.0) as i64),
                 &format!("마지막 시세 {} · {}\n보유: {}\n휴장이거나 브로커 · MT5 연결 문제일 수 있어요. 지금은 청산이 안 될 수 있어요.", hm(tf), crate::live::fc(cur_mid, 2, false), pos_line(ps)), "", wall).await;
        }
    }
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64, wall: f64) {
    let Ok(st) = crate::settings::get(data) else { return };
    for (aid, an) in accounts(data) {
        if !refresh_recent(data, aid, wall) {
            continue;
        }
        check_account(data, http, py, &st, aid, &an, now, wall).await;
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_market.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_MW_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(30))).await;
    loop {
        if crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) {
            let n = now_s();
            check_once(&data, &http, &py, n, n).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(POLL_SEC)).await;
    }
}

/// 📅 텔레그램 /휴장 (/holiday) - 앞으로 3일 휴장 · 조기 종료 (계좌마다) + 7일 안 미국 휴일
pub async fn cmd_view(data: &Path, http: &reqwest::Client, now: f64) -> Option<String> {
    let st = crate::settings::get(data).ok()?;
    refresh_files(data);
    let ahead = 3.0 * 86400.0;
    let src = |x: &str| match x { "cme" => "CME 기준 예상", "learned" => "지난번 실제 시각", "broker" => "브로커 공지", "ea" => "브로커 MT5 거래 시간", _ => "" };
    let mut out = vec!["📅 <b>휴장 · 조기 종료</b> (앞으로 3일 · 한국 시간)".to_string()];
    for (aid, an) in accounts(data) {
        let broker = broker_of(http, aid).await;
        let who = match broker.as_str() { "infinox" => " · 인피녹스", "hantec" => " · 한텍", _ => "" };
        let mut lines: Vec<String> = vec![];
        let mut have_ea = false;
        let mut ea_seen: Vec<(Option<String>, i64)> = vec![];
        for (key, s) in sessions_all() {
            let Some((k_an, sym)) = key.split_once('|') else { continue };
            if k_an != an || now - s["at"].as_f64().unwrap_or(0.0) > 36.0 * 3600.0 {
                continue;
            }
            have_ea = true;
            for c in closes(&win_of(&s), now, ahead) {
                if c.kind == "unusual" {
                    let g = crate::syms::group_of(&st, sym);
                    if ea_seen.iter().any(|(gg, e)| *gg == g && g.is_some() && (*e - c.end).abs() <= 1800) {
                        continue;
                    }
                    ea_seen.push((g, c.end));
                    lines.push(format!("· {sym} {} 종료 → {} 재개 ({})", hm(c.end as f64), c.reopen.map(|r| hm(r as f64)).unwrap_or("?".into()), src("ea")));
                }
            }
        }
        for (key, label, rep) in [("nasdaq", "나스닥", "NAS100"), ("gold", "골드", "XAUUSD"), ("oil", "오일", "USOIL")] {
            for c in predicted_closes(&st, &an, rep, now, ahead, &broker) {
                if ea_seen.iter().any(|(g, e)| g.as_deref() == Some(key) && (*e - c.end).abs() <= 1800) {
                    continue;
                }
                let nm = c.name.clone().unwrap_or_default();
                lines.push(format!("· {label} {} 종료 → {} 재개 ({nm}{}{})", hm(c.end as f64), c.reopen.map(|r| hm(r as f64)).unwrap_or("?".into()),
                                   if nm.is_empty() { "" } else { " · " }, src(c.source)));
            }
        }
        out.push(String::new());
        out.push(format!("<b>계좌 {an}</b>{who}"));
        if lines.is_empty() {
            out.push("· 예정된 휴장 · 조기 종료 없음 (매일 쉬는 1시간 · 주말 빼고)".into());
        } else {
            out.extend(lines);
        }
        if !have_ea {
            out.push("<i>(MT5 거래 시간 EA 없음 - CME 시간표 · 브로커 공지로만)</i>".into());
        }
    }
    let today = ny(now).0;
    let hs: Vec<String> = (0..7).filter_map(|k| {
        let d = today + k;
        hol(d).map(|n| { let (_, m, dd) = ymd(d); format!("· {m:02}/{dd:02} {n}") })
    }).collect();
    out.push(String::new());
    if hs.is_empty() {
        out.push("🇺🇸 7일 안 미국 휴일 없음".into());
    } else {
        out.push("🇺🇸 <b>미국 휴일</b> (미국 날짜)".into());
        out.extend(hs);
    }
    out.push(String::new());
    out.push("<i>CME 예상은 브로커와 몇 분 다를 수 있어요 · 포지션이 있으면 60분 · 15분 전에도 알려 드려요</i>".into());
    Some(out.join("\n"))
}
