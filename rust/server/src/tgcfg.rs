//! ⚙️ 텔레그램 설정 명령 - Python 을 한 번 띄워 하던 것을 Rust 가 직접 (2026-12 Rust 로 옮김)
//!   /계좌 이름 · /시나리오 켜기 · 끄기 · 시간 · 피할구간 · /일지 자동 · /기부 넣기 · 지우기 · /예측 켜기 · 끄기 · 기록 · 내 예측
//!   각 서비스(services/*.py) cmd 의 바꾸는 쪽과 같은 저장 · 같은 답 글
use serde_json::{json, Value};
use std::path::Path;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn st(data: &Path) -> Value {
    crate::settings::get(data).unwrap_or(Value::Null)
}

fn save(data: &Path, patch: Value) -> Result<(), String> {
    match crate::settings::update(data, &patch, false, None) {
        Ok(_) => Ok(()),
        Err(crate::settings::E::Bad(m)) => Err(m),
        Err(_) => Err("설정을 저장하지 못했어요".into()),
    }
}

fn split(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

fn now_kst() -> (i64, i64, i64, i64, i64) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let (y, m, d) = crate::lock::civil_from_days(t.div_euclid(86400));
    let s = t.rem_euclid(86400);
    (y, m, d, s / 3600, s % 3600 / 60)
}

// ── /계좌 이름 <번호 또는 끝자리> <이름> (telegram_accounts._rename) ──
pub fn account_rename(data: &Path, arg: &str) -> String {
    let p: Vec<&str> = arg.trim().splitn(3, char::is_whitespace).filter(|x| !x.is_empty()).collect();
    if p.len() < 2 {
        return "⚠️ 이렇게 쓰세요: /계좌 이름 4617 메인".into();
    }
    let key = p[1].trim();
    let Ok(c) = rusqlite::Connection::open(data.join("traderos.db")) else { return "⚠️ DB 를 열지 못했어요".into() };
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    let rows: Vec<(i64, String)> = c.prepare("SELECT id, account_number FROM accounts").ok().map(|mut q| {
        q.query_map([], |r| {
            let n: rusqlite::types::Value = r.get(1)?;
            Ok((r.get(0)?, match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, _ => String::new() }))
        }).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
    }).unwrap_or_default();
    let hits: Vec<&(i64, String)> = rows.iter().filter(|(_, n)| n == key || n.ends_with(key)).collect();
    if hits.len() != 1 {
        return format!("⚠️ '{}' 에 맞는 계좌가 {}", esc(key), if hits.is_empty() { "없습니다" } else { "여러 개입니다 - 번호를 더 길게" });
    }
    let label: String = p.get(2).map(|x| x.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default().chars().take(20).collect();
    let lab: Option<&str> = if label.is_empty() { None } else { Some(&label) };
    if c.execute("UPDATE accounts SET label = ? WHERE id = ?", rusqlite::params![lab, hits[0].0]).is_err() {
        return "⚠️ 저장하지 못했어요".into();
    }
    match lab {
        Some(l) => format!("✏️ {} 이름: <b>{}</b>", hits[0].1, esc(l)),
        None => format!("✏️ {} 이름을 지웠습니다", hits[0].1),
    }
}

// ── /시나리오 켜기 · 끄기 · 시간 · 피할구간 (scenario.cmd) ──
fn sc_hm(s: &Value) -> (i64, i64) {
    let c = s.get("scenario").cloned().unwrap_or(json!({}));
    let g = |k: &str, d: i64| match c.get(k) { None => Some(d), Some(v) => crate::pyfmt::int(v).and_then(|x| x.ok()) };
    match (g("hour", 8), g("minute", 30)) {
        (Some(h), Some(m)) => (h.clamp(0, 23), m.clamp(0, 59)),
        _ => (8, 30),
    }
}

pub fn scenario(data: &Path, w: &[String]) -> Option<String> {
    let w0 = w.first()?.as_str();
    match w0 {
        "끄기" | "off" => Some(match save(data, json!({"scenario": {"enabled": false}})) {
            Ok(()) => "🧭 아침 시나리오 카드를 껐어요 (/시나리오 로 언제든 볼 수 있어요)".into(),
            Err(e) => format!("⚠️ {}", esc(&e)),
        }),
        "켜기" | "on" => Some(match save(data, json!({"scenario": {"enabled": true}})) {
            Ok(()) => { let (h, m) = sc_hm(&st(data)); format!("🧭 아침 시나리오 카드 켜짐 · 매일 {h:02}:{m:02}") }
            Err(e) => format!("⚠️ {}", esc(&e)),
        }),
        "시간" | "time" if w.len() > 1 => {
            let t = w[1].replace('시', ":");
            let t = t.trim_end_matches('분');
            let mut parts: Vec<&str> = t.split(':').collect();
            parts.push("0");
            let (hh, mm) = (parts[0], parts[1]);
            let num = |s: &str| -> Option<i64> { if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) { s.parse().ok() } else { None } };
            let (Some(h), Some(m)) = (num(hh), if mm.is_empty() { Some(0) } else { num(mm) }) else { return Some("예: /시나리오 시간 08:30".into()) };
            Some(match save(data, json!({"scenario": {"hour": h, "minute": m, "enabled": true}})) {
                Ok(()) => { let (h, m) = sc_hm(&st(data)); format!("🧭 아침 시나리오 카드 매일 {h:02}:{m:02}") }
                Err(e) => format!("⚠️ {}", esc(&e)),
            })
        }
        "피할구간" | "avoid" => {
            if let Some(x) = w.get(1).map(|x| x.as_str()) {
                if ["끄기", "off", "켜기", "on"].contains(&x) {
                    if let Err(e) = save(data, json!({"avoid_zone": {"enabled": (["켜기", "on"].contains(&x))}})) {
                        return Some(format!("⚠️ {}", esc(&e)));
                    }
                }
            }
            let on = st(data).get("avoid_zone").and_then(|a| a.get("enabled")).map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
            Some(format!("⚠️ 진입 알림 '피해야 할 구간' 체크 {} · /시나리오 피할구간 {}", if on { "켜짐" } else { "꺼짐" }, if on { "끄기" } else { "켜기" }))
        }
        _ => None,
    }
}

// ── /일지 자동 [켜기 · 끄기] (journal.cmd) ──
pub fn journal_auto(data: &Path, w: &[String]) -> String {
    let mut s = crate::jn::load(data);
    if let Some(x) = w.first().map(|x| x.as_str()) {
        if ["켜기", "켜", "on", "끄기", "꺼", "off"].contains(&x) {
            let on = ["켜기", "켜", "on"].contains(&x);
            s.insert("auto".into(), json!(on));
            crate::jn::save(data, &s);
        }
    }
    let on = crate::pyfmt::truthy(s.get("auto"));
    format!("📒 매매일지 자동 보내기: <b>{}</b>\n거래 묶음이 끝나고 60분 동안 새 진입이 없으면 그 묶음 차트를 보내요.\n<i>/일지 자동 끄기 · /일지 자동 켜기</i>", if on { "켜짐" } else { "꺼짐" })
}

// ── /기부 넣기 · 지우기 (donation.cmd · parse) ──
fn amount(tok: &str) -> Option<(f64, &'static str)> {
    let t = tok.trim();
    let (pre, rest) = match t.strip_prefix('$') { Some(r) => (true, r), None => (false, t) };
    let nlen = rest.find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.')).unwrap_or(rest.len());
    let (num, tail) = rest.split_at(nlen);
    if num.is_empty() || !num.chars().next()?.is_ascii_digit() {
        return None;
    }
    // [\d,]+(\.\d+)? - 점은 하나, 점 뒤는 숫자만
    if let Some((a, b)) = num.split_once('.') {
        if b.is_empty() || b.contains(['.', ',']) || a.is_empty() {
            return None;
        }
    }
    let (unit, tail) = if let Some(x) = tail.strip_prefix('만') { (10000.0, x) } else if let Some(x) = tail.strip_prefix('천') { (1000.0, x) } else { (1.0, tail) };
    let cur = tail.to_lowercase();
    if !["", "원", "$", "달러", "불", "usd", "krw"].contains(&cur.as_str()) {
        return None;
    }
    let v: f64 = num.replace(',', "").parse().ok()?;
    let usd = pre || ["$", "달러", "불", "usd"].contains(&cur.as_str());
    Some((v * unit, if usd { "USD" } else { "KRW" }))
}

fn date_tok(t: &str, now: (i64, i64, i64)) -> Option<(i64, i64, i64)> {
    let today = crate::lock::days_from_civil(now.0, now.1, now.2);
    match t {
        "오늘" | "today" => return Some(now),
        "어제" | "yesterday" => return Some(crate::lock::civil_from_days(today - 1)),
        "그제" | "그저께" => return Some(crate::lock::civil_from_days(today - 2)),
        _ => {}
    }
    let valid = |y: i64, m: i64, d: i64| (1..=12).contains(&m) && d >= 1 && crate::lock::civil_from_days(crate::lock::days_from_civil(y, m, d)) == (y, m, d);
    let t2 = t.strip_suffix('.').unwrap_or(t);
    let nums: Vec<&str> = t2.split(['-', '/', '.']).collect();
    let dig = |s: &str, lo: usize, hi: usize| s.len() >= lo && s.len() <= hi && s.chars().all(|c| c.is_ascii_digit());
    if nums.len() == 3 && dig(nums[0], 4, 4) && dig(nums[1], 1, 2) && dig(nums[2], 1, 2) {
        let (y, m, d) = (nums[0].parse().ok()?, nums[1].parse().ok()?, nums[2].parse().ok()?);
        return valid(y, m, d).then_some((y, m, d));
    }
    let (m, d) = if nums.len() == 2 && dig(nums[0], 1, 2) && dig(nums[1], 1, 2) && !t.ends_with("..") {
        (nums[0].parse::<i64>().ok()?, nums[1].parse::<i64>().ok()?)
    } else if let Some((a, b)) = t.strip_suffix('일').and_then(|x| x.split_once('월')) {
        if dig(a, 1, 2) && dig(b, 1, 2) { (a.parse().ok()?, b.parse().ok()?) } else { return None }
    } else {
        return None;
    };
    let mut y = now.0;
    if !valid(y, m, d) {
        return None;
    }
    if crate::lock::days_from_civil(y, m, d) > today {
        y -= 1;
    }
    valid(y, m, d).then_some((y, m, d))
}

fn time_tok(t: &str) -> Option<(i64, i64)> {
    let dig = |s: &str, lo: usize, hi: usize| s.len() >= lo && s.len() <= hi && s.chars().all(|c| c.is_ascii_digit());
    let (h, m) = if let Some((a, b)) = t.split_once(':') {
        if dig(a, 1, 2) && dig(b, 2, 2) { (a.parse::<i64>().ok()?, b.parse::<i64>().ok()?) } else { return None }
    } else if let Some(x) = t.strip_suffix('분') {
        let (a, b) = x.split_once('시')?;
        if dig(a, 1, 2) && dig(b, 1, 2) { (a.parse().ok()?, b.parse().ok()?) } else { return None }
    } else if let Some(a) = t.strip_suffix('시') {
        if dig(a, 1, 2) { (a.parse().ok()?, 0) } else { return None }
    } else {
        return None;
    };
    (h < 24 && m < 60).then_some((h, m))
}

/// donation.parse → {at, amount, cur, memo}
fn don_parse(arg: &str) -> Result<serde_json::Map<String, Value>, String> {
    let (y, mo, d, hh, mm) = now_kst();
    let w: Vec<&str> = arg.split_whitespace().collect();
    let (mut dt, mut tm, mut amt) = (None, None, None);
    let mut i = 0;
    while i < w.len() && amt.is_none() {
        let tok = w[i];
        if dt.is_none() && tm.is_none() && amount(tok).is_none() && date_tok(tok, (y, mo, d)).is_some() {
            dt = date_tok(tok, (y, mo, d));
        } else if tm.is_none() && time_tok(tok).is_some() {
            tm = time_tok(tok);
        } else if let Some(a) = amount(tok) {
            amt = Some(a);
        } else {
            break;
        }
        i += 1;
    }
    let Some((v, cur)) = amt else { return Err("금액을 못 읽었어요".into()) };
    let today = (y, mo, d);
    let dd = match dt {
        Some(x) => x,
        None => {
            if tm.map(|t| t > (hh, mm)).unwrap_or(false) { crate::lock::civil_from_days(crate::lock::days_from_civil(y, mo, d) - 1) } else { today }
        }
    };
    let tm = tm.unwrap_or(if dd == today { (hh, mm) } else { (12, 0) });
    let mut o = serde_json::Map::new();
    o.insert("at".into(), json!(format!("{:04}-{:02}-{:02}T{:02}:{:02}", dd.0, dd.1, dd.2, tm.0, tm.1)));
    o.insert("amount".into(), json!(v));
    o.insert("cur".into(), json!(cur));
    o.insert("memo".into(), json!(w[i..].join(" ")));
    Ok(o)
}

fn at_txt(at: &str) -> String {
    match at.split_once('T') {
        Some((d, t)) => format!("{} {t}", d.replace('-', ". ")),
        None => at.to_string(),
    }
}

fn money(v: f64, cur: &str) -> String {
    if cur == "USD" { format!("${}", crate::retrace::comma(v, 2)) } else { format!("{}원", crate::retrace::comma(v, 0)) }
}

/// /기부 <넣기 | 지우기 N> → 앞 글 (그 뒤에 기록판) · None = 기부 몫 명령 (Python 이)
pub fn donation(data: &Path, arg: &str) -> Option<Result<String, String>> {
    let w: Vec<&str> = arg.split_whitespace().collect();
    let w0 = *w.first()?;
    if ["했음", "했어", "완료", "done", "켜기", "on", "끄기", "off", "비율", "pct"].contains(&w0.trim_end_matches('%')) {
        return Some(Err(format!("\u{0}{}", donate_due(data, arg))));      // 기부 몫 (앞 \0 = 이 글만 보냄)
    }
    let _g = crate::DON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut rows = crate::donation_rows(data);
    if ["지우기", "삭제", "del", "delete"].contains(&w0) {
        let mut sorted = rows.clone();
        sorted.sort_by(|a, b| b.get("at").and_then(|x| x.as_str()).unwrap_or("").cmp(a.get("at").and_then(|x| x.as_str()).unwrap_or("")));
        let n = w.get(1).and_then(|x| x.parse::<i64>().ok()).filter(|n| *n >= 1 && (*n as usize) <= sorted.len().min(10));
        let Some(n) = n else { return Some(Err("몇 번을 지울지 번호를 붙여 주세요 (예: <code>/기부 지우기 2</code>)\n\n".into())) };
        let r = sorted[(n - 1) as usize].clone();
        let id = r.get("id").cloned();
        rows.retain(|x| x.get("id") != id.as_ref());
        if !crate::donation_save(data, &rows) {
            return Some(Err("⚠️ 저장하지 못했어요\n\n".into()));
        }
        let cur = r.get("cur").and_then(|x| x.as_str()).unwrap_or("KRW");
        return Some(Ok(format!("🗑 지웠어요: {} · {}\n\n", at_txt(r.get("at").and_then(|x| x.as_str()).unwrap_or("")), money(r.get("amount").and_then(|x| x.as_f64()).unwrap_or(0.0), cur))));
    }
    let p = match don_parse(arg) { Ok(p) => p, Err(e) => return Some(Err(format!("⚠️ {}\n\n{}", esc(&e), crate::tgcmd::DONATE_HELP))) };
    let c = match crate::donation_clean(&p) { Ok(c) => c, Err(Some(e)) => return Some(Err(format!("⚠️ {}\n\n{}", esc(&e), crate::tgcmd::DONATE_HELP))), Err(None) => return Some(Err(format!("⚠️ 금액을 못 읽었어요\n\n{}", crate::tgcmd::DONATE_HELP))) };
    let mut idb = [0u8; 6];
    let _ = getrandom::getrandom(&mut idb);
    let mut row = serde_json::Map::new();
    row.insert("id".into(), json!(idb.iter().map(|x| format!("{x:02x}")).collect::<String>()));
    row.extend(c);
    rows.push(Value::Object(row.clone()));
    if !crate::donation_save(data, &rows) {
        return Some(Err("⚠️ 저장하지 못했어요\n\n".into()));
    }
    let memo = row.get("memo").and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(|m| format!(" · {}", esc(m))).unwrap_or_default();
    Some(Ok(format!("✅ 넣었어요: {} · <b>{}</b>{memo}\n\n", at_txt(row["at"].as_str().unwrap_or("")),
                    money(row["amount"].as_f64().unwrap_or(0.0), row["cur"].as_str().unwrap_or("KRW")))))
}

// ── /예측 켜기 · 끄기 · 기록 · <종목> 큰 추세 상승 [메모] (forecast.cmd) ──
const SIZE_KR: [(&str, &str); 3] = [("big", "큰 장"), ("mid", "보통"), ("small", "작은 장")];
const SHAPE_KR: [(&str, &str); 3] = [("trend", "추세일"), ("mid", "보통"), ("box", "박스일")];
const DIR_KR: [(&str, &str); 3] = [("up", "상승"), ("down", "하락"), ("none", "모름")];
const WORDS: [(&str, &str, &str); 11] = [("큰", "size", "big"), ("큼", "size", "big"), ("작은", "size", "small"), ("작음", "size", "small"), ("보통", "size", "mid"),
    ("추세", "shape", "trend"), ("박스", "shape", "box"), ("횡보", "shape", "box"), ("상승", "dir", "up"), ("하락", "dir", "down"), ("모름", "dir", "none")];

fn kr(map: &[(&str, &str)], k: &str) -> String {
    map.iter().find(|x| x.0 == k).map(|x| x.1.to_string()).unwrap_or_else(|| k.to_string())
}

fn glabel(st: &Value, g: &str) -> String {
    crate::views::glabel_pub(st, g).map(|v| crate::settings::py_str(&v)).unwrap_or_else(|| g.to_string())
}

fn fc_groups(st: &Value) -> Vec<String> {
    match st.get("forecast").and_then(|f| f.get("groups")) {
        Some(Value::Array(a)) => a.iter().map(crate::settings::py_str).collect(),
        _ => vec!["nasdaq".into(), "gold".into()],
    }
}

fn pct(a: (i64, i64)) -> String {
    if a.1 > 0 { format!("{}% ({}/{})", crate::settings::py_round(a.0 as f64 / a.1 as f64 * 100.0, 0) as i64, a.0, a.1) } else { "-".into() }
}

fn fc_record(data: &Path) -> String {
    let s = st(data);
    let d: Value = std::fs::read(data.join("forecast.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}));
    let days = d.get("days").and_then(|x| x.as_object()).cloned().unwrap_or_default();
    let mut l = vec!["🏁 <b>예측 기록</b> (최근 10거래일 · ✅ 맞음 ❌ 틀림 · 보통 · 모름은 채점 안 함)".to_string()];
    let mut keys: Vec<&String> = days.keys().collect();
    keys.sort_by(|a, b| b.cmp(a));
    let mark = |p: Option<&Value>| -> String {
        let Some(p) = p.filter(|p| crate::pyfmt::truthy(Some(p))) else { return "-".into() };
        let sc = p.get("score").cloned().unwrap_or(json!({}));
        let f = |kk: &str, map: &[(&str, &str)]| {
            let v = p.get(kk).and_then(|x| x.as_str()).unwrap_or("");
            let m = match sc.get(kk) { None | Some(Value::Null) => "", Some(x) if crate::pyfmt::truthy(Some(x)) => "✅", _ => "❌" };
            format!("{}{m}", kr(map, v))
        };
        format!("{} {} {}", f("size", &SIZE_KR), f("shape", &SHAPE_KR), f("dir", &DIR_KR))
    };
    for key in keys.into_iter().take(20) {
        let row = &days[key];
        let (k, g) = key.split_once('|').unwrap_or((key, ""));
        let act = row.get("actual").filter(|a| crate::pyfmt::truthy(Some(a)));
        let at = act.map(|a| format!(" 실제: {} 장 · {} · {}", if crate::pyfmt::truthy(a.get("big")) { "큰" } else { "작은" },
                                       if crate::pyfmt::truthy(a.get("trend")) { "추세일" } else { "박스일" }, if crate::pyfmt::truthy(a.get("up")) { "상승" } else { "하락" }))
            .unwrap_or_else(|| " (진행 중)".into());
        l.push(format!("\n<b>{k} {}</b>{at}", esc(&glabel(&s, g))));
        l.push(format!("🤖 {}\n✍️ {}", mark(row.get("auto")), mark(row.get("mine"))));
    }
    for g in fc_groups(&s) {
        let mut t: std::collections::HashMap<(&str, &str), (i64, i64)> = Default::default();
        for (key, row) in &days {
            if !key.ends_with(&format!("|{g}")) {
                continue;
            }
            for w in ["auto", "mine"] {
                if let Some(sc) = row.get(w).and_then(|x| x.get("score")).and_then(|x| x.as_object()) {
                    for k in ["size", "shape", "dir"] {
                        match sc.get(k) {
                            None | Some(Value::Null) => {}
                            Some(v) => {
                                let e = t.entry((w, k)).or_default();
                                e.1 += 1;
                                if crate::pyfmt::truthy(Some(v)) {
                                    e.0 += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        let p = |w: &str, k: &str| pct(t.get(&(if w == "auto" { "auto" } else { "mine" }, match k { "size" => "size", "shape" => "shape", _ => "dir" })).cloned().unwrap_or((0, 0)));
        l.push(format!("\n<b>{} 누적</b> 🤖 크기 {} · 모양 {} · 방향 {}\n                ✍️ 크기 {} · 모양 {} · 방향 {}", esc(&glabel(&s, &g)),
                       p("auto", "size"), p("auto", "shape"), p("auto", "dir"), p("mine", "size"), p("mine", "shape"), p("mine", "dir")));
    }
    l.join("\n")
}

/// /예측 <인자> → (글, 버튼)
pub async fn forecast(data: &Path, http: &reqwest::Client, arg: &str) -> Option<(String, Option<Value>)> {
    let w = split(arg);
    let w0 = w.first()?.as_str();
    let mut msg = String::new();
    match w0 {
        "켜기" | "on" => {
            msg = match save(data, json!({"forecast": {"enabled": true}})) { Ok(()) => "🔔 아침 예측 메시지를 켰어요 (거래일 시작 뒤 한 번)\n\n".into(), Err(e) => format!("⚠️ {}\n\n", esc(&e)) };
        }
        "끄기" | "off" => {
            msg = match save(data, json!({"forecast": {"enabled": false}})) { Ok(()) => "🔕 아침 예측 메시지를 껐어요\n\n".into(), Err(e) => format!("⚠️ {}\n\n", esc(&e)) };
        }
        "기록" => return Some((crate::rp::cut(&fc_record(data)), None)),
        _ => {
            let s = st(data);
            let g = crate::tgx::gkey(&s, w0);
            let mut patch: Vec<(String, String)> = vec![];
            let mut note: Vec<String> = vec![];
            if g.is_some() {
                for x in &w[1..] {
                    match WORDS.iter().find(|y| y.0 == x.as_str()) {
                        Some((_, k, v)) if !patch.iter().any(|p| p.0 == *k) => patch.push((k.to_string(), v.to_string())),
                        _ => note.push(x.clone()),
                    }
                }
            }
            match (g, patch.is_empty()) {
                (Some(g), false) => {
                    let _ = crate::fc::cmd_view(data, http).await;            // 오늘 줄을 먼저 만듦 (refresh)
                    let (d2, g2, n2) = (data.to_path_buf(), g.clone(), if note.is_empty() { None } else { Some(note.join(" ")) });
                    let r = tokio::task::spawn_blocking(move || crate::fc::set_mine(&d2, &g2, &patch, n2.as_deref())).await.ok()?;
                    msg = match r {
                        Ok(_) => format!("✍️ {} 내 예측을 저장했어요\n\n", esc(&glabel(&s, &g))),
                        Err(Some(e)) => format!("⚠️ {}\n\n", esc(&e)),
                        Err(None) => "⚠️ 예측 기록을 읽지 못했어요\n\n".into(),
                    };
                }
                _ => msg = "⚠️ 예: /예측 나스닥 큰 추세 상승 [메모]\n\n".into(),
            }
        }
    }
    let (t, kb) = crate::fc::cmd_view(data, http).await?;
    Some((format!("{msg}{t}"), Some(kb)))
}

// ── 🤲 기부 몫 (services/donate.py) - /기부 했음 · 켜기 · 끄기 · 비율 ──
fn dn_cfg(data: &Path) -> (bool, f64) {
    let s = st(data);
    let pn = s.get("pnl").cloned().unwrap_or(Value::Null);
    let pct = match pn.get("donate_pct").filter(|v| crate::pyfmt::truthy(Some(v))).and_then(|v| crate::pyfmt::float(v)) { Some(Ok(x)) if x != 0.0 => x, _ => 10.0 };
    (crate::pyfmt::truthy(pn.get("donate_enabled")), pct)
}

fn dn_load(data: &Path) -> Value {
    std::fs::read(data.join("donate.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).filter(|v: &Value| v.is_object()).unwrap_or(json!({"items": []}))
}

fn dn_save(data: &Path, d: &Value) -> bool {
    let tmp = data.join("donate.json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(d).unwrap_or_default()).is_ok() && std::fs::rename(&tmp, data.join("donate.json")).is_ok()
}

fn won(v: f64) -> String {
    match crate::fx::rate().map(|x| x.0) { Some(r) if r != 0.0 => format!(" (≈₩{})", crate::live::fc(crate::fx::py_round(v * r) as f64, 0, false)), _ => String::new() }
}

fn usd(v: f64) -> String {
    crate::live::fc(v, 2, false)
}

fn items(d: &Value) -> Vec<Value> {
    d.get("items").and_then(|x| x.as_array()).cloned().unwrap_or_default()
}

fn pend_of(d: &Value) -> f64 {
    items(d).iter().filter(|x| !crate::pyfmt::truthy(x.get("done"))).filter_map(|x| x.get("due").and_then(|v| v.as_f64())).fold(0.0, |a, b| a + b)
}

/// donation._due_txt - 기부 몫을 켰을 때 기록판 위에 붙는 줄
pub fn due_txt(data: &Path) -> String {
    let (on, pct) = dn_cfg(data);
    if !on {
        return String::new();
    }
    let pend = pend_of(&dn_load(data));
    format!("🤲 기부 몫 (출금의 {}%) 아직 안 한 것 <b>${}</b>{}{}\n\n", crate::pyfmt::g(pct), usd(pend), won(pend), if pend > 0.005 { " · 했으면 <code>/기부 했음</code>" } else { "" })
}

fn dn_summary(data: &Path) -> String {
    let (on, pct) = dn_cfg(data);
    let its = items(&dn_load(data));
    let (y, m, d, _, _) = now_kst();
    let kd = |ts: i64| { let x = ts + 9 * 3600; crate::lock::civil_from_days(x.div_euclid(86400)) };
    let s = |f: &dyn Fn((i64, i64, i64)) -> bool| {
        let xs: Vec<&Value> = its.iter().filter(|x| f(kd(x.get("ts").and_then(|v| v.as_i64()).unwrap_or(0)))).collect();
        let due: f64 = xs.iter().filter_map(|x| x.get("due").and_then(|v| v.as_f64())).fold(0.0, |a, b| a + b);
        let done: f64 = xs.iter().filter(|x| crate::pyfmt::truthy(x.get("done"))).filter_map(|x| x.get("due").and_then(|v| v.as_f64())).fold(0.0, |a, b| a + b);
        (due, done, xs.len())
    };
    let (td, tdone, tn) = s(&|t| t == (y, m, d));
    let (md, mdone, _) = s(&|t| (t.0, t.1) == (y, m));
    let pend: f64 = its.iter().filter(|x| !crate::pyfmt::truthy(x.get("done"))).filter_map(|x| x.get("due").and_then(|v| v.as_f64())).fold(0.0, |a, b| a + b);
    let days: std::collections::HashSet<(i64, i64, i64)> = its.iter().filter(|x| crate::pyfmt::truthy(x.get("done")))
        .map(|x| kd(x.get("ts").and_then(|v| v.as_i64()).unwrap_or(0))).filter(|t| (t.0, t.1) == (y, m)).collect();
    format!("🤲 <b>기부 몫 {}</b> · 출금한 돈의 {}%\n오늘 ${}{} (출금 {tn}번 · 한 것 ${})\n이번 달 ${}{} (한 것 ${} · {}일)\n아직 안 한 것 <b>${}</b>{}\n\n<i>/기부 했음 · /기부 켜기 · 끄기 · /기부 비율 10\n출금 규칙(관리 화면 텔레그램 탭)에서도 켜고 끔</i>",
            if on { "켜짐" } else { "꺼짐" }, crate::pyfmt::g(pct), usd(td), won(td), usd(tdone), usd(md), won(md), usd(mdone), days.len(), usd(pend), won(pend))
}

/// /기부 했음 · 켜기 · 끄기 · 비율 N (donate.cmd)
pub fn donate_due(data: &Path, arg: &str) -> String {
    let a = arg.replace('%', " ");
    let w: Vec<&str> = a.split_whitespace().collect();
    let mut head = String::new();
    match w.first().copied() {
        Some("했음") | Some("했어") | Some("완료") | Some("done") => {
            let mut d = dn_load(data);
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs() as i64).unwrap_or(0);
            let mut amt = 0.0;
            if let Some(arr) = d.get_mut("items").and_then(|x| x.as_array_mut()) {
                for x in arr.iter_mut() {
                    if !crate::pyfmt::truthy(x.get("done")) {
                        x["done"] = json!(true);
                        x["done_at"] = json!(now);
                        amt += x.get("due").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    }
                }
            }
            dn_save(data, &d);
            head = if amt > 0.0 { format!("🙏 기부 ${}{} 했음으로 기록했습니다.\n\n", usd(amt), won(amt)) } else { "남은 기부 몫이 없습니다.\n\n".into() };
        }
        Some("켜기") | Some("on") => { let _ = save(data, json!({"pnl": {"donate_enabled": true}})); }
        Some("끄기") | Some("off") => { let _ = save(data, json!({"pnl": {"donate_enabled": false}})); }
        Some("비율") | Some("pct") if w.len() > 1 => {
            if let Ok(v) = w[1].parse::<f64>() {
                if v > 0.0 && v <= 100.0 {
                    let _ = save(data, json!({"pnl": {"donate_pct": v}}));
                }
            }
        }
        _ => {}
    }
    format!("{head}{}", dn_summary(data))
}
