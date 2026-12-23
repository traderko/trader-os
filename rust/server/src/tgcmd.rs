//! 💬 Rust 가 직접 처리하는 텔레그램 명령 (텔레그램 2단계 - 가벼운 것부터)
//!   /노트 · /notes (보기만 - /노트 추가 · 도움말은 Python) : services/notes.py cmd · _tg 와 같은 글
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

fn py_split(s: &str) -> Vec<&str> {
    s.split(py_space).filter(|x| !x.is_empty()).collect()
}

/// Python html.escape (quote=True)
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

/// 이 메시지를 Rust 가 처리할지 - (보낼 글) · 메인 대화방의 /노트 만
pub fn decide(data: &Path, u: &Value, main_chat: &str) -> Option<(String, String)> {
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
    if !(text.starts_with("/노트") || text.starts_with("/notes")) {
        return None;
    }
    let w = py_split(raw);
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
    Some((cid, notes(data, &arg)?))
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
