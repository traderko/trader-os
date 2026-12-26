//! 🔒 잠금 상태 전체 - src/lock.rs 판단 + Python 만 붙이던 값 (일일 손실 · 수동 잠금 종류)
//!   services/lock_shadow.py _extras · trade_lock_service.get_lock_state 와 같은 규칙
//!   data/loss_limit · margin_lock · whipsaw_lock/<계좌id>.json (워커가 씀) 을 읽음
use serde_json::{json, Value};
use std::path::Path;

const US: i64 = 1_000_000;

fn now_us() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// Python 이 마지막으로 보낸 잠금 설정 · 강조 단어 (10분 안)
pub fn fresh_cfg() -> Option<(Value, Vec<String>)> {
    {
        let g = crate::front::LOCK_CFG.lock().ok()?;
        if let Some((c, h, at)) = g.as_ref() {
            if at.elapsed().as_secs() <= 600 {
                return Some((c.clone(), h.clone()));
            }
        }
    }
    // Python 이 10분 넘게 안 보냄(꺼짐 등) - data/rust_lockcfg.on 이면 settings.json 에서 직접 (그동안 Python 것과 같았을 때만)
    let d = DATA.get()?;
    if d.join("rust_lockcfg.on").exists() && !OFF.load(Ordering::SeqCst) {
        return my_cfg(d);
    }
    None
}

/// datetime.fromisoformat - 시간대가 있는 것만 (UTC 초). 없으면 Err (Python 은 aware - naive 에서 TypeError)
fn iso_aware(s: &str) -> Result<f64, ()> {
    let s = s.trim();
    if s.len() < 19 {
        return Err(());
    }
    let (d, rest) = (&s[..10], &s[11..]);
    if !matches!(s.as_bytes()[10], b'T' | b' ') {
        return Err(());
    }
    let mut dp = d.split('-');
    let (y, m, dd): (i64, i64, i64) = (dp.next().ok_or(())?.parse().map_err(|_| ())?, dp.next().ok_or(())?.parse().map_err(|_| ())?, dp.next().ok_or(())?.parse().map_err(|_| ())?);
    let (tm, off) = if let Some(i) = rest.find(['+', '-']) { (&rest[..i], Some(&rest[i..])) } else if let Some(t) = rest.strip_suffix('Z') { (t, Some("+00:00")) } else { (rest, None) };
    let off = off.ok_or(())?;
    let mut tp = tm.split(':');
    let h: i64 = tp.next().ok_or(())?.parse().map_err(|_| ())?;
    let mi: i64 = tp.next().ok_or(())?.parse().map_err(|_| ())?;
    let sec: f64 = tp.next().unwrap_or("0").parse().map_err(|_| ())?;
    let sign = if off.starts_with('-') { -1 } else { 1 };
    let mut op = off[1..].split(':');
    let oh: i64 = op.next().ok_or(())?.parse().map_err(|_| ())?;
    let om: i64 = op.next().unwrap_or("0").parse().map_err(|_| ())?;
    Ok((crate::lock::days_from_civil(y, m, dd) * 86400 + h * 3600 + mi * 60 - sign * (oh * 3600 + om * 60)) as f64 + sec)
}

/// "YYYY-MM-DD HH:MM:SS[.f]" (한국 시각, DB) → UTC 초
fn kst_naive(t: &str) -> Option<f64> {
    iso_aware(&format!("{}+09:00", t.trim().replace(' ', "T"))).ok()
}

fn ny_off(utc_s: i64) -> i64 {
    crate::lock_broker_off_s(utc_s) - 7 * 3600
}

/// loss_limit.trading_day (날짜 문자, 그 날짜의 날 수)
fn trading_day(now_s: i64) -> (String, i64) {
    let days = (now_s + ny_off(now_s) + 6 * 3600).div_euclid(86_400);
    let (y, m, d) = crate::lock::civil_from_days(days);
    (format!("{y:04}-{m:02}-{d:02}"), days)
}

/// 그 날짜 뉴욕 18:00 (UTC 초)
fn ny18(days: i64) -> i64 {
    let guess = days * 86_400 + 18 * 3600 + 4 * 3600;
    days * 86_400 + 18 * 3600 - ny_off(guess)
}

fn read_obj(p: &Path) -> serde_json::Map<String, Value> {
    match std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    }
}

fn or0(cfg: &Value, k: &str) -> Value {
    match cfg.get(k) { Some(v) if crate::pyfmt::truthy(Some(v)) => v.clone(), _ => json!(0) }
}

/// loss_limit.public_info - 오늘 기록이 없으면 None
fn public_info(data: &Path, aid: i64, cfg: &Value) -> Result<Option<Value>, ()> {
    let st = read_obj(&data.join("loss_limit").join(format!("{aid}.json")));
    let now_s = now_us() / US;
    let (day, days) = trading_day(now_s);
    if st.get("day") != Some(&json!(day)) {
        return Ok(None);
    }
    let start = ny18(days - 1) as f64;
    let mut evs = vec![];
    if let Ok(txt) = std::fs::read_to_string(data.join("loss_limit").join(format!("{aid}.events.jsonl"))) {
        for line in txt.split_inclusive('\n') {
            let Ok(r) = serde_json::from_str::<Value>(line) else { continue };
            if !r.is_object() {
                return Err(());
            }
            let Some(t) = r.get("t") else { continue };
            let Some(ts) = t.as_str() else { return Err(()) };
            let t = match iso_aware(ts) { Ok(t) => t, Err(()) => {
                // 시간대 없는 시각 → Python 비교에서 TypeError · 모양이 틀린 것은 건너뜀 (ValueError)
                if ts.len() >= 10 && ts.as_bytes().get(4) == Some(&b'-') { return Err(()) } else { continue }
            } };
            if t >= start {
                evs.push(r);
            }
        }
    }
    let g = |k: &str, d: Value| st.get(k).cloned().unwrap_or(d);
    Ok(Some(json!({"enabled": crate::pyfmt::truthy(cfg.get("daily_loss_enabled")), "pct": g("pct", json!(0.0)), "stage": g("stage", json!(0)),
        "warn": or0(cfg, "daily_loss_warn_pct"), "block": or0(cfg, "daily_loss_block_pct"), "close": or0(cfg, "daily_loss_close_pct"),
        "base": g("base", Value::Null), "equity": g("equity", Value::Null), "reset_at": g("reset_at", Value::Null), "events": evs})))
}

fn locked_by_limit(data: &Path, aid: i64, until: f64) -> Result<bool, ()> {
    let st = read_obj(&data.join("loss_limit").join(format!("{aid}.json")));
    let now_s = now_us() / US;
    let (day, days) = trading_day(now_s);
    let stage = match st.get("stage") { None => 0.0, Some(v) => v.as_f64().ok_or(())? };
    if st.get("day") != Some(&json!(day)) || (stage < 2.0 && !crate::pyfmt::truthy(st.get("profit_locked"))) {
        return Ok(false);
    }
    Ok((until - ny18(days) as f64).abs() < 120.0)
}

/// margin_lock · whipsaw_lock .locked_by_*
fn locked_by_file(data: &Path, dir: &str, aid: i64, until: f64) -> Result<bool, ()> {
    let st = read_obj(&data.join(dir).join(format!("{aid}.json")));
    if !crate::pyfmt::truthy(st.get("locked")) {
        return Ok(false);
    }
    match st.get("until") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => Ok((until - iso_aware(v.as_str().ok_or(())?)?).abs() < 120.0),
        _ => Ok(false),
    }
}

/// lock::state 답에 일일 손실 · 수동 잠금 종류를 붙임 (Err = 판단 못 함 → Python)
pub fn add_extras(data: &Path, aid: i64, out: &mut Value, cfg: &Value) -> Result<(), ()> {
    let raw = out.as_object_mut().ok_or(())?.shift_remove("_manual_lock_until");
    if let Some(d) = public_info(data, aid, cfg)? {
        out["daily_loss"] = d;
    }
    if out.get("reason").and_then(|v| v.as_str()) == Some("manual") && out.get("locked") == Some(&Value::Bool(true)) {
        let until = match raw.as_ref().and_then(|v| v.as_str()) { Some(t) => Some(kst_naive(t).ok_or(())?), None => None };
        if let Some(u) = until {
            let kind = if locked_by_limit(data, aid, u)? { Some("loss_limit") }
                else if locked_by_file(data, "margin_lock", aid, u)? { Some("margin") }
                else if locked_by_file(data, "whipsaw_lock", aid, u)? { Some("whipsaw") } else { None };
            if let Some(k) = kind {
                out["manual_kind"] = json!(k);
            }
        }
    }
    Ok(())
}

/// get_lock_state 전체 (잠금 기록이 없으면 만듦 - _get_or_create_lock). None = Python 이
pub fn full_state(data: &Path, c: &rusqlite::Connection, aid: i64) -> Option<Value> {
    let (cfg, hl) = fresh_cfg()?;
    crate::lk::ensure_row(c, aid).ok()?;
    let mut out = crate::lock::state(&crate::lock::Sqlite(c), aid, now_us(), &cfg, &hl).ok()?;
    add_extras(data, aid, &mut out, &cfg).ok()?;
    Some(out)
}

#[cfg(test)]
mod t {
    use super::*;
    #[test]
    fn iso() {
        assert_eq!(iso_aware("2026-12-25T03:00:00+09:00").unwrap(), (crate::lock::days_from_civil(2026, 12, 24) * 86400 + 18 * 3600) as f64);
        assert!(iso_aware("2026-12-25T03:00:00").is_err());
        assert_eq!(iso_aware("2026-12-24T18:00:00.5Z").unwrap(), (crate::lock::days_from_civil(2026, 12, 24) * 86400 + 18 * 3600) as f64 + 0.5);
    }
}

// ══ EA 잠금 확인 GET /lock/status 를 Rust 가 직접 (data/rust_lockst.on 이 있을 때만 · 꺼진 채로 배포) ══
//   api/trade_lock_router.py lock_status 와 같게: 계좌 찾기 → EA 연결 표시(Python 에게 /internal/ea-mark) → 잠금 상태 전체
//   계좌마다 30초에 한 번은 Python 에게 그대로 넘김 → Python 이 그때 Rust 판단과 맞춰 봄 (services/lock_shadow.py)
//   Python 이 다르다고 하면(/rs/lock/off) · 잠금 설정이 Python 과 다르면 Rust 는 손을 뗌 (서버를 다시 켤 때까지)

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static OFF: AtomicBool = AtomicBool::new(false);
/// 데이터 폴더 (main 이 켤 때 넣음)
pub static DATA: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static LAST_PY: Mutex<Option<HashMap<String, std::time::Instant>>> = Mutex::new(None);
pub static DIRECT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn direct_on(data: &Path) -> bool {
    data.join("rust_lockst.on").exists() && !OFF.load(Ordering::SeqCst)
}

pub fn turn_off(why: &str) {
    if !OFF.swap(true, Ordering::SeqCst) {
        eprintln!("[rs lock] EA 잠금 확인을 Python 에게 돌려줌: {why}");
    }
}

/// Python 이 보낸 잠금 설정이 Rust 가 settings.json 에서 읽은 것과 같은지 (다르면 손을 뗌)
pub fn check_cfg(data: &Path, cfg: &Value, hl: &[String]) {
    if !data.join("rust_lockst.on").exists() || OFF.load(Ordering::SeqCst) {
        return;
    }
    match my_cfg(data) {
        Some((c, h)) if &c == cfg && h == hl => {}
        _ => turn_off("잠금 설정이 Python 과 다름"),
    }
}

/// lock_cfg() · key_events.words() 를 settings.json 에서
pub(crate) fn my_cfg(data: &Path) -> Option<(Value, Vec<String>)> {
    let st = crate::settings::get(data).ok()?;
    let cfg = st.get("lock")?.clone();
    let hl = match st.get("events").and_then(|e| e.get("highlight")) {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.iter().map(|x| x.as_str().map(String::from)).collect::<Option<Vec<_>>>()?.into_iter().filter(|w| !w.trim_matches(crate::tgset::py_space).is_empty()).collect(),
        Some(v) if !crate::pyfmt::truthy(Some(v)) => vec![],
        _ => return None,
    };
    Some((cfg, hl))
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(&s[i + 1..i + 3], 16) { Ok(x) => { out.push(x); i += 2; } Err(_) => out.push(b'%') }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn q_get(pq: &str, k: &str) -> Option<String> {
    let q = pq.split_once('?')?.1;
    q.split('&').filter_map(|kv| kv.split_once('=').or(Some((kv, "")))).filter(|(a, _)| pct_decode(a) == k).map(|(_, v)| pct_decode(v)).last()
}

/// 직접 답 (None = Python 에게 넘김)
pub async fn lock_status(data: &Path, http: &reqwest::Client, py: &str, num: &str, pq: &str, ua: &str) -> Option<Value> {
    if !direct_on(data) {
        return None;
    }
    {
        let mut g = LAST_PY.lock().ok()?;
        let m = g.get_or_insert_with(HashMap::new);
        let due = m.get(num).map(|t| t.elapsed().as_secs() >= 30).unwrap_or(true);
        if due && !crate::nopy() {                         // 🦀 Python 없이 켰으면 맞춰 볼 Python 이 없음 - 늘 Rust
            m.insert(num.to_string(), std::time::Instant::now());
            return None;                                   // 30초에 한 번은 Python (맞춰 보기 · 설정 받기)
        }
    }
    let (d, n) = (data.to_path_buf(), num.to_string());
    let r = tokio::task::spawn_blocking(move || -> Option<(i64, bool, Value)> {
        let (cfg, hl) = my_cfg(&d)?;
        let c = rusqlite::Connection::open(d.join("traderos.db")).ok()?;
        c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
        let (aid, le): (i64, Option<bool>) = c.query_row("SELECT id, lock_enabled FROM accounts WHERE account_number = ?", [&n], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
        crate::lk::ensure_row(&c, aid).ok()?;
        let mut out = crate::lock::state(&crate::lock::Sqlite(&c), aid, now_us(), &cfg, &hl).ok()?;
        add_extras(&d, aid, &mut out, &cfg).ok()?;
        Some((aid, le.unwrap_or(false), out))
    }).await.ok()??;
    let (aid, lock_enabled, out) = r;
    // EA 연결 표시 (관리 화면 · 예전 EA 알림) - Python 메모리에 (services/ea_status.mark)
    let ea = q_get(pq, "ea");
    let src = q_get(pq, "src");
    let ua = ua.to_lowercase();
    let browser = ["mozilla", "dart", "okhttp", "cfnetwork"].iter().any(|x| ua.contains(x));
    if !crate::ea::on(data) && src.as_deref() != Some("web") && (ea.as_deref().map(|x| !x.is_empty()).unwrap_or(false) || !browser) {
        let body = json!({"account_id": aid, "ea": ea, "account_number": num, "notify": lock_enabled, "ip": "127.0.0.1"});
        let (http, py) = (http.clone(), py.to_string());
        tokio::spawn(async move {
            if !crate::nopy() { let _ = http.post(format!("{py}/internal/ea-mark")).json(&body).timeout(std::time::Duration::from_secs(10)).send().await; }
        });
    }
    DIRECT.fetch_add(1, Ordering::Relaxed);
    Some(out)
}

pub fn q_get_pub(pq: &str, k: &str) -> Option<String> {
    q_get(pq, k)
}
