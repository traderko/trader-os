//! 🩺 텔레그램 /컨디션 (/condition) 보기 - services/weather_brief.py condition_text · cond_markup 와 같게
//!   기록 버튼(cond:…)은 그대로 Python
use serde_json::{json, Value};
use std::path::Path;

const COND: [(&str, &str); 3] = [("g", "😀 좋음"), ("n", "😐 보통"), ("b", "🤒 안 좋음")];

fn name(k: &str) -> Option<&'static str> {
    COND.iter().find(|x| x.0 == k).map(|x| x.1)
}

fn kst_today() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// DB 의 close_time (UTC, "YYYY-MM-DD HH:MM:SS[.f]") → 한국 날짜
fn kst_day(t: &str) -> Option<String> {
    let t = t.trim();
    if t.len() < 19 {
        return None;
    }
    let y: i64 = t[0..4].parse().ok()?;
    let mo: i64 = t[5..7].parse().ok()?;
    let d: i64 = t[8..10].parse().ok()?;
    let h: i64 = t[11..13].parse().ok()?;
    let mi: i64 = t[14..16].parse().ok()?;
    let rest = &t[19..];
    let off = match rest.find(['+', '-']) {
        Some(i) => {
            let o = &rest[i..];
            let sign = if o.starts_with('-') { -1 } else { 1 };
            let hh: i64 = o.get(1..3)?.parse().ok()?;
            let mm: i64 = o.get(4..6).unwrap_or("00").parse().ok()?;
            sign * (hh * 3600 + mm * 60)
        }
        None => 0,
    };
    let s = crate::lock::days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 - off + 9 * 3600;
    let (yy, mm, dd) = crate::lock::civil_from_days(s.div_euclid(86400));
    Some(format!("{yy:04}-{mm:02}-{dd:02}"))
}

fn pad(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n >= w { s.to_string() } else { format!("{s}{}", " ".repeat(w - n)) }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

pub fn markup(day: &str) -> Value {
    json!({"inline_keyboard": [COND.iter().map(|(k, v)| json!({"text": v, "callback_data": format!("cond:{k}:{day}")})).collect::<Vec<_>>()]})
}

/// (글, 버튼) - None = Python 에게 (기록 파일이 이상함 등)
pub fn view(data: &Path) -> Option<(String, Value)> {
    let recs: serde_json::Map<String, Value> = match std::fs::read(data.join("condition.json")) {
        Ok(b) => match serde_json::from_slice::<Value>(&b) { Ok(Value::Object(m)) => m, Ok(_) => return None, Err(_) => serde_json::Map::new() },
        Err(_) => serde_json::Map::new(),
    };
    let today = kst_today();
    let mut out = vec![format!("🩺 <b>컨디션</b> · 오늘: {}", match recs.get(&today) {
        None => "아직 기록 안 함",
        Some(Value::String(k)) => name(k).unwrap_or("아직 기록 안 함"),
        Some(_) => return None,
    })];
    if recs.is_empty() {
        out.push("\n아직 기록이 없습니다. 아래 버튼이나 아침 날씨 알림의 버튼으로 기록하면, 쌓인 뒤 컨디션별 손익을 보여 줍니다.".into());
        return Some((out.join("\n"), markup(&today)));
    }
    let mut days: Vec<String> = recs.keys().cloned().collect();
    days.sort();
    let days: Vec<String> = days[days.len().saturating_sub(60)..].to_vec();
    let lv = |d: &str| -> Option<&'static str> { recs.get(d)?.as_str().and_then(|k| COND.iter().find(|x| x.0 == k).map(|x| x.0)) };
    if days.iter().any(|d| lv(d).is_none()) {
        return None;                                       // 모르는 값 - Python (KeyError)
    }
    // 그날 손익 (모든 계좌) - close_time 은 UTC 로 저장
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut q = c.prepare("SELECT close_time, profit, commission FROM trades WHERE close_time IS NOT NULL").ok()?;
    let rows: Vec<(String, Option<f64>, Option<f64>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?.collect::<Result<_, _>>().ok()?;
    let mut pnl: std::collections::HashMap<String, f64> = Default::default();
    let mut order: Vec<String> = vec![];
    for (t, p, cm) in rows {
        let k = kst_day(&t)?;
        if days.contains(&k) {
            if !pnl.contains_key(&k) {
                order.push(k.clone());
            }
            *pnl.entry(k).or_insert(0.0) += p.unwrap_or(0.0) + cm.unwrap_or(0.0);
        }
    }
    let mut rows_t = vec![];
    for (k, nm) in COND {
        let ds: Vec<&String> = days.iter().filter(|d| lv(d) == Some(k)).collect();
        let traded = ds.iter().filter(|d| pnl.contains_key(d.as_str())).count();
        if !ds.is_empty() {
            let tot: f64 = ds.iter().map(|d| pnl.get(d.as_str()).copied().unwrap_or(0.0)).fold(0.0, |a, b| a + b);
            let avg = if traded > 0 { tot / traded as f64 } else { 0.0 };
            rows_t.push(format!("{} {:>3}일 · 손익 {} · 거래한 날 평균 {}", pad(nm, 6), ds.len(), crate::live::fc(tot, 0, true), crate::live::fc(avg, 0, true)));
        }
    }
    out.push(format!("\n<b>컨디션별 그날 손익</b> (최근 60일 기록, 모든 계좌)\n<pre>{}</pre>", esc(&rows_t.join("\n"))));
    let last: Vec<String> = days[days.len().saturating_sub(7)..].iter().rev()
        .map(|d| format!("{} {}{}", &d[5.min(d.len())..], name(lv(d).unwrap()).unwrap(), pnl.get(d.as_str()).map(|v| format!(" · {}", crate::live::fc(*v, 0, true))).unwrap_or_default())).collect();
    out.push(format!("<b>최근 기록</b>\n{}", last.join("\n")));
    Some((out.join("\n"), markup(&today)))
}
