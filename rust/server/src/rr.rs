//! 🏷 근거 알림 (services/telegram_tags.py remind_loop 와 같은 일) - 정해진 시각(분)에 근거 태그가 빠진 최근 거래 목록을 보냄
//!   설정 telegram.reason_remind {enabled, mode times|interval, times, every_hours, start, end, lookback_hours}
//!   근거방(/알림방 reason)이 있으면 그리로 · 하나도 없으면 안 보냄 · 같은 분에는 한 번만 · data/rust_reason.off 가 있으면 안 함

use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const MAX_DATA: usize = 64;
static SENT: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub fn reset() {
    *SENT.lock().unwrap() = None;
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn encode(ids: &[i64]) -> String {
    let mut v: Vec<i64> = ids.to_vec();
    v.sort();
    v.dedup();
    let mut segs = vec![];
    let mut i = 0;
    while i < v.len() {
        let mut j = i;
        while j + 1 < v.len() && v[j + 1] == v[j] + 1 {
            j += 1;
        }
        segs.push(if i == j { v[i].to_string() } else { format!("{}-{}", v[i], v[j]) });
        i = j + 1;
    }
    segs.join(".")
}

/// telegram_tags.ids_token
pub(crate) fn ids_token(ids: &[i64]) -> Option<String> {
    let mut v: Vec<i64> = ids.iter().copied().filter(|i| *i != 0).collect();
    v.sort();
    v.dedup();
    let mut out: Vec<i64> = vec![];
    for i in v {
        let mut t = out.clone();
        t.push(i);
        if format!("tg:c:{}:mv.99999.99999", encode(&t)).len() > MAX_DATA {
            break;
        }
        out.push(i);
    }
    if out.is_empty() { None } else { Some(encode(&out)) }
}

fn hhmm(s: &str) -> Option<i64> {
    let (h, m) = s.split_once(':')?;
    Some(crate::pyfmt::int(&json!(h)).and_then(|x| x.ok())? * 60 + crate::pyfmt::int(&json!(m)).and_then(|x| x.ok())?)
}

/// telegram_tags.remind_slots (못 읽으면 None - Python 은 오류)
fn slots(rr: &Value) -> Option<Vec<i64>> {
    let gs = |k: &str, d: &str| -> String { match rr.get(k) { None => d.into(), Some(Value::String(s)) if !s.is_empty() => s.clone(), Some(v) if !crate::pyfmt::truthy(Some(v)) => "00:00".into(), Some(v) => crate::settings::py_str(v) } };
    let mut out: Vec<i64> = vec![];
    if rr.get("mode").and_then(|v| v.as_str()) == Some("interval") {
        let (start, end) = (hhmm(&gs("start", "08:00"))?, hhmm(&gs("end", "23:00"))?);
        let span = { let s = (end - start).rem_euclid(1440); if s == 0 { 1440 } else { s } };
        let eh = match rr.get("every_hours") { None => 2.0, Some(v) => match crate::pyfmt::float(v) { Some(Ok(f)) => f, _ => return None } };
        let step = 30.max((eh * 60.0).trunc() as i64);
        let mut k = 0;
        while k <= span {
            out.push((start + k).rem_euclid(1440));
            k += step;
        }
    } else {
        if let Some(Value::Array(a)) = rr.get("times") {
            for t in a {
                let s = match t { v if !crate::pyfmt::truthy(Some(v)) => "00:00".into(), Value::String(s) => s.clone(), v => crate::settings::py_str(v) };
                out.push(hhmm(&s)?);
            }
        }
    }
    out.sort();
    out.dedup();
    Some(out)
}

fn db_us(s: &str) -> Option<i64> {
    Some(crate::lock::parse_kst(s)? + 9 * 3_600_000_000)
}

fn sql_dt(us: i64) -> String {
    let s = us.div_euclid(1_000_000);
    let f = us.rem_euclid(1_000_000);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{f:06}", r / 3600, r % 3600 / 60, r % 60)
}

struct G {
    grouped: bool,
    symbol: Option<String>,
    side: Option<String>,
    start: i64,
    last: i64,
    ids: Vec<i64>,
    open: Vec<i64>,
    close: Vec<i64>,
    vol: f64,
    net: f64,
    closed: i64,
}

fn untagged(data: &Path, hours: f64, now: f64) -> Option<Vec<G>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let since = ((now - hours * 3600.0) * 1e6).round() as i64;
    let mut q = c.prepare("SELECT trades.id, trades.account_id, trades.symbol, trades.position, trades.open_time, trades.close_time, trades.volume, trades.profit, trades.commission, trades.group_id \
                           FROM trades WHERE trades.open_time >= ? ORDER BY trades.open_time").ok()?;
    let rows: Vec<(i64, Option<i64>, Option<String>, Option<String>, String, Option<String>, Option<f64>, Option<f64>, Option<f64>, Option<i64>)> = q.query_map([sql_dt(since)], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?))
    }).ok()?.filter_map(|x| x.ok()).collect();
    let mut tq = c.prepare("SELECT trade_tags.type FROM trade_tag_map JOIN trade_tags ON trade_tags.id = trade_tag_map.tag_id WHERE trade_tag_map.trade_id = ?").ok()?;
    let mut groups: Vec<G> = vec![];
    let mut last: Vec<(String, usize)> = vec![];
    for (id, aid, sym, pos, ot, ct, vol, profit, com, gid) in rows {
        let types: HashSet<String> = tq.query_map([id], |r| r.get::<_, Option<String>>(0)).ok()?.filter_map(|x| x.ok().flatten()).collect();
        let miss_o = !types.contains("entry");
        let has_close = ct.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
        let miss_c = has_close && !(types.contains("exit") || types.contains("loss"));
        if !(miss_o || miss_c) {
            continue;
        }
        let otu = db_us(&ot)?;
        let gid = gid.filter(|g| *g != 0);
        let key = match gid { Some(g) => format!("g|{g}"), None => format!("{:?}|{:?}|{:?}", aid, sym, pos) };
        let idx = last.iter().find(|x| x.0 == key).map(|x| x.1);
        let new = match idx { None => true, Some(i) => gid.is_none() && (otu - groups[i].last) as f64 / 1e6 > 30.0 * 60.0 };
        let gi = if new {
            groups.push(G { grouped: gid.is_some(), symbol: sym.clone(), side: pos.clone(), start: otu, last: otu, ids: vec![], open: vec![], close: vec![], vol: 0.0, net: 0.0, closed: 0 });
            let i = groups.len() - 1;
            match last.iter_mut().find(|x| x.0 == key) { Some(x) => x.1 = i, None => last.push((key, i)) }
            i
        } else {
            idx.unwrap()
        };
        let g = &mut groups[gi];
        g.last = otu;
        g.ids.push(id);
        g.vol += vol.unwrap_or(0.0);
        if has_close {
            g.closed += 1;
            g.net += profit.unwrap_or(0.0) + com.unwrap_or(0.0);
        }
        if miss_o {
            g.open.push(id);
        }
        if miss_c {
            g.close.push(id);
        }
    }
    Some(groups)
}

fn period(hours: f64) -> String {
    if hours >= 24.0 && hours % 24.0 == 0.0 { format!("최근 {}일", crate::pyfmt::g(hours / 24.0)) } else { format!("최근 {}시간", crate::pyfmt::g(hours)) }
}

/// telegram_tags.untagged_message → (글자 그대로의 글, 버튼 줄들) · 없으면 None
fn message(data: &Path, hours: f64, now: f64) -> Option<Option<(String, Value)>> {
    message_as(data, hours, now, false)
}

/// html = true 면 /근거 답장 모양 (제목 굵게 · 종목 이름 html.escape)
fn message_as(data: &Path, hours: f64, now: f64, html: bool) -> Option<Option<(String, Value)>> {
    let groups = untagged(data, hours, now)?;
    if groups.is_empty() {
        return Some(None);
    }
    let limit = 10;
    let n: usize = groups.iter().map(|g| g.ids.len()).sum();
    let mut lines = vec![if html { format!("🏷 <b>근거 없는 거래</b> · {} · {n}건 ({}묶음)", period(hours), groups.len()) }
                         else { format!("🏷 근거 없는 거래 · {} · {n}건 ({}묶음)", period(hours), groups.len()) }];
    let mut kb = vec![];
    let tail = &groups[groups.len().saturating_sub(limit)..];
    for (i, g) in tail.iter().rev().enumerate() {
        let i = i + 1;
        let k = g.start.div_euclid(1_000_000) + 9 * 3600;
        let (_, m, d) = crate::lock::civil_from_days(k.div_euclid(86400));
        let r = k.rem_euclid(86400);
        let miss = [if g.open.is_empty() { String::new() } else { format!("진입 {}", g.open.len()) }, if g.close.is_empty() { String::new() } else { format!("청산 {}", g.close.len()) }]
            .into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
        lines.push(format!("{i}. {}{m:02}/{d:02} {:02}:{:02} {} {} {}lot{}{}\n    빠진 근거: {miss}", if g.grouped { "📦 " } else { "" }, r / 3600, r % 3600 / 60,
                           { let sy = g.symbol.clone().unwrap_or_default(); if html { crate::et::esc(&sy) } else { sy } }, g.side.clone().unwrap_or_else(|| "None".into()), crate::pyfmt::g(g.vol),
                           if g.ids.len() > 1 { format!(" ({}건)", g.ids.len()) } else { String::new() },
                           if g.closed != 0 { format!(" · {}", crate::live::fc(g.net, 2, true)) } else { " · 보유 중".into() }));
        let mut row = vec![];
        if !g.open.is_empty() {
            row.push(json!({"text": format!("{i}. 🏷 진입"), "callback_data": format!("tg:o:{}:show", ids_token(&g.open).map(|t| t).unwrap_or_else(|| "None".into()))}));
        }
        if !g.close.is_empty() {
            row.push(json!({"text": format!("{i}. 🏷 청산"), "callback_data": format!("tg:c:{}:show", ids_token(&g.close).map(|t| t).unwrap_or_else(|| "None".into()))}));
        }
        kb.push(Value::Array(row));
    }
    if groups.len() > limit {
        lines.push(format!("\n외 {}묶음 - 웹 거래내역 [🏷 근거 없음] 에서 한꺼번에 달 수 있습니다.", groups.len() - limit));
    }
    Some(Some((lines.join("\n"), Value::Array(kb))))
}

/// telegram_tags._hours_arg
fn hours_arg(args: &str, default: f64) -> f64 {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(\d+(?:\.\d+)?)\s*(일|d|시간|h)?").unwrap());
    let Some(m) = re.captures(args) else { return default };
    let Ok(v) = m[1].parse::<f64>() else { return default };
    if matches!(m.get(2).map(|x| x.as_str()).unwrap_or("일"), "일" | "d") { v * 24.0 } else { v }
}

/// 텔레그램 /근거 [12시간|3일] (telegram_tags.cmd_reasons) → (HTML 글, 버튼)
pub fn cmd_view(data: &Path, args: &str, now: f64) -> Option<(String, Option<Value>)> {
    let st = crate::settings::get(data).ok()?;
    let rr = st["telegram"].get("reason_remind").filter(|v| v.is_object()).cloned().unwrap_or(json!({}));
    let dflt = match rr.get("lookback_hours") { Some(v) if crate::pyfmt::truthy(Some(v)) => match crate::pyfmt::float(v) { Some(Ok(f)) => f, _ => return None }, _ => 24.0 };
    if !args.is_ascii() && args.chars().any(|c| c.is_numeric() && !c.is_ascii_digit()) {
        return None;                                   // 다른 나라 숫자 글자 - Python 에게
    }
    let hours = hours_arg(args, dflt);
    match message_as(data, hours, now, true)? {
        None => Some((format!("✅ {} 근거 없는 거래가 없습니다.", period(hours)), None)),
        Some((t, kb)) => Some((t, Some(json!({"inline_keyboard": kb})))),
    }
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64) {
    let Ok(st) = crate::settings::get(data) else { return };
    let rr = st["telegram"].get("reason_remind").cloned().unwrap_or(Value::Null);
    let rr = if rr.is_object() { rr } else { json!({}) };
    let k = now.floor() as i64 + 9 * 3600;
    let (y, mo, d) = crate::lock::civil_from_days(k.div_euclid(86400));
    let mins = k.rem_euclid(86400) / 60;
    let key = format!("{y:04}-{mo:02}-{d:02} {:02}:{:02}", mins / 60, mins % 60);
    if !crate::pyfmt::truthy(rr.get("enabled")) {
        return;
    }
    if SENT.lock().unwrap().as_ref().map(|s| s.contains(&key)).unwrap_or(false) {
        return;
    }
    let Some(sl) = slots(&rr) else { return };
    if !sl.contains(&mins) {
        return;
    }
    {
        let mut g = SENT.lock().unwrap();
        let s = g.get_or_insert_with(HashSet::new);
        s.insert(key.clone());
        if s.len() > 200 {
            *s = HashSet::from([key.clone()]);
        }
    }
    let hours = match rr.get("lookback_hours") { Some(v) if crate::pyfmt::truthy(Some(v)) => match crate::pyfmt::float(v) { Some(Ok(f)) => f, _ => return }, _ => 24.0 };
    let Some(Some((text, kb))) = message(data, hours, now) else { return };
    let text = format!("{}\n\n(근거 알림 · 관리 화면 텔레그램 탭에서 끄기·시각 변경)", text);
    let nc = crate::notify::Ctx { data, http, py };
    let Some((_, token, main)) = crate::notify::tg(&nc) else { return };
    if token.is_empty() || main.is_empty() {
        return;
    }
    let room = st.get("reason_room").and_then(|r| r.get("chat_id")).map(|v| match v { Value::Null => String::new(), v => crate::settings::py_str(v).trim().to_string() }).unwrap_or_default();
    let cid = if room.is_empty() { main.clone() } else { room };
    let mut body = json!({"chat_id": cid, "text": text, "disable_web_page_preview": true});
    if crate::pyfmt::truthy(Some(&kb)) {
        body["reply_markup"] = json!({"inline_keyboard": kb});
    }
    if let Some(r) = crate::notify::call(&nc, &token, "sendMessage", &body).await {
        if cid == main {
            if let Some(m) = r["result"]["message_id"].as_i64() {
                crate::tg::note_message(&cid.to_string(), m);
                if !crate::nopy() { let _ = http.post(format!("{py}/internal/note-message")).json(&json!({"chat_id": cid, "message_id": m})).timeout(std::time::Duration::from_secs(5)).send().await; }
            }
        }
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_reason.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    loop {
        if crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) {
            check_once(&data, &http, &py, now_s()).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    }
}
