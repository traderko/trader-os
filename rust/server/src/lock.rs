//! 🔒 잠금 판단 - services/trade_lock_service.py 의 get_lock_state 를 Rust 로 (6단계 - 아직 '그림자')
//!
//! 지금은 결과를 쓰지 않음: Python 이 EA 에 답한 뒤 30초에 한 번 같은 시각 · 같은 설정으로 Rust 에게도 물어
//! 두 답이 같은지만 맞춰 봄 (logs/rust_shadow.log). 며칠 동안 한 번도 안 다르면 그때 Rust 답을 쓸지 정함.
//!
//! 입력 (POST /rs/lock/state): {"account_id", "now_us" (UTC 마이크로초), "cfg" (Python lock_cfg() 그대로), "highlight" (주요 지표 단어)}
//!   설정 해석(기본값 · 예전 설정 옮기기)은 Python 이 한 것을 그대로 받음 - DB(trade_locks · economic_events · trade_lock_phrases)는 Rust 가 읽음
//! 출력: Python 과 같은 모양 (daily_loss · manual_kind 는 빼고 - Python 메모리에 있는 값)
//!
//! 시간: 모두 UTC 마이크로초(i64). KST = UTC+9 (서머타임 없음). 브로커 = UTC+3 (미국 서머타임) / UTC+2

use serde_json::{json, Value};

const US: i64 = 1_000_000;
const MIN: i64 = 60 * US;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;
const KST: i64 = 9 * HOUR;
pub const WEEKDAY_KR: [&str; 7] = ["월요일", "화요일", "수요일", "목요일", "금요일", "토요일", "일요일"];

// ── 날짜 계산 ──
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 0 = 월요일 (Python weekday)
pub fn weekday(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

fn year_of(us: i64) -> i64 {
    civil_from_days(us.div_euclid(DAY)).0
}

/// 미국 서머타임 (UTC): 3월 둘째 일요일 07:00 ~ 11월 첫째 일요일 06:00 (Mt5Client._us_dst_bounds_utc)
fn us_dst(year: i64) -> (i64, i64) {
    let m1 = days_from_civil(year, 3, 1);
    let start_day = 1 + (6 - weekday(m1)).rem_euclid(7) + 7;
    let n1 = days_from_civil(year, 11, 1);
    let end_day = 1 + (6 - weekday(n1)).rem_euclid(7);
    (days_from_civil(year, 3, start_day) * DAY + 7 * HOUR, days_from_civil(year, 11, end_day) * DAY + 6 * HOUR)
}

/// 브로커 UTC 오프셋 (Mt5Client._get_broker_offset) - 마이크로초로
fn broker_off(utc: i64) -> i64 {
    let (s, e) = us_dst(year_of(utc));
    if s <= utc && utc < e { 3 * HOUR } else { 2 * HOUR }
}

/// aware → 브로커 벽시계 (벽시계도 '가짜 UTC' 마이크로초로 들고 다님)
fn to_wall(utc: i64) -> i64 {
    utc + broker_off(utc)
}

/// 브로커 벽시계 → 진짜 시각 (Python broker_wallclock_to_kst: 벽시계를 UTC 로 보고 오프셋을 구함)
fn from_wall(wall: i64) -> i64 {
    wall - broker_off(wall)
}

fn last_sunday(year: i64, month: i64) -> i64 {
    let next = if month == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, month + 1, 1) };
    let last = next - 1;
    last - weekday(last + 1).rem_euclid(7) // weekday(last)=(w), 일요일=6 → last - ((w+1)%7)
}

/// 브로커 날짜(일 수)의 유로장 시작이 브로커 시계로 몇 분째인지 (services/market_time.euro_open_broker_minute)
fn euro_open_broker_minute(broker_day: i64) -> i64 {
    let (y, _, _) = civil_from_days(broker_day);
    let bst = last_sunday(y, 3) <= broker_day && broker_day < last_sunday(y, 10);
    let utc = broker_day * DAY + if bst { 7 * HOUR } else { 8 * HOUR };
    let b = to_wall(utc); // 뉴욕+7 = 브로커 시계
    (b - broker_day * DAY).div_euclid(MIN)
}

fn floor_to(us: i64, unit: i64) -> i64 {
    us.div_euclid(unit) * unit
}

/// KST aware 시각 → "2026-12-24T07:00:00+09:00" (Python isoformat)
pub fn kst_iso(utc: i64) -> String {
    let k = utc + KST;
    let days = k.div_euclid(DAY);
    let (y, m, d) = civil_from_days(days);
    let r = k.rem_euclid(DAY);
    let (h, mi, s, f) = (r / HOUR, r % HOUR / MIN, r % MIN / US, r % US);
    if f == 0 {
        format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}+09:00")
    } else {
        format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{f:06}+09:00")
    }
}

/// DB 의 naive KST "YYYY-MM-DD HH:MM:SS[.ffffff]" → UTC 마이크로초
pub fn parse_kst(s: &str) -> Option<i64> {
    let s = s.trim().replace('T', " ");
    let (date, time) = s.split_once(' ').unwrap_or((&s, "00:00:00"));
    let mut dp = date.split('-').map(|x| x.parse::<i64>());
    let (y, m, d) = (dp.next()?.ok()?, dp.next()?.ok()?, dp.next()?.ok()?);
    let time = time.split(['+', 'Z']).next().unwrap_or("");
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut tp = hms.split(':').map(|x| x.parse::<i64>());
    let (h, mi, sec) = (tp.next()?.ok()?, tp.next().unwrap_or(Ok(0)).ok()?, tp.next().unwrap_or(Ok(0)).ok()?);
    let mut f = frac.chars().take(6).collect::<String>();
    while f.len() < 6 {
        f.push('0');
    }
    let f: i64 = if frac.is_empty() { 0 } else { f.parse().ok()? };
    Some(days_from_civil(y, m, d) * DAY + h * HOUR + mi * MIN + sec * US + f - KST)
}

// ── 설정 (Python 이 넘겨준 lock_cfg) ──
fn truthy(v: Option<&Value>, default: bool) -> bool {
    match v {
        None => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Null) => false,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn int(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64))).unwrap_or(0)
}

fn lock_on(cfg: &Value, key: &str) -> bool {
    truthy(cfg.get("enabled"), true) && truthy(cfg.get(key), true)
}

// ── 판단 ──
pub struct LockRow {
    pub unlocked_until: Option<i64>,
    pub active_reason: Option<String>,
    pub consec_loss_active: bool,
    pub consec_loss_since: Option<i64>,
    pub manual_lock_since: Option<i64>,
    pub manual_lock_until: Option<i64>,
}

pub struct Session {
    pub start: i64,
    pub end: i64,
    pub causes: Vec<String>,
    pub ids: Vec<String>,
    pub names: Vec<String>,
    pub unlock_minutes: i64,
}

impl Session {
    fn event_day(&self) -> bool {
        self.causes.iter().any(|c| c.starts_with("지표:"))
    }
    fn key(&self) -> String {
        format!("session_window:{}", self.ids.join(","))
    }
    fn phrase_types(&self) -> Vec<String> {
        let mut v = vec!["session".to_string()];
        v.extend(self.ids.iter().map(|i| format!("session:{i}")));
        if self.event_day() {
            v.push("session:event".into());
        }
        v
    }
}

/// DB 가 해 주는 일 (테스트에서는 가짜로)
pub trait Db {
    fn lock_row(&self, account_id: i64) -> Option<LockRow>;
    /// 그날(브로커 날짜 "YYYY-MM-DD") 고영향 지표 이름 - 발표 순서대로
    fn event_names(&self, broker_date: &str) -> Vec<String>;
    fn has_consec_phrase(&self) -> bool;
}

fn weekend_end(cfg: &Value, now: i64) -> Option<i64> {
    if !truthy(cfg.get("weekend_off"), true) {
        return None;
    }
    let wall = to_wall(now);
    let days = wall.div_euclid(DAY);
    let wd = weekday(days);
    if wd < 5 {
        return None;
    }
    Some(from_wall((days + 7 - wd) * DAY))
}

fn event_names_on(db: &dyn Db, broker_day: i64, highlight: &[String]) -> Vec<String> {
    let (y, m, d) = civil_from_days(broker_day);
    let mut names: Vec<String> = Vec::new();
    for n in db.event_names(&format!("{y:04}-{m:02}-{d:02}")) {
        let n = n.replace("[FF] ", "");
        if !names.contains(&n) {
            names.push(n);
        }
    }
    let is_key = |n: &str| {
        let l = n.to_lowercase();
        highlight.iter().any(|w| l.contains(&w.to_lowercase()))
    };
    let key: Vec<String> = names.iter().filter(|n| is_key(n)).cloned().collect();
    key.iter().map(|n| format!("⭐ {n}")).chain(names.iter().filter(|n| !key.contains(n)).cloned()).collect()
}

fn session_window(db: &dyn Db, cfg: &Value, highlight: &[String], now: i64) -> Option<Session> {
    if !lock_on(cfg, "sessions_enabled") {
        return None;
    }
    let sessions: Vec<&Value> = cfg.get("sessions")?.as_array()?.iter().filter(|x| truthy(x.get("enabled"), false)).collect();
    if sessions.is_empty() {
        return None;
    }
    let wall = to_wall(now);
    let day_n = wall.div_euclid(DAY);
    let minute = (wall - day_n * DAY) / MIN;
    let wd = weekday(day_n);
    let eu = euro_open_broker_minute(day_n);
    let adj = |m: i64| if m == 600 { eu } else { m };
    let mut events: Option<Vec<String>> = None;
    let mut hits: Vec<(&Value, i64, i64, Vec<String>)> = Vec::new();
    for x in sessions {
        let (s, e) = (adj(int(x, "start_min")), adj(int(x, "end_min")));
        if !(s <= minute && minute < e) {
            continue;
        }
        let mut causes = Vec::new();
        if x.get("weekdays").and_then(|w| w.as_array()).map(|a| a.iter().any(|d| d.as_i64() == Some(wd))).unwrap_or(false) {
            causes.push(WEEKDAY_KR[wd as usize].to_string());
        }
        if truthy(x.get("event_days"), false) {
            let ev = events.get_or_insert_with(|| event_names_on(db, day_n, highlight));
            let key_only = truthy(x.get("event_key_only"), true);
            causes.extend(ev.iter().filter(|n| !key_only || n.starts_with("⭐ ")).map(|n| format!("지표: {n}")));
        }
        if !causes.is_empty() {
            hits.push((x, s, e, causes));
        }
    }
    if hits.is_empty() {
        return None;
    }
    let mut causes: Vec<String> = Vec::new();
    for (_, _, _, cs) in &hits {
        for c in cs {
            if !causes.contains(c) {
                causes.push(c.clone());
            }
        }
    }
    let day = day_n * DAY;
    let s = |k: &str| hits.iter().map(|(x, ..)| x.get(k).and_then(|v| v.as_str()).map(|v| v.to_string()).unwrap_or_else(|| x.get(k).map(|v| v.to_string()).unwrap_or_default())).collect::<Vec<_>>();
    Some(Session {
        start: from_wall(day + hits.iter().map(|h| h.1).min().unwrap() * MIN),
        end: from_wall(day + hits.iter().map(|h| h.2).max().unwrap() * MIN),
        causes,
        ids: s("id"),
        names: s("name"),
        unlock_minutes: hits.iter().map(|(x, ..)| int(x, "unlock_minutes")).min().unwrap(),
    })
}

/// [w_start, w_end) 안에서 now 가 속한 블록 (시작, 길이 분)
fn block_in(now: i64, ws: i64, we: i64, mode: &str, every: i64) -> (i64, i64) {
    let (bs, be) = if mode == "minutes" {
        let step = every * MIN;
        let bs = ws + (now - ws).div_euclid(step) * step;
        (bs, bs + step)
    } else {
        let wall = to_wall(now);
        let day = floor_to(wall, DAY);
        let h = (wall - day) / HOUR;
        let bar = day + (h / every) * every * HOUR;
        (from_wall(bar), from_wall(bar + every * HOUR))
    };
    let (bs, be) = (bs.max(ws), be.min(we));
    (bs, (be - bs).div_euclid(MIN))
}

/// 정기 재확인 블록 (시작, 길이 분) - current_checkin_block
fn checkin_block(cfg: &Value, now: i64) -> (i64, i64) {
    let today = floor_to(now + KST, DAY) - KST; // KST 자정
    let mut windows: Vec<(i64, i64, &Value)> = Vec::new();
    if let Some(rules) = cfg.get("checkin_rules").and_then(|r| r.as_array()) {
        for r in rules {
            if !truthy(r.get("enabled"), false) {
                continue;
            }
            let len = (int(r, "end_min") - int(r, "start_min")).rem_euclid(1440);
            for d in [-1, 0, 1] {
                let s = today + d * DAY + int(r, "start_min") * MIN;
                windows.push((s, s + len * MIN, r));
            }
        }
    }
    for (s, e, r) in &windows {
        if *s <= now && now < *e {
            return block_in(now, *s, *e, r.get("mode").and_then(|m| m.as_str()).unwrap_or(""), int(r, "every"));
        }
    }
    let gs = windows.iter().map(|w| w.1).filter(|e| *e <= now).chain([today]).max().unwrap();
    let ge = windows.iter().map(|w| w.0).filter(|s| *s > now).chain([today + DAY]).min().unwrap();
    let d = cfg.get("checkin_default").cloned().unwrap_or(Value::Null);
    block_in(now, gs, ge, d.get("mode").and_then(|m| m.as_str()).unwrap_or(""), int(&d, "every"))
}

fn kst_to_broker_epoch(t: i64) -> i64 {
    (t + broker_off(t)).div_euclid(US)
}

fn secs(d: i64) -> i64 {
    // Python int(timedelta.total_seconds()) - 0 쪽으로 자름
    d / US
}

/// get_lock_state 와 같은 답 (daily_loss · manual_kind 빼고)
pub fn state(db: &dyn Db, account_id: i64, now: i64, cfg: &Value, highlight: &[String]) -> Value {
    let lock = db.lock_row(account_id).unwrap_or(LockRow {
        unlocked_until: None, active_reason: None, consec_loss_active: false, consec_loss_since: None, manual_lock_since: None, manual_lock_until: None,
    });
    let wk = weekend_end(cfg, now);
    let session = if wk.is_some() { None } else { session_window(db, cfg, highlight, now) };

    // determine_current_reason_and_since
    let (reason, since): (Option<&str>, i64) = if lock.manual_lock_until.map(|u| u > now).unwrap_or(false) {
        (Some("manual"), lock.manual_lock_since.unwrap_or(now))
    } else {
        let mut cands: Vec<(&str, i64, i64)> = Vec::new();
        if weekend_end(cfg, now).is_none() {
            if lock_on(cfg, "checkin_enabled") {
                cands.push(("restricted_window", checkin_block(cfg, now).0, 1));
            }
            if let Some(s) = &session {
                cands.push(("session_window", s.start, 2));
            }
        }
        if lock.consec_loss_active && lock_on(cfg, "consec_loss_enabled") {
            cands.push(("consec_loss", lock.consec_loss_since.unwrap_or(now), 3));
        }
        match cands.iter().max_by_key(|c| c.2) {
            Some(c) => (Some(c.0), c.1),
            None => (None, 0),
        }
    };
    let ck = || json!({"phrase_type": "checkin", "phrase_types": ["checkin"]});
    let Some(reason) = reason else {
        let mut out = ck();
        out["locked"] = json!(false);
        match wk {
            None => {
                out["reason"] = json!("off");
                out["remaining_sec"] = json!(0);
            }
            Some(w) => {
                out["reason"] = json!("weekend");
                out["remaining_sec"] = json!(secs(w - now));
                out["weekend_until"] = json!(kst_iso(w));
            }
        }
        return out;
    };
    let since_epoch = kst_to_broker_epoch(since);
    let reason_key = match (&session, reason) {
        (Some(s), "session_window") => s.key(),
        _ => reason.to_string(),
    };
    let accepted: Vec<String> = match (reason, &session) {
        ("session_window", Some(s)) => s.phrase_types(),
        ("consec_loss", _) => vec![if db.has_consec_phrase() { "consec_loss" } else { "checkin" }.to_string()],
        _ => vec!["checkin".to_string()],
    };
    let mut out = json!({
        "phrase_type": if reason == "session_window" { "session".to_string() } else { accepted[0].clone() },
        "phrase_types": accepted,
        "reason": reason,
        "locked_since_broker_epoch": since_epoch,
    });
    if let Some(s) = &session {
        out["session"] = json!({
            "start": kst_iso(s.start), "end": kst_iso(s.end), "causes": s.causes, "ids": s.ids, "names": s.names,
            "event_day": s.event_day(), "unlock_minutes": s.unlock_minutes,
        });
    }
    if reason == "manual" {
        out["locked"] = json!(true);
        out["remaining_sec"] = json!(secs(lock.manual_lock_until.unwrap() - now).max(0));
        return out;
    }
    if let Some(u) = lock.unlocked_until {
        if u > now && lock.active_reason.as_deref() == Some(reason_key.as_str()) {
            out["locked"] = json!(false);
            out["remaining_sec"] = json!(secs(u - now));
            return out;
        }
    }
    out["locked"] = json!(true);
    out["remaining_sec"] = json!(0);
    out
}

// ── 진짜 DB ──
pub struct Sqlite<'a>(pub &'a rusqlite::Connection);

impl Db for Sqlite<'_> {
    fn lock_row(&self, account_id: i64) -> Option<LockRow> {
        self.0.query_row(
            "SELECT unlocked_until, active_reason, consec_loss_active, consec_loss_since, manual_lock_since, manual_lock_until FROM trade_locks WHERE account_id = ?",
            [account_id],
            |r| {
                let t = |i: usize| -> rusqlite::Result<Option<i64>> { Ok(r.get::<_, Option<String>>(i)?.as_deref().and_then(parse_kst)) };
                Ok(LockRow {
                    unlocked_until: t(0)?,
                    active_reason: r.get(1)?,
                    consec_loss_active: r.get::<_, Option<i64>>(2)?.unwrap_or(0) != 0,
                    consec_loss_since: t(3)?,
                    manual_lock_since: t(4)?,
                    manual_lock_until: t(5)?,
                })
            },
        ).ok()
    }
    fn event_names(&self, broker_date: &str) -> Vec<String> {
        let Ok(mut st) = self.0.prepare("SELECT event_name FROM economic_events WHERE broker_date = ? ORDER BY event_time") else { return vec![] };
        st.query_map([broker_date], |r| r.get::<_, String>(0)).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
    }
    fn has_consec_phrase(&self) -> bool {
        self.0.query_row("SELECT id FROM trade_lock_phrases WHERE phrase_type = 'consec_loss' AND is_active = 1 LIMIT 1", [], |_| Ok(())).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(days_from_civil(2026, 12, 23)), (2026, 12, 23));
        assert_eq!(weekday(days_from_civil(2026, 12, 23)), 2); // 수요일
        assert_eq!(us_dst(2026).0, days_from_civil(2026, 3, 8) * DAY + 7 * HOUR);
        assert_eq!(us_dst(2026).1, days_from_civil(2026, 11, 1) * DAY + 6 * HOUR);
        assert_eq!(last_sunday(2026, 3), days_from_civil(2026, 3, 29));
        assert_eq!(last_sunday(2026, 10), days_from_civil(2026, 10, 25));
        assert_eq!(parse_kst("2026-12-23 09:00:00"), Some(days_from_civil(2026, 12, 23) * DAY));
        assert_eq!(kst_iso(days_from_civil(2026, 12, 23) * DAY), "2026-12-23T09:00:00+09:00");
    }
}
