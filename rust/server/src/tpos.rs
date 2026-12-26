//! 🛑🎯 텔레그램 포지션 SL/TP (services/telegram_live.py pos_button · try_pos · _apply_level · show_positions · _send_amount_level 그대로)
//!   pos:<sl|tp|be>:<o|a>:<계좌>:<티켓> · pos:set:… · pos:same(all):… · pos:pick:… 버튼 · /pos · 가격/금액 답 (src/tgp.rs 의 기다림 "pos")
//!   SL/TP 를 실제로 바꾸는 일이라 data/rust_pos.on 이 있을 때만 (없으면 Python 그대로)

use crate::live::fsum;
use serde_json::{json, Value};
use std::path::Path;

const TTL: f64 = 300.0;
const CHUNK: usize = 10;

pub(crate) fn enabled(data: &Path) -> bool {
    data.join("rust_pos.on").exists()
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn f(v: Option<&Value>) -> f64 {
    match v { Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0), Some(Value::Bool(b)) => *b as i64 as f64, _ => 0.0 }
}

fn ty(p: &Value) -> i64 {
    p.get("type").and_then(|v| v.as_f64()).map(|x| if x == 0.0 { 0 } else if x == 1.0 { 1 } else { -1 }).unwrap_or(-1)
}

fn tk(p: &Value) -> i64 {
    p.get("ticket").and_then(|v| v.as_i64()).unwrap_or(0)
}

fn sym(p: &Value) -> String {
    p.get("symbol").map(crate::settings::py_str).unwrap_or_default()
}

fn digits_i(v: Option<&Value>) -> Option<i64> {
    match v { Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64(), Some(Value::Bool(b)) => Some(*b as i64), _ => None }
}

/// _fmt_price
fn fp(v: f64, digits: Option<&Value>) -> String {
    if v == 0.0 {
        return "없음".into();
    }
    let d = digits_i(digits).unwrap_or(if v.abs() >= 100.0 { 2 } else { 5 });
    crate::live::fc(v, d.max(0) as usize, false)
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

async fn call(c: &Ctx<'_>, method: &str, body: Value) {
    let _ = c.tg.post(format!("{}/bot{}/{method}", c.base, c.token)).json(&body).send().await;
}

/// _targets - (기준 포지션, 바꿀 포지션들) · 읽을 때 SL/TP 고친 시각도 적음 (sltp.observe)
async fn targets(c: &Ctx<'_>, aid: i64, ticket: i64, scope: &str) -> Option<(Value, Vec<Value>)> {
    let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + aid);
    let r = c.http.get(url).timeout(std::time::Duration::from_secs(5)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let rows: Value = r.json().await.ok()?;
    crate::tn::observe(aid, &rows);
    let rows = rows.as_array()?.clone();
    let me = rows.iter().find(|p| p.get("ticket").and_then(|v| v.as_i64()) == Some(ticket))?.clone();
    if scope == "a" {
        let (s, t) = (sym(&me), ty(&me));
        let ts: Vec<Value> = rows.into_iter().filter(|p| sym(p) == s && ty(p) == t).collect();
        return Some((me, ts));
    }
    Some((me.clone(), vec![me]))
}

fn vol(ps: &[Value]) -> f64 {
    fsum(ps.iter().map(|p| f(p.get("volume"))))
}

/// _describe
fn describe(me: &Value, ts: &[Value]) -> String {
    let side = if ty(me) == 0 { "BUY" } else { "SELL" };
    let v = vol(ts);
    let avg = if v != 0.0 { fsum(ts.iter().map(|p| f(p.get("price_open")) * f(p.get("volume")))) / v } else { f(me.get("price_open")) };
    let what = if ts.len() == 1 { format!("#{}", tk(me)) } else { format!("{}개", ts.len()) };
    format!("{} {side} {}lot 📍{} ({what})", esc(&sym(me)), crate::pyfmt::g(v), fp(avg, me.get("digits")))
}

/// _point_value - 계약 크기 · 종목 묶음 기본값 · 1
fn pv(st: &Value, p: &Value) -> f64 {
    let cs = f(p.get("contract_size"));
    if cs != 0.0 {
        return cs;
    }
    let pt = crate::syms::group_of(st, &sym(p)).map(|g| crate::syms::point_of(st, &g)).unwrap_or(0.0);
    if pt != 0.0 { pt } else { 1.0 }
}

fn proj(st: &Value, p: &Value, price: f64) -> f64 {
    let d = if ty(p) == 0 { 1.0 } else { -1.0 };
    (price - f(p.get("price_open"))) * d * f(p.get("volume")) * pv(st, p)
}

/// _fee_rate - 최근 청산 50건 랏당 평균 수수료
fn fee_rate(data: &Path, aid: i64, symbol: &str) -> f64 {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return 0.0 };
    let Ok(mut q) = c.prepare("SELECT commission, volume FROM trades WHERE account_id = ? AND symbol = ? AND close_time IS NOT NULL ORDER BY close_time DESC LIMIT 50") else { return 0.0 };
    let Ok(it) = q.query_map(rusqlite::params![aid, symbol], |r| Ok((r.get::<_, Option<f64>>(0)?, r.get::<_, Option<f64>>(1)?))) else { return 0.0 };
    let rows: Vec<(Option<f64>, Option<f64>)> = it.filter_map(|x| x.ok()).collect();
    let lots = fsum(rows.iter().map(|x| x.1.unwrap_or(0.0)));
    if lots != 0.0 { fsum(rows.iter().map(|x| x.0.unwrap_or(0.0))) / lots } else { 0.0 }
}

async fn balance(c: &Ctx<'_>, aid: i64) -> Option<f64> {
    let v = crate::gd::wget(c.http, aid, "/account-info", 5).await?;
    crate::equity::observe(aid, &v);                   // worker_get 처럼 평가금 1분 기록
    let b = match v.get("balance") { Some(x) if crate::pyfmt::truthy(Some(x)) => match crate::pyfmt::float(x) { Some(Ok(b)) => b, _ => return None }, _ => 0.0 };
    if b != 0.0 { Some(b) } else { None }
}

fn pct(v: f64, base: Option<f64>) -> String {
    match base { Some(b) if b > 0.0 => format!(" ({:+.1}%)", v / b * 100.0), _ => String::new() }
}

/// _s
fn s_(v: f64) -> String {
    format!("{}{}", if v > 0.0 { "+" } else { "" }, crate::live::fc(v, 2, false))
}

/// _money
fn money(c: &Ctx<'_>, v: f64, sltp: bool) -> String {
    let fx = crate::tn::fx(c.st);
    format!("{}${}{}", if v < 0.0 { "-" } else if v > 0.0 { "+" } else { "" }, crate::live::fc(v.abs(), 2, false), if sltp { fx.sltp_suffix(v) } else { fx.suffix(v, true) })
}

struct At {
    swap: f64,
    fee: f64,
    now: f64,
    bal: Option<f64>,
}

/// _at_price
async fn at_price(c: &Ctx<'_>, aid: i64, me: &Value, ts: &[Value]) -> At {
    let (d, s) = (c.data.to_path_buf(), sym(me));
    let rate = tokio::task::spawn_blocking(move || fee_rate(&d, aid, &s)).await.unwrap_or(0.0);
    let fee = -rate.abs() * vol(ts);
    let swap = fsum(ts.iter().map(|p| f(p.get("swap"))));
    let now = fsum(ts.iter().map(|p| f(p.get("profit")))) + swap + fee;
    At { swap, fee, now, bal: balance(c, aid).await }
}

fn at_of(st: &Value, a: &At, ts: &[Value], price: f64) -> f64 {
    fsum(ts.iter().map(|p| proj(st, p, price))) + a.swap + a.fee
}

/// sltp.level_options - [(값, 개수, 고친 시각)] 최근 고친 값 먼저, 그다음 많이 걸린 값
fn level_options(aid: i64, ps: &[Value], key: &str) -> Vec<(f64, i64, i64)> {
    let mut opts: Vec<(f64, i64, i64)> = vec![];
    for p in ps {
        let v = crate::settings::py_round(f(p.get(key)), 10);
        if v == 0.0 {
            continue;
        }
        let ch = crate::tn::changed(aid, tk(p), key);
        match opts.iter_mut().find(|o| o.0 == v) {
            Some(o) => {
                o.1 += 1;
                o.2 = o.2.max(ch);
            }
            None => opts.push((v, 1, ch)),
        }
    }
    opts.sort_by(|a, b| (-a.2, -a.1).cmp(&(-b.2, -b.1)));
    opts
}

fn same_v(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9
}

/// _apply_level - targets 에 SL/TP 를 걸고 결과 + 닿으면 손익 (whole = 맞추기처럼 일부만 고칠 때 같은 종목 · 방향 전체)
async fn apply_level(c: &Ctx<'_>, cid: &str, aid: i64, field: &str, price: f64, ts: &[Value], me: &Value, whole: Option<&[Value]>) {
    let cur = f(me.get("price_current"));
    let buy = ty(me) == 0;
    let label = if field == "sl" { "SL" } else { "TP" };
    if price != 0.0 && cur != 0.0 {
        let below = price < cur;
        let ok = if buy { if field == "sl" { below } else { !below } } else if field == "sl" { !below } else { below };
        if !ok {
            let wh = if buy { if field == "sl" { "아래" } else { "위" } } else if field == "sl" { "위" } else { "아래" };
            say(c, cid, &format!("❌ {} 포지션의 {label}은(는) 현재가({})보다 {wh}여야 합니다.", if buy { "BUY" } else { "SELL" }, fp(cur, me.get("digits"))), None).await;
            return;
        }
    }
    let tickets: Vec<i64> = ts.iter().map(tk).collect();
    let mut mid: Option<i64> = None;
    if tickets.len() > CHUNK {
        mid = say(c, cid, &format!("⏳ {label} 적용 중… 0/{}", tickets.len()), None).await;
    }
    let (ok, failed) = {
        let cid_s = cid.to_string();
        let pg = move |done: usize, total: usize| -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            let cid_s = cid_s.clone();
            Box::pin(async move {
                if let Some(m) = mid {
                    if done < total {
                        call(c, "editMessageText", json!({"chat_id": cid_s, "message_id": m, "text": format!("⏳ {label} 적용 중… {done}/{total}")})).await;
                    }
                }
            })
        };
        crate::gp::apply_sltp(c.http, aid, field, &tickets, price, Some(&pg)).await
    };
    if let Some(m) = mid {
        call(c, "deleteMessage", json!({"chat_id": cid, "message_id": m})).await;
    }
    let failed: Vec<(i64, String)> = failed.into_iter().filter(|(t, _)| !ok.contains(t)).collect();
    let what = if price == 0.0 { "해제".to_string() } else { fp(price, me.get("digits")) };
    let mut msg = format!("{} {}\n{label} {what} · {}/{}개 적용", if failed.is_empty() { "✅" } else { "⚠️" }, describe(me, ts), ok.len(), ts.len());
    if price != 0.0 {
        let other = whole.filter(|w| w.len() > ts.len());
        let base: &[Value] = other.unwrap_or(ts);
        if other.is_some() {
            msg += &format!(" (이제 같은 종목 · 방향 {}개 전부 이 값)", base.len());
        }
        let a = at_price(c, aid, me, base).await;
        let t = at_of(c.st, &a, base, price);
        msg += &format!("\n닿으면{} <b>{}</b>{} · 지금 {} 대비 {} (수수료·스왑 포함)", if other.is_some() { format!(" ({}개 전체)", base.len()) } else { String::new() },
                        money(c, t, true), pct(t, a.bal), money(c, a.now, false), s_(t - a.now));
    }
    if !failed.is_empty() {
        let mut rs: Vec<String> = vec![];
        for (_, r) in &failed {
            if !rs.contains(r) {
                rs.push(r.clone());
            }
        }
        rs.sort();
        let j = rs.join(", ");
        msg += &format!("\n실패: {}", esc(&j.chars().take(200).collect::<String>()));
        if rs.iter().any(|r| r.contains("10016")) {
            msg += "\n(가격이 현재가에 너무 가깝거나 방향이 맞지 않습니다)";
        }
    }
    say(c, cid, &msg, None).await;
    crate::lvl::force();
}

const GONE: &str = "이 포지션은 이미 청산됐거나 MT5에 연결되지 않았습니다.";

/// _send_level_choice - SL/TP 가 서로 다를 때 값마다 버튼
async fn level_choice(c: &Ctx<'_>, cid: &str, aid: i64, me: &Value, ts: &[Value], opts: &[(&str, Vec<(f64, i64, i64)>)]) {
    let d = me.get("digits");
    let mut lines = vec![format!("📋 <b>맞추기</b> · {}", describe(me, ts)), "어느 값으로 전부 맞출까요?".to_string()];
    let a = at_price(c, aid, me, ts).await;
    lines.push(format!("지금 손익 {}{} · 아래는 전부 그 값으로 맞췄을 때 닿으면 손익 (수수료 · 스왑 포함)", money(c, a.now, false), pct(a.now, a.bal)));
    let at = |v: f64| at_of(c.st, &a, ts, v);
    let mut rows: Vec<Value> = vec![];
    let mut recent_any = false;
    for (fld, o) in opts {
        let name = if *fld == "sl" { "SL" } else { "TP" };
        if o.is_empty() {
            lines.push(format!("{name}: 없음"));
            continue;
        }
        if o.len() == 1 {
            let left = ts.iter().filter(|p| f(p.get(*fld)) == 0.0).count();
            lines.push(format!("{name}: {} 하나{} → {}{}", fp(o[0].0, d), if left > 0 { format!(" (빠진 {left}개는 이 값으로)") } else { String::new() },
                               money(c, at(o[0].0), true), pct(at(o[0].0), a.bal)));
            continue;
        }
        lines.push(format!("{name}: 값이 {}가지", o.len()));
        for x in o.iter().take(4) {
            let v = at(x.0);
            lines.push(format!("  · {name} {} ({}개) → <b>{}</b>{}", fp(x.0, d), x.1, money(c, v, true), pct(v, a.bal)));
        }
        for (i, x) in o.iter().take(4).enumerate() {
            let recent = i == 0 && x.2 > 0;
            recent_any |= recent;
            rows.push(json!([{"text": format!("{name} {} · {}개{} → {}", fp(x.0, d), x.1, if recent { " · 최근" } else { "" }, money(c, at(x.0), true)),
                              "callback_data": format!("pos:pick:{fld}:{aid}:{}:{}", tk(me), crate::backup::py_float(x.0))}]));
        }
    }
    if recent_any {
        let both = opts.iter().all(|(_, o)| o.len() > 1);
        let first = opts.iter().find_map(|(_, o)| if o.len() > 1 && o[0].2 > 0 { Some(o[0].0) } else { None });
        let tail = match first { Some(v) if !both && v != 0.0 => format!(" → {}", money(c, at(v), true)), _ => String::new() };
        rows.insert(0, json!([{"text": format!("⚡ 최근 고친 값으로 맞추기{}{tail}", if both { " (SL·TP 둘 다)" } else { "" }), "callback_data": format!("pos:pick:both:{aid}:{}", tk(me))}]));
    } else {
        lines.push("<i>어느 값을 최근에 고쳤는지 모릅니다 (서버가 켜진 뒤 바뀐 게 없음). 맞출 값을 직접 고르세요</i>".into());
    }
    say(c, cid, &lines.join("\n"), Some(json!({"inline_keyboard": rows}))).await;
}

fn bg(c: &Ctx<'_>, cid: &str, job: Job) {
    let (data, http, py, tg, base, token, st, cid) = (c.data.to_path_buf(), c.http.clone(), c.py.to_string(), c.tg.clone(), c.base.to_string(), c.token.to_string(), c.st.clone(), cid.to_string());
    tokio::spawn(async move {
        let c = Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, st: &st };
        for (aid, field, price, ts, me, whole) in job {
            apply_level(&c, &cid, aid, &field, price, &ts, &me, whole.as_deref()).await;
        }
    });
}

type Job = Vec<(i64, String, f64, Vec<Value>, Value, Option<Vec<Value>>)>;

fn ceil_floor(price: f64, digits: i64, up: bool) -> f64 {
    let step = 10f64.powi(-digits as i32);
    let k = if up { (price / step - 1e-9).ceil() } else { (price / step + 1e-9).floor() };
    crate::settings::py_round(k * step, digits.max(0) as usize)
}

/// pos_button - 콜백 답 (짧은 글)
pub async fn button(c: &Ctx<'_>, cid: &str, data: &str) -> String {
    let parts: Vec<&str> = data.split(':').collect();
    if data.starts_with("pos:same:") || data.starts_with("pos:sameall:") {
        let (Some(kind), Some(Ok(aid)), Some(Ok(ticket))) = (parts.get(1), parts.get(2).map(|x| x.parse::<i64>()), parts.get(3).map(|x| x.parse::<i64>())) else { return "잘못된 버튼".into() };
        if parts.len() != 4 {
            return "잘못된 버튼".into();
        }
        let Some((me, ts)) = targets(c, aid, ticket, "a").await else {
            say(c, cid, GONE, None).await;
            return "포지션 없음".into();
        };
        if *kind == "sameall" {
            let opts = vec![("sl", level_options(aid, &ts, "sl")), ("tp", level_options(aid, &ts, "tp"))];
            if opts.iter().any(|(_, o)| o.len() > 1) {
                level_choice(c, cid, aid, &me, &ts, &opts).await;
                return "어느 값으로 맞출지 고르세요".into();
            }
        }
        let rt = if *kind == "sameall" { 1_000_000_000_000_000_000i64 } else { ticket };
        let older: Vec<Value> = ts.iter().filter(|p| tk(p) < rt).cloned().collect();
        let rsl = level_options(aid, &older, "sl").first().map(|o| o.0).unwrap_or(0.0);
        let rtp = level_options(aid, &older, "tp").first().map(|o| o.0).unwrap_or(0.0);
        let nsl: Vec<Value> = ts.iter().filter(|p| rsl != 0.0 && !same_v(f(p.get("sl")), rsl)).cloned().collect();
        let ntp: Vec<Value> = ts.iter().filter(|p| rtp != 0.0 && !same_v(f(p.get("tp")), rtp)).cloned().collect();
        if nsl.is_empty() && ntp.is_empty() {
            return if rsl != 0.0 || rtp != 0.0 { "이미 같은 SL/TP 입니다" } else { "먼저 들어간 포지션에 SL/TP 가 없습니다" }.into();
        }
        let mut job: Job = vec![];
        if !nsl.is_empty() {
            job.push((aid, "sl".into(), rsl, nsl, me.clone(), Some(ts.clone())));
        }
        if !ntp.is_empty() {
            job.push((aid, "tp".into(), rtp, ntp, me.clone(), Some(ts.clone())));
        }
        bg(c, cid, job);
        return "같은 SL/TP 거는 중".into();
    }
    if data.starts_with("pos:pick:") {
        let parsed = (|| -> Option<(String, i64, i64, Option<f64>)> {
            let fld = parts.get(2)?.to_string();
            let aid = parts.get(3)?.parse().ok()?;
            let ticket = parts.get(4)?.parse().ok()?;
            let price = match parts.get(5) { Some(x) => Some(py_float(x)?), None => None };
            Some((fld, aid, ticket, price))
        })();
        let Some((fld, aid, ticket, price)) = parsed else { return "잘못된 버튼".into() };
        let Some((me, ts)) = targets(c, aid, ticket, "a").await else {
            say(c, cid, GONE, None).await;
            return "포지션 없음".into();
        };
        let mut job: Job = vec![];
        let fs: Vec<&str> = if fld == "both" { vec!["sl", "tp"] } else { vec![fld.as_str()] };
        for fx in fs {
            let v = if fld != "both" { price.unwrap_or(0.0) } else { level_options(aid, &ts, fx).first().map(|o| o.0).unwrap_or(0.0) };
            let need: Vec<Value> = ts.iter().filter(|p| v != 0.0 && (f(p.get(fx)) - v).abs() > 1e-9).cloned().collect();
            if !need.is_empty() {
                job.push((aid, fx.to_string(), v, need, me.clone(), Some(ts.clone())));
            }
        }
        if job.is_empty() {
            return "이미 다 같은 값입니다".into();
        }
        bg(c, cid, job);
        return "맞추는 중".into();
    }
    if data.starts_with("pos:set:") {
        if parts.len() != 7 {
            return "잘못된 버튼".into();
        }
        let (fld, scope) = (parts[2], parts[3]);
        let (Ok(aid), Ok(ticket), Some(price)) = (parts[4].parse::<i64>(), parts[5].parse::<i64>(), py_float(parts[6])) else { return "잘못된 버튼".into() };
        let Some((me, ts)) = targets(c, aid, ticket, scope).await else {
            say(c, cid, GONE, None).await;
            return "포지션 없음".into();
        };
        bg(c, cid, vec![(aid, fld.to_string(), price, ts, me, None)]);
        return format!("{} 설정 중", if fld == "sl" { "SL" } else { "TP" });
    }
    if parts.len() != 5 {
        return "잘못된 버튼".into();
    }
    let (fld, scope) = (parts[1], parts[2]);
    let (Ok(aid), Ok(ticket)) = (parts[3].parse::<i64>(), parts[4].parse::<i64>()) else { return "잘못된 버튼".into() };
    let Some((me, ts)) = targets(c, aid, ticket, scope).await else {
        say(c, cid, GONE, None).await;
        return "포지션 없음".into();
    };
    if fld == "be" {
        let v = vol(&ts);
        let avg = fsum(ts.iter().map(|p| f(p.get("price_open")) * f(p.get("volume")))) / v;
        let mut price = avg;
        let a = at_price(c, aid, &me, &ts).await;
        let base = at_of(c.st, &a, &ts, avg);
        let slope = at_of(c.st, &a, &ts, avg + 1.0) - base;
        if slope != 0.0 {
            price = avg - base / slope;
        }
        if let Some(dg) = digits_i(me.get("digits")) {
            price = ceil_floor(price, dg, ty(&me) == 0);
        }
        bg(c, cid, vec![(aid, "sl".into(), price, ts, me, None)]);
        return "본절 SL (수수료 포함) 설정 중".into();
    }
    let cur = if ts.len() == 1 { f(ts[0].get(fld)) } else { 0.0 };
    let label = if fld == "sl" { "SL(손절)" } else { "TP(익절)" };
    let name = label.split('(').next().unwrap_or("");
    let dg = me.get("digits");
    let a = at_price(c, aid, &me, &ts).await;
    let mut pnl = vec![format!("지금 손익 <b>{}</b>{}", money(c, a.now, false), pct(a.now, a.bal))];
    for fx in if fld == "sl" { ["sl", "tp"] } else { ["tp", "sl"] } {
        let o = level_options(aid, &ts, fx);
        let nm = if fx == "sl" { "SL" } else { "TP" };
        if o.len() == 1 && ts.iter().all(|p| f(p.get(fx)) != 0.0) {
            let v = at_of(c.st, &a, &ts, o[0].0);
            pnl.push(format!("지금 {nm} {} → 닿으면 <b>{}</b>{}", fp(o[0].0, dg), money(c, v, true), pct(v, a.bal)));
        } else if !o.is_empty() {
            pnl.push(format!("지금 {nm} 값이 {}가지{} · 전부 그 값이면: {}", o.len(), if ts.iter().any(|p| f(p.get(fx)) == 0.0) { " (빠진 것 있음)" } else { "" },
                             o.iter().take(3).map(|x| format!("{} → {}", fp(x.0, dg), money(c, at_of(c.st, &a, &ts, x.0), true))).collect::<Vec<_>>().join(" · ")));
        } else {
            pnl.push(format!("지금 {nm} 없음"));
        }
    }
    let _ = (cur, name);
    let text = format!("{}\n{label} 가격을 보내세요.\n현재가 {}\n{}\n금액도 됩니다: <code>-200</code> 손실 200 자리 · <code>+100</code> 수익 100 자리 · <code>-2%</code> 잔고의 2%\n0 을 보내면 해제 · 그만두려면 /cancel",
                       describe(&me, &ts), fp(f(me.get("price_current")), dg), pnl.join("\n"));
    if say(c, cid, &text, Some(json!({"force_reply": true, "input_field_placeholder": "예: 3990.5 또는 -200"}))).await.is_some() {
        crate::tgp::set_pub(c.http, c.py, cid, json!({"type": "pos", "field": fld, "aid": aid, "ticket": ticket, "scope": scope, "at": now_s()})).await;
    }
    "가격을 입력하세요".into()
}

/// float(글) - 앞뒤 공백 빼고 (Python 처럼 inf · nan · 1e3 · _ 구분도)
fn py_float(t: &str) -> Option<f64> {
    let t = crate::tgcmd::py_strip_pub(t);
    if t.is_empty() || t.starts_with('_') || t.ends_with('_') || t.contains("__") {
        return None;
    }
    t.replace('_', "").parse::<f64>().ok().filter(|x| x.is_finite())     // inf · nan 은 가격 · 금액이 아님
}

/// _parse_amount - '-200' '+100' '$-200' '-2%' → (값, %인지)
fn parse_amount(t: &str) -> Option<(f64, bool)> {
    let t: String = crate::tgcmd::py_strip_pub(t).chars().filter(|c| *c != ',' && *c != ' ' && *c != '$').collect();
    let first = t.chars().next()?;
    if first != '+' && first != '-' {
        return None;
    }
    let pct = t.ends_with('%');
    let v = py_float(t.trim_end_matches('%'))?;
    if v != 0.0 { Some((v, pct)) } else { None }
}

/// try_pos - 가격 · 금액 답
pub async fn text(c: &Ctx<'_>, cid: &str, p: &Value, raw: &str) {
    if now_s() - f(p.get("at")) > TTL {
        crate::tgp::pop_pub(c.http, c.py, cid).await;
        say(c, cid, "⏱ 5분이 지났습니다. 버튼을 다시 눌러 주세요.", None).await;
        return;
    }
    let mut t: String = crate::tgcmd::py_strip_pub(raw).replace(',', "");
    if t == "없음" || t == "해제" {
        t = "0".into();
    }
    let aid = p.get("aid").and_then(|v| v.as_i64()).unwrap_or(0);
    let ticket = p.get("ticket").and_then(|v| v.as_i64()).unwrap_or(0);
    let scope = p.get("scope").and_then(|v| v.as_str()).unwrap_or("o").to_string();
    let field = p.get("field").and_then(|v| v.as_str()).unwrap_or("sl").to_string();
    if let Some(amt) = parse_amount(&t) {
        let got = targets(c, aid, ticket, &scope).await;
        crate::tgp::pop_pub(c.http, c.py, cid).await;
        let Some((me, ts)) = got else {
            say(c, cid, GONE, None).await;
            return;
        };
        amount_level(c, cid, aid, &me, &ts, amt, Some(&field), &scope).await;
        return;
    }
    let Some(price) = py_float(&t) else {
        say(c, cid, "가격이나 금액으로 보내 주세요. (예: 3990.5 · -200 · +100 · -2%, 해제는 0 · 그만두려면 /cancel)", None).await;
        return;
    };
    let got = targets(c, aid, ticket, &scope).await;
    crate::tgp::pop_pub(c.http, c.py, cid).await;
    let Some((me, ts)) = got else {
        say(c, cid, GONE, None).await;
        return;
    };
    bg(c, cid, vec![(aid, field, price, ts, me, None)]);
}

struct Lv {
    price: f64,
    at: f64,
    now: f64,
    cur: f64,
    digits: i64,
    fee: f64,
    swap: f64,
    sl_ok: bool,
    tp_ok: bool,
}

/// _level_for - 수수료 · 스왑 포함 amount 손익이 되는 가격 (손익이 amount 보다 나빠지지 않게 반올림)
async fn level_for(c: &Ctx<'_>, aid: i64, ts: &[Value], amount: f64) -> Lv {
    let me = &ts[0];
    let d = if ty(me) == 0 { 1.0 } else { -1.0 };
    let v = vol(ts);
    let avg = fsum(ts.iter().map(|p| f(p.get("price_open")) * f(p.get("volume")))) / v;
    let swap = fsum(ts.iter().map(|p| f(p.get("swap"))));
    let (dd, s) = (c.data.to_path_buf(), sym(me));
    let fee = -tokio::task::spawn_blocking(move || fee_rate(&dd, aid, &s)).await.unwrap_or(0.0).abs() * v;
    let mut p_v = pv(c.st, me);
    let need = amount - swap - fee;
    let mut price = avg + d * need / (v * p_v);
    let q = [("symbol", sym(me)), ("side", (if d > 0.0 { "BUY" } else { "SELL" }).to_string()), ("volume", crate::backup::py_float(v)),
             ("price_open", crate::backup::py_float(avg)), ("price_close", crate::backup::py_float(price))];
    let url = format!("http://127.0.0.1:{}/calc", crate::WORKER_PORT_BASE + aid);
    if let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(5), c.http.get(url).query(&q).send()).await {
        if r.status().is_success() {
            if let Ok(rv) = r.json::<Value>().await {
                if let Some(profit) = rv.get("profit").and_then(|x| x.as_f64()) {
                    let mv = (price - avg) * d * v;
                    if mv.abs() > 1e-9 && profit.abs() > 1e-9 {
                        p_v = profit / mv;
                        price = avg + d * need / (v * p_v);
                    }
                }
            }
        }
    }
    let dg = digits_i(me.get("digits")).unwrap_or(2);
    price = ceil_floor(price, dg, d > 0.0);
    let at = (price - avg) * d * v * p_v + swap + fee;
    let cur = f(me.get("price_current"));
    let now = fsum(ts.iter().map(|p| f(p.get("profit")))) + swap + fee;
    Lv { price, at, now, cur, digits: dg, fee, swap, sl_ok: cur != 0.0 && (price - cur) * d < 0.0, tp_ok: cur != 0.0 && (price - cur) * d > 0.0 }
}

/// _send_amount_level - 금액 → 가격 미리보기 + [✅ 이 가격으로 SL/TP]
async fn amount_level(c: &Ctx<'_>, cid: &str, aid: i64, me: &Value, ts: &[Value], amt: (f64, bool), field: Option<&str>, scope: &str) {
    let (mut value, is_pct) = amt;
    let bal = balance(c, aid).await;
    if is_pct {
        let Some(b) = bal else {
            say(c, cid, "잔고를 읽지 못해 %로 계산할 수 없습니다. 금액으로 보내 주세요.", None).await;
            return;
        };
        value = b * value / 100.0;
    }
    let l = level_for(c, aid, ts, value).await;
    let dgv = json!(l.digits);
    let dg = Some(&dgv);
    let dist = if l.cur != 0.0 { Some((l.price - l.cur).abs()) } else { None };
    let arrow = if l.price > l.cur { "🔺" } else { "🔻" };
    let mut lines = vec![
        format!("{} · 지금 {} ({})", describe(me, ts), fp(l.cur, dg), money(c, l.now, false)),
        format!("{} {}{} → <b>{}</b>{}", if value < 0.0 { "손실" } else { "수익" }, money(c, value, false),
                if is_pct { format!(" (잔고 {}%)", crate::pyfmt::g(amt.0)) } else { String::new() }, fp(l.price, dg),
                dist.map(|x| format!(" (지금가에서 {arrow}{})", crate::live::fc(x, l.digits.max(0) as usize, false))).unwrap_or_default()),
        format!("여기서 청산되면 <b>{}</b>{} · 수수료 {}·스왑 {} 포함", money(c, l.at, true), pct(l.at, bal), money(c, l.fee, false), money(c, l.swap, false)),
    ];
    let key = format!("{scope}:{aid}:{}:{:.*}", tk(me), l.digits.max(0) as usize, l.price);
    let mut btns: Vec<Value> = vec![];
    match field {
        Some("sl") => {
            if l.sl_ok {
                btns.push(json!({"text": "✅ 이 가격으로 SL", "callback_data": format!("pos:set:sl:{key}")}));
            } else {
                lines.push(format!("⚠️ 지금 손익({})보다 좋은 자리라 SL로는 못 겁니다. (SL은 지금가보다 불리한 쪽)", money(c, l.now, false)));
                if l.tp_ok {
                    btns.push(json!({"text": "🎯 TP로 걸기", "callback_data": format!("pos:set:tp:{key}")}));
                }
            }
        }
        Some("tp") => {
            if l.tp_ok {
                btns.push(json!({"text": "✅ 이 가격으로 TP", "callback_data": format!("pos:set:tp:{key}")}));
            } else {
                lines.push(format!("⚠️ 지금 손익({})보다 나쁜 자리라 TP로는 못 겁니다. (TP는 지금가보다 유리한 쪽)", money(c, l.now, false)));
                if l.sl_ok {
                    btns.push(json!({"text": "🛑 SL로 걸기", "callback_data": format!("pos:set:sl:{key}")}));
                }
            }
        }
        _ => {
            if l.sl_ok {
                btns.push(json!({"text": "🛑 이 가격으로 SL", "callback_data": format!("pos:set:sl:{key}")}));
            }
            if l.tp_ok {
                btns.push(json!({"text": "🎯 이 가격으로 TP", "callback_data": format!("pos:set:tp:{key}")}));
            }
        }
    }
    let kb = if btns.is_empty() { None } else { Some(json!({"inline_keyboard": [btns]})) };
    say(c, cid, &lines.join("\n"), kb).await;
}

/// /pos - 종목 · 방향별로 SL/TP 버튼
pub async fn show(c: &Ctx<'_>, cid: &str) {
    let d = c.data.to_path_buf();
    let accs: Vec<(i64, String)> = tokio::task::spawn_blocking(move || -> Vec<(i64, String)> {
        let Ok(c) = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
        let Ok(mut q) = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled IS 1 ORDER BY id") else { return vec![] };
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
    }).await.unwrap_or_default();
    let mut sent = false;
    for (aid, num) in accs {
        let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + aid);
        let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(5), c.http.get(url).send()).await else { continue };
        if !r.status().is_success() {
            continue;
        }
        let Ok(rows) = r.json::<Value>().await else { continue };
        crate::tn::observe(aid, &rows);
        let mut groups: Vec<((String, i64), Vec<Value>)> = vec![];
        for p in rows.as_array().cloned().unwrap_or_default() {
            let k = (sym(&p), ty(&p));
            match groups.iter_mut().find(|g| g.0 == k) { Some(g) => g.1.push(p), None => groups.push((k, vec![p])) }
        }
        groups.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, ps) in groups {
            let me = &ps[0];
            let key = format!("{aid}:{}", tk(me));
            let uniq = |k: &str| -> Option<Value> {
                let mut vs: Vec<Value> = vec![];
                for p in &ps {
                    let v = p.get(k).cloned().unwrap_or(Value::Null);
                    let dup = vs.iter().any(|x| match (x.as_f64(), v.as_f64()) { (Some(a), Some(b)) => a == b, _ => x == &v });
                    if !dup {
                        vs.push(v);
                    }
                }
                if vs.len() == 1 { vs.pop() } else { None }
            };
            let lv = |k: &str| match uniq(k) { Some(v) => fp(f(Some(&v)), me.get("digits")), None => "제각각".into() };
            let info = format!("<b>{}</b>  {}\nSL {} · TP {}", esc(&num), describe(me, &ps), lv("sl"), lv("tp"));
            say(c, cid, &info, Some(json!({"inline_keyboard": [[{"text": "🛑 SL", "callback_data": format!("pos:sl:a:{key}")},
                                                               {"text": "🎯 TP", "callback_data": format!("pos:tp:a:{key}")},
                                                               {"text": "⚖️ 평단 SL", "callback_data": format!("pos:be:a:{key}")}]]}))).await;
            sent = true;
        }
    }
    if !sent {
        say(c, cid, "열린 포지션이 없습니다.", None).await;
    }
}

// ── 🧮 /calc (telegram_live.calc · _calc_amount · _calc_new) - 잠금 켠 계좌의 포지션 ──

const CALC_HELP: &str = "<b>/calc 사용법</b>\n\
• <code>/calc 2640</code> - 지금 포지션이 2640 에 닿으면 손익 (가격이 비슷한 종목 자동)\n\
• <code>/calc 골드 2640</code> - 종목을 정해서\n\
• <code>/calc buy 2650 sl 2640 tp 2670 0.1</code> - 새로 들어갈 때 예상 손익·손익비\n  \
(sl 대신 <code>risk 100</code> 또는 <code>risk 1%</code> 를 넣으면 맞는 랏을 계산)\n\
• <code>/calc -200</code> · <code>/calc 나스닥 +100</code> · <code>/calc -2%</code> - 지금 포지션이 이 손익(수수료·스왑 포함)이 되는 가격 + [SL/TP 걸기] 버튼";

fn lock_accounts(data: &Path) -> Option<Vec<(i64, String)>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut q = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY id").ok()?;
    let v = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, rusqlite::types::Value>(1)?))).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    Some(v.into_iter().map(|(a, n)| (a, match n {
        rusqlite::types::Value::Integer(i) => i.to_string(),
        rusqlite::types::Value::Text(t) => t,
        rusqlite::types::Value::Null => "None".into(),
        rusqlite::types::Value::Real(x) => crate::backup::py_float(x),
        rusqlite::types::Value::Blob(_) => String::new(),
    })).collect())
}

/// worker_get("/positions-all") 5초 - 읽은 SL/TP · 종목 이름 기록도 (worker_client 처럼)
async fn rows_all(c: &Ctx<'_>, aid: i64) -> Option<Vec<Value>> {
    let v = crate::gd::wget(c.http, aid, "/positions-all", 5).await?;
    crate::tn::observe(aid, &v);
    let a = v.as_array()?.clone();
    for p in &a {
        crate::syms::remember(c.st, &sym(p));
    }
    Some(a)
}

/// 종목 이름 고르기 - [key, label, symbol] + names 중 하나에 want 가 들어 있으면
fn name_hit(st: &Value, p: &Value, want: &str) -> bool {
    let s = sym(p);
    let mut names: Vec<String> = vec![];
    if let Some(k) = crate::syms::group_of(st, &s) {
        let gi = crate::zn::group_info(st, &k);
        names.push(k.clone());
        names.push(gi.get("label").map(crate::settings::py_str).unwrap_or_default());
        names.push(s.clone());
        names.extend(crate::syms::groups(st).into_iter().find(|g| g.0 == k).map(|g| g.1).unwrap_or_default());
    } else {
        names.push(s.clone());
    }
    names.iter().any(|x| !x.is_empty() && x.to_lowercase().contains(want))
}

fn sw(c: &Ctx<'_>, v: f64) -> String {
    s_(v) + &crate::tn::fx(c.st).sltp_suffix(v)
}

fn words(t: &str) -> Vec<String> {
    t.replace(',', "").split(crate::tgset::py_space).filter(|x| !x.is_empty()).map(String::from).collect()
}

/// /calc - false 면 Python (애매한 값)
pub async fn calc(c: &Ctx<'_>, cid: &str, args: &str) -> bool {
    let parts = words(args);
    if parts.is_empty() {
        say(c, cid, CALC_HELP, None).await;
        return true;
    }
    if ["buy", "sell", "b", "s", "매수", "매도", "롱", "숏", "long", "short"].contains(&parts[0].to_lowercase().as_str()) {
        return calc_new(c, cid, &parts).await;
    }
    let last = parts.last().unwrap();
    let want = parts[..parts.len() - 1].join(" ");
    let want = crate::tgcmd::py_strip_pub(&want).to_lowercase();
    if let Some(amt) = parse_amount(last) {
        if !amt.0.is_finite() || !enabled(c.data) {
            return false;                              // 금액 → [SL/TP 걸기] 버튼은 data/rust_pos.on 일 때만
        }
        return calc_amount(c, cid, &want, amt).await;
    }
    let Some(price) = py_float(last) else {
        say(c, cid, CALC_HELP, None).await;
        return true;
    };
    if !price.is_finite() {
        return false;
    }
    let d = c.data.to_path_buf();
    let Some(accs) = tokio::task::spawn_blocking(move || lock_accounts(&d)).await.ok().flatten() else { return false };
    let mut lines: Vec<String> = vec![];
    for (aid, num) in accs {
        let Some(rows) = rows_all(c, aid).await else { continue };
        let mut by: Vec<(String, Vec<Value>)> = vec![];
        for p in rows {
            if !p.get("symbol").map(|v| v.is_string()).unwrap_or(false) || p.get("type").is_none() {
                return false;
            }
            if !want.is_empty() {
                if !name_hit(c.st, &p, &want) {
                    continue;
                }
            } else {
                let pc = f(p.get("price_current"));
                if pc == 0.0 || ((price - pc) / pc).abs() > 0.25 {
                    continue;
                }
            }
            let s = sym(&p);
            match by.iter_mut().find(|x| x.0 == s) { Some(x) => x.1.push(p), None => by.push((s, vec![p])) }
        }
        if by.is_empty() {
            continue;
        }
        let bal = balance(c, aid).await;
        for (s, ps) in by {
            let dg = ps[0].get("digits");
            let t = fsum(ps.iter().map(|p| proj(c.st, p, price)));
            let now = fsum(ps.iter().map(|p| f(p.get("profit")) + f(p.get("swap"))));
            let mut sides = vec![];
            for (typ, name) in [(0, "BUY"), (1, "SELL")] {
                let sp: Vec<&Value> = ps.iter().filter(|p| ty(p) == typ).collect();
                if !sp.is_empty() {
                    let v = fsum(sp.iter().map(|p| f(p.get("volume"))));
                    if v == 0.0 {
                        return false;
                    }
                    let avg = fsum(sp.iter().map(|p| f(p.get("price_open")) * f(p.get("volume")))) / v;
                    sides.push(format!("{name} {}lot 평단 {}", crate::pyfmt::g(v), fp(avg, dg)));
                }
            }
            lines.push(format!("<b>{}</b> · 계좌 {} · 지금 {}\n{}\n{} 닿으면 <b>{}</b>{} · 지금 대비 {}", esc(&s), esc(&num), fp(f(ps[0].get("price_current")), dg),
                               sides.join(" / "), fp(price, dg), sw(c, t), pct(t, bal), s_(t - now)));
        }
    }
    if lines.is_empty() {
        say(c, cid, &format!("{} 근처 가격의 보유 포지션이 없습니다.{}", fp(price, None),
                             if !want.is_empty() { " (종목 이름을 확인하세요)" } else { " 종목을 정하려면 예: <code>/calc 골드 2640</code>" }), None).await;
        return true;
    }
    say(c, cid, &format!("🧮 <b>예상 손익</b> (수수료·스왑 제외)\n\n{}", lines.join("\n\n")), None).await;
    true
}

async fn calc_amount(c: &Ctx<'_>, cid: &str, want: &str, amt: (f64, bool)) -> bool {
    let d = c.data.to_path_buf();
    let Some(accs) = tokio::task::spawn_blocking(move || lock_accounts(&d)).await.ok().flatten() else { return false };
    let mut sent = 0;
    for (aid, _) in accs {
        let Some(rows) = rows_all(c, aid).await else { continue };
        let mut gs: Vec<((String, i64), Vec<Value>)> = vec![];
        for p in rows {
            if !p.get("symbol").map(|v| v.is_string()).unwrap_or(false) || !matches!(p.get("type"), Some(Value::Number(n)) if n.is_i64()) {
                return false;
            }
            if !want.is_empty() && !name_hit(c.st, &p, want) {
                continue;
            }
            let k = (sym(&p), p["type"].as_i64().unwrap());
            match gs.iter_mut().find(|x| x.0 == k) { Some(x) => x.1.push(p), None => gs.push((k, vec![p])) }
        }
        for (_, ps) in gs {
            amount_level(c, cid, aid, &ps[0], &ps, amt, None, "a").await;
            sent += 1;
        }
    }
    if sent == 0 {
        say(c, cid, &format!("보유 포지션이 없습니다.{}", if !want.is_empty() { " (종목 이름을 확인하세요)" } else { "" }), None).await;
    }
    true
}

async fn calc_new(c: &Ctx<'_>, cid: &str, parts: &[String]) -> bool {
    let side = if ["buy", "b", "매수", "롱", "long"].contains(&parts[0].to_lowercase().as_str()) { 1.0 } else { -1.0 };
    let rest = &parts[1..];
    let Some(entry) = rest.first().and_then(|x| py_float(x)) else {
        say(c, cid, CALC_HELP, None).await;
        return true;
    };
    if !entry.is_finite() {
        return false;
    }
    let rest = &rest[1..];
    let mut vals: Vec<(String, String)> = vec![];
    let get = |vals: &Vec<(String, String)>, k: &str| vals.iter().find(|x| x.0 == k).map(|x| x.1.clone());
    let mut want = String::new();
    let mut i = 0;
    while i < rest.len() {
        let k = rest[i].to_lowercase();
        if ["sl", "tp", "risk", "rr", "lot"].contains(&k.as_str()) && i + 1 < rest.len() {
            match vals.iter_mut().find(|x| x.0 == k) { Some(x) => x.1 = rest[i + 1].clone(), None => vals.push((k, rest[i + 1].clone())) }
            i += 2;
            continue;
        }
        match py_float(&k) {
            Some(x) => {
                if !x.is_finite() {
                    return false;
                }
                if get(&vals, "lot").is_none() {
                    vals.push(("lot".into(), crate::backup::py_float(x)));
                }
            }
            None => want = k,
        }
        i += 1;
    }
    let mut nums: Vec<Option<f64>> = vec![];
    for k in ["sl", "tp", "lot", "rr", "risk"] {
        match get(&vals, k) {
            None => nums.push(None),
            Some(v) => match py_float(v.trim_end_matches('%')) {
                Some(x) if x.is_finite() => nums.push(Some(x)),
                Some(_) => return false,
                None => {
                    say(c, cid, CALC_HELP, None).await;
                    return true;
                }
            },
        }
    }
    let (mut sl, mut tp, mut lot, rr, mut risk) = (nums[0], nums[1], nums[2], nums[3], nums[4]);
    // 종목: 정했으면 그 묶음, 아니면 진입가가 비슷한 보유 종목, 그것도 없으면 골드
    let label = |k: &str| crate::zn::group_info(c.st, k).get("label").map(crate::settings::py_str);
    let mut g: Option<String> = None;
    if !want.is_empty() {
        g = crate::syms::groups(c.st).into_iter().find(|(k, names)| *k == want || label(k).unwrap_or_default().to_lowercase() == want
                                                       || names.iter().any(|n| n.to_lowercase().contains(&want))).map(|x| x.0);
    }
    let mut pvv: Option<f64> = None;
    let mut bal: Option<f64> = None;
    let mut sym_name: Option<String> = g.as_deref().and_then(label);
    let d = c.data.to_path_buf();
    let Some(accs) = tokio::task::spawn_blocking(move || lock_accounts(&d)).await.ok().flatten() else { return false };
    for (aid, _) in accs {
        let Some(rows) = rows_all(c, aid).await else { continue };
        for p in &rows {
            let pg = crate::syms::group_of(c.st, &sym(p));
            let pc = f(p.get("price_current"));
            if (g.is_some() && pg.is_some() && pg == g) || (g.is_none() && pc != 0.0 && ((entry - pc) / pc).abs() < 0.25) {
                pvv = Some(pv(c.st, p));
                sym_name = Some(sym(p));
                break;
            }
        }
        if bal.is_none() {
            bal = balance(c, aid).await;
        }
        if pvv.is_some() {
            break;
        }
    }
    let pvx = match pvv {
        Some(x) => x,
        None => {
            let gk = g.clone().or_else(|| if crate::syms::is_group(c.st, "gold") { Some("gold".into()) } else { None });
            sym_name = Some(gk.as_deref().map(|k| label(k).unwrap_or_else(|| "?".into())).unwrap_or_else(|| "?".into()));
            let pt = gk.as_deref().map(|k| crate::syms::point_of(c.st, k)).unwrap_or(0.0);
            if pt != 0.0 { pt } else { 1.0 }
        }
    };
    if risk.is_some() && get(&vals, "risk").map(|v| v.ends_with('%')).unwrap_or(false) {
        risk = match bal { Some(b) => Some(b * risk.unwrap() / 100.0), None => None };
    }
    let fc2 = |v: f64| crate::live::fc(v, 2, false);
    let mut out = vec![format!("🧮 <b>{} {} @ {}</b> (1랏 1포인트 = {})", if side > 0.0 { "BUY" } else { "SELL" },
                               esc(sym_name.as_deref().unwrap_or("None")), crate::pyfmt::g(entry), crate::pyfmt::g(pvx))];
    let tr = |x: Option<f64>| x.filter(|v| *v != 0.0);
    if let (Some(s), Some(r)) = (sl, tr(risk)) {
        if tr(lot).is_none() {
            lot = if entry != s {
                let q = r / ((entry - s).abs() * pvx) * 100.0;
                if !q.is_finite() { return false }
                Some(q.trunc() / 100.0)
            } else { None };
            if let Some(l) = tr(lot) {
                out.push(format!("손실 {} 맞추는 랏: <b>{:.2}</b>", fc2(r), l));
            }
        }
    }
    if let (None, Some(r), Some(l)) = (sl, tr(risk), tr(lot)) {
        let s = entry - side * r / (l * pvx);
        sl = Some(s);
        out.push(format!("손실 {} 되는 SL: <b>{}</b>", fc2(r), fc2(s)));
    }
    if let (Some(s), Some(l)) = (sl, tr(lot)) {
        let v = (s - entry) * side * l * pvx;
        out.push(format!("SL {} 닿으면 <b>{}</b>{}", fc2(s), sw(c, v), pct(v, bal)));
    }
    if let (None, Some(r), Some(s)) = (tp, tr(rr), sl) {
        let t = entry + side * r * (entry - s).abs();
        tp = Some(t);
        out.push(format!("손익비 1:{} TP: <b>{}</b>", crate::pyfmt::g(r), fc2(t)));
    }
    if let (Some(t), Some(l)) = (tp, tr(lot)) {
        let v = (t - entry) * side * l * pvx;
        out.push(format!("TP {} 닿으면 <b>{}</b>{}", fc2(t), sw(c, v), pct(v, bal)));
    }
    if let (Some(s), Some(t)) = (sl, tp) {
        if s != entry {
            out.push(format!("손익비 <b>1 : {:.2}</b>", (t - entry).abs() / (entry - s).abs()));
        }
    }
    if out.len() == 1 {
        out.push(format!("랏과 SL(또는 risk)을 넣어 주세요.\n{CALC_HELP}"));
    }
    if out.iter().any(|x| x.contains("NaN") || x.contains("inf")) {
        return false;
    }
    say(c, cid, &out.join("\n"), None).await;
    true
}
