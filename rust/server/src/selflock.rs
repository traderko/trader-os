//! 🔒 스스로 잠그기 - 텔레그램 /잠금 (/lock) · lk: 버튼 (services/self_lock.py 와 같은 글)
//!   잠그기는 src/lk.rs manual (POST /lock/manual-lock 과 같은 일) · 꺼진 채 - data/rust_selflock.on 이 있을 때만
use serde_json::{json, Value};
use std::path::Path;

const CHOICES: [(&str, &str); 4] = [("30", "30분"), ("60", "1시간"), ("120", "2시간"), ("day", "오늘 끝까지")];

pub fn on(data: &Path) -> bool {
    data.join("rust_selflock.on").exists()
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// None = 숫자가 아님 (Python ValueError)
fn minutes_of(choice: &str) -> Option<i64> {
    if choice == "day" {
        let now = now_s();
        let nds = crate::withdraw::next_day_start(now) as f64;
        return Some((((nds - now) / 60.0).ceil() as i64).max(1));
    }
    if choice.is_empty() || !choice.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let t = choice.trim_start_matches('0');
    Some(if t.is_empty() { 0 } else { t.parse::<i64>().unwrap_or(i64::MAX) })
}

fn label_of(choice: &str) -> String {
    if choice == "day" {
        return "오늘 끝까지".into();
    }
    let m: i64 = choice.parse().unwrap_or(0);
    if m >= 60 { format!("{}시간{}", m / 60, if m % 60 != 0 { format!(" {}분", m % 60) } else { String::new() }) } else { format!("{m}분") }
}

fn accounts(data: &Path, only: Option<&str>) -> Option<Vec<(i64, String)>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut q = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY id").ok()?;
    let rows: Vec<(i64, String)> = q.query_map([], |r| {
        let n: rusqlite::types::Value = r.get(1)?;
        Ok((r.get::<_, i64>(0)?, match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, _ => String::new() }))
    }).ok()?.filter_map(|x| x.ok()).collect();
    Some(rows.into_iter().filter(|(_, n)| only.map(|o| o == n).unwrap_or(true)).collect())
}

fn pick_markup(only: Option<&str>) -> Value {
    let o = only.map(|x| format!(":{x}")).unwrap_or_default();
    json!({"inline_keyboard": [
        CHOICES.iter().map(|(c, lab)| json!({"text": lab, "callback_data": format!("lk:ask:{c}{o}")})).collect::<Vec<_>>(),
        [{"text": "그만두기", "callback_data": "lk:no"}],
    ]})
}

fn kst_md_hm(t: f64) -> String {
    let s = (t + 9.0 * 3600.0).floor() as i64;
    let (_, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{m:02}/{d:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
}

fn is_digits(x: &str) -> bool {
    !x.is_empty() && x.chars().all(|c| c.is_ascii_digit())
}

/// /잠금 [분] [계좌] → (글, 버튼)
pub fn cmd(data: &Path, arg: &str) -> Option<(String, Option<Value>)> {
    let w: Vec<&str> = arg.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect();
    if w.iter().any(|x| !x.is_ascii() && x.chars().all(|c| c.is_numeric())) {
        return None;
    }
    let only = w.iter().find(|x| is_digits(x) && x.len() >= 6).copied();
    if let Some(m) = w.iter().find(|x| is_digits(x) && x.len() < 6) {
        return ask(data, m, only);
    }
    let accs = accounts(data, only)?;
    let who = if accs.is_empty() { "잠금을 켠 계좌 없음".to_string() } else { accs.iter().map(|a| a.1.clone()).collect::<Vec<_>>().join(", ") };
    Some((format!("🔒 <b>스스로 잠그기</b> · {who}\n정한 시간 동안 거래를 잠급니다. <b>확인 문구로도 못 풀고</b> 시간이 지나야만 풀립니다.\n<i>분을 직접: /잠금 90</i>"), Some(pick_markup(only))))
}

/// _ask → (글, 버튼) · 버튼 없으면 잘못 넣은 것 알림
pub fn ask(data: &Path, choice: &str, only: Option<&str>) -> Option<(String, Option<Value>)> {
    let Some(mins) = minutes_of(choice) else { return Some(("분을 숫자로 적어 주세요. 예: /잠금 90".into(), None)) };
    let (cfg, _) = crate::lk::fresh_cfg()?;
    let mx = cfg.get("manual_lock_max_minutes")?.as_i64()?;
    if mins < 1 || mins > mx {
        return Some((format!("1~{mx}분 사이로 잠글 수 있습니다. (최대는 관리 화면 '수동 잠금 최대 시간')"), None));
    }
    let until = now_s() + mins as f64 * 60.0;
    let accs = accounts(data, only)?;
    let o = only.map(|x| format!(":{x}")).unwrap_or_default();
    let text = format!("🔒 <b>{}</b> 잠글까요? ({}까지)\n{}\n⚠️ 그 전에는 확인 문구로도 풀 수 없습니다.",
                       if choice == "day" { label_of(choice) } else { label_of(&mins.to_string()) }, kst_md_hm(until),
                       accs.iter().map(|a| a.1.clone()).collect::<Vec<_>>().join(", "));
    Some((text, Some(json!({"inline_keyboard": [[{"text": "🔒 잠그기", "callback_data": format!("lk:go:{choice}{o}")}, {"text": "그만두기", "callback_data": "lk:no"}]]}))))
}

/// 잠그기 → 결과 줄들 (None = Python 에게 · 쓰기 전에만)
pub async fn lock(data: &Path, http: &reqwest::Client, py: &str, choice: &str, only: Option<&str>) -> Option<Vec<String>> {
    let mins = minutes_of(choice)?;
    crate::lk::fresh_cfg()?;
    let accs = accounts(data, only)?;
    if accs.iter().any(|(_, n)| n.parse::<i64>().is_err()) {
        return None;
    }
    let mut out = vec![];
    for (_, n) in accs {
        let num: i64 = n.parse().ok()?;
        match crate::lk::manual(data, http, py, &json!({"account_number": num, "minutes": mins})).await {
            crate::lk::Out::Ok(r) => {
                let u = r["locked_until"].as_str().unwrap_or("");
                let t = if u.len() >= 16 && u.is_ascii() { format!("{}/{} {}", &u[5..7], &u[8..10], &u[11..16]) } else { u.to_string() };
                out.push(format!("🔒 {n} · {t}까지{}", if r.get("kept").is_some() { " (이미 더 늦게까지 잠겨 있어 그대로)" } else { "" }));
            }
            crate::lk::Out::Status(400, m) => out.push(format!("{n} · 못 잠금: {m}")),
            _ => out.push(format!("{n} · 못 잠금: 잠그지 못했습니다 (잠시 뒤 다시)")),
        }
    }
    Some(out)
}

pub enum Btn {
    Send(String, Option<Value>),
    Edit(String, Option<Value>, String),
    Nothing,
}

/// self_lock.button
pub async fn button(data: &Path, http: &reqwest::Client, py: &str, d: &str) -> Option<Btn> {
    let p: Vec<&str> = d.split(':').collect();
    let act = p.get(1).copied().unwrap_or("");
    let only = p.get(3).copied();
    match act {
        "menu" => {
            let (t, kb) = cmd(data, "")?;
            Some(Btn::Send(t, kb))
        }
        "no" => Some(Btn::Edit("잠그지 않았습니다.".into(), None, "그만둠".into())),
        "ask" if p.len() > 2 => {
            let (t, kb) = ask(data, p[2], only)?;
            if kb.is_none() { Some(Btn::Send(t, None)) } else { Some(Btn::Edit(t, kb, String::new())) }
        }
        "go" if p.len() > 2 => {
            let lines = lock(data, http, py, p[2], only).await?;
            crate::lvl::force();
            Some(Btn::Edit(if lines.is_empty() { "잠글 계좌가 없습니다.".into() } else { lines.join("\n") }, None, "잠갔습니다".into()))
        }
        _ => Some(Btn::Nothing),
    }
}
