//! 🧱 텔레그램 구간매매 (services/telegram_grid.py parse · cmd_grid · button · cmd_grids · cmd_ktr · detail_text 그대로)
//!   /grid <한 줄> → 미리보기 + [✅ 주문 실행] (grid:go:<id>) · /grids · /ktr · grid:detail|detailr|pend|close|closeok · ktr:<종목>:<시세>
//!   계산 · 주문은 src/gp.rs (웹과 같음) · 주문하는 일이라 data/rust_grid.on 이 있을 때만
//!   Rust 가 못 하는 것 (OANDA 시세 · 하루 ATR · 120이평 · 단계별 설정 /grid 만 · Rust 가 모르는 미리보기 번호) 은 Python 이

use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

const PENDING_TTL: f64 = 600.0;

pub(crate) fn enabled(data: &Path) -> bool {
    data.join("rust_grid.on").exists()
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

const HELP: &str = "<b>/grid 구간매매</b>\n\
• <code>/grid 나스닥 매수 5% 5구간</code> - KTR 거래: 손실 5% 안에서 구간마다 랏 계산\n\
• <code>/grid 나스닥 매수 5% 5구간 여유0.5</code> - 손절을 마지막 구간에서 0.5 KTR 뒤로 (안 쓰면 기본 1)\n\
• <code>/grid 골드 매도 고정랏 0.1랏 5구간 손절6</code> - 고정 랏 분할: 같은 랏, 손절 6 KTR\n\
• <code>/grid 골드 매도 고정랏 0.1랏 5구간 손실5%</code> - 손절을 손실 %로 자동\n\
• <code>/grid 골드 매도 고정랏 0.1랏 손실5%</code> - 구간 수도 자동 (손절선과 여유를 두고 가장 많이)\n\
• <code>/grid 나스닥 매수 1% 손절가20430</code> - 주요 고점·저점을 손절가로, 그 안에 들어가는 구간 수 자동 (고정 랏 분할도 됨)\n\
더 넣을 수 있는 것: <code>아시아/유로/미장</code> <code>2분/5분/10분/1시간/2시간</code> (기본: 지금 장 · 2분), \
<code>차등</code> (KTR 거래 랏 배분), <code>oanda</code>, <code>ktr=62.4</code> (직접), \
<code>atr</code> (KTR 대신 하루 ATR - 그 시간봉 하루치 평균 봉 크기), <code>#계좌번호</code>\n\
미리보기를 보고 <b>주문 실행</b>을 눌러야 주문합니다. <code>/grid</code> 만 보내면 버튼으로 하나씩 고릅니다.\n\
• <code>/ktr 나스닥</code> - KTR 표   • <code>/grids</code> - 진행 중인 구간매매";

fn tf_kr(tf: &str) -> &'static str {
    match tf { "2m" => "2분", "5m" => "5분", "10m" => "10분", "1h" => "1시간", "2h" => "2시간", _ => "" }
}

fn tf_word(w: &str) -> Option<&'static str> {
    Some(match w {
        "2분" | "2m" | "m2" => "2m",
        "5분" | "5m" | "m5" => "5m",
        "10분" | "10m" | "m10" => "10m",
        "1시간" | "60분" | "1h" | "h1" => "1h",
        "2시간" | "120분" | "2h" | "h2" => "2h",
        _ => return None,
    })
}

fn sess_word(w: &str) -> Option<&'static str> {
    Some(match w {
        "아시아" | "아시아장" | "asia" => "asia",
        "유로" | "유로장" | "유럽" | "euro" => "euro",
        "미장" | "미국" | "미국장" | "뉴욕" | "us" => "us",
        _ => return None,
    })
}

/// 고정폭 글꼴에서 보이는 너비 (한글은 2칸)
fn w_(t: &str) -> usize {
    t.chars().map(|c| if (c as u32) > 0x1100 { 2 } else { 1 }).sum()
}

fn pad(t: &str, n: usize, right: bool) -> String {
    let sp = " ".repeat(n.saturating_sub(w_(t)));
    if right { format!("{sp}{t}") } else { format!("{t}{sp}") }
}

fn rj(t: &str, n: usize) -> String {
    let k = t.chars().count();
    if k >= n { t.to_string() } else { format!("{}{t}", " ".repeat(n - k)) }
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v { Some(Value::Number(n)) => n.as_f64(), Some(Value::Bool(b)) => Some(*b as i64 as f64), _ => None }
}

/// _fmt
fn fmt(v: Option<f64>, d: usize) -> String {
    match v { None => "-".into(), Some(x) => crate::live::fc(x, d, false) }
}

/// _k
fn k_(v: Option<f64>) -> String {
    match v { None => "-".into(), Some(x) => crate::live::fc(x, if x >= 100.0 { 1 } else if x >= 1.0 { 2 } else { 4 }, false) }
}

pub(crate) fn g_pub(x: f64) -> String {
    crate::pyfmt::g(x)
}

fn g(x: f64) -> String {
    crate::pyfmt::g(x)
}

pub(crate) fn label_of(st: &Value, key: &str) -> String {
    let x = crate::zn::group_info(st, key);
    x.get("label").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_else(|| key.to_string())
}

/// _group - 종목 묶음 key
fn group(st: &Value, word: &str) -> Option<String> {
    let w = word.to_lowercase();
    let via = crate::syms::group_of(st, word);
    for (key, names) in crate::syms::groups(st) {
        let x = crate::zn::group_info(st, &key);
        let label = x.get("label").map(crate::settings::py_str).unwrap_or_default();
        let mut all = vec![key.clone(), label];
        all.extend(names);
        if all.iter().any(|n| !n.is_empty() && n.to_lowercase() == w) || via.as_deref() == Some(key.as_str()) {
            return Some(key);
        }
    }
    None
}

pub(crate) struct Parsed {
    pub body: Map<String, Value>,
    pub sym: Option<String>,
    pub tf: String,
    pub sess: Option<String>,
    pub src: String,
    pub ktr: Option<f64>,
    pub account: Option<String>,
    pub bad: Vec<String>,
    pub atr: bool,
}

fn rx(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

/// parse - '/grid' 뒤 글자
pub(crate) fn parse(st: &Value, args: &str) -> Parsed {
    let mut b = Map::new();
    b.insert("side".into(), Value::Null);
    b.insert("mode".into(), json!("ktr"));
    b.insert("method".into(), json!("equal"));
    b.insert("stop_mode".into(), json!("ktr"));
    let mut o = Parsed { body: b, sym: None, tf: "2m".into(), sess: None, src: "mt5".into(), ktr: None, account: None, bad: vec![], atr: false };
    let mut pct_seen: Option<f64> = None;
    let re_ktr = rx(r"^ktr[=:]?(\d+(?:\.\d+)?)$");
    let re_pct = rx(r"^(?:손실|risk)?(\d+(?:\.\d+)?)%$");
    let re_n = rx(r"^(\d+)(?:구간|개|번|n)$");
    let re_n2 = rx(r"^n(\d+)$");
    let re_lot = rx(r"^(\d*\.?\d+)(?:랏|lot|lots)$");
    let re_sp = rx(r"^(?:손절가|sl=|@)(\d*\.?\d+)$");
    let re_gap = rx(r"^(?:손절여유|여유|gap)(\d*\.?\d+)(?:ktr)?$");
    let re_sk = rx(r"^(?:손절|sl|stop)(\d+(?:\.\d+)?)(?:ktr)?$");
    let f = |s: &str| s.parse::<f64>().unwrap_or(0.0);
    for raw in args.replace(',', " ").split(crate::tgset::py_space).filter(|x| !x.is_empty()) {
        let w = crate::tgcmd::py_strip_pub(raw).to_lowercase();
        if w.is_empty() {
            continue;
        }
        let b = &mut o.body;
        if w.starts_with('#') && w.len() > 1 && w[1..].chars().all(|c| c.is_ascii_digit()) {
            o.account = Some(w[1..].to_string());
        } else if ["매수", "buy", "b", "롱", "long"].contains(&w.as_str()) {
            b.insert("side".into(), json!("buy"));
        } else if ["매도", "sell", "s", "숏", "short"].contains(&w.as_str()) {
            b.insert("side".into(), json!("sell"));
        } else if ["고정랏", "고정", "분할", "고정랏분할", "물타기", "avg", "일반", "일반물타기"].contains(&w.as_str()) {
            b.insert("mode".into(), json!("avg"));
        } else if w == "ktr" || w == "ktr거래" {
            b.insert("mode".into(), json!("ktr"));
        } else if w == "atr" || w == "하루atr" {
            o.atr = true;
        } else if ["차등", "차등손실", "half"].contains(&w.as_str()) {
            b.insert("method".into(), json!("half"));
        } else if ["동일", "동일손실", "equal"].contains(&w.as_str()) {
            b.insert("method".into(), json!("equal"));
        } else if w == "oanda" || w == "오안다" {
            o.src = "oanda".into();
        } else if w == "mt5" {
            o.src = "mt5".into();
        } else if let Some(t) = tf_word(&w) {
            o.tf = t.into();
        } else if let Some(s) = sess_word(&w) {
            o.sess = Some(s.into());
        } else if let Some(c) = re_ktr.captures(&w) {
            o.ktr = Some(f(&c[1]));
        } else if let Some(c) = re_pct.captures(&w) {
            pct_seen = Some(f(&c[1]));
            if w.starts_with("손실") {
                b.insert("stop_mode".into(), json!("pct"));
            }
        } else if let Some(c) = re_n.captures(&w).or_else(|| re_n2.captures(&w)) {
            b.insert("n".into(), json!(c[1].parse::<i64>().unwrap_or(0)));
        } else if let Some(c) = re_lot.captures(&w) {
            b.insert("lot".into(), json!(f(&c[1])));
        } else if let Some(c) = re_sp.captures(&w) {
            b.insert("stop_price".into(), json!(f(&c[1])));
            b.insert("stop_mode".into(), json!("price"));
        } else if let Some(c) = re_gap.captures(&w) {
            b.insert("stop_gap".into(), json!(f(&c[1])));
        } else if let Some(c) = re_sk.captures(&w) {
            b.insert("stop_ktr".into(), json!(f(&c[1])));
            b.insert("stop_mode".into(), json!("ktr"));
        } else if let Some(gk) = group(st, raw) {
            o.sym = Some(gk);
        } else {
            o.bad.push(raw.to_string());
        }
    }
    if let Some(p) = pct_seen {
        let b = &mut o.body;
        b.insert("risk_pct".into(), json!(p));
        if b["mode"] == "avg" && !b.contains_key("stop_ktr") && b.get("stop_mode").and_then(|v| v.as_str()) != Some("price") {
            b.insert("stop_mode".into(), json!("pct"));
        }
    }
    o
}

fn truthy(m: &Map<String, Value>, k: &str) -> bool {
    crate::pyfmt::truthy(m.get(k))
}

/// _opts_text - 고정 랏 분할 구간 수별 비교
fn opts_text(p: &Map<String, Value>) -> String {
    let Some(o) = p.get("options").and_then(|v| v.as_array()).filter(|a| !a.is_empty()) else { return String::new() };
    let cur = if truthy(p, "levels") { p.get("n").and_then(|v| v.as_i64()) } else { None };
    let nauto = p.get("n_auto").and_then(|v| v.as_i64()).filter(|x| *x != 0);
    let c = cur.filter(|x| *x != 0).or(nauto).unwrap_or(o.len() as i64) - 1;
    let len = o.len() as i64;
    let lo = if len > 7 { 0.max((c - 3).min(len - 7)) } else { 0 } as usize;
    let mut rows = vec![format!(" {}{}{}{}{}", pad("N", 3, true), pad("손절KTR", 8, true), pad("여유", 6, true), pad("총랏", 6, true), pad("손실", 9, true))];
    for r in o.iter().skip(lo).take(7) {
        let n = r.get("n").and_then(|v| v.as_i64()).unwrap_or(0);
        let mark = if Some(n) == cur { "▶" } else if Some(n) == p.get("n_auto").and_then(|v| v.as_i64()) { "*" } else { " " };
        if !crate::pyfmt::truthy(r.get("ok")) {
            rows.push(format!("{mark}{}  손절선 안쪽 - 불가", pad(&n.to_string(), 3, true)));
            continue;
        }
        let gap_ok = crate::pyfmt::truthy(r.get("gap_ok"));
        rows.push(format!("{mark}{}{}{}{}{}{}", pad(&n.to_string(), 3, true), pad(&format!("{:.2}", num(r.get("stop_ktr")).unwrap_or(0.0)), 8, true),
                          pad(&format!("{:.2}{}", num(r.get("gap")).unwrap_or(0.0), if gap_ok { "" } else { "!" }), 6, true),
                          pad(&g(num(r.get("total_lot")).unwrap_or(0.0)), 6, true), pad(&crate::live::fc(-num(r.get("total_loss")).unwrap_or(0.0), 0, false), 9, true),
                          if crate::pyfmt::truthy(r.get("margin_ok")) { "" } else { " 증거금X" }));
    }
    format!("구간 수별 (* 자동 · ! 여유 {} KTR 미만)\n<pre>{}</pre>", g(num(p.get("min_gap")).unwrap_or(1.0)), esc(&rows.join("\n")))
}

/// _plan_text
fn plan_text(p: &Map<String, Value>, info: &str) -> Option<String> {
    let d = p.get("digits").and_then(|v| v.as_i64()).filter(|x| *x != 0).unwrap_or(2).max(0) as usize;
    let levels = p.get("levels")?.as_array()?;
    let mut rows = vec![];
    for lv in levels {
        rows.push(format!("{} {} {}lot {}", rj(&lv.get("no")?.as_i64()?.to_string(), 2), rj(&fmt(num(lv.get("price")), d), 11),
                          rj(&format!("{:.2}", num(lv.get("lot"))?), 5), rj(&crate::live::fc(-num(lv.get("loss"))?, 2, false), 9)));
    }
    let mode = p.get("mode")?.as_str()?;
    let side = p.get("side")?.as_str()?;
    let n = p.get("n")?.as_i64()?;
    let stop_ktr = num(p.get("stop_ktr"))?;
    let mut lines = vec![
        format!("🧱 <b>구간매매 미리보기</b> · {}{}", match mode { "ktr" => "KTR 거래", "avg" => "고정 랏 분할", m => m },
                if mode == "ktr" && p.get("method").and_then(|v| v.as_str()) == Some("half") { " (차등손실)" } else { "" }),
        format!("<b>{} {}</b> · KTR {} {} × {n}구간{}", esc(p.get("symbol")?.as_str()?), if side == "buy" { "매수" } else { "매도" }, k_(num(p.get("ktr"))), esc(info),
                if truthy(p, "n_is_auto") { " (자동)" } else { "" }),
        format!("<pre>{}\n{}</pre>", esc(&format!(" #{}{}{}", pad("가격", 12, true), pad("랏", 9, true), pad("손절손실", 10, true))), rows.join("\n")),
        format!("🛑 손절{} <b>{}</b> (첫 진입에서 {:.2} KTR{}", if truthy(p, "stop_price") { "가" } else { "" }, fmt(num(p.get("sl")), d), stop_ktr,
                if truthy(p, "stop_price") { format!(" · 마지막 구간과 {:.2} KTR)", stop_ktr - (n - 1) as f64) }
                else if truthy(p, "stop_gap") { format!(" · 마지막 구간 뒤 {} KTR)", g(num(p.get("stop_gap"))?)) } else { ")".into() }),
        format!("다 체결되고 손절이면 <b>{}</b>{} · 총 {}lot · 평단 {}", crate::live::fc(-num(p.get("total_loss"))?, 2, false),
                match num(p.get("total_loss_pct")) { Some(x) => format!(" ({:.2}%)", -x), None => String::new() }, g(num(p.get("total_lot"))?),
                fmt(num(levels.last()?.get("avg")), d)),
        format!("필요 증거금 {} / 여유 {}{}", fmt(num(p.get("margin_total")), 2), fmt(num(p.get("margin_free")), 2),
                if mode == "ktr" { format!(" · 손실 예산 {}", fmt(num(p.get("budget")), 2)) } else { String::new() }),
    ];
    if levels.len() > 1 && levels[0].get("to_avg_ktr").is_some() {
        let mut rb = vec![format!(" {}{}{}{}{}", pad("#", 2, true), pad("본전", 7, true), pad("포인트", 8, true), pad("1KTR반등", 10, true), pad("진입가", 8, true))];
        for lv in &levels[1..] {
            let pts = num(lv.get("to_avg_pts")).unwrap_or(0.0);
            rb.push(format!(" {}{}{}{}{}", pad(&lv.get("no")?.as_i64()?.to_string(), 2, true), pad(&format!("{:.2}K", num(lv.get("to_avg_ktr"))?), 7, true),
                            pad(&if pts >= 100.0 { crate::live::fc(pts, 0, false) } else { format!("{pts:.1}") }, 8, true),
                            pad(&crate::live::fc(num(lv.get("rebound_1ktr"))?, 0, true), 10, true), pad(&crate::live::fc(num(lv.get("at_entry"))?, 0, true), 8, true)));
        }
        lines.push(format!("↩️ 되돌림 (그 구간까지 체결된 뒤 · 묶음 전체)\n<pre>{}</pre>", esc(&rb.join("\n"))));
    }
    for w in p.get("warnings").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        lines.push(format!("⚠ {}", esc(&crate::settings::py_str(&w))));
    }
    if truthy(p, "options") {
        lines.push(opts_text(p));
    }
    lines.push(format!("<i>지금 {} {} 기준 · 주문할 때 지금 시세로 다시 계산 · 10분 안에 눌러야 합니다</i>", if side == "buy" { "매수가" } else { "매도가" }, fmt(num(p.get("entry")), d)));
    Some(lines.join("\n"))
}

static PENDING: Mutex<Option<HashMap<String, (Value, String, f64)>>> = Mutex::new(None);
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn token_hex(n: usize) -> String {
    use sha2::Digest;
    let s = format!("{}|{}|{}", now_s(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed), std::process::id());
    sha2::Sha256::digest(s.as_bytes())[..n].iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Ctx<'a> {
    pub data: &'a Path,
    pub http: &'a reqwest::Client,
    pub py: &'a str,
    pub tg: &'a reqwest::Client,
    pub base: &'a str,
    pub token: &'a str,
    pub st: &'a Value,
}

async fn say(c: &Ctx<'_>, cid: &str, text: &str, kb: Option<Value>) -> Option<i64> {
    crate::tg::send(c.tg, c.base, c.token, cid, text, kb).await
}

async fn edit(c: &Ctx<'_>, cid: &str, mid: &Value, text: &str, kb: Option<Value>) {
    if mid.is_null() {
        return;
    }
    let mut b = json!({"chat_id": cid, "message_id": mid, "text": text, "parse_mode": "HTML"});
    if let Some(k) = kb {
        b["reply_markup"] = k;
    }
    let _ = c.tg.post(format!("{}/bot{}/editMessageText", c.base, c.token)).json(&b).send().await;
}

/// _account - 번호 (없으면 기본 계좌) → (id, 번호)
fn account(data: &Path, number: Option<&str>) -> Option<(i64, String)> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let r = match number {
        Some(n) => {
            let n = n.trim_start_matches('0');
            let n = if n.is_empty() { "0" } else { n };
            c.query_row("SELECT id, account_number FROM accounts WHERE account_number = ?", [n], |r| Ok((r.get(0)?, r.get(1)?)))
        }
        None => c.query_row("SELECT id, account_number FROM accounts WHERE is_default = 1", [], |r| Ok((r.get(0)?, r.get(1)?))),
    };
    r.ok()
}

/// cmd_grid (한 줄) - false 면 Python 이 (단계별 설정 · OANDA · ATR · 120이평 등)
pub async fn cmd_grid(c: &Ctx<'_>, cid: &str, args: &str) -> bool {
    let a = crate::tgcmd::py_strip_pub(args);
    if a.is_empty() {
        return false;                                  // 단계별 설정은 Python
    }
    if a == "?" || a == "도움말" || a == "help" {
        say(c, cid, HELP, None).await;
        return true;
    }
    let o = parse(c.st, args);
    let b = &o.body;
    let mode = b["mode"].as_str().unwrap_or("ktr");
    let stop_mode = b.get("stop_mode").and_then(|v| v.as_str()).unwrap_or("");
    let mut miss: Vec<&str> = vec![];
    if o.sym.is_none() {
        miss.push("종목 (예: 나스닥)");
    }
    if b["side"].is_null() {
        miss.push("매수/매도");
    }
    if !truthy(b, "n") && mode != "avg" && stop_mode != "price" {
        miss.push("구간 수 (예: 5구간)");
    }
    if mode == "ktr" && !truthy(b, "risk_pct") {
        miss.push("손실 % (예: 5%)");
    }
    if mode == "avg" {
        if !truthy(b, "lot") {
            miss.push("랏 (예: 0.1랏)");
        }
        if stop_mode == "ktr" && !truthy(b, "stop_ktr") {
            miss.push("손절 (예: 손절6, 손실5%, 손절가20430)");
        }
    }
    if !miss.is_empty() || !o.bad.is_empty() {
        let mut msg = String::new();
        if !miss.is_empty() {
            msg += &format!("빠진 것: {}\n", miss.join(", "));
        }
        if !o.bad.is_empty() {
            msg += &format!("모르는 말: {}\n", esc(&o.bad.join(" ")));
        }
        say(c, cid, &format!("{msg}\n{HELP}"), None).await;
        return true;
    }
    if o.atr {
        return false;
    }
    let (d, acc_n) = (c.data.to_path_buf(), o.account.clone());
    let Some((aid, num)) = tokio::task::spawn_blocking(move || account(&d, acc_n.as_deref())).await.ok().flatten() else { return false };
    let sym = o.sym.clone().unwrap_or_default();
    let mut body = o.body.clone();
    body.insert("symbol".into(), json!(sym));
    let info = if let Some(k) = o.ktr.filter(|k| *k != 0.0) {
        body.insert("ktr".into(), json!(k));
        "(직접)".to_string()
    } else {
        match crate::sess::ktr_web(c.st, c.http, aid, &sym, &o.src, &o.tf, o.sess.as_deref().unwrap_or(""), now_s()).await {
            Ok(k) => {
                body.insert("ktr".into(), k["ktr"].clone());
                format!("({} {}봉)", k["session_name"].as_str().unwrap_or(""), tf_kr(&o.tf))
            }
            Err((400, m)) => {
                say(c, cid, &format!("❌ {}", esc(&m)), None).await;
                return true;
            }
            Err(_) => return false,
        }
    };
    let bv = Value::Object(body.clone());
    match crate::gp::make_plan(c.data, c.http, aid, &bv).await {
        Err(crate::gp::GE::Py) => false,
        Err(crate::gp::GE::Err(m)) => {
            say(c, cid, &format!("❌ {}", esc(&m)), None).await;
            true
        }
        Err(crate::gp::GE::Invalid(m, data)) => {
            say(c, cid, &format!("❌ {}\n{}\n<i>구간 수를 빼면 자동으로 정합니다.</i>", esc(&m), opts_text(&data)), None).await;
            true
        }
        Ok(p) => {
            let Some(text) = plan_text(&p, &info) else { return false };
            let pid = token_hex(4);
            {
                let mut g = PENDING.lock().unwrap();
                let m = g.get_or_insert_with(HashMap::new);
                let now = now_s();
                m.retain(|_, v| now - v.2 <= PENDING_TTL);
                m.insert(pid.clone(), (bv, num.clone(), now));
            }
            say(c, cid, &format!("계좌 {}\n{text}", esc(&num)), Some(json!({"inline_keyboard": [[{"text": "✅ 주문 실행", "callback_data": format!("grid:go:{pid}")},
                                                                                              {"text": "취소", "callback_data": format!("grid:no:{pid}")}]]}))).await;
            true
        }
    }
}

/// detail_text - 구간매매 묶음 상세
fn detail_text(d: &Value) -> Option<String> {
    let dg = d.get("digits").and_then(|v| v.as_i64());
    let p_ = |v: Option<f64>| -> String { match v { None => "-".into(), Some(x) => match dg { Some(k) => crate::live::fc(x, k.max(0) as usize, false), None => fmt(Some(x), 2) } } };
    let s_ = |v: Option<f64>| -> String { match v { None => "-".into(), Some(x) => crate::live::fc(x, 2, true) } };
    let side = if d.get("side")?.as_str()? == "buy" { "매수" } else { "매도" };
    let c = d.get("count")?;
    let (co, cp, cc) = (c.get("open")?.as_i64()?, c.get("pending")?.as_i64()?, c.get("closed")?.as_i64()?);
    let mut head = vec![
        format!("🧱📋 <b>{} {side}</b> · {} #{}", esc(d.get("symbol")?.as_str()?), esc(d.get("kind_name")?.as_str()?), d.get("magic")?.as_i64()?.rem_euclid(100_000)),
        format!("체결 {co} · 대기 {cp}{}{}", if cc != 0 { format!(" · 청산 {cc}") } else { String::new() },
                if crate::pyfmt::truthy(d.get("ktr")) { format!(" · 간격 {}", p_(num(d.get("ktr")))) } else { String::new() }),
        format!("보유 {}lot{}", g(num(d.get("lots"))?), if co != 0 { format!(" · 평단 {} · 평가 <b>{}</b>", p_(num(d.get("avg"))), s_(num(d.get("profit_open")))) } else { String::new() }),
    ];
    if cc != 0 {
        head.push(format!("청산 손익 {}", s_(num(d.get("profit_closed")))));
    }
    if crate::pyfmt::truthy(d.get("sl")) {
        head.push(format!("손절 {} · 지금 손절되면 {}{}", p_(num(d.get("sl"))), s_(num(d.get("at_sl_now"))),
                          if cp != 0 { format!(" · 다 체결 후 {}", s_(num(d.get("at_sl_all")))) } else { String::new() }));
    }
    if let Some(np) = num(d.get("next_price")) {
        head.push(format!("다음 구간 {}{}", p_(Some(np)), match num(d.get("at_next")) { Some(x) => format!(" · 도달 시 {}", s_(Some(x))), None => String::new() }));
    }
    let mut rows = vec![];
    let mut cum = 0.0;
    for lv in d.get("levels")?.as_array()? {
        let stt = lv.get("status")?.as_str()?;
        if stt != "closed" {
            cum += num(lv.get("lot"))?;
        }
        let mark = if stt == "pending" && num(lv.get("price")) == num(d.get("next_price")) { "▶" } else { " " };
        let st_kr = match stt { "open" => "보유", "pending" => "대기", _ => "청산" };
        rows.push(format!("{mark}{} {} {} {} {} {}", pad(&lv.get("no")?.as_i64()?.to_string(), 2, true), pad(st_kr, 4, false), pad(&p_(num(lv.get("price"))), 10, true),
                          pad(&g(num(lv.get("lot"))?), 5, true), pad(&if stt == "closed" { String::new() } else { g(cum) }, 5, true),
                          pad(&match num(lv.get("profit")) { None => String::new(), Some(x) => crate::live::fc(x, 0, true) }, 7, true)));
    }
    let table = format!(" {} {} {} {} {} {}\n{}", pad("#", 2, true), pad("상태", 4, false), pad("가격", 10, true), pad("랏", 5, true), pad("누적", 5, true), pad("손익", 7, true), rows.join("\n"));
    Some(format!("{}\n<pre>{}</pre>", head.join("\n"), esc(&table)))
}

/// button - 콜백 답 (None = Python 이)
pub async fn button(c: &Ctx<'_>, cid: &str, data: &str, mid: &Value) -> Option<String> {
    let parts: Vec<&str> = data.split(':').collect();
    if parts[0] == "ktr" {
        let src = parts.get(2).copied().unwrap_or("mt5");
        if !ktr_table(c, cid, &format!("{} {src}", parts.get(1).copied().unwrap_or("")), Some(mid)).await {
            return None;
        }
        return Some("다시 계산했습니다".into());
    }
    let action = parts.get(1).copied().unwrap_or("");
    if action == "go" || action == "no" {
        let id = parts.get(2).copied().unwrap_or("");
        let p = PENDING.lock().unwrap().as_mut().and_then(|m| m.remove(id));
        if action == "no" {
            edit(c, cid, mid, "구간매매를 취소했습니다.", None).await;
            return Some("취소했습니다".into());
        }
        let Some((body, num, at)) = p else {
            if crate::nopy() {
                edit(c, cid, mid, "미리보기가 없어졌어요 (서버가 다시 켜졌거나 이미 처리함). /grid 로 다시 해 주세요.", None).await;
                return Some("미리보기가 없습니다".into());
            }
            return None;                                           // Python 이 만든 미리보기 (단계별 설정 등)
        };
        if now_s() - at > PENDING_TTL {
            edit(c, cid, mid, "미리보기가 오래돼 주문하지 않았습니다. /grid 로 다시 해 주세요.", None).await;
            return Some("시간이 지났습니다".into());
        }
        return Some(match crate::gp::execute_via(c.data, c.http, c.py, &num, &body, "텔레그램").await {
            crate::gp::Ex::Ok(r) => {
                let plan = r["plan"].as_object().cloned().unwrap_or_default();
                let lines = crate::gp::result_lines(&num, &plan, &r["result"]).unwrap_or_default();
                edit(c, cid, mid, &format!("✅ <b>주문했습니다</b>\n{}", lines.iter().map(|x| esc(x)).collect::<Vec<_>>().join("\n")), None).await;
                "주문했습니다".into()
            }
            crate::gp::Ex::Status(_, m) => {
                edit(c, cid, mid, &format!("❌ 주문하지 않았습니다: {}", esc(&m)), None).await;
                m.chars().take(190).collect()
            }
            crate::gp::Ex::Py => {
                let m = "잠금 상태를 확인하지 못해 주문하지 않았습니다. 잠시 뒤 /grid 로 다시 해 주세요.";
                edit(c, cid, mid, &format!("❌ 주문하지 않았습니다: {m}"), None).await;
                m.into()
            }
        });
    }
    let (Some(Ok(aid)), Some(Ok(magic))) = (parts.get(2).map(|x| x.parse::<i64>()), parts.get(3).map(|x| x.parse::<i64>())) else { return Some("잘못된 버튼입니다".into()) };
    if action == "detail" || action == "detailr" {
        let d = match crate::gp::detail(c.data, c.http, aid, magic).await {
            Ok(d) => d,
            Err(crate::gp::GE::Err(m)) | Err(crate::gp::GE::Invalid(m, _)) => return Some(m.chars().take(190).collect()),
            Err(crate::gp::GE::Py) => return None,
        };
        let cnt = &d["count"];
        let mut btns = vec![json!({"text": "🔄 새로고침", "callback_data": format!("grid:detailr:{aid}:{magic}")})];
        let (o, p) = (cnt["open"].as_i64().unwrap_or(0), cnt["pending"].as_i64().unwrap_or(0));
        if p != 0 {
            btns.push(json!({"text": "대기 주문 취소", "callback_data": format!("grid:pend:{aid}:{magic}")}));
        }
        if o + p != 0 {
            btns.push(json!({"text": "전부 청산", "callback_data": format!("grid:close:{aid}:{magic}")}));
        }
        let text = detail_text(&d)?;
        let kb = json!({"inline_keyboard": [btns]});
        if action == "detailr" && !mid.is_null() {
            edit(c, cid, mid, &text, Some(kb)).await;
            return Some("새로 불러왔습니다".into());
        }
        say(c, cid, &text, Some(kb)).await;
        return Some("상세 내역".into());
    }
    if action == "close" {
        say(c, cid, "<b>이 구간매매를 전부 청산할까요?</b>\n대기 주문을 취소하고 체결된 포지션을 모두 시장가로 닫습니다.",
            Some(json!({"inline_keyboard": [[{"text": "🛑 전부 청산", "callback_data": format!("grid:closeok:{aid}:{magic}")}, {"text": "그만두기", "callback_data": "grid:no:-"}]]}))).await;
        return Some("한 번 더 확인해 주세요".into());
    }
    if action == "pend" || action == "closeok" {
        let num: Option<String> = {
            let d = c.data.to_path_buf();
            tokio::task::spawn_blocking(move || -> Option<String> {
                let c = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
                c.query_row("SELECT account_number FROM accounts WHERE id = ?", [aid], |r| r.get(0)).ok()
            }).await.ok().flatten()
        };
        let Some(num) = num else { return None };
        let r = match crate::gp::grid_close(c.data, c.http, &num, &json!({"magic": magic, "pending_only": action == "pend"})).await {
            crate::gp::Ex::Ok(v) => v,
            crate::gp::Ex::Status(_, m) => return Some(m.chars().take(190).collect()),
            crate::gp::Ex::Py => return None,
        };
        let errs = r["errors"].as_array().map(|a| a.len()).unwrap_or(0);
        let msg = format!("취소 {}개 · 청산 {}개{}", crate::settings::py_str(&r["cancelled"]), crate::settings::py_str(&r["closed"]),
                          if errs > 0 { format!(" · 실패 {errs}개") } else { String::new() });
        edit(c, cid, mid, &format!("{}{}", if action == "pend" { "🧹 대기 주문 취소: " } else { "🛑 전부 청산: " }, esc(&msg)), None).await;
        crate::lvl::force();
        return Some(msg);
    }
    Some(String::new())
}

/// /grids - 진행 중인 구간매매
pub async fn cmd_grids(c: &Ctx<'_>, cid: &str) {
    let d = c.data.to_path_buf();
    let accs: Vec<(i64, String)> = tokio::task::spawn_blocking(move || -> Vec<(i64, String)> {
        let Ok(c) = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
        let Ok(mut q) = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled IS 1 ORDER BY id") else { return vec![] };
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
    }).await.unwrap_or_default();
    let mut sent = false;
    for (aid, an) in accs {
        let Some(items) = crate::gd::wget(c.http, aid, "/grid/list", 10).await.and_then(|v| v.as_array().cloned()) else { continue };
        for x in items {
            let side = if x["side"].as_str() == Some("buy") { "매수" } else { "매도" };
            let cm = x.get("comment").map(crate::settings::py_str).unwrap_or_default();
            let kind = match cm.as_str() { "KTR" => "KTR 거래".to_string(), "AVG" => "고정 랏 분할".to_string(), _ => if x.get("comment").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(false) { cm.clone() } else { String::new() } };
            let npos = x["positions"].as_i64().unwrap_or(0);
            let npend = x["pending"].as_i64().unwrap_or(0);
            let mut text = format!("🧱 <b>{} {side}</b> · {} · 계좌 {}\n체결 {npos}개 {}lot", esc(x["symbol"].as_str().unwrap_or("")), esc(&kind), esc(&an), g(num_f(&x["lots"])));
            if npos != 0 {
                text += &format!(" · 평단 {} · <b>{}</b>", fmt(num(x.get("avg")), 2), crate::live::fc(num_f(&x["profit"]), 2, true));
            }
            text += &format!("\n대기 {npend}개 {}lot", g(num_f(&x["pending_lots"])));
            if crate::pyfmt::truthy(x.get("next_price")) {
                text += &format!(" · 다음 {}", fmt(num(x.get("next_price")), 2));
            }
            if crate::pyfmt::truthy(x.get("sl")) {
                text += &format!(" · 손절 {}", fmt(num(x.get("sl")), 2));
            }
            let magic = x["magic"].as_i64().unwrap_or(0);
            let mut btns = vec![json!({"text": "📋 상세", "callback_data": format!("grid:detail:{aid}:{magic}")})];
            if npend != 0 {
                btns.push(json!({"text": "대기 주문 취소", "callback_data": format!("grid:pend:{aid}:{magic}")}));
            }
            btns.push(json!({"text": "전부 청산", "callback_data": format!("grid:close:{aid}:{magic}")}));
            say(c, cid, &text, Some(json!({"inline_keyboard": [btns]}))).await;
            sent = true;
        }
    }
    if !sent {
        say(c, cid, "진행 중인 구간매매가 없습니다.", None).await;
    }
}

fn num_f(v: &Value) -> f64 {
    num(Some(v)).unwrap_or(0.0)
}

fn mdhm(iso: &str) -> String {
    if iso.len() >= 16 { format!("{}/{} {}", &iso[5..7], &iso[8..10], &iso[11..16]) } else { iso.to_string() }
}

/// _table_text
fn table_text(st: &Value, t: &Value) -> Option<String> {
    let tfs: Vec<String> = t["tfs"].as_array()?.iter().filter_map(|x| x.as_str().map(String::from)).collect();
    let head = format!("{}{}", pad("", 8, false), tfs.iter().map(|tf| pad(tf_kr(tf), 8, true)).collect::<String>());
    let cur = t["current"].as_str().unwrap_or("");
    let cell = |id: &str, tf: &str| -> Option<f64> { num(t["cells"].get(id).and_then(|c| c.get(tf)).and_then(|c| c.get("ktr"))) };
    let mut rows = vec![];
    let sessions = t["sessions"].as_array()?;
    for x in sessions {
        let id = x["id"].as_str()?;
        let short = match id { "asia" => "아시아".to_string(), "euro" => "유로".to_string(), "us" => "미장".to_string(), _ => x["name"].as_str()?.to_string() };
        let name = format!("{short}{}", if id == cur { "*" } else { "" });
        rows.push(format!("{}{}", pad(&name, 8, false), tfs.iter().map(|tf| pad(&k_(cell(id, tf)), 8, true)).collect::<String>()));
    }
    let has_atr = crate::pyfmt::truthy(t["cells"].get("atr"));
    if has_atr {
        rows.push(format!("{}{}", pad("하루ATR", 8, false), tfs.iter().map(|tf| pad(&k_(cell("atr", tf)), 8, true)).collect::<String>()));
    }
    let evs = t.get("events").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let mut any_live = false;
    for ev in &evs {
        let id = crate::settings::py_str(&ev["id"]);
        let nm = ev["name"].as_str()?;
        let nm0: String = nm.split(" 외").next().unwrap_or("").chars().take(5).collect();
        let label = format!("⭐{nm0}");
        if crate::pyfmt::truthy(ev.get("pending")) {
            let tm = ev["time"].as_str()?;
            rows.push(format!("{}{} 발표 예정", pad(&label, 8, false), if tm.len() >= 16 { &tm[11..16] } else { tm }));
        } else {
            rows.push(format!("{}{}", pad(&label, 8, false), tfs.iter().map(|tf| {
                let c = t["cells"].get(&id).and_then(|c| c.get(tf));
                let live = c.map(|c| crate::pyfmt::truthy(c.get("live"))).unwrap_or(false);
                pad(&format!("{}{}", k_(c.and_then(|c| num(c.get("ktr")))), if live { "…" } else { "" }), 8, true)
            }).collect::<String>()));
        }
        if let Some(Value::Object(m)) = t["cells"].get(&id) {
            any_live |= m.values().any(|c| crate::pyfmt::truthy(c.get("live")));
        }
    }
    let opens = sessions.iter().map(|x| format!("{} {}", x["name"].as_str().unwrap_or(""), mdhm(x["open"].as_str().unwrap_or("")))).collect::<Vec<_>>().join(" · ");
    let errs = t.get("errors").and_then(|e| e.as_object()).and_then(|m| m.values().next().cloned()).map(|v| format!("\n⚠ {}", esc(&crate::settings::py_str(&v)))).unwrap_or_default();
    let sym = t["symbol"].as_str()?;
    let mut out = format!("📏 <b>{} KTR</b> ({}) · * 지금 장\n<pre>{}\n{}</pre><i>{} 시작 · 아시아장은 직전+첫 봉</i>", esc(&label_of(st, sym)),
                          if t["source"].as_str() == Some("oanda") { "OANDA" } else { "MT5" }, esc(&head), rows.iter().map(|r| esc(r)).collect::<Vec<_>>().join("\n"), esc(&opens));
    if has_atr {
        out += "\n<i>하루ATR = 지금 장 시작 직전 하루치 봉 크기 평균 (참고용 · <code>/grid … atr</code> 로 구간 간격에 쓸 수 있음)</i>";
    }
    for ev in &evs {
        let names: Vec<String> = ev["names"].as_array().map(|a| a.iter().map(crate::settings::py_str).collect()).unwrap_or_default();
        out += &format!("\n<i>⭐ {} {}</i>", mdhm(ev["time"].as_str().unwrap_or("")), esc(&names.join(" · ")));
    }
    if any_live {
        out += "\n<i>… = 발표 봉이 아직 안 끝남</i>";
    }
    out += &errs;
    Some(out)
}

fn table_markup(st: &Value, sym: &str, src: &str) -> Value {
    let row: Vec<Value> = crate::syms::groups(st).into_iter().take(5).map(|(k, _)| json!({"text": format!("{}{}", if k == sym { "✓ " } else { "" }, label_of(st, &k)), "callback_data": format!("ktr:{k}:{src}")})).collect();
    let other = if src == "mt5" { "oanda" } else { "mt5" };
    json!({"inline_keyboard": [row, [{"text": format!("시세: {}로 보기", if other == "oanda" { "OANDA" } else { "MT5" }), "callback_data": format!("ktr:{sym}:{other}")},
                                     {"text": "📅 최근 7일", "callback_data": format!("ktr7:{sym}:")},
                                     {"text": "🔄", "callback_data": format!("ktr:{sym}:{src}")}]]})
}

/// cmd_ktr - false 면 Python 이 (OANDA · 표를 못 만듦)
pub async fn ktr_table(c: &Ctx<'_>, cid: &str, args: &str, mid: Option<&Value>) -> bool {
    let o = parse(c.st, args);

    let keys: Vec<String> = crate::syms::groups(c.st).into_iter().map(|x| x.0).collect();
    let mut sym = o.sym.clone().unwrap_or_else(|| "nasdaq".into());
    if !keys.contains(&sym) {
        sym = keys.first().cloned().unwrap_or_default();
    }
    let (d, an) = (c.data.to_path_buf(), o.account.clone());
    let Some((aid, _)) = tokio::task::spawn_blocking(move || account(&d, an.as_deref())).await.ok().flatten() else {
        if crate::nopy() {
            say(c, cid, "계좌를 찾지 못했습니다.", None).await;
            return true;
        }
        return false;
    };
    let text = match crate::sess::ktr_table_src(c.data, c.http, c.st, aid, &sym, &o.src, now_s()).await.and_then(|t| table_text(c.st, &t)) {
        Some(t) => t,
        None if crate::nopy() => "❌ KTR 을 구하지 못했습니다 (MT5 봉을 받지 못했어요)".to_string(),   // 🦀 Python 없이 - 오류 글만
        None => return false,
    };
    let markup = table_markup(c.st, &sym, &o.src);
    match mid {
        Some(m) if !m.is_null() => edit(c, cid, m, &text, Some(markup)).await,
        _ => {
            say(c, cid, &text, Some(markup)).await;
        }
    }
    true
}

// ══ 단계별 설정 (실시간 현황 [🧱 구간매매] · /grid 만) - telegram_grid.py wiz_* 그대로 ══════════════════
//   설정 내용은 Python 과 같은 모양 (dict) - Rust 가 못 하는 순간 (OANDA 시세 · 계산을 Python 이 해야 할 때) Python 에게 넘김 (/internal/grid-wiz)

const WIZ_TTL: f64 = 1800.0;
const RISK_CHOICES: [f64; 4] = [1.0, 5.0, 10.0, 33.0];
const N_CHOICES: [i64; 4] = [3, 4, 5, 6];
const LOT_CHOICES: [&str; 6] = ["0.01", "0.05", "0.1", "0.2", "0.5", "1"];
const MAX_LEVELS: f64 = 30.0;

static WIZ: Mutex<Option<HashMap<String, Map<String, Value>>>> = Mutex::new(None);

fn field_kr(f: &str) -> &str {
    match f {
        "risk" => "손실 %", "lot" => "구간마다 랏", "n" => "구간 수", "stop_ktr" => "손절 (KTR 배수)", "stop_pct" => "손실 % (손절 자동)",
        "stop_price" => "손절가 (주요 고점·저점·매물대)", "ktr" => "KTR 값", x => x,
    }
}

fn wget(w: &Map<String, Value>, k: &str) -> Option<Value> {
    w.get(k).filter(|v| !v.is_null()).cloned()
}

fn wstr(w: &Map<String, Value>, k: &str) -> Option<String> {
    wget(w, k).map(|v| crate::settings::py_str(&v))
}

fn steps(w: &Map<String, Value>) -> Vec<&'static str> {
    let mut s: Vec<&'static str> = if truthy(w, "multi") { vec!["acc"] } else { vec![] };
    s.extend(["sym", "side", "mode", "ktr"]);
    if w.get("mode").and_then(|v| v.as_str()) == Some("avg") {
        s.extend(["lot", "stop", "n"]);
    } else {
        s.extend(["risk", "stopby", "n", "method"]);
    }
    s.push("preview");
    s
}

fn done(w: &Map<String, Value>, step: &str) -> bool {
    let sm = w.get("stop_mode").and_then(|v| v.as_str()).unwrap_or("");
    match step {
        "stop" => (sm == "ktr" && truthy(w, "stop_ktr")) || (sm == "pct" && truthy(w, "stop_pct")) || (sm == "price" && truthy(w, "stop_price")),
        "stopby" => sm == "ktr" || (sm == "price" && truthy(w, "stop_price")),
        "preview" => false,
        s => wget(w, s).is_some(),
    }
}

fn next_step(w: &Map<String, Value>) -> &'static str {
    steps(w).into_iter().find(|s| !done(w, s)).unwrap_or("preview")
}

fn gnum(w: &Map<String, Value>, k: &str) -> Option<f64> {
    num(w.get(k))
}

fn summary(st: &Value, w: &Map<String, Value>) -> String {
    let mut bits: Vec<String> = vec![];
    if truthy(w, "acc") {
        bits.push(format!("계좌 {}", wstr(w, "acc").unwrap_or_default()));
    }
    if let Some(s) = wstr(w, "sym").filter(|s| !s.is_empty()) {
        let x = crate::zn::group_info(st, &s);
        bits.push(x.get("label").map(crate::settings::py_str).unwrap_or(s));
    }
    if let Some(s) = wstr(w, "side").filter(|s| !s.is_empty()) {
        bits.push(if s == "buy" { "매수" } else { "매도" }.into());
    }
    if let Some(m) = wstr(w, "mode").filter(|s| !s.is_empty()) {
        bits.push(if m == "avg" { "고정 랏 분할".into() } else { "KTR 거래".into() });
    }
    if let Some(k) = gnum(w, "ktr") {
        bits.push(format!("KTR {}{}", k_(Some(k)), wstr(w, "ktr_info").filter(|s| !s.is_empty()).map(|i| format!(" ({i})")).unwrap_or_default()));
    }
    if let Some(r) = gnum(w, "risk") {
        bits.push(format!("손실 {}%", g(r)));
    }
    if let Some(l) = gnum(w, "lot") {
        bits.push(format!("{}랏씩", g(l)));
    }
    if let Some(n) = wget(w, "n") {
        bits.push(if n.as_str() == Some("auto") { "구간 수 자동".into() } else { format!("{}구간", crate::settings::py_str(&n)) });
    }
    if let Some(m) = wstr(w, "method").filter(|s| !s.is_empty()) {
        bits.push(if m == "half" { "차등손실" } else { "동일손실" }.into());
    }
    let sm = w.get("stop_mode").and_then(|v| v.as_str()).unwrap_or("");
    if sm == "ktr" && truthy(w, "stop_ktr") {
        bits.push(format!("손절 {} KTR", g(gnum(w, "stop_ktr").unwrap_or(0.0))));
    }
    if sm == "price" && truthy(w, "stop_price") {
        bits.push(format!("손절가 {}", g(gnum(w, "stop_price").unwrap_or(0.0))));
    }
    if sm == "pct" && truthy(w, "stop_pct") {
        bits.push(format!("손절: 손실 {}%", g(gnum(w, "stop_pct").unwrap_or(0.0))));
    }
    bits.join(" · ")
}

fn b_(wid: &str, text: &str, field: &str, value: &str) -> Value {
    json!({"text": text, "callback_data": format!("gw:{wid}:{field}:{value}").chars().take(64).collect::<String>()})
}

fn rows_of(btns: Vec<Value>, per: usize) -> Vec<Value> {
    btns.chunks(per).map(|c| Value::Array(c.to_vec())).collect()
}

/// _wiz_body
fn wiz_body(w: &Map<String, Value>, n_auto: bool) -> Value {
    let auto = n_auto || w.get("n").and_then(|v| v.as_str()) == Some("auto");
    let mode = w.get("mode").and_then(|v| v.as_str()).unwrap_or("");
    let sm = w.get("stop_mode").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("ktr");
    json!({"symbol": w.get("sym"), "side": w.get("side"), "mode": w.get("mode"), "ktr": w.get("ktr"),
           "n": if auto { Value::Null } else { w.get("n").cloned().unwrap_or(Value::Null) }, "n_auto": auto && mode == "avg",
           "method": wget(w, "method").filter(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(json!("equal")), "lot": w.get("lot").cloned().unwrap_or(Value::Null),
           "risk_pct": if mode == "ktr" { w.get("risk").cloned().unwrap_or(Value::Null) } else { w.get("stop_pct").cloned().unwrap_or(Value::Null) },
           "stop_mode": sm, "stop_ktr": w.get("stop_ktr").cloned().unwrap_or(Value::Null),
           "stop_gap": if mode == "ktr" { w.get("stop_gap").cloned().unwrap_or(Value::Null) } else { Value::Null },
           "stop_price": if w.get("stop_mode").and_then(|v| v.as_str()) == Some("price") { w.get("stop_price").cloned().unwrap_or(Value::Null) } else { Value::Null }})
}

enum Scr {
    Show(String, Value),
    Py,
}

async fn acc_of_w(c: &Ctx<'_>, w: &Map<String, Value>) -> Option<(i64, String)> {
    let (d, a) = (c.data.to_path_buf(), wstr(w, "acc").filter(|s| !s.is_empty()));
    tokio::task::spawn_blocking(move || account(&d, a.as_deref())).await.ok().flatten()
}

/// _wiz_screen (w 를 고칠 수 있음 - table · body · acc)
async fn wiz_screen(c: &Ctx<'_>, wid: &str, w: &mut Map<String, Value>) -> Scr {
    let step = next_step(w);
    let sm_ = summary(c.st, w);
    let head = format!("🧱 <b>구간매매 설정</b>{}", if sm_.is_empty() { String::new() } else { format!("\n{}", esc(&sm_)) });
    let nav = vec![b_(wid, "◀ 뒤로", "back", ""), b_(wid, "✖ 그만", "quit", "")];
    let mut kb: Vec<Value> = vec![];
    let q: String;
    match step {
        "acc" => {
            q = "어느 계좌로 할까요?".into();
            let accs: Vec<String> = w.get("accounts").and_then(|v| v.as_array()).map(|a| a.iter().map(crate::settings::py_str).collect()).unwrap_or_default();
            kb = rows_of(accs.iter().map(|n| b_(wid, n, "acc", n)).collect(), 3);
        }
        "sym" => {
            q = "종목을 고르세요.".into();
            kb = rows_of(crate::syms::groups(c.st).into_iter().map(|(k, _)| {
                let x = crate::zn::group_info(c.st, &k);
                b_(wid, &x.get("label").map(crate::settings::py_str).unwrap_or(k.clone()), "sym", &k)
            }).collect(), 4);
        }
        "side" => {
            q = "방향을 고르세요.".into();
            kb = vec![json!([b_(wid, "📈 매수 (아래로 분할 진입)", "side", "buy"), b_(wid, "📉 매도 (위로 분할 진입)", "side", "sell")])];
        }
        "mode" => {
            q = "방식을 고르세요.\n• <b>KTR 거래</b>: 손실 %를 먼저 정하면 구간마다 랏을 계산 (손절 = 마지막 구간 뒤 기본 여유, 미리보기에서 바꿈)\n• <b>고정 랏 분할</b>: 구간마다 같은 랏, 손절은 KTR 배수 또는 손실 %".into();
            kb = vec![json!([b_(wid, "KTR 거래", "mode", "ktr"), b_(wid, "고정 랏 분할", "mode", "avg")])];
        }
        "ktr" => {
            let src = wstr(w, "src").unwrap_or_else(|| "mt5".into());
            let src = if src == "oanda" { "oanda".to_string() } else { "mt5".to_string() };
            let Some((aid, _)) = acc_of_w(c, w).await else { return Scr::Py };
            let sym = wstr(w, "sym").unwrap_or_default();
            let Some(t) = crate::sess::ktr_table_src(c.data, c.http, c.st, aid, &sym, &src, now_s()).await else { return Scr::Py };
            let Some(tt) = table_text(c.st, &t) else { return Scr::Py };
            q = format!("KTR 을 고르세요 (장 × 시간봉). 숫자 버튼을 누르면 그 값을 씁니다.\n{tt}");
            let tfs: Vec<String> = t["tfs"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let mut hdr = vec![b_(wid, "·", "noop", "")];
            hdr.extend(tfs.iter().map(|tf| b_(wid, tf_kr(tf), "noop", "")));
            kb.push(Value::Array(hdr));
            let cur = t["current"].as_str().unwrap_or("").to_string();
            for x in t["sessions"].as_array().cloned().unwrap_or_default() {
                let id = x["id"].as_str().unwrap_or("").to_string();
                let short = match id.as_str() { "asia" => "아시아", "euro" => "유로", _ => "미장" };
                let mut row = vec![b_(wid, &format!("{short}{}", if id == cur { "*" } else { "" }), "noop", "")];
                for tf in &tfs {
                    match num(t["cells"].get(&id).and_then(|c| c.get(tf)).and_then(|c| c.get("ktr"))) {
                        Some(v) => row.push(b_(wid, &k_(Some(v)), "cell", &format!("{id}.{tf}"))),
                        None => row.push(b_(wid, "-", "noop", "")),
                    }
                }
                kb.push(Value::Array(row));
            }
            for ev in t.get("events").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                if crate::pyfmt::truthy(ev.get("pending")) {
                    continue;
                }
                let id = crate::settings::py_str(&ev["id"]);
                let nm: String = ev["name"].as_str().unwrap_or("").split(" 외").next().unwrap_or("").chars().take(6).collect();
                let mut row = vec![b_(wid, &format!("⭐{nm}"), "noop", "")];
                for tf in &tfs {
                    match num(t["cells"].get(&id).and_then(|c| c.get(tf)).and_then(|c| c.get("ktr"))) {
                        Some(v) => row.push(b_(wid, &k_(Some(v)), "cell", &format!("{id}.{tf}"))),
                        None => row.push(b_(wid, "-", "noop", "")),
                    }
                }
                kb.push(Value::Array(row));
            }
            w.insert("table".into(), t);
            kb.push(json!([b_(wid, "시세: OANDA", "src", "oanda"), b_(wid, "✏️ 직접 입력", "input", "ktr")]));
        }
        "risk" => {
            q = "손실 %를 고르세요 (잔고 대비, 다 체결되고 손절이면 이만큼 잃음).".into();
            kb = rows_of(RISK_CHOICES.iter().map(|v| b_(wid, &format!("{}%", g(*v)), "risk", &g(*v))).collect(), 4);
            kb.push(json!([b_(wid, "✏️ 직접 입력", "input", "risk")]));
        }
        "lot" => {
            q = "구간마다 넣을 랏을 고르세요.".into();
            kb = rows_of(LOT_CHOICES.iter().map(|v| b_(wid, v, "lot", v)).collect(), 6);
            kb.push(json!([b_(wid, "✏️ 직접 입력", "input", "lot")]));
        }
        "n" if w.get("mode").and_then(|v| v.as_str()) == Some("avg") || w.get("stop_mode").and_then(|v| v.as_str()) == Some("price") => {
            let Some((aid, _)) = acc_of_w(c, w).await else { return Scr::Py };
            let (p, qq): (Map<String, Value>, String) = match crate::gp::make_plan(c.data, c.http, aid, &wiz_body(w, true)).await {
                Err(crate::gp::GE::Py) => return Scr::Py,
                Err(crate::gp::GE::Invalid(m, d)) => {
                    let t = format!("❌ {}\n{}\n◀ 뒤로 가서 랏·손절을 바꾸세요.", esc(&m), opts_text(&d));
                    (d, t)
                }
                Err(crate::gp::GE::Err(m)) => (Map::new(), format!("❌ {}", esc(&m))),
                Ok(p) => {
                    let dg = p.get("digits").and_then(|v| v.as_i64()).filter(|x| *x != 0).unwrap_or(2).max(0) as usize;
                    let mut p2 = p.clone();
                    p2.insert("levels".into(), Value::Null);
                    let t = format!("구간 수를 고르세요. <b>자동이면 {}구간</b> ({}{:.2} KTR, 마지막 구간과 여유 {} KTR 이상, 증거금 안).\n{}",
                                    crate::settings::py_str(&p["n"]),
                                    if truthy(&p, "stop_price") { format!("손절가 {} = ", fmt(num(p.get("sl")), dg)) } else { "손절 ".into() },
                                    num(p.get("stop_ktr")).unwrap_or(0.0), g(num(p.get("min_gap")).unwrap_or(1.0)), opts_text(&p2));
                    (p, t)
                }
            };
            q = qq;
            let ok: Vec<i64> = p.get("options").and_then(|v| v.as_array()).map(|a| a.iter().filter(|r| crate::pyfmt::truthy(r.get("ok"))).filter_map(|r| r.get("n").and_then(|v| v.as_i64())).collect()).unwrap_or_default();
            let na = p.get("n_auto").and_then(|v| v.as_i64()).filter(|x| *x != 0);
            if let Some(n) = na {
                kb.push(json!([b_(wid, &format!("✅ 자동 ({n}구간)"), "n", "auto")]));
            }
            if !ok.is_empty() {
                let cc = na.unwrap_or(*ok.last().unwrap());
                let pick: Vec<i64> = ok.iter().copied().filter(|v| (v - cc).abs() <= 3).take(7).collect();
                kb.extend(rows_of(pick.iter().map(|v| b_(wid, &format!("{v}{}", if Some(*v) == na { "*" } else { "" }), "n", &v.to_string())).collect(), 7));
            }
            kb.push(json!([b_(wid, "✏️ 직접 입력", "input", "n")]));
        }
        "n" => {
            q = "구간 수 (진입 횟수)를 고르세요. 첫 진입은 시장가, 나머지는 KTR 간격 리밋입니다.".into();
            kb = rows_of(N_CHOICES.iter().map(|v| b_(wid, &v.to_string(), "n", &v.to_string())).collect(), 4);
            kb.push(json!([b_(wid, "✏️ 직접 입력", "input", "n")]));
        }
        "stopby" => {
            q = format!("손절을 어떻게 정할까요?\n• <b>구간 수로</b>: 구간 수를 고르면 손절은 마지막 구간에서 여유(기본 1 KTR) 더 간 곳\n• <b>손절가로</b>: 주요 고점·저점·매물대를 손절가로 넣으면, 그 안에 들어가는 구간 수를 자동으로 계산\n손실 {}%는 어느 쪽이든 그 손절 기준으로 나눠 랏을 계산합니다.", g(gnum(w, "risk").unwrap_or(0.0)));
            kb = vec![json!([b_(wid, "📏 구간 수로", "stopby", "ktr")]), json!([b_(wid, "📍 손절가 입력 (구간 수 자동)", "input", "stop_price")])];
        }
        "method" => {
            q = "랏 배분을 고르세요.\n• <b>동일손실</b>: 진입마다 손절 손실이 같게\n• <b>차등손실</b>: 남은 예산의 절반씩 (앞 진입이 크게)".into();
            kb = vec![json!([b_(wid, "동일손실", "method", "equal"), b_(wid, "차등손실", "method", "half")])];
        }
        "stop" => {
            q = "손절을 정하세요. 다음 단계에서 구간 수를 자동으로 정하거나 고릅니다.\n• <b>KTR 배수</b>: 첫 진입에서 몇 KTR\n• <b>손실 %</b>: 다 체결되고 손절이면 잔고의 이만큼 잃도록 손절선 자동".into();
            kb = vec![Value::Array([3, 4, 5, 6, 8, 10].iter().map(|v| b_(wid, &format!("{v} KTR"), "stop", &format!("k{v}"))).collect()),
                      Value::Array(RISK_CHOICES.iter().map(|v| b_(wid, &format!("손실 {}%", g(*v)), "stop", &format!("p{}", g(*v)))).collect()),
                      json!([b_(wid, "✏️ KTR 배수", "input", "stop_ktr"), b_(wid, "✏️ 손실 %", "input", "stop_pct")]),
                      json!([b_(wid, "📍 손절가 (주요 고점·저점)", "input", "stop_price")])];
        }
        _ => {
            let Some((aid, anum)) = acc_of_w(c, w).await else { return Scr::Py };
            let body = wiz_body(w, false);
            let p = match crate::gp::make_plan(c.data, c.http, aid, &body).await {
                Err(crate::gp::GE::Py) => return Scr::Py,
                Err(crate::gp::GE::Invalid(m, d)) => return Scr::Show(format!("{head}\n\n❌ {}\n{}\n◀ 뒤로 가서 구간 수를 바꾸세요.", esc(&m), opts_text(&d)), json!({"inline_keyboard": [nav]})),
                Err(crate::gp::GE::Err(m)) => return Scr::Show(format!("{head}\n\n❌ {}\n값을 바꿔 주세요.", esc(&m)), json!({"inline_keyboard": [nav]})),
                Ok(p) => p,
            };
            w.insert("body".into(), body);
            if !truthy(w, "acc") {
                w.insert("acc".into(), json!(anum));
            }
            let Some(qq) = plan_text(&p, &wstr(w, "ktr_info").unwrap_or_default()) else { return Scr::Py };
            let mut rows: Vec<Value> = vec![];
            if w.get("mode").and_then(|v| v.as_str()) == Some("ktr") {
                let cur = num(p.get("stop_gap"));
                let mut r = vec![b_(wid, if w.get("stop_mode").and_then(|v| v.as_str()) == Some("price") { "최소 여유" } else { "손절 여유" }, "noop", "")];
                for v in [0.5, 1.0, 1.5] {
                    r.push(b_(wid, &format!("{}{}", if cur == Some(v) { "✓ " } else { "" }, g(v)), "gap", &g(v)));
                }
                rows.push(Value::Array(r));
            }
            rows.push(json!([b_(wid, "✅ 주문 실행", "go", "")]));
            rows.push(json!([b_(wid, "◀ 뒤로", "back", ""), b_(wid, "↻ 다시 계산", "noop2", ""), b_(wid, "✖ 그만", "quit", "")]));
            return Scr::Show(format!("계좌 {}\n{qq}", esc(&wstr(w, "acc").unwrap_or_default())), json!({"inline_keyboard": rows}));
        }
    }
    kb.push(Value::Array(nav));
    Scr::Show(format!("{head}\n\n{q}"), json!({"inline_keyboard": kb}))
}

/// Python 에게 이 설정을 넘김 (그 뒤 버튼 · 숫자는 Python 이) - 넘겼으면 true
async fn hand_to_py(c: &Ctx<'_>, wid: &str, w: &Map<String, Value>) -> bool {
    let ok = c.http.post(format!("{}/internal/grid-wiz", c.py)).json(&json!({"wid": wid, "w": w})).timeout(std::time::Duration::from_secs(5)).send().await
        .map(|r| r.status().is_success()).unwrap_or(false);
    if ok {
        WIZ.lock().unwrap().as_mut().map(|m| m.remove(wid));
    }
    ok
}

/// _wiz_show - false = Python 에게 넘김 (그 일은 Python 이 마저)
async fn wiz_show(c: &Ctx<'_>, cid: &str, wid: &str) -> bool {
    let Some(mut w) = WIZ.lock().unwrap().as_ref().and_then(|m| m.get(wid).cloned()) else { return true };
    let scr = wiz_screen(c, wid, &mut w).await;
    let (text, markup) = match scr {
        Scr::Py if crate::nopy() => {
            // 🦀 Python 없이 켬 - 넘길 곳이 없음 · 설정은 그대로 두고 알려 줌
            say(c, cid, "⚠️ 이 단계를 지금 계산하지 못했어요 (MT5 봉을 못 받았거나, OANDA 시세는 아직 Rust 로 옮기지 않았어요). 시세를 MT5 로 두고 잠시 뒤 다시 눌러 주세요.", None).await;
            return true;
        }
        Scr::Py => {
            hand_to_py(c, wid, &w).await;
            return false;
        }
        Scr::Show(t, m) => (t, m),
    };
    let mid = w.get("mid").cloned().filter(|v| crate::pyfmt::truthy(Some(v)));
    let mut done_edit = false;
    if let Some(m) = &mid {
        let r: Option<Value> = match c.tg.post(format!("{}/bot{}/editMessageText", c.base, c.token))
            .json(&json!({"chat_id": cid, "message_id": m, "text": text, "parse_mode": "HTML", "reply_markup": markup})).send().await {
            Ok(r) => r.json().await.ok(),
            Err(_) => None,
        };
        let r = r.unwrap_or(json!({}));
        done_edit = crate::pyfmt::truthy(r.get("ok")) || crate::settings::py_str(r.get("description").unwrap_or(&json!(""))).contains("not modified");
    }
    if !done_edit {
        if let Some(m) = say(c, cid, &text, Some(markup)).await {
            w.insert("mid".into(), json!(m));
        }
    }
    WIZ.lock().unwrap().get_or_insert_with(HashMap::new).insert(wid.to_string(), w);
    true
}

/// wiz_start - false = Python 이
pub async fn wiz_start(c: &Ctx<'_>, cid: &str) -> bool {
    let d = c.data.to_path_buf();
    let accs: Vec<String> = tokio::task::spawn_blocking(move || -> Vec<String> {
        let Ok(c) = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
        let Ok(mut q) = c.prepare("SELECT account_number FROM accounts WHERE lock_enabled IS 1 ORDER BY id") else { return vec![] };
        q.query_map([], |r| r.get(0)).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
    }).await.unwrap_or_default();
    if accs.is_empty() {
        say(c, cid, "MT5 가 연결된 계좌가 없습니다.", None).await;
        return true;
    }
    let now = now_s();
    let wid = token_hex(3);
    let mut w = Map::new();
    w.insert("at".into(), json!(now));
    w.insert("src".into(), json!("mt5"));
    w.insert("accounts".into(), json!(accs));
    w.insert("multi".into(), json!(accs.len() > 1));
    w.insert("acc".into(), if accs.len() == 1 { json!(accs[0]) } else { Value::Null });
    w.insert("hist".into(), json!([]));
    {
        let mut g = WIZ.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        m.retain(|_, v| now - num(v.get("at")).unwrap_or(0.0) <= WIZ_TTL);
        m.insert(wid.clone(), w);
    }
    wiz_show(c, cid, &wid).await;
    true
}

fn set_w(wid: &str, f: impl FnOnce(&mut Map<String, Value>)) {
    if let Some(w) = WIZ.lock().unwrap().as_mut().and_then(|m| m.get_mut(wid)) {
        f(w);
    }
}

fn push_hist(w: &mut Map<String, Value>, keys: &[&str]) {
    if let Some(Value::Array(h)) = w.get_mut("hist") {
        h.push(json!(keys));
    }
}

/// wiz_button - None = Python 이 (Rust 가 모르는 설정 · 넘긴 뒤)
pub async fn wiz_button(c: &Ctx<'_>, cid: &str, data: &str, mid: &Value) -> Option<String> {
    if data == "gw:new" {
        return if wiz_start(c, cid).await { Some("구간매매 설정을 시작합니다".into()) } else { None };
    }
    let parts: Vec<&str> = data.splitn(4, ':').collect();
    let wid = parts.get(1).copied().unwrap_or("");
    let field = parts.get(2).copied().unwrap_or("");
    let value = parts.get(3).copied().unwrap_or("");
    let Some(w) = WIZ.lock().unwrap().as_ref().and_then(|m| m.get(wid).cloned()) else {
        if crate::nopy() {
            return Some("설정이 끝났거나 서버가 다시 켜졌어요. 실시간 현황의 [🧱 구간매매] 를 다시 눌러 주세요".into());
        }
        return None;
    };
    if now_s() - num(w.get("at")).unwrap_or(0.0) > WIZ_TTL {
        WIZ.lock().unwrap().as_mut().map(|m| m.remove(wid));
        if !mid.is_null() {
            let _ = c.tg.post(format!("{}/bot{}/editMessageText", c.base, c.token))
                .json(&json!({"chat_id": cid, "message_id": mid, "text": "설정 시간이 지났습니다. 실시간 현황의 [🧱 구간매매] 를 다시 눌러 주세요."})).send().await;
        }
        return Some("시간이 지났습니다".into());
    }
    let now = now_s();
    let m0 = mid.clone();
    set_w(wid, |w| {
        w.insert("at".into(), json!(now));
        if !truthy(w, "mid") {
            w.insert("mid".into(), m0);
        }
    });
    let Some(w) = WIZ.lock().unwrap().as_ref().and_then(|m| m.get(wid).cloned()) else {
        if crate::nopy() {
            return Some("설정이 끝났거나 서버가 다시 켜졌어요. 실시간 현황의 [🧱 구간매매] 를 다시 눌러 주세요".into());
        }
        return None;
    };
    let wmid = w.get("mid").cloned().unwrap_or(Value::Null);
    match field {
        "noop" => return Some(String::new()),
        "quit" => {
            WIZ.lock().unwrap().as_mut().map(|m| m.remove(wid));
            if crate::tgp::get(cid).is_some() {
                crate::tgp::pop_pub(c.http, c.py, cid).await;
            }
            let _ = c.tg.post(format!("{}/bot{}/editMessageText", c.base, c.token))
                .json(&json!({"chat_id": cid, "message_id": wmid, "text": "구간매매 설정을 그만뒀습니다."})).send().await;
            return Some("그만뒀습니다".into());
        }
        "back" => {
            set_w(wid, |w| {
                let last = match w.get_mut("hist") { Some(Value::Array(h)) => h.pop(), _ => None };
                if let Some(Value::Array(ks)) = last {
                    for k in ks {
                        if let Some(k) = k.as_str() {
                            w.remove(k);
                        }
                    }
                }
            });
            return if wiz_show(c, cid, wid).await { Some(String::new()) } else { None };
        }
        "input" => {
            crate::tgp::set_pub(c.http, c.py, cid, json!({"type": "grid", "wid": wid, "field": value, "at": now_s()})).await;
            say(c, cid, &format!("<b>{}</b> 값을 숫자로 보내 주세요. (그만두려면 /cancel)", field_kr(value)), None).await;
            return Some("숫자를 보내 주세요".into());
        }
        "go" => {
            let Some(body) = wget(&w, "body") else { return Some("미리보기를 먼저 보세요".into()) };
            let (d, a) = (c.data.to_path_buf(), wstr(&w, "acc").filter(|s| !s.is_empty()));
            let Some((_, num)) = tokio::task::spawn_blocking(move || account(&d, a.as_deref())).await.ok().flatten() else { return None };
            return Some(match crate::gp::execute_via(c.data, c.http, c.py, &num, &body, "텔레그램").await {
                crate::gp::Ex::Ok(r) => {
                    WIZ.lock().unwrap().as_mut().map(|m| m.remove(wid));
                    let plan = r["plan"].as_object().cloned().unwrap_or_default();
                    let lines = crate::gp::result_lines(&num, &plan, &r["result"]).unwrap_or_default();
                    let _ = c.tg.post(format!("{}/bot{}/editMessageText", c.base, c.token))
                        .json(&json!({"chat_id": cid, "message_id": wmid, "parse_mode": "HTML", "text": format!("✅ <b>주문했습니다</b>\n{}", lines.iter().map(|x| esc(x)).collect::<Vec<_>>().join("\n"))})).send().await;
                    crate::lvl::force();
                    "주문했습니다".into()
                }
                crate::gp::Ex::Status(_, m) => m.chars().take(190).collect(),
                crate::gp::Ex::Py => "잠금 상태를 확인하지 못해 주문하지 않았습니다. 잠시 뒤 다시 눌러 주세요.".into(),
            });
        }
        "noop2" => return if wiz_show(c, cid, wid).await { Some("다시 계산했습니다".into()) } else { None },
        "gap" => {
            let v = value.parse::<f64>().ok()?;
            set_w(wid, |w| { w.insert("stop_gap".into(), json!(v)); });
            return if wiz_show(c, cid, wid).await { Some(format!("손절 여유 {} KTR", g(v))) } else { None };
        }
        "src" => {
            set_w(wid, |w| { w.insert("src".into(), json!(value)); });
            return if wiz_show(c, cid, wid).await { Some(String::new()) } else { None };
        }
        _ => {}
    }
    let mut changed: Vec<&str> = vec![];
    let mut upd: Vec<(&str, Value)> = vec![];
    match field {
        "cell" => {
            let (sid, tf) = value.split_once('.')?;
            let cell = w.get("table").and_then(|t| t.get("cells")).and_then(|c| c.get(sid)).and_then(|c| c.get(tf)).cloned().unwrap_or(json!({}));
            let Some(k) = num(cell.get("ktr")) else { return Some("값이 없는 칸입니다".into()) };
            let mut names: HashMap<String, String> = [("asia", "아시아장"), ("euro", "유로장"), ("us", "미장")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
            for ev in w.get("table").and_then(|t| t.get("events")).and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                names.insert(crate::settings::py_str(&ev["id"]), format!("⭐ {}", ev["name"].as_str().unwrap_or("")));
            }
            let info = format!("{} {}봉{}", names.get(sid).cloned().unwrap_or(sid.to_string()), tf_kr(tf), if wstr(&w, "src").as_deref() == Some("oanda") { " · OANDA" } else { "" });
            upd.push(("ktr", json!(k)));
            upd.push(("ktr_info", json!(info)));
            changed = vec!["ktr", "ktr_info"];
        }
        "stop" => {
            if let Some(x) = value.strip_prefix('k') {
                upd.push(("stop_mode", json!("ktr")));
                upd.push(("stop_ktr", json!(x.parse::<f64>().ok()?)));
                changed = vec!["stop_mode", "stop_ktr"];
            } else {
                upd.push(("stop_mode", json!("pct")));
                upd.push(("stop_pct", json!(value.get(1..)?.parse::<f64>().ok()?)));
                changed = vec!["stop_mode", "stop_pct"];
            }
        }
        "stopby" => {
            upd.push(("stop_mode", json!(value)));
            changed = vec!["stop_mode"];
        }
        "acc" | "sym" | "side" | "mode" | "method" => {
            upd.push((field, json!(value)));
            changed = vec![field];
        }
        "risk" | "lot" | "n" => {
            let v = if value == "auto" { json!("auto") } else {
                let f = value.parse::<f64>().ok()?;
                if field == "n" { json!(f.trunc() as i64) } else { json!(f) }
            };
            upd.push((field, v));
            changed = vec![field];
        }
        _ => return Some(String::new()),
    }
    set_w(wid, |w| {
        for (k, v) in upd {
            w.insert(k.to_string(), v);
        }
        if field == "sym" {
            w.remove("table");
        }
        push_hist(w, &changed);
    });
    if wiz_show(c, cid, wid).await { Some(String::new()) } else { None }
}

/// wiz_text - [직접 입력] 뒤에 보낸 숫자 (Rust 가 넣은 기다림)
pub async fn wiz_text(c: &Ctx<'_>, cid: &str, p: &Value, raw: &str) -> bool {
    crate::tgp::pop_pub(c.http, c.py, cid).await;
    let wid = p.get("wid").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let Some(w) = WIZ.lock().unwrap().as_ref().and_then(|m| m.get(&wid).cloned()) else {
        say(c, cid, "설정 시간이 지났습니다. 실시간 현황의 [🧱 구간매매] 를 다시 눌러 주세요.", None).await;
        return true;
    };
    let field = p.get("field").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let t = raw.replace(',', "").replace('%', "").replace('랏', "");
    let v = crate::tgcmd::py_strip_pub(&t).replace('_', "").parse::<f64>().ok();
    let bad = match v { None => true, Some(x) => x <= 0.0 || !x.is_finite() || (field == "n" && !(1.0..=MAX_LEVELS).contains(&x)) };
    if bad {
        crate::tgp::set_pub(c.http, c.py, cid, p.clone()).await;
        say(c, cid, &format!("0보다 큰 숫자를 보내 주세요.{}", if field == "n" { " (구간 수는 1~30)" } else { "" }), None).await;
        return true;
    }
    let v = v.unwrap();
    let mut upd: Vec<(String, Value)> = vec![];
    let changed: Vec<String> = match field.as_str() {
        "ktr" => { upd.push(("ktr".into(), json!(v))); upd.push(("ktr_info".into(), json!("직접"))); vec!["ktr".into(), "ktr_info".into()] }
        "stop_ktr" | "stop_pct" | "stop_price" => {
            upd.push(("stop_mode".into(), json!(field.trim_start_matches("stop_"))));
            upd.push((field.clone(), json!(v)));
            vec!["stop_mode".into(), field.clone()]
        }
        f => { upd.push((f.to_string(), if f == "n" { json!(v.trunc() as i64) } else { json!(v) })); vec![f.to_string()] }
    };
    let old = w.get("mid").cloned().filter(|x| crate::pyfmt::truthy(Some(x)));
    let now = now_s();
    set_w(&wid, |w| {
        for (k, v) in upd {
            w.insert(k, v);
        }
        if let Some(Value::Array(h)) = w.get_mut("hist") {
            h.push(json!(changed));
        }
        w.insert("at".into(), json!(now));
        w.remove("mid_stale");
        w.remove("mid");
    });
    if let Some(m) = old {
        let _ = c.tg.post(format!("{}/bot{}/deleteMessage", c.base, c.token)).json(&json!({"chat_id": cid, "message_id": m})).send().await;
    }
    wiz_show(c, cid, &wid).await;
    true
}

// ── 🧱 120이평 구간 (telegram_grid.cmd_ma120 · ma120_preview · ma120_button) ──

const MA120_HELP: &str = "<i>/구간120 골드 매수 (0.02랏) - 미리보기 → [주문 실행]\n/구간120 골드 랏 0.02 · /구간120 나스닥 간격 100 · /구간120 골드 구간 6 - 기본값 바꾸기 (랏 최소 = 최소 랏)\n익절: 1개만 체결 = +1칸 · 여러 개 체결 = 전부 첫 진입가 (자동으로 TP 바꿈) · 손절 = 첫 진입에서 (구간 수 - 0.5)칸</i>";

/// _ma120_text
fn ma120_text(p: &Map<String, Value>) -> Option<String> {
    let d = p.get("digits").and_then(|v| v.as_i64()).filter(|x| *x != 0).unwrap_or(2).max(0) as usize;
    let buy = p.get("side")?.as_str()? == "buy";
    let levels = p.get("levels")?.as_array()?;
    let mut rows = vec![];
    for lv in levels {
        rows.push(format!("{} {} {}lot", rj(&lv.get("no")?.as_i64()?.to_string(), 2), rj(&fmt(num(lv.get("price")), d), 11), rj(&format!("{:.2}", num(lv.get("lot"))?), 5)));
    }
    let mut tp_rows = vec![];
    for t in p.get("tps").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        let k = t.get("k")?.as_i64()?;
        tp_rows.push(format!("{k}개 체결 → {}  {}", if k == 1 { format!("{} 익절", fmt(num(p.get("tp_first")), d)) } else { format!("{} 전부 익절", fmt(num(p.get("tp_rest")), d)) },
                             crate::live::fc(num(t.get("pnl"))?, 2, true)));
    }
    let mut lines = vec![
        "🧱 <b>120이평 구간 미리보기</b> (3분 장기이평 · 백테스트 그대로)".to_string(),
        format!("<b>{} {}</b> · {}pt 간격 × {}개 · 구간마다 {}lot", esc(p.get("symbol")?.as_str()?), if buy { "매수" } else { "매도" }, g(num(p.get("ktr"))?),
                p.get("n")?.as_i64()?, g(num(levels.first()?.get("lot"))?)),
        format!("<pre>{}</pre>", esc(&rows.join("\n"))),
        format!("💰 <b>익절</b>\n<pre>{}</pre>", esc(&tp_rows.join("\n"))),
        format!("🛑 손절 <b>{}</b> (첫 진입에서 {}pt) · 다 체결되고 손절이면 <b>{}</b>{}", fmt(num(p.get("sl")), d), g(num(p.get("stop_dist"))?),
                crate::live::fc(-num(p.get("total_loss"))?, 2, false), match num(p.get("total_loss_pct")) { Some(x) => format!(" ({:.1}%)", -x), None => String::new() }),
        format!("필요 증거금 {} / 여유 {}", fmt(num(p.get("margin_total")), 2), fmt(num(p.get("margin_free")), 2)),
    ];
    if let Some(ma) = num(p.get("ma")).filter(|x| *x != 0.0) {
        lines.push(format!("120이평 {} · 지금 {} ({:.*} 차이)", fmt(Some(ma), d), fmt(num(p.get("entry")), d), d, num(p.get("ma_gap"))?));
    }
    for w in p.get("warnings").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        lines.push(format!("⚠ {}", esc(&crate::settings::py_str(&w))));
    }
    lines.push(format!("<i>첫 진입 = 지금 {}(시장가) · 주문할 때 지금 시세로 다시 계산 · 10분 안에 눌러야 합니다</i>", if buy { "매수가" } else { "매도가" }));
    Some(lines.join("\n"))
}

/// ma120_preview - false = 보내기 전에 Python 에게
async fn ma120_preview(c: &Ctx<'_>, cid: &str, group: &str, side: &str, ma: Option<f64>, lot: Option<f64>) -> bool {
    let d = c.data.to_path_buf();
    let Some((aid, num)) = tokio::task::spawn_blocking(move || account(&d, None)).await.ok().flatten() else {
        say(c, cid, "계좌를 찾지 못했습니다.", None).await;
        return true;
    };
    let b = json!({"preset": "ma120", "symbol": group, "side": side, "ma": ma, "lot": lot});
    match crate::gp::make_plan(c.data, c.http, aid, &b).await {
        Err(crate::gp::GE::Py) => false,
        Err(crate::gp::GE::Err(m)) | Err(crate::gp::GE::Invalid(m, _)) => {
            say(c, cid, &format!("❌ {}", esc(&m)), None).await;
            true
        }
        Ok(p) => {
            let Some(text) = ma120_text(&p) else { return false };
            let pid = token_hex(4);
            {
                let mut gd = PENDING.lock().unwrap();
                let m = gd.get_or_insert_with(HashMap::new);
                let now = now_s();
                m.retain(|_, v| now - v.2 <= PENDING_TTL);
                m.insert(pid.clone(), (b, num.clone(), now));
            }
            // 비중 조절 - 구간마다 랏을 ½ · 2 · 3배로 바꿔 다시 미리보기 (m120:그룹:방향:이평:랏)
            let cur = p.get("levels").and_then(|v| v.as_array()).and_then(|a| a.first()).and_then(|x| self::num(x.get("lot"))).unwrap_or(0.0f64);
            let ma_s = match ma { Some(x) => format!("{x:.2}"), None => "-".into() };
            let mut lots: Vec<Value> = vec![];
            for (lab, k) in [("½배", 0.5f64), ("2배", 2.0), ("3배", 3.0)] {
                let l = (cur * k * 100.0).round() / 100.0;
                let floor = if group == "nasdaq" { crate::gp::NAS_MIN_LOT } else { 0.01 };
                if cur <= 0.0 || l < floor - 1e-9 || (l - cur * k).abs() > 1e-9 {
                    continue;
                }
                lots.push(json!({"text": format!("{lab} ({}랏)", g(l)), "callback_data": format!("m120:{group}:{side}:{ma_s}:{l}")}));
            }
            let mut kb = vec![json!([{"text": "✅ 주문 실행", "callback_data": format!("grid:go:{pid}")},
                                     {"text": "취소", "callback_data": format!("grid:no:{pid}")}])];
            if !lots.is_empty() {
                kb.push(Value::Array(lots));
            }
            say(c, cid, &format!("계좌 {}\n{text}{}", esc(&num), if kb.len() > 1 { "\n<i>비중 바꾸기: 아래 버튼 → 그 랏으로 다시 미리보기</i>" } else { "" }), Some(json!({"inline_keyboard": kb}))).await;
            true
        }
    }
}

/// Python float(글자) - None = 숫자 아님 · Err = 애매
fn pyf(s: &str) -> Result<Option<f64>, ()> {
    if !s.is_ascii() {
        return Err(());
    }
    match crate::pyfmt::float(&json!(s)) {
        Some(Ok(x)) if x.is_finite() => Ok(Some(x)),
        Some(Ok(_)) | None => Err(()),
        Some(Err(())) => Ok(None),
    }
}

/// cmd_ma120 - false 면 Python (기본값 바꾸기 = settings.json 쓰기 · 애매한 값)
pub async fn cmd_ma120(c: &Ctx<'_>, cid: &str, args: &str) -> bool {
    let a = args.replace(',', " ");
    let w: Vec<&str> = a.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect();
    let gk = w.iter().find_map(|x| group(c.st, x));
    if let (Some(g), true) = (gk.as_ref(), w.len() >= 3 && ["랏", "lot", "간격", "step", "구간", "n"].contains(&w[1])) {
        // 기본값 바꾸기 (grid.ma120_save) - 골드 · 나스닥만 (그 밖은 Python 이 저장 뒤 오류)
        if g != "gold" && g != "nasdaq" || c.data.join("rust_save.off").exists() {
            return false;
        }
        let key = match w[1] { "랏" | "lot" => "lot", "간격" | "step" => "step", _ => "n" };
        let v = w[2].to_lowercase().replace("랏", "").replace("lot", "").replace("구간", "");
        let val = if ["최소", "기본", "min"].contains(&v.as_str()) {
            Value::Null
        } else {
            match pyf(&v) {
                Ok(Some(x)) => if key == "n" { json!(x.trunc() as i64) } else { json!(x) },
                Ok(None) => {
                    say(c, cid, &format!("❌ 숫자를 넣어 주세요\n{MA120_HELP}"), None).await;
                    return true;
                }
                Err(()) => return false,
            }
        };
        let mut allc = match c.st.get("ma120_grid") { Some(Value::Object(m)) => m.clone(), Some(x) if crate::pyfmt::truthy(Some(x)) => return false, _ => Map::new() };
        let mut cur = match allc.get(g.as_str()) { Some(Value::Object(m)) => m.clone(), Some(x) if crate::pyfmt::truthy(Some(x)) => return false, _ => Map::new() };
        cur.insert(key.into(), val);
        allc.insert(g.clone(), Value::Object(cur));
        let d = c.data.to_path_buf();
        let ok = tokio::task::spawn_blocking(move || crate::settings::update(&d, &json!({"ma120_grid": allc}), false, None).ok()).await.ok().flatten();
        let Some(st2) = ok else { return false };
        let Ok(Some((sv, nv, lv))) = crate::gp::ma120_cfg(&st2, g) else { return true };
        let Some(sf) = sv.as_f64().filter(|_| sv.is_number()) else { return true };
        let lot_t = if g == "nasdaq" && lv.as_f64().map(|x| x < crate::gp::NAS_MIN_LOT).unwrap_or(true) { "0.1".to_string() } else if crate::pyfmt::truthy(Some(&lv)) { crate::settings::py_str(&lv) } else { "최소".into() };
        say(c, cid, &format!("✅ {g} 120이평 구간 기본값: {}pt 간격 × {}개 · 랏 {lot_t}", crate::tgrid::g_pub(sf), crate::settings::py_str(&nv)), None).await;
        return true;
    }
    let side = if w.iter().any(|x| ["매수", "buy", "롱"].contains(x)) { Some("buy") } else if w.iter().any(|x| ["매도", "sell", "숏"].contains(x)) { Some("sell") } else { None };
    let mut lot = None;
    for x in &w {
        let l = x.to_lowercase();
        if l.ends_with("랏") || l.ends_with("lot") {
            match pyf(&l.replace("랏", "").replace("lot", "")) {
                Ok(Some(v)) => lot = Some(v),
                Ok(None) => {}
                Err(()) => return false,
            }
        }
    }
    let (Some(gk), Some(side)) = (gk, side) else {
        let mut lines = vec!["🧱 <b>120이평 구간</b> 기본값".to_string()];
        for k in ["gold", "nasdaq"] {
            let Ok(Some((s, n, l))) = crate::gp::ma120_cfg(c.st, k) else { return false };
            let (Some(sf), Value::Number(nn)) = (s.as_f64().filter(|_| s.is_number()), &n) else { return false };
            let nf = nn.as_f64().unwrap_or(0.0);
            let lot_t = if k == "nasdaq" && l.as_f64().map(|x| x < crate::gp::NAS_MIN_LOT).unwrap_or(!crate::pyfmt::truthy(Some(&l))) { "0.1".to_string() } else if crate::pyfmt::truthy(Some(&l)) { if l.is_number() { crate::settings::py_str(&l) } else { return false } } else { "최소".into() };
            lines.push(format!("• {k}: {}pt 간격 × {}개 · 손절 첫 진입에서 {}pt · 랏 {lot_t}", g(sf), crate::settings::py_str(&n), g((nf - 0.5) * sf)));
        }
        say(c, cid, &format!("{}\n{MA120_HELP}", lines.join("\n")), None).await;
        return true;
    };
    ma120_preview(c, cid, &gk, side, None, lot).await
}

/// ma120_button - m120:<묶음>:<buy|sell>:<120이평> · None = Python 에게
pub async fn ma120_button(c: &Ctx<'_>, cid: &str, data: &str) -> Option<String> {
    let parts: Vec<&str> = data.split(':').collect();
    if parts.len() < 3 {
        return Some("잘못된 버튼".into());
    }
    let ma = match parts.get(3) {
        Some(x) => pyf(x).ok()?,
        None => None,
    };
    // 비중 버튼 (m120:그룹:방향:이평:랏)
    let lot = match parts.get(4) {
        Some(x) => pyf(x).ok()?.filter(|l| *l > 0.0 && *l <= 100.0),
        None => None,
    };
    if !ma120_preview(c, cid, parts[1], parts[2], ma, lot).await {
        return None;
    }
    Some("미리보기".into())
}
