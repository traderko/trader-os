//! 📖 /도움말 문서 버튼 (services/telegram_help.py view · to_html · _cut) - hp:<문서 이름>

use regex::{Captures, Regex};
use serde_json::{json, Value};
use std::sync::OnceLock;

const LIMIT: usize = 3600;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn esc_q(s: &str) -> String {
    esc(s).replace('"', "&quot;").replace('\'', "&#x27;")
}

struct Re {
    code: Regex,
    bold: Regex,
    ital: Regex,
    link: Regex,
    mdlink: Regex,
    comment: Regex,
    head: Regex,
    sep: Regex,
    item: Regex,
    nl3: Regex,
    links: Regex,
}

fn re() -> &'static Re {
    static R: OnceLock<Re> = OnceLock::new();
    R.get_or_init(|| Re {
        code: Regex::new(r"`([^`]+)`").unwrap(),
        bold: Regex::new(r"\*\*([^*]+)\*\*").unwrap(),
        ital: Regex::new(r"(^|[^*])\*([^*\s][^*]*)\*").unwrap(),
        link: Regex::new(r"\[([^\]]+)\]\(([^)\s]+)\)").unwrap(),
        mdlink: Regex::new(r"^[A-Za-z0-9_-]+\.md(#.*)?$").unwrap(),
        comment: Regex::new(r"(?s)<!--.*?-->").unwrap(),
        head: Regex::new(r"^(#{1,4})\s+(.*)$").unwrap(),
        sep: Regex::new(r"^\s*\|?\s*:?-{2,}").unwrap(),
        item: Regex::new(r"^(\s*)([-*]|\d+\.)\s+(.*)$").unwrap(),
        nl3: Regex::new(r"\n{3,}").unwrap(),
        links: Regex::new(r"\]\(([A-Za-z0-9_-]+)\.md").unwrap(),
    })
}

fn inline(t: &str) -> String {
    let r = re();
    let x = esc(t);
    let x = r.code.replace_all(&x, "<code>$1</code>").to_string();
    let x = r.bold.replace_all(&x, "<b>$1</b>").to_string();
    let x = r.ital.replace_all(&x, "$1<i>$2</i>").to_string();
    r.link.replace_all(&x, |c: &Captures| {
        let (txt, url) = (&c[1], &c[2]);
        if r.mdlink.is_match(url) {
            format!("<b>{txt}</b>")
        } else if url.starts_with("http") {
            format!("<a href=\"{}\">{txt}</a>", esc_q(url))
        } else {
            txt.to_string()
        }
    }).to_string()
}

/// Python str.strip() 공백
fn sp(c: char) -> bool {
    crate::tgset::py_space(c)
}

pub fn to_html(md: &str) -> String {
    let r = re();
    let md = r.comment.replace_all(md, "").replace('\r', "");
    let lines: Vec<&str> = md.split('\n').collect();
    let mut out: Vec<String> = vec![];
    let mut i = 0;
    while i < lines.len() {
        let ln = lines[i];
        if ln.starts_with("```") {
            let mut buf = vec![];
            i += 1;
            while i < lines.len() && !lines[i].starts_with("```") {
                buf.push(lines[i]);
                i += 1;
            }
            i += 1;
            out.push(format!("<pre>{}</pre>", esc(&buf.join("\n"))));
            continue;
        }
        if let Some(m) = r.head.captures(ln) {
            out.push(format!("{}{}<b>{}</b>", if out.is_empty() { "" } else { "\n" }, if m[1].len() == 1 { "📖 " } else { "▪️ " }, inline(&m[2])));
            i += 1;
            continue;
        }
        if ln.trim_start_matches(sp).starts_with('|') {
            let mut rows = vec![];
            while i < lines.len() && lines[i].trim_start_matches(sp).starts_with('|') {
                rows.push(lines[i]);
                i += 1;
            }
            let rows: Vec<&str> = rows.into_iter().filter(|x| !r.sep.is_match(x)).collect();
            let n = rows.len();
            for (k, row) in rows.iter().enumerate() {
                if k == 0 && n > 1 {
                    continue;
                }
                let cells: Vec<String> = row.trim_matches(sp).trim_matches('|').split('|').map(|c| c.trim_matches(sp).to_string()).collect();
                out.push("• ".to_string() + &cells.iter().filter(|c| !c.is_empty()).map(|c| inline(c)).collect::<Vec<_>>().join(" — "));
            }
            continue;
        }
        if ln.trim_start_matches(sp).starts_with('>') {
            let rest: String = ln.trim_start_matches(sp).chars().skip(1).collect();
            out.push(format!("<i>{}</i>", inline(rest.trim_matches(sp))));
            i += 1;
            continue;
        }
        if let Some(m) = r.item.captures(ln) {
            let mk = &m[2];
            let mark = if mk.chars().next().map(|c| c.is_numeric()).unwrap_or(false) { mk.to_string() } else { "•".into() };
            out.push(format!("{}{}", if m[1].is_empty() { format!("{mark} ") } else { "   ◦ ".to_string() }, inline(&m[3])));
            i += 1;
            continue;
        }
        if !ln.trim_matches(sp).is_empty() {
            out.push(inline(ln.trim_matches(sp)));
        }
        i += 1;
    }
    let text = out.join("\n");
    r.nl3.replace_all(&text, "\n\n").trim_matches(sp).to_string()
}

/// 길면 자름 (글자 수로 · Python 과 같게)
fn cut(text: &str) -> String {
    let ch: Vec<char> = text.chars().collect();
    if ch.len() <= LIMIT {
        return text.to_string();
    }
    let head: String = ch[..LIMIT].iter().collect();
    let rfind = |pat: &str| -> Option<usize> { head.rfind(pat).map(|b| head[..b].chars().count()) };
    let c = rfind("\n\n");
    let c = match c { Some(x) if x > LIMIT / 2 => Some(x), _ => rfind("\n") };
    // Python: rfind 가 -1 이면 text[:-1]
    let mut body: String = match c { Some(x) => ch[..x].iter().collect(), None => ch[..ch.len() - 1].iter().collect() };
    if body.matches("<pre>").count() > body.matches("</pre>").count() {
        let b = body.rfind("<pre>").unwrap();
        body.truncate(b);
    }
    body.trim_end_matches(sp).to_string() + "\n\n<i>… 길어서 여기까지. 나머지는 아래 'GitHub 에서 전체 보기'</i>"
}

/// hp:<이름> 버튼 - (글, 버튼) · 없는 문서는 목차
pub fn view(name: &str) -> (String, Value) {
    let ok = !name.is_empty() && name.chars().count() <= 40 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    let md = if ok { crate::guide_read(name) } else { None };
    let Some(md) = md else { return crate::tgcmd::help_index() };
    let text = cut(&to_html(&md));
    let titles: Vec<(String, String)> = crate::guide_pages();
    let mut seen: Vec<String> = vec![];
    let (mut row, mut rows): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
    for c in re().links.captures_iter(&md) {
        let n = c[1].to_string();
        if seen.contains(&n) || n == name {
            continue;
        }
        let Some(t) = titles.iter().find(|x| x.0 == n).map(|x| x.1.clone()) else { continue };
        seen.push(n.clone());
        row.push(json!({"text": t.chars().take(28).collect::<String>(), "callback_data": format!("hp:{n}")}));
        if row.len() == 2 {
            rows.push(Value::Array(std::mem::take(&mut row)));
        }
        if seen.len() >= 8 {
            break;
        }
    }
    if !row.is_empty() {
        rows.push(Value::Array(row));
    }
    rows.push(json!([{"text": "◀ 목차", "callback_data": "hp:README"}, {"text": "🌐 GitHub 에서 전체 보기", "url": format!("{}{name}.md", crate::GITHUB_GUIDE)}]));
    (text, json!({"inline_keyboard": rows}))
}
