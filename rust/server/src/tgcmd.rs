//! 💬 Rust 가 직접 처리하는 텔레그램 명령 (텔레그램 2단계 - 가벼운 것부터)
//!   /노트 · /notes (보기만 - /노트 추가 · 도움말은 Python) : services/notes.py cmd · _tg 와 같은 글
//!   /도움말 · /help (목차만 - 찾기 · 문서 보기는 Python) : services/telegram_help.py index
//!   /기부 · /donate (보기만 - 넣기 · 지우기 · 기부 몫은 Python) : services/donation.py board
//! 조금이라도 애매하면 None → Python 에게 넘김 (원래 처리 그대로)

use std::path::Path;

use regex::Regex;
use serde_json::Value;

/// Python str.isspace 와 같은 빈칸
fn py_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r' | '\x1c' | '\x1d' | '\x1e' | '\x1f' | ' ' | '\u{85}' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(py_space)
}

pub(crate) fn py_strip_pub(s: &str) -> String {
    py_strip(s).to_string()
}

fn py_split(s: &str) -> Vec<&str> {
    s.split(py_space).filter(|x| !x.is_empty()).collect()
}

/// Python html.escape (quote=True)
pub(crate) fn esc_pub(s: &str) -> String {
    esc(s)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

const BOOKS: [(&str, &str, &str, &str); 4] = [
    ("me", "notes.md", "📘", "내 노트"),
    ("mudda", "notes_mudda.md", "📗", "무따기"),
    ("pro", "notes_mudda_pro.md", "📙", "무따기 프로"),
    ("jikill", "notes_jikill.md", "🎓", "지킬님"),
];

fn sections(text: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in text.split('\n') {
        if let Some(t) = line.strip_prefix("## ") {
            out.push((py_strip(t).to_string(), vec![]));
        } else if !py_strip(line).is_empty() {
            if out.is_empty() {
                out.push((String::new(), vec![]));
            }
            out.last_mut().unwrap().1.push(line.to_string());
        }
    }
    out
}

fn render(sec: &[(String, Vec<String>)], only: Option<u64>, icon: &str, name: &str) -> String {
    let img = Regex::new(r"!\[([^\]]*)\]\(img:[^)]+\)").unwrap();
    let bold = Regex::new(r"\*\*(.+?)\*\*").unwrap();
    let hl = Regex::new(r"==(.+?)==").unwrap();
    let color = Regex::new(r"\{(?:빨강|초록|파랑|주황|노랑|보라):(.+?)\}").unwrap();
    let mut l = vec![format!("{icon} <b>{name}</b>")];
    for (i, (title, lines)) in sec.iter().enumerate() {
        let i = i as u64 + 1;
        if let Some(o) = only {
            if o != 0 && i != o {
                continue;
            }
        }
        l.push(if title.is_empty() { String::new() } else { format!("\n<b>{i}. {}</b>", esc(title)) });
        for ln in lines {
            let s = img.replace_all(py_strip(ln), "🖼 ${1} (웹 노트에서)").to_string();
            let s = esc(&s);
            let s = bold.replace_all(&s, "<b>${1}</b>").to_string();
            let s = hl.replace_all(&s, "<u>${1}</u>").to_string();
            let s = color.replace_all(&s, "<b>${1}</b>").to_string();
            l.push(match s.strip_prefix("- ") {
                Some(rest) => format!("• {rest}"),
                None => format!("  {s}"),
            });
        }
    }
    l.push("\n<i>/노트 3 = 3번 묶음만 · /노트 무따기 · /노트 프로 · /노트 지킬 = 다른 노트 · /노트 추가 내용 = 메모에 한 줄 · 웹 📘 노트 탭에서 고치기</i>".into());
    l.join("\n")
}

/// /노트 [지킬|프로|무따기 [프로]] [번호] → 보낼 글 (None = Python 에게)
pub fn notes(data: &Path, arg: &str) -> Option<String> {
    if !arg.is_ascii() && arg.chars().any(|c| c.is_numeric() && !c.is_ascii_digit()) {
        return None;                                   // 이상한 숫자 글자 - Python 이 (오류 답까지 같게)
    }
    let mut a = py_strip(arg).to_string();
    if a.starts_with("추가") || a.starts_with("add") {
        return None;                                   // 쓰기는 Python
    }
    let mut book = "me";
    let w = py_split(&a);
    let w0 = w.first().copied().unwrap_or("");
    let rest = |n: usize, w: &[&str]| w[n.min(w.len())..].join(" ");
    if ["지킬", "지킬님", "jikill"].contains(&w0) {
        book = "jikill";
        a = rest(1, &w);
    } else if ["프로", "무따기프로", "pro"].contains(&w0) {
        book = "pro";
        a = rest(1, &w);
    } else if ["무따기", "mudda"].contains(&w0) {
        book = "mudda";
        a = rest(1, &w);
        let w2 = py_split(&a);
        if w2.first().map(|x| *x == "프로" || *x == "pro").unwrap_or(false) {
            book = "pro";
            a = rest(1, &w2);
        }
    }
    let only = if !a.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) {
        if a.len() > 15 { return None; }
        Some(a.parse::<u64>().ok()?)
    } else {
        None
    };
    // 예전 노트 나누기가 필요하거나 파일이 없으면 (기본 글) Python
    if !data.join("notes_jikill.md").exists() && data.join("notes.md").exists() {
        return None;
    }
    let (_, file, icon, name) = BOOKS.iter().find(|b| b.0 == book)?;
    let text = String::from_utf8(std::fs::read(data.join(file)).ok()?).ok()?.replace("\r\n", "\n").replace('\r', "\n");
    let out = render(&sections(&text), only, icon, name);
    if out.chars().count() > 3900 {
        return None;                                   // 길면 묶음마다 나눠 보내는 건 Python
    }
    Some(out)
}

/// 📖 /도움말 목차 (telegram_help.index) → (글, 버튼)
pub(crate) fn help_index() -> (String, Value) {
    let ps: Vec<(String, String)> = crate::guide_pages().into_iter().filter(|(n, _)| n != "README").collect();
    let mut rows: Vec<Value> = Vec::new();
    let mut row: Vec<Value> = Vec::new();
    for (n, t) in ps {
        row.push(serde_json::json!({"text": t.chars().take(28).collect::<String>(), "callback_data": format!("hp:{n}")}));
        if row.len() == 2 {
            rows.push(Value::Array(std::mem::take(&mut row)));
        }
    }
    if !row.is_empty() {
        rows.push(Value::Array(row));
    }
    rows.push(serde_json::json!([{"text": "🌐 GitHub 에서 보기 (카페 공유용)", "url": format!("{}README.md", crate::GITHUB_GUIDE)}]));
    let text = "📖 <b>TraderOS 가이드</b>\n기능마다 무엇인지 · 켜고 끄는 법 · 실제 알림 예시를 적었어요.\n\
처음이라면 <b>처음 시작하기 → 거래 잠금 → 실시간 현황</b> 순서로 보세요.\n\n\
<i>명령 뒤에 '도움말'을 붙이면 그 기능 설명이 바로 나와요. 예: /증거금 도움말</i>".to_string();
    (text, serde_json::json!({"inline_keyboard": rows}))
}

const DONATE_HELP: &str = "기록 넣기: <code>/기부 30000 굿네이버스</code> (지금 시각) · <code>/기부 12/16 21:10 3만원 메모</code> · <code>/기부 $5</code>\n\
지우기: <code>/기부 지우기 번호</code> · 웹 📅 손익 탭 아래 🤝 기부 에서 고치기도 돼요\n\
기부 몫(출금한 돈의 %): <code>/기부 했음</code> · <code>/기부 켜기</code> · <code>끄기</code> · <code>/기부 비율 10</code>";

fn money(v: f64, cur: &str) -> String {
    if cur == "USD" { format!("${}", crate::retrace::comma(v, 2)) } else { format!("{}원", crate::retrace::comma(v, 0)) }
}

fn sum_txt(o: &Value) -> String {
    let parts: Vec<String> = ["KRW", "USD"].iter().filter_map(|c| o.get(*c).and_then(|v| v.as_f64()).map(|v| money(v, c))).collect();
    if parts.is_empty() { "0원".into() } else { parts.join(" + ") }
}

/// 🤝 /기부 보기 (donation.board) - 기부 몫을 켜 두었으면 Python (출금 기록 · 원화 계산이 섞임)
fn donation_board(data: &Path) -> Option<String> {
    let st: Value = match std::fs::read(data.join("settings.json")) {
        Ok(b) => serde_json::from_slice(&b).ok()?,
        Err(_) => Value::Null,
    };
    match st.get("pnl").and_then(|p| p.get("donate_enabled")) {
        None | Some(Value::Bool(false)) | Some(Value::Null) => {}
        _ => return None,
    }
    let v = crate::donations_value(data)?;
    let rows = v["rows"].as_array()?;
    let t = &v["total"];
    let mut l = vec![
        "🤝 <b>기부 기록</b>".to_string(),
        format!("이번 달 <b>{}</b> · 올해 <b>{}</b> · 전체 <b>{}</b> ({}번)", sum_txt(&t["month"]), sum_txt(&t["year"]), sum_txt(&t["all"]), rows.len()),
    ];
    if rows.is_empty() {
        l.push("\n아직 기록이 없어요.".into());
    } else {
        l.push(String::new());
        for (n, r) in rows.iter().take(10).enumerate() {
            let at = r["at"].as_str()?;
            let (d, tm) = at.split_once('T')?;
            if tm.contains('T') {
                return None;
            }
            let ymd: Vec<&str> = d.split('-').collect();
            if ymd.len() != 3 {
                return None;
            }
            let memo = match r.get("memo") {
                Some(Value::String(m)) if !m.is_empty() => format!(" · {}", esc(m)),
                None | Some(Value::Null) | Some(Value::String(_)) => String::new(),
                _ => return None,
            };
            l.push(format!("{}. {}. {}. {} {} · <b>{}</b>{}", n + 1, ymd[0], ymd[1], ymd[2], tm, money(r["amount"].as_f64()?, r["cur"].as_str()?), memo));
        }
        if rows.len() > 10 {
            l.push(format!("… 나머지 {}개는 웹 📅 손익 탭 아래", rows.len() - 10));
        }
    }
    l.push(String::new());
    l.push(DONATE_HELP.into());
    Some(l.join("\n"))
}

/// 메인 대화방의 명령 → (방, 소문자 글, 나머지 인자) - 고정 안내 · 다른 방 · '도움말' 붙은 것은 None
pub fn command(u: &Value, main_chat: &str) -> Option<(String, String, String)> {
    let msg = u.get("message")?;
    let chat = msg.get("chat")?;
    let cid = match chat.get("id")? {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    if cid != main_chat || msg.get("pinned_message").is_some() {
        return None;
    }
    let raw = py_strip(msg.get("text")?.as_str()?);
    if !raw.is_ascii() && raw.chars().any(|c| c.is_uppercase() && !c.is_ascii()) {
        return None;
    }
    let w = py_split(raw);
    if w.len() >= 2 && ["도움말", "help"].contains(&w[1].to_lowercase().as_str()) {
        return None;
    }
    let arg = match raw.find(py_space) {
        Some(i) => raw[i..].trim_start_matches(py_space).to_string(),
        None => String::new(),
    };
    Some((cid, raw.to_lowercase(), arg))
}

/// 시세가 필요한 명령 (기다려야 함) - 지금은 /되돌림 (인자 없이) · 메인 대화방
pub fn wants_live(u: &Value, main_chat: &str) -> Option<(String, &'static str)> {
    let msg = u.get("message")?;
    let chat = msg.get("chat")?;
    let cid = match chat.get("id")? {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    if cid != main_chat || msg.get("pinned_message").is_some() {
        return None;
    }
    let raw = py_strip(msg.get("text")?.as_str()?);
    let text = raw.to_lowercase();
    if (text.starts_with("/되돌림") || text.starts_with("/retrace")) && py_split(raw).len() == 1 {
        return Some((cid, "retrace"));
    }
    None
}

/// 이 메시지를 Rust 가 처리할지 - (방, 보낼 글, 버튼) · 메인 대화방의 /노트 · /도움말(목차) · /기부(보기)
pub fn decide(data: &Path, u: &Value, main_chat: &str, alert_ok: bool) -> Option<(String, String, Option<Value>)> {
    let msg = u.get("message")?;
    let chat = msg.get("chat")?;
    let cid = match chat.get("id")? {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    if cid != main_chat || msg.get("pinned_message").is_some() {
        return None;
    }
    let raw = py_strip(msg.get("text")?.as_str()?);
    let text = raw.to_lowercase();
    let w = py_split(raw);
    // Python 명령 고르는 순서에서 이 셋보다 앞서 잡히는 것이 없는지: /묶기 · /batch 만 /노트 앞 (겹치지 않음)
    if text.starts_with("/도움말") || text.starts_with("/help") {
        if w.len() != 1 {
            return None;                               // 찾기 · 문서 보기는 Python
        }
        let (t, kb) = help_index();
        return Some((cid, t, Some(kb)));
    }
    if text.starts_with("/문구") || text.starts_with("/phrases") {
        // 📝 /문구 종류 고르기 (src/tgguide.rs) - 보기만
        if w.len() >= 2 && ["도움말", "help"].contains(&w[1].to_lowercase().as_str()) {
            return None;
        }
        let (t, kb) = crate::tgguide::ph_menu(data)?;
        return Some((cid, t, Some(kb)));
    }
    if text.starts_with("/무작위") || text.starts_with("/random") || text.starts_with("/지침") || text.starts_with("/guide") {
        // 📌 /무작위 · /지침 [무작위 · 규칙] 보기 (src/tgguide.rs)
        if w.len() >= 2 && ["도움말", "help"].contains(&w[1].to_lowercase().as_str()) {
            return None;
        }
        if text.starts_with("/무작위") || text.starts_with("/random") {
            let st = crate::settings::get(data).ok()?;
            let (t, kb) = crate::tgguide::random_view(&st)?;
            return Some((cid, t, Some(kb)));
        }
        let arg = match raw.find(py_space) { Some(i) => raw[i..].trim_start_matches(py_space).to_string(), None => String::new() };
        let (t, kb) = crate::tgguide::cmd(data, &arg)?;
        return Some((cid, t, Some(kb)));
    }
    if text.starts_with("/지표") || text.starts_with("/events") {
        // 📅 이번 주 지표 (src/tgev.rs) - Rust 가 지표를 받고 있을 때만 (받기 상태를 알아서)
        if w.len() >= 2 && ["도움말", "help"].contains(&w[1].to_lowercase().as_str()) {
            return None;                               // '/지표 도움말' - 기능 가이드는 Python
        }
        let arg = match raw.find(py_space) { Some(i) => raw[i..].trim_start_matches(py_space).to_string(), None => String::new() };
        let key_only = arg.contains("주요") || arg.to_lowercase().contains("key");
        let (t, kb) = crate::tgev::view(data, key_only, crate::tgev::now_s())?;
        return Some((cid, t, Some(kb)));
    }
    if (text.starts_with("/근거") || text.starts_with("/reasons")) && !text.starts_with("/근거방") {
        // 🏷 /근거 [기간] (src/rr.rs) - 근거 없는 거래 목록
        if w.len() >= 2 && ["도움말", "help"].contains(&w[1].to_lowercase().as_str()) {
            return None;
        }
        let arg = match raw.find(py_space) { Some(i) => raw[i..].trim_start_matches(py_space).to_string(), None => String::new() };
        let (t, kb) = crate::rr::cmd_view(data, &arg, crate::tgev::now_s())?;
        return Some((cid, t, kb));
    }
    if text.starts_with("/중요도") || text.starts_with("/alerts") {
        if w.len() != 1 || !alert_ok {
            return None;                               // 긴급방 · 반복 바꾸기, 알림 목록이 다를 때는 Python
        }
        let st: Value = match std::fs::read(data.join("settings.json")) {
            Ok(b) => serde_json::from_slice(&b).ok()?,
            Err(_) => Value::Null,
        };
        let (t, kb) = crate::alerts::view(&st)?;
        return Some((cid, t, Some(kb)));
    }
    if text.starts_with("/역방향") || text.starts_with("/countertrend") {
        if w.len() != 1 {
            return None;
        }
        return Some((cid, crate::alerts::countertrend_view(data)?, None));
    }
    if text.starts_with("/목표") || text.starts_with("/target") {
        if w.len() != 1 {
            return None;
        }
        let st: Value = match std::fs::read(data.join("settings.json")) {
            Ok(b) => serde_json::from_slice(&b).ok()?,
            Err(_) => Value::Null,
        };
        // 계좌 목록 (Python select(Account) - 저장된 순서)
        let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let mut q = c.prepare("SELECT id, account_number, archived FROM accounts").ok()?;
        let accs: Vec<(i64, String, bool)> = q.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get::<_, Option<i64>>(2)?.unwrap_or(0) != 0)))
            .ok()?.collect::<rusqlite::Result<_>>().ok()?;
        return Some((cid, crate::alerts::target_view(&st, data, &accs)?, None));
    }
    for (pre, en, f) in [("/자동손절", "/autosl", crate::alerts::auto_sl_view as fn(&Value) -> Option<String>), ("/물타기", "/noavg", crate::alerts::no_avg_view),
                           ("/손절없음", "/nosl", crate::alerts::nosl_view), ("/트레일", "/trail", crate::alerts::trail_view),
                           ("/체결차트", "/tradechart", crate::alerts::trade_chart_view), ("/장기", "/matouch", crate::alerts::ma_touch_view),
                           ("/쌍봉", "/double", crate::alerts::double_view)] {
        if text.starts_with(pre) || text.starts_with(en) {
            if w.len() != 1 {
                return None;                           // 설정 바꾸기는 Python
            }
            let st: Value = match std::fs::read(data.join("settings.json")) {
                Ok(b) => serde_json::from_slice(&b).ok()?,
                Err(_) => Value::Null,
            };
            return Some((cid, f(&st)?, None));
        }
    }
    if text.starts_with("/알림방") || text.starts_with("/alertroom") {
        if w.len() != 1 || !alert_ok {
            return None;                               // 추가 · 지우기, 알림 목록이 다를 때는 Python
        }
        let st: Value = match std::fs::read(data.join("settings.json")) {
            Ok(b) => serde_json::from_slice(&b).ok()?,
            Err(_) => Value::Null,
        };
        let (t, kb) = crate::alerts::rooms_view(&st)?;
        return Some((cid, t, Some(kb)));
    }
    if text.starts_with("/기부") || text.starts_with("/donate") {
        if w.len() != 1 {
            return None;                               // 넣기 · 지우기 · 기부 몫은 Python
        }
        return Some((cid, donation_board(data)?, None));
    }
    if !(text.starts_with("/노트") || text.starts_with("/notes")) {
        return None;
    }
    if w.len() >= 2 && ["도움말", "help"].contains(&w[1].to_lowercase().as_str()) {
        return None;                                   // '/노트 도움말' - Python (가이드)
    }
    if !raw.is_ascii() && raw.chars().any(|c| c.is_uppercase() && !c.is_ascii()) {
        return None;                                   // 대소문자 바꾸기가 Python 과 다를 수 있는 글자
    }
    // raw.split(None, 1)[1]
    let arg = match raw.find(py_space) {
        Some(i) => raw[i..].trim_start_matches(py_space).to_string(),
        None => String::new(),
    };
    Some((cid, notes(data, &arg)?, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strip() {
        assert_eq!(py_strip("\x1c a \u{3000}"), "a");
        assert_eq!(esc("<a href='x'>&\""), "&lt;a href=&#x27;x&#x27;&gt;&amp;&quot;");
    }
}
