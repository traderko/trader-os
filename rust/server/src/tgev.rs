//! 📅 텔레그램 /지표 (/events) · 버튼 ev:all · ev:key (services/telegram_events.py 와 같은 글)
//!   재료는 api/admin_router.week_events 와 같게 (이번 주 브로커 거래일 월~일 · 지표일 집중 구간 잠금 시각)
//!   받기 상태는 Rust 가 지표를 받고 있을 때만 알 수 있어서 - 아니면 None → Python 이

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const US: i64 = 1_000_000;
const DAY: i64 = 86400 * US;
const KST: i64 = 9 * 3600 * US;

fn us_of(t: f64) -> i64 {
    let f = t.floor();
    f as i64 * US + ((t - f) * 1e6).round_ties_even() as i64
}

fn ymd(day: i64) -> String {
    let (y, m, d) = crate::lock::civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

fn parse_ymd(s: &str) -> Option<i64> {
    let mut p = s.trim().split('-');
    let (y, m, d) = (p.next()?.parse().ok()?, p.next()?.parse().ok()?, p.next()?.get(..2)?.parse().ok()?);
    Some(crate::lock::days_from_civil(y, m, d))
}

fn hm(us: i64) -> String {
    let r = (us + KST).rem_euclid(DAY);
    format!("{:02}:{:02}", r / (3600 * US), r / (60 * US) % 60)
}

fn mdhm(us: i64) -> String {
    let k = us + KST;
    let (_, m, d) = crate::lock::civil_from_days(k.div_euclid(DAY));
    format!("{m:02}/{d:02} {}", hm(us))
}

/// 브로커 벽시계 → 진짜 시각 (trade_lock_service.broker_wallclock_to_kst)
fn from_wall(wall: i64) -> i64 {
    wall - crate::lock::broker_off(wall)
}

/// api/admin_router.week_events 와 같은 모양 (시각은 마이크로초로 들고 다님: days[].events[].t, locks[].s/e)
struct Ev {
    name: String,
    t: i64,
    ff: bool,
    key: bool,
}

struct Day {
    bd: i64,
    today: bool,
    events: Vec<Ev>,
    locks: Vec<(String, i64, i64)>,
}

fn week(data: &Path, st: &Value, now: i64) -> Option<(Vec<Day>, usize, usize)> {
    let today = (now + crate::lock::broker_off(now)).div_euclid(DAY);
    let monday = today - crate::lock::weekday(today);
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    let mut q = c.prepare("SELECT event_name, event_time, broker_date, currency, impact FROM economic_events WHERE broker_date >= ? AND broker_date <= ? ORDER BY event_time").ok()?;
    let rows: Vec<(String, String, String)> = q.query_map(rusqlite::params![ymd(monday), ymd(monday + 6)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .ok()?.collect::<rusqlite::Result<_>>().ok()?;
    let words: Vec<String> = st.get("events").and_then(|e| e.get("highlight")).and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|w| w.as_str()).filter(|w| !w.trim().is_empty()).map(|w| w.to_lowercase()).collect()).unwrap_or_default();
    let is_key = |n: &str| { let l = n.to_lowercase(); words.iter().any(|w| l.contains(w.as_str())) };
    let mut parsed = vec![];
    for (n, t, bd) in rows {
        let t = crate::lock::parse_kst(&t)? + KST;
        parsed.push((n, t, parse_ymd(&bd)?));
    }
    let main_times: HashSet<i64> = parsed.iter().filter(|r| !r.0.starts_with("[FF]")).map(|r| r.1).collect();
    let mut by: HashMap<i64, Vec<Ev>> = HashMap::new();
    for (n, t, bd) in parsed {
        let ff = n.starts_with("[FF]");
        if ff && main_times.contains(&t) {
            continue;
        }
        let key = is_key(&n);
        by.entry(bd).or_default().push(Ev { name: n, t, ff, key });
    }
    let sessions: Vec<Value> = st["lock"]["sessions"].as_array().cloned().unwrap_or_default().into_iter()
        .filter(|x| crate::pyfmt::truthy(x.get("enabled")) && crate::pyfmt::truthy(x.get("event_days"))).collect();
    let mut out = vec![];
    for i in 0..7 {
        let bd = monday + i;
        let events = by.remove(&bd).unwrap_or_default();
        let mut locks = vec![];
        if !events.is_empty() {
            let has_key = events.iter().any(|e| e.key);
            for x in &sessions {
                if x.get("event_key_only").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) && !has_key {
                    continue;
                }
                let sm = x.get("start_min")?.as_i64()?;
                let em = x.get("end_min")?.as_i64()?;
                let base = bd * DAY;
                locks.push((x.get("name").map(crate::settings::py_str).unwrap_or_default(), from_wall(base + sm * 60 * US), from_wall(base + em * 60 * US)));
            }
        }
        out.push(Day { bd, today: bd == today, events, locks });
    }
    let total = out.iter().map(|d| d.events.len()).sum();
    let key_total = out.iter().map(|d| d.events.iter().filter(|e| e.key).count()).sum();
    Some((out, total, key_total))
}

fn esc(s: &str) -> String {
    crate::et::esc(s)
}

fn left(sec: f64) -> String {
    let m = (sec / 60.0).floor() as i64;
    if m < 60 {
        return format!("{}분 뒤", m.max(1));
    }
    let (h, m) = (m.div_euclid(60), m.rem_euclid(60));
    if h < 24 { format!("{h}시간 {m}분 뒤") } else { format!("{}일 {}시간 뒤", h / 24, h % 24) }
}

fn mmdd(day: i64) -> String {
    ymd(day)[5..].replace('-', "/")
}

/// telegram_events.render
fn render(days: &[Day], total: usize, key_total: usize, health_bad: &[&str], key_only: bool, now: i64) -> (String, Value) {
    let mut lines: Vec<String> = vec![];
    if !days.is_empty() {
        lines.push(format!("📅 <b>이번 주 지표</b> ({}~{}) · {total}개 (⭐ {key_total})", mmdd(days[0].bd), mmdd(days[days.len() - 1].bd)));
    }
    if let Some(e) = days.iter().flat_map(|d| d.events.iter()).find(|e| e.t > now && (!key_only || e.key)) {
        lines.push(format!("⏰ 다음: {}{} · {} ({})", if e.key { "⭐ " } else { "" }, esc(&e.name.replace("[FF] ", "")), mdhm(e.t), left((e.t - now) as f64 / 1e6)));
    }
    let today_bd = days.iter().find(|x| x.today).map(|x| x.bd);
    let mut past = 0;
    for day in days {
        let evs: Vec<&Ev> = day.events.iter().filter(|e| e.key || !key_only).collect();
        if evs.is_empty() && day.locks.is_empty() {
            continue;
        }
        if today_bd.map(|t| day.bd < t).unwrap_or(false) {
            past += 1;
            continue;
        }
        let wd = crate::lock::WEEKDAY_KR[crate::lock::weekday(day.bd) as usize].chars().next().unwrap_or(' ');
        lines.push(format!("\n<b>{} ({wd})</b>{}", mmdd(day.bd), if day.today { " · 오늘" } else { "" }));
        for e in evs {
            let done = e.t < now;
            let name = esc(&e.name.replace("[FF] ", "")) + if e.ff { " <i>(FF)</i>" } else { "" };
            let row = format!("{} {} {}{name}", if done { "✓" } else { "•" }, hm(e.t), if e.key { "⭐ " } else { "" });
            lines.push(if done { format!("<s>{row}</s>") } else if e.key { format!("<b>{row}</b>") } else { row });
        }
        for (n, s, e) in &day.locks {
            lines.push(format!("🔒 {} 잠금 {}~{}", esc(n), hm(*s), hm(*e)));
        }
    }
    if past > 0 {
        lines.push(format!("\n(지난 {past}일은 접음 - 웹 '지표' 탭에서 전체)"));
    }
    if total == 0 {
        lines.push("\n이번 주에 저장된 고영향 지표가 없습니다.".into());
    }
    if !health_bad.is_empty() {
        lines.push(format!("\n⚠️ 지표 가져오기 오류: {} (관리 화면 지표 탭)", health_bad.join(", ")));
    }
    let kb = json!({"inline_keyboard": [[
        {"text": if key_only { "전체 보기" } else { "⭐ 주요만" }, "callback_data": if key_only { "ev:all" } else { "ev:key" }},
        {"text": "🔄 새로고침", "callback_data": if key_only { "ev:key" } else { "ev:all" }}]]});
    (lines.join("\n"), kb)
}

fn health_bad() -> Option<Vec<&'static str>> {
    if !(crate::ev::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && crate::notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst)) {
        return None;
    }
    let h = crate::ev::health();
    Some(["einfomax", "ff"].into_iter().filter(|k| crate::pyfmt::truthy(h[*k].get("error"))).collect())
}

pub fn view(data: &Path, key_only: bool, now: f64) -> Option<(String, Value)> {
    let bad = health_bad()?;
    let st = crate::settings::get(data).ok()?;
    let now = us_of(now);
    let (days, total, key_total) = week(data, &st, now)?;
    Some(render(&days, total, key_total, &bad, key_only, now))
}

/// 시험용 - 받기 상태를 정해서 (Python 쪽도 같은 값으로)
pub fn view_test(data: &Path, key_only: bool, now: f64, bad: &[&str]) -> Option<(String, Value)> {
    let st = crate::settings::get(data).ok()?;
    let now = us_of(now);
    let (days, total, key_total) = week(data, &st, now)?;
    Some(render(&days, total, key_total, bad, key_only, now))
}

pub fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}
