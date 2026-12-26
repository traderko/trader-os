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

/// 📘 노트 묶음 - 내 노트(notes.md) + data/notes_books.json 에 적은 묶음 (강의 · 글 정리 등)
///   묶음 이름은 코드에 두지 않음 (공개 저장소에 나가지 않게 - data/ 는 공개되지 않음)
///   notes_books.json = [{"key":"abc","file":"notes_abc.md","icon":"📗","name":"보일 이름","words":["/노트 뒤에 칠 말", …],"default":"## 처음 글\n"}, …]
#[derive(Clone, Debug)]
pub(crate) struct Book {
    pub key: String,
    pub file: String,
    pub icon: String,
    pub name: String,
    pub words: Vec<String>,
    pub default: String,
}

const ME_DEFAULT: &str = "## 나의 원칙\n- (여기에 지키고 싶은 원칙을 적어요)\n\n## 메모\n- 텔레그램 /노트 추가 내용 · 웹 ✏️ 고치기 로 더할 수 있어요\n";

pub(crate) fn books(data: &Path) -> Vec<Book> {
    let mut out = vec![Book { key: "me".into(), file: "notes.md".into(), icon: "📘".into(), name: "내 노트".into(), words: vec![], default: ME_DEFAULT.into() }];
    let Ok(b) = std::fs::read(data.join("notes_books.json")) else { return out };
    let Ok(Value::Array(a)) = serde_json::from_slice::<Value>(&b) else { return out };
    let st = |o: &Value, k: &str| o.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    for o in a.iter().take(12) {
        let (key, file) = (st(o, "key"), st(o, "file"));
        // 열쇠는 영문 · 숫자만, 파일은 data 바로 안의 notes_*.md 만 (다른 곳을 읽고 쓰지 않게)
        let key_ok = !key.is_empty() && key.len() <= 20 && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') && key != "me";
        let file_ok = file.starts_with("notes_") && file.ends_with(".md") && !file.contains(['/', '\\', ':']) && !file.contains("..");
        if !key_ok || !file_ok || out.iter().any(|x| x.key == key) {
            continue;
        }
        let name = { let n = st(o, "name"); if n.is_empty() { key.clone() } else { n } };
        let words: Vec<String> = o.get("words").and_then(|v| v.as_array()).map(|w| w.iter().filter_map(|x| x.as_str()).map(|x| py_strip(x).to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
        let icon = { let i = st(o, "icon"); if i.is_empty() { "📄".into() } else { i } };
        let default = { let d = st(o, "default"); if d.is_empty() { format!("## {name}\n") } else { d } };
        out.push(Book { key, file, icon, name, words, default });
    }
    out
}

pub(crate) fn book_of(data: &Path, key: Option<&str>) -> Book {
    let all = books(data);
    let want = key.unwrap_or("me");
    all.iter().find(|b| b.key == want).cloned().unwrap_or_else(|| all[0].clone())
}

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

fn render(sec: &[(String, Vec<String>)], only: Option<u64>, icon: &str, name: &str, others: &str) -> String {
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
    l.push(format!("\n<i>/노트 3 = 3번 묶음만{others} · /노트 추가 내용 = 메모에 한 줄 · 웹 📘 노트 탭에서 고치기</i>"));
    l.join("\n")
}

/// Python 글자 파일 쓰기 (Windows 는 줄바꿈이 \r\n 으로)
fn write_text(p: &Path, text: &str) -> Option<()> {
    let bytes = if cfg!(windows) { text.replace('\n', "\r\n") } else { text.to_string() };
    let tmp = std::path::PathBuf::from(format!("{}.tmp", p.to_string_lossy()));
    std::fs::write(&tmp, bytes).ok()?;
    std::fs::rename(&tmp, p).ok()
}

fn read_text(p: &Path) -> Result<String, ()> {
    let b = std::fs::read(p).map_err(|_| ())?;
    Ok(String::from_utf8(b).map_err(|_| ())?.replace("\r\n", "\n").replace('\r', "\n"))
}

/// 예전에 쓰던 노트 나누기 - 이제 하지 않음 (부르는 곳이 남아 있어서 그대로 둠)
pub(crate) fn notes_migrate(_data: &Path) -> Option<()> {
    Some(())
}

/// 파일이 없을 때 보일 기본 글
pub(crate) fn note_default(data: &Path, book: &str) -> String {
    book_of(data, Some(book)).default
}

fn notes_load(data: &Path, book: &str) -> Option<String> {
    let b = books(data).into_iter().find(|b| b.key == book)?;
    let p = data.join(&b.file);
    if !p.exists() {
        return Some(b.default);
    }
    read_text(&p).ok()
}

/// /노트 추가 내용 (notes.add_memo) - 보낼 글
fn notes_add(data: &Path, a: &str) -> Option<String> {
    let body = match a.find(py_space) { Some(i) => a[i..].trim_start_matches(py_space).to_string(), None => String::new() };
    if body.is_empty() {
        return Some("예: <code>/노트 추가 돌파봉 나오면 반대 포지션은 바로 정리</code>".into());
    }
    let text = notes_load(data, "me")?;
    let text = text.trim_end_matches('\n');
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64 + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(now.div_euclid(86_400));
    let item = format!("- {} ({m:02}/{d:02})", py_strip(&body));
    let last = text.rfind("\n## ");
    let memo_last = last.map(|i| py_strip(text[i + 4..].split('\n').next().unwrap_or("")) == "메모").unwrap_or(false);
    let mut t = text.to_string();
    if (text.starts_with("## 메모") && last.is_none()) || memo_last {
        t.push('\n');
    } else {
        t.push_str("\n\n## 메모\n");
    }
    t.push_str(&item);
    t.push('\n');
    // save - 나누기 확인 뒤 씀 (200,000자까지)
    let t: String = t.chars().take(200_000).collect();
    notes_migrate(data)?;
    write_text(&data.join("notes.md"), &t)?;
    Some(format!("📘 메모에 더했어요: {}", esc(&body)))
}

/// /노트 … 전부 (services/notes.py cmd) - 보낼 글들 · None = Python 에게
pub fn notes_cmd(data: &Path, arg: &str) -> Option<Vec<String>> {
    let a = py_strip(arg).to_string();
    if a.starts_with("추가") || a.starts_with("add") {
        return Some(vec![notes_add(data, &a)?]);
    }
    if !arg.is_ascii() && arg.chars().any(|c| c.is_numeric() && !c.is_ascii_digit()) {
        return None;                                   // 이상한 숫자 글자 - Python 이 (오류 답까지 같게)
    }
    let (book, only, sec) = notes_parse(data, &a)?;
    let all = books(data);
    let b = all.iter().find(|b| b.key == book)?;
    let others: String = all.iter().filter(|x| x.key != "me" && !x.words.is_empty()).map(|x| format!(" · /노트 {}", x.words[0])).collect();
    let others = if others.is_empty() { String::new() } else { format!("{others} = 다른 노트") };
    let (icon, name) = (b.icon.as_str(), b.name.as_str());
    let out = render(&sec, only, icon, name, &others);
    if out.chars().count() <= 3900 {
        return Some(vec![out]);
    }
    Some((1..=sec.len() as u64).map(|i| crate::rp::cut_n(&render(&sec, Some(i), icon, name, &others), 3900)).collect())
}

fn notes_parse(data: &Path, a0: &str) -> Option<(String, Option<u64>, Vec<(String, Vec<String>)>)> {
    let mut a = a0.to_string();
    let mut book = "me".to_string();
    // 묶음 이름 (notes_books.json 의 words) - 가장 길게 맞는 것 ('강의 프로' 가 '강의' 보다 먼저)
    let w: Vec<&str> = py_split(&a);
    let mut best: Option<(usize, String)> = None;
    for b in books(data).iter().filter(|b| b.key != "me") {
        for word in &b.words {
            let ww: Vec<&str> = py_split(word);
            if !ww.is_empty() && w.len() >= ww.len() && w[..ww.len()] == ww[..] && best.as_ref().map(|x| ww.len() > x.0).unwrap_or(true) {
                best = Some((ww.len(), b.key.clone()));
            }
        }
    }
    if let Some((n, k)) = best {
        book = k;
        a = w[n..].join(" ");
    }
    let book = book.as_str();
    let text = notes_load(data, book)?;
    let only = if !a.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) {
        if a.len() > 15 { return None; }
        Some(a.parse::<u64>().ok()?)
    } else {
        None
    };
    Some((book.to_string(), only, sections(&text)))
}

/// /노트 (한 메시지로 되는 것만 · 예전 decide 용) - None = Python 에게
pub fn notes(data: &Path, arg: &str) -> Option<String> {
    let v = notes_cmd(data, arg)?;
    if v.len() == 1 && !py_strip(arg).starts_with("추가") && !py_strip(arg).starts_with("add") { v.into_iter().next() } else { None }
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

pub(crate) const DONATE_HELP: &str = "기록 넣기: <code>/기부 30000 굿네이버스</code> (지금 시각) · <code>/기부 12/16 21:10 3만원 메모</code> · <code>/기부 $5</code>\n\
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
    let due = crate::tgcfg::due_txt(data);                      // 기부 몫을 켰으면 그 줄 (donation._due_txt)
    let v = crate::donations_value(data)?;
    let rows = v["rows"].as_array()?;
    let t = &v["total"];
    let mut l = vec![
        format!("{due}🤝 <b>기부 기록</b>"),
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
    if w.len() >= 2 && w[0].starts_with('/') && ["도움말", "help"].contains(&w[1].to_lowercase().as_str()) {
        // '/증거금 도움말' - 그 기능 가이드 (telegram_help.for_command) · 못 찾으면 그 명령이 원래대로
        let c0 = w[0].to_lowercase();
        let c0 = c0.split('@').next().unwrap_or("").to_string();
        if c0 != "/도움말" && c0 != "/help" {
            if let Some(n) = crate::help::page_for_command(c0.trim_start_matches('/')) {
                let (t, kb) = crate::help::view(&n);
                return Some((cid, t, Some(kb)));
            }
        }
    }
    if text.starts_with("/도움말") || text.starts_with("/help") {
        if w.len() != 1 {
            let arg = match raw.find(py_space) { Some(i) => raw[i..].trim_start_matches(py_space).to_string(), None => String::new() };
            let (t, kb) = crate::help::cmd(&arg);
            return Some((cid, t, Some(kb)));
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
            // 넣기 · 지우기 (src/tgcfg.rs) · 기부 몫은 Python
            let arg = match raw.find(py_space) { Some(i) => raw[i..].trim_start_matches(py_space).to_string(), None => String::new() };
            return match crate::tgcfg::donation(data, &arg)? {
                Err(m) if m.starts_with('\u{0}') => Some((cid, m[1..].to_string(), None)),
                Ok(head) => Some((cid, format!("{head}{}", donation_board(data)?), None)),
                Err(m) if m.starts_with("몇 번") => Some((cid, format!("{m}{}", donation_board(data)?), None)),
                Err(m) => Some((cid, m, None)),
            };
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

#[cfg(test)]
mod notes_book_tests {
    use super::*;

    #[test]
    fn books_from_data_json() {
        let d = std::env::temp_dir().join(format!("nb_t_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // 묶음 설정이 없으면 내 노트만
        assert_eq!(books(&d).len(), 1);
        let r = notes_cmd(&d, "").unwrap();
        assert!(r[0].contains("내 노트") && !r[0].contains("다른 노트"));
        std::fs::write(d.join("notes_books.json"), r###"[
          {"key":"aa","file":"notes_aa.md","icon":"📗","name":"강의","words":["강의","aa"],"default":"## 강의\n- (처음)\n"},
          {"key":"bb","file":"notes_bb.md","icon":"📙","name":"강의 프로","words":["프로","강의 프로","강의프로","bb"]},
          {"key":"cc","file":"../x.md","name":"나쁜 파일"},
          {"key":"me","file":"notes_me.md","name":"겹침"}
        ]"###).unwrap();
        let b = books(&d);
        assert_eq!(b.iter().map(|x| x.key.as_str()).collect::<Vec<_>>(), vec!["me", "aa", "bb"]);
        std::fs::write(d.join("notes_bb.md"), "## 하나\n- 프로 내용\n\n## 둘\n- 둘째\n").unwrap();
        // 가장 길게 맞는 말 ('강의 프로' → bb, '강의' → aa)
        assert!(notes_cmd(&d, "강의 프로").unwrap()[0].contains("📙 <b>강의 프로</b>"));
        assert!(notes_cmd(&d, "프로 2").unwrap()[0].contains("둘째") && !notes_cmd(&d, "프로 2").unwrap()[0].contains("프로 내용"));
        let a = notes_cmd(&d, "강의").unwrap();
        assert!(a[0].contains("📗 <b>강의</b>") && a[0].contains("(처음)"));
        assert!(a[0].contains("/노트 강의 · /노트 프로 = 다른 노트"));
        // 웹 · 저장 파일
        assert_eq!(crate::writes::note_file(&d, Some("bb")).1, "notes_bb.md");
        assert_eq!(crate::writes::note_file(&d, Some("cc")).1, "notes.md");
        assert_eq!(note_default(&d, "bb"), "## 강의 프로\n");
        let _ = std::fs::remove_dir_all(&d);
    }
}
