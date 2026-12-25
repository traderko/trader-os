//! 🔔 체결 알림 글 (api/trade.py _trade_message · _side_summary · _close_pct · 버튼) - Python 과 같은 글
//!   SL/TP 를 언제 고쳤는지 기억 (services/sltp.observe 와 같게 - 실시간 현황이 포지션을 읽을 때마다 src/live.rs 가 부름)
use crate::live::{fc, fsum};
use crate::tshadow::Data;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

// ── SL/TP 고친 시각 (sltp.observe · level_options · ref_levels) ──

#[derive(Clone, Copy)]
struct Seen {
    sl: f64,
    tp: f64,
    sl_at: i64,
    tp_at: i64,
}

static SEEN: Mutex<Option<HashMap<(i64, i64), Seen>>> = Mutex::new(None);

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() <= f64::max(1e-9, b.abs() * 1e-7)
}

fn fnum(v: Option<&Value>) -> f64 {
    v.and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// /positions-all 을 읽을 때마다 (sltp.observe)
pub fn observe(aid: i64, rows: &Value) {
    let Some(a) = rows.as_array() else { return };
    let now = now_ms();
    let mut g = SEEN.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    let mut live = vec![];
    for p in a {
        let Some(tk) = p.get("ticket").and_then(|t| t.as_i64()) else { continue };
        let k = (aid, tk);
        live.push(k);
        let prev = m.get(&k).copied();
        let mut cur = Seen { sl: fnum(p.get("sl")), tp: fnum(p.get("tp")), sl_at: prev.map(|x| x.sl_at).unwrap_or(0), tp_at: prev.map(|x| x.tp_at).unwrap_or(0) };
        if let Some(pv) = prev {
            if !same(pv.sl, cur.sl) {
                cur.sl_at = now;
            }
            if !same(pv.tp, cur.tp) {
                cur.tp_at = now;
            }
        }
        m.insert(k, cur);
    }
    m.retain(|k, _| k.0 != aid || live.contains(k));
}

pub(crate) fn changed(aid: i64, tk: i64, key: &str) -> i64 {
    SEEN.lock().unwrap().as_ref().and_then(|m| m.get(&(aid, tk)).copied()).map(|s| if key == "sl" { s.sl_at } else { s.tp_at }).unwrap_or(0)
}

/// level_options → 첫 값 (가장 최근에 고친 값 · 없으면 가장 많이 걸린 값, 0 빼고)
fn pick(aid: i64, ps: &[&Value], key: &str) -> f64 {
    let mut opts: Vec<(f64, i64, i64)> = vec![]; // (값, 개수, 고친 시각)
    for p in ps {
        let v = crate::settings::py_round(fnum(p.get(key)), 10);
        if v == 0.0 {
            continue;
        }
        let ch = changed(aid, p.get("ticket").and_then(|t| t.as_i64()).unwrap_or(0), key);
        match opts.iter_mut().find(|o| o.0 == v) {
            Some(o) => {
                o.1 += 1;
                o.2 = o.2.max(ch);
            }
            None => opts.push((v, 1, ch)),
        }
    }
    let mut best: Option<(f64, i64, i64)> = None;
    for o in opts {
        best = match best {
            Some(b) if (-b.2, -b.1) <= (-o.2, -o.1) => Some(b),
            _ => Some(o),
        };
    }
    best.map(|b| b.0).unwrap_or(0.0)
}

/// sltp.ref_levels → (SL, TP, SL 을 바꿀 포지션이 있나, TP 를 바꿀 포지션이 있나)
fn ref_levels(aid: i64, same_side: &[&Value], ticket: i64) -> (f64, f64, bool, bool) {
    let older: Vec<&Value> = same_side.iter().filter(|p| p.get("ticket").and_then(|t| t.as_i64()).unwrap_or(0) < ticket).copied().collect();
    let sl = pick(aid, &older, "sl");
    let tp = pick(aid, &older, "tp");
    let nsl = sl != 0.0 && same_side.iter().any(|p| (fnum(p.get("sl")) - sl).abs() > 1e-9);
    let ntp = tp != 0.0 && same_side.iter().any(|p| (fnum(p.get("tp")) - tp).abs() > 1e-9);
    (sl, tp, nsl, ntp)
}

// ── 글 조각 ──

pub(crate) fn price(v: Option<f64>) -> String {
    let Some(v) = v else { return "-".into() };
    fc(v, if v.abs() >= 100.0 { 2 } else if v.abs() < 10.0 { 5 } else { 3 }, false)
}

pub(crate) fn hold(sec: f64) -> String {
    let sec = if sec > 0.0 { sec.trunc() as i64 } else { 0 };
    let (d, rem) = (sec / 86400, sec % 86400);
    let (h, rem) = (rem / 3600, rem % 3600);
    let m = rem / 60;
    if d != 0 {
        format!("{d}일 {h}시간")
    } else if h != 0 {
        format!("{h}시간 {m}분")
    } else if m != 0 {
        format!("{m}분")
    } else {
        format!("{sec}초")
    }
}

pub(crate) fn side_summary(ps: &[Value]) -> String {
    let mut out = vec![];
    for (t, label) in [(0, "BUY"), (1, "SELL")] {
        let side: Vec<&Value> = ps.iter().filter(|p| p.get("type").and_then(|x| x.as_i64()) == Some(t)).collect();
        if side.is_empty() {
            continue;
        }
        let vol = fsum(side.iter().map(|p| fnum(p.get("volume"))));
        let avg = if vol != 0.0 { fsum(side.iter().map(|p| fnum(p.get("price_open")) * fnum(p.get("volume")))) / vol } else { 0.0 };
        let cur = fnum(side[0].get("price_current"));
        let pts = if cur != 0.0 && avg != 0.0 { format!(" {}pt", fc(if t == 0 { cur - avg } else { avg - cur }, 2, true)) } else { String::new() };
        out.push(format!("{label} {}lot 📍{}{pts} ({}개)", crate::pyfmt::g(vol), price(Some(avg)), side.len()));
    }
    out.join(" · ")
}

pub(crate) fn fx(st: &Value) -> crate::live::Fx {
    let d = &st["display"];
    crate::live::Fx {
        rate: crate::fx::rate().map(|x| x.0),
        krw: crate::pyfmt::truthy(d.get("krw")),
        bal: crate::pyfmt::truthy(d.get("krw_balance")),
        sltp_raw: d.get("krw_sltp").map(|x| crate::pyfmt::truthy(Some(x))).unwrap_or(true),
    }
}

/// 같은 종목 지금 포지션 (2초 · 못 받으면 빈 목록) - 읽으면서 SL/TP 고친 시각도 기억
pub(crate) async fn symbol_positions(http: &reqwest::Client, aid: i64, symbol: &str) -> Vec<Value> {
    let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + aid);
    let got = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let r = http.get(url).send().await.ok()?;
        if r.status().as_u16() != 200 { return None }
        r.json::<Value>().await.ok()
    }).await.ok().flatten();
    let Some(rows) = got.filter(|v| v.is_array()) else { return vec![] };
    observe(aid, &rows);
    rows.as_array().unwrap().iter().filter(|p| p.get("symbol").and_then(|s| s.as_str()) == Some(symbol)).cloned().collect()
}

pub(crate) const CLOSE_REASON_KR: [(&str, &str); 9] = [("sl", "🛑 SL에 걸림"), ("tp", "🎯 TP에 걸림"), ("manual", "✋ 직접 청산"), ("auto", "🤖 자동 청산"),
    ("stopout", "💥 증거금 강제청산"), ("lock", "🔒 잠금 강제청산"), ("loss_limit", "🧯 일일 손실 한도 청산"), ("nosl", "🧯 손절 없음 자동청산"), ("noavg", "🚫 물타기 차단")];

pub(crate) fn reason_kr(k: &str) -> String {
    CLOSE_REASON_KR.iter().find(|x| x.0 == k).map(|x| x.1.to_string()).unwrap_or_else(|| k.to_string())
}

/// 거래 기록 한 줄 (체결 알림에 쓰는 칸)
#[derive(Clone, Default)]
#[allow(dead_code)]
pub struct Tr {
    pub id: i64,
    pub position: Option<String>,
    pub volume: Option<f64>,
    pub price_open: Option<f64>,
    pub commission: Option<f64>,
    pub open_us: Option<i64>,
    pub magic: Option<i64>,
    pub sl: Option<f64>,
    pub tp: Option<f64>,
    pub close_reason: Option<String>,
    pub balance_before: Option<f64>,
}

pub fn load_tr(c: &rusqlite::Connection, id: i64) -> Option<Tr> {
    c.query_row("SELECT id, position, volume, price_open, commission, open_time, magic, sl, tp, close_reason, balance_before FROM trades WHERE id = ?", [id], |r| {
        let f = |i: usize| -> rusqlite::Result<Option<f64>> {
            Ok(match r.get::<_, rusqlite::types::Value>(i)? { rusqlite::types::Value::Real(x) => Some(x), rusqlite::types::Value::Integer(x) => Some(x as f64), _ => None })
        };
        Ok(Tr {
            id: r.get(0)?, position: r.get(1)?, volume: f(2)?, price_open: f(3)?, commission: f(4)?,
            open_us: r.get::<_, Option<String>>(5)?.and_then(|s| crate::an::db_us(&s)), magic: r.get(6)?, sl: f(7)?, tp: f(8)?,
            close_reason: r.get(9)?, balance_before: f(10)?,
        })
    }).ok()
}

/// _close_line - '🎯 TP에 걸림 · SL 27,950.00 · TP 27,800.00'
pub(crate) fn close_line(t: &Tr) -> String {
    let mut parts = vec![];
    if let Some(r) = t.close_reason.as_deref().filter(|r| !r.is_empty()) {
        parts.push(reason_kr(r));
    }
    let (sl, tp) = (t.sl.filter(|x| *x != 0.0), t.tp.filter(|x| *x != 0.0));
    if sl.is_some() || tp.is_some() {
        parts.push(format!("SL {} · TP {}", sl.map(|v| price(Some(v))).unwrap_or("없음".into()), tp.map(|v| price(Some(v))).unwrap_or("없음".into())));
    }
    parts.join(" · ")
}

/// _close_pct - 청산 직전 잔고 대비 ' (+1.25%)' (없으면 지금 잔고 - 이번 손익)
pub(crate) async fn close_pct(http: &reqwest::Client, aid: i64, net: f64, base: Option<f64>) -> String {
    let base = match base.filter(|b| *b > 0.0) {
        Some(b) => b,
        None => {
            let url = format!("http://127.0.0.1:{}/account-info", crate::WORKER_PORT_BASE + aid);
            let info = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                let r = http.get(url).send().await.ok()?;
                if r.status().as_u16() != 200 { return None }
                r.json::<Value>().await.ok()
            }).await.ok().flatten();
            match info {
                Some(i) => fnum(i.get("balance")) - net,
                None => return String::new(),
            }
        }
    };
    if base > 0.0 { format!(" ({:+.2}%)", net / base * 100.0) } else { String::new() }
}

/// telegram_tags.button - [🏷 진입 근거] / [🏷 청산 근거]
pub(crate) fn tag_button(kind: &str, ids: &[i64]) -> Option<Value> {
    let tok = crate::rr::ids_token(ids)?;
    Some(json!({"text": format!("🏷 {} 근거", if kind == "o" { "진입" } else { "청산" }), "callback_data": format!("tg:{kind}:{tok}:show")}))
}

/// telegram_tags.quick_rows - 많이 고른 진입 근거 4개 (두 개씩 한 줄)
fn quick_rows(c: &rusqlite::Connection, ids: &[i64]) -> Vec<Value> {
    let Some(tok) = crate::rr::ids_token(ids) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT t.id, t.name, COUNT(m.trade_id) AS used FROM trade_tags t \
                               LEFT OUTER JOIN trade_tag_map m ON m.tag_id = t.id AND m.auto IS NULL \
                               WHERE t.type = 'entry' GROUP BY t.id, t.name ORDER BY used DESC, t.id LIMIT 4") else { return vec![] };
    let rows: Vec<(i64, String)> = q.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default();
    let btns: Vec<Value> = rows.iter().map(|(id, name)| json!({"text": format!("⚡ {name}").chars().take(30).collect::<String>(), "callback_data": format!("tg:o:{tok}:q.{id}")})).collect();
    btns.chunks(2).map(|c| Value::Array(c.to_vec())).collect()
}

fn mode_kr(k: &str) -> &'static str {
    if k == "avg" { "고정 랏 분할" } else { "KTR 거래" }
}

fn hm(us: i64) -> String {
    let k = us.div_euclid(1_000_000) + 9 * 3600;
    let r = k.rem_euclid(86400);
    format!("{:02}:{:02}", r / 3600, r % 3600 / 60)
}

/// 오늘 (거래일 시작부터) 청산 (손익+수수료) 들
fn today_nets(c: &rusqlite::Connection, aid: i64, at_us: i64) -> Option<Vec<(f64, bool)>> {
    let start = crate::withdraw::day_start(at_us as f64 / 1e6);
    let s = {
        let (y, m, d) = crate::lock::civil_from_days(start.div_euclid(86400));
        let r = start.rem_euclid(86400);
        format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.000000", r / 3600, r % 3600 / 60, r % 60)
    };
    let mut q = c.prepare("SELECT profit, commission FROM trades WHERE account_id = ? AND close_time IS NOT NULL AND close_time >= ?").ok()?;
    let v = q.query_map(rusqlite::params![aid, s], |r| Ok((r.get::<_, Option<f64>>(0)?, r.get::<_, Option<f64>>(1)?))).ok()?
        .filter_map(|x| x.ok()).map(|(p, c)| (p.unwrap_or(0.0) + c.unwrap_or(0.0), p.unwrap_or(0.0) == 0.0 && c.unwrap_or(0.0) == 0.0)).collect();
    Some(v)
}

/// _trade_message - (제목, 본문, 버튼) · 거래 기록이 없으면 None (Python 은 오류 → 간단한 글)
pub async fn trade_message(data: &Path, http: &reqwest::Client, aid: i64, num: &str, trade_id: i64, d: &Data, kst_us: i64) -> Option<(String, String, Option<Value>)> {
    let st = crate::settings::get(data).ok()?;
    let fx = fx(&st);
    let dbp = data.join("traderos.db");
    let c = rusqlite::Connection::open_with_flags(&dbp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let tr = load_tr(&c, trade_id);
    let acc_line = format!("계좌 {num}");
    let when = hm(kst_us);
    let gk = crate::gp::kind_of(if d.magic != 0 { d.magic } else { tr.as_ref().and_then(|t| t.magic).unwrap_or(0) });
    let tag = gk.map(|k| format!("🧱 {} · ", mode_kr(k))).unwrap_or_default();
    let g = crate::pyfmt::g;
    if d.entry == "OPEN" {
        let title = format!("{tag}🟢 진입 · {} {} {}lot", d.symbol, d.position, g(d.volume));
        let mut lines = vec![format!("가격 {} · {when} · {acc_line}", price(Some(d.price)))];
        let positions = symbol_positions(http, aid, &d.symbol).await;
        let me = positions.iter().find(|p| p.get("ticket").and_then(|t| t.as_i64()) == Some(d.ticket));
        if let Some(m) = me {
            let (sl, tp) = (fnum(m.get("sl")), fnum(m.get("tp")));
            if sl != 0.0 || tp != 0.0 {
                let cs = fnum(m.get("contract_size"));
                let po = fnum(m.get("price_open"));
                let dd = if d.position == "BUY" { 1.0 } else { -1.0 };
                let at = |px: f64| -> String {
                    if px == 0.0 || cs == 0.0 || po == 0.0 { return String::new() }
                    let vol = match fnum(m.get("volume")) { 0.0 => d.volume, v => v };
                    let v = (px - po) * dd * vol * cs;
                    format!(" ({}{})", fc(v, 2, true), fx.sltp_suffix(v))
                };
                lines.push(format!("SL {} · TP {}", if sl != 0.0 { price(Some(sl)) + &at(sl) } else { "없음".into() }, if tp != 0.0 { price(Some(tp)) + &at(tp) } else { "없음".into() }));
            } else {
                lines.push("SL 없음".into());
            }
        }
        if positions.iter().any(|p| p.get("ticket").and_then(|t| t.as_i64()) != Some(d.ticket)) {
            lines.push(format!("같은 종목 보유: {}", side_summary(&positions)));
        }
        let key = format!("{aid}:{}", d.ticket);
        let mut buttons: Vec<Value> = vec![json!([{"text": "🛑 SL", "callback_data": format!("pos:sl:o:{key}")},
                                                  {"text": "🎯 TP", "callback_data": format!("pos:tp:o:{key}")},
                                                  {"text": "⚖️ 본전 SL", "callback_data": format!("pos:be:o:{key}")}])];
        let want = me.and_then(|m| m.get("type")).and_then(|t| t.as_i64()).unwrap_or(if d.position == "BUY" { 0 } else { 1 });
        let same_side: Vec<&Value> = positions.iter().filter(|p| p.get("type").and_then(|t| t.as_i64()) == Some(want)).collect();
        let (rsl, rtp, nsl, ntp) = ref_levels(aid, &same_side, d.ticket);
        if nsl || ntp {
            let what: Vec<String> = [if nsl { format!("SL {}", price(Some(rsl))) } else { String::new() }, if ntp { format!("TP {}", price(Some(rtp))) } else { String::new() }]
                .into_iter().filter(|x| !x.is_empty()).collect();
            buttons.insert(0, json!([{"text": format!("📋 같은 {} 걸기", what.join(" · ")), "callback_data": format!("pos:same:{key}")}]));
        }
        if same_side.len() > 1 {
            let mut row = vec![json!({"text": format!("🛑 SL 전체 {}개", same_side.len()), "callback_data": format!("pos:sl:a:{key}")}),
                               json!({"text": "🎯 TP 전체", "callback_data": format!("pos:tp:a:{key}")}),
                               json!({"text": "⚖️ 평단 SL", "callback_data": format!("pos:be:a:{key}")})];
            let (_, _, msl, mtp) = ref_levels(aid, &same_side, i64::MAX);
            if msl || mtp {
                row.push(json!({"text": "📋 맞추기", "callback_data": format!("pos:sameall:{aid}:{}", d.ticket)}));
            }
            buttons.push(Value::Array(row));
        }
        let ids: Vec<i64> = tr.as_ref().map(|t| vec![t.id]).unwrap_or_default();
        buttons.extend(quick_rows(&c, &ids));
        if let Some(b) = tag_button("o", &ids) {
            buttons.push(json!([b]));
        }
        return Some((title, lines.join("\n"), Some(Value::Array(buttons))));
    }
    // 청산 - 진입 방향 · 가격은 기록된 거래에서
    let tr = tr?;
    let side = if tr.price_open.is_some() { tr.position.clone().unwrap_or_default() } else if d.position == "SELL" { "BUY".into() } else { "SELL".into() };
    let fee = tr.commission.unwrap_or(d.commission);
    let net = d.profit + fee;
    let (icon, word) = if net > 0.0 { ("✅", "익절") } else if net < 0.0 { ("🔴", "손절") } else { ("⚪", "본전") };
    let pct = close_pct(http, aid, net, tr.balance_before).await;
    let title = format!("{tag}{icon} {word} · {} {side} {}lot  {}{pct}{}", d.symbol, g(d.volume), fc(net, 2, true), fx.suffix(net, true));
    let mut lines = vec![];
    if let Some(po) = tr.price_open {
        let mv = if side == "BUY" { d.price - po } else { po - d.price };
        let h = tr.open_us.map(|o| format!(" · 보유 {}", hold((kst_us - o) as f64 / 1e6))).unwrap_or_default();
        lines.push(format!("{} → {} ({}pt){h}", price(Some(po)), price(Some(d.price)), fc(mv, 2, true)));
    } else {
        lines.push(format!("청산가 {}", price(Some(d.price))));
    }
    let cl = close_line(&tr);
    if !cl.is_empty() {
        lines.push(cl);
    }
    lines.push(format!("손익 {}{} · 수수료 {} · {when} · {acc_line}", fc(d.profit, 2, true), fx.suffix(d.profit, true), fc(fee, 2, true)));
    if let Some(rows) = today_nets(&c, aid, kst_us).filter(|r| !r.is_empty()) {
        let total = fsum(rows.iter().map(|r| r.0));
        let wins = rows.iter().filter(|r| r.0 > 0.0).count();
        lines.push(format!("오늘 누적 {}{} ({}건 · 승 {wins})", fc(total, 2, true), fx.suffix(total, true), rows.len()));
    }
    let remain = symbol_positions(http, aid, &d.symbol).await;
    if !remain.is_empty() {
        lines.push(format!("남은 포지션: {}", side_summary(&remain)));
    }
    let row: Vec<Value> = [tag_button("c", &[tr.id]), tag_button("o", &[tr.id])].into_iter().flatten().collect();
    Some((title, lines.join("\n"), if row.is_empty() { None } else { Some(json!([row])) }))
}

/// 같은 순간 나눠 체결된 것 하나 (거래 id, 체결 보고, 체결 시각 UTC 마이크로초)
pub type Item = (i64, Data, i64);

/// _group_message - 나눠 체결된 여러 건을 알림 하나로 (버튼 · 오늘 누적 등은 마지막 건의 알림에서)
pub async fn group_message(data: &Path, http: &reqwest::Client, aid: i64, num: &str, items: &[Item]) -> Option<(String, String, Option<Value>)> {
    let st = crate::settings::get(data).ok()?;
    let fx = fx(&st);
    let (last_id, last_d, last_t) = items.last()?;
    let (_, last_body, buttons) = trade_message(data, http, aid, num, *last_id, last_d, *last_t).await?;
    let mut ids: Vec<i64> = vec![];
    for (i, _, _) in items {
        if !ids.contains(i) {
            ids.push(*i);
        }
    }
    let open = last_d.entry == "OPEN";
    let group_row: Option<Value> = if open {
        tag_button("o", &ids).map(|b| json!([b]))
    } else {
        let row: Vec<Value> = [tag_button("c", &ids), tag_button("o", &ids)].into_iter().flatten().collect();
        (!row.is_empty()).then(|| Value::Array(row))
    };
    let mut bt: Vec<Value> = buttons.and_then(|b| b.as_array().cloned()).unwrap_or_default().into_iter()
        .filter(|r| !r.get(0).and_then(|x| x.get("callback_data")).and_then(|c| c.as_str()).map(|c| c.starts_with("tg:")).unwrap_or(false)).collect();
    if let Some(g) = group_row {
        bt.push(g);
    }
    let buttons = if bt.is_empty() { None } else { Some(Value::Array(bt)) };
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let trades: Vec<(Option<Tr>, &Data, i64)> = items.iter().map(|(id, d, t)| (load_tr(&c, *id), d, *t)).collect();
    let n = items.len();
    let symbol = &last_d.symbol;
    let kinds: Vec<Option<&str>> = {
        let mut ks: Vec<Option<&str>> = vec![];
        for (tr, d, _) in &trades {
            let m = if d.magic != 0 { d.magic } else { tr.as_ref().and_then(|t| t.magic).unwrap_or(0) };
            let k = crate::gp::kind_of(m);
            if !ks.contains(&k) {
                ks.push(k);
            }
        }
        ks
    };
    let gtag = match kinds.as_slice() { [Some(k)] => format!("🧱 {} · ", mode_kr(k)), _ => String::new() };
    let vol = fsum(trades.iter().map(|(_, d, _)| d.volume));
    let when = hm(*last_t);
    let keep: Vec<&str> = last_body.split('\n').skip(1).filter(|l| !l.starts_with("손익 ")).collect();
    let g = crate::pyfmt::g;
    if open {
        let prices: Vec<f64> = trades.iter().map(|(_, d, _)| d.price).collect();
        let avg = fsum(trades.iter().map(|(_, d, _)| d.price * d.volume)) / vol;
        let (mn, mx) = (prices.iter().copied().fold(f64::INFINITY, f64::min), prices.iter().copied().fold(f64::NEG_INFINITY, f64::max));
        let title = format!("{gtag}🟢 진입 · {symbol} {} {}lot ({n}건)", last_d.position, g(vol));
        let rng = if mx != mn { format!(" ({}~{})", price(Some(mn)), price(Some(mx))) } else { String::new() };
        let mut lines = vec![format!("평균가 {}{rng} · {when} · 계좌 {num}", price(Some(avg)))];
        lines.extend(keep.iter().map(|s| s.to_string()));
        return Some((title, lines.join("\n"), buttons));
    }
    let side = trades.iter().find_map(|(tr, _, _)| tr.as_ref().filter(|t| t.price_open.is_some()).map(|t| t.position.clone().unwrap_or_default()))
        .unwrap_or_else(|| if last_d.position == "SELL" { "BUY".into() } else { "SELL".into() });
    let fee_of = |tr: &Option<Tr>, d: &Data| tr.as_ref().and_then(|t| t.commission).unwrap_or(d.commission);
    let profit = fsum(trades.iter().map(|(_, d, _)| d.profit));
    let fee = fsum(trades.iter().map(|(tr, d, _)| fee_of(tr, d)));
    let net = profit + fee;
    let nets: Vec<f64> = trades.iter().map(|(tr, d, _)| d.profit + fee_of(tr, d)).collect();
    let (wins, losses) = (nets.iter().filter(|x| **x > 0.0).count(), nets.iter().filter(|x| **x < 0.0).count());
    let (icon, word) = if net > 0.0 { ("✅", "익절") } else if net < 0.0 { ("🔴", "손절") } else { ("⚪", "본전") };
    let mix = if wins > 0 && losses > 0 { format!(" · 익절 {wins} 손절 {losses}") } else { String::new() };
    let base = trades.iter().filter_map(|(tr, _, _)| tr.as_ref()).map(|t| t.balance_before.unwrap_or(0.0)).fold(0.0f64, |a, x| if x > a { x } else { a });
    let pct = close_pct(http, aid, net, Some(base)).await;
    let title = format!("{gtag}{icon} {word} · {symbol} {side} {}lot ({n}건{mix})  {}{pct}{}", g(vol), fc(net, 2, true), fx.suffix(net, true));
    let opened: Vec<(&Tr, &Data, i64)> = trades.iter().filter_map(|(tr, d, t)| tr.as_ref().filter(|x| x.price_open.is_some()).map(|x| (x, *d, *t))).collect();
    let mut lines: Vec<String> = vec![];
    if !opened.is_empty() {
        let ov = fsum(opened.iter().map(|(_, d, _)| d.volume));
        if ov == 0.0 {
            return None;
        }
        let ao = fsum(opened.iter().map(|(t, d, _)| t.price_open.unwrap() * d.volume)) / ov;
        let ac = fsum(opened.iter().map(|(_, d, _)| d.price * d.volume)) / ov;
        let mv = if side == "BUY" { ac - ao } else { ao - ac };
        let holds: Vec<f64> = opened.iter().filter_map(|(t, _, at)| t.open_us.map(|o| (at - o) as f64 / 1e6)).collect();
        let h = if holds.is_empty() { String::new() } else {
            let (a, b) = (hold(holds.iter().copied().fold(f64::INFINITY, f64::min)), hold(holds.iter().copied().fold(f64::NEG_INFINITY, f64::max)));
            if a == b { format!(" · 보유 {a}") } else { format!(" · 보유 {a}~{b}") }
        };
        lines.push(format!("평균 {} → {} ({}pt){h}", price(Some(ao)), price(Some(ac)), fc(mv, 2, true)));
    }
    // 청산 이유 (여러 가지면 개수) · 모두 같은 SL/TP 면 그 값
    let mut rs: Vec<(String, usize)> = vec![];
    for (tr, _, _) in &trades {
        if let Some(r) = tr.as_ref().and_then(|t| t.close_reason.clone()).filter(|r| !r.is_empty()) {
            match rs.iter_mut().find(|x| x.0 == r) { Some(x) => x.1 += 1, None => rs.push((r, 1)) }
        }
    }
    if !rs.is_empty() {
        let mut sorted = rs.clone();
        sorted.sort_by(|a, b| b.1.cmp(&a.1));      // most_common - 같은 수면 처음 나온 순 (stable)
        let mut parts: Vec<String> = sorted.iter().map(|(k, v)| reason_kr(k) + &if rs.len() > 1 || *v != n { format!(" {v}건") } else { String::new() }).collect();
        let present: Vec<&Tr> = trades.iter().filter_map(|(t, _, _)| t.as_ref()).collect();
        let uniq = |f: &dyn Fn(&Tr) -> Option<f64>| -> Vec<Option<f64>> {
            let mut u: Vec<Option<f64>> = vec![];
            for t in &present {
                let v = f(t);
                if !u.contains(&v) { u.push(v); }
            }
            u
        };
        let (sls, tps) = (uniq(&|t| t.sl), uniq(&|t| t.tp));
        if sls.len() == 1 && tps.len() == 1 {
            let (s1, t1) = (sls[0].filter(|x| *x != 0.0), tps[0].filter(|x| *x != 0.0));
            if s1.is_some() || t1.is_some() {
                parts.push(format!("SL {} · TP {}", s1.map(|v| price(Some(v))).unwrap_or("없음".into()), t1.map(|v| price(Some(v))).unwrap_or("없음".into())));
            }
        }
        lines.push(parts.join(" · "));
    }
    lines.push(format!("손익 {}{} · 수수료 {} · {when} · 계좌 {num}", fc(profit, 2, true), fx.suffix(profit, true), fc(fee, 2, true)));
    let heads: Vec<String> = ["청산가", "평균"].iter().map(|s| s.to_string()).chain(CLOSE_REASON_KR.iter().map(|x| x.1.to_string())).chain(["SL ".to_string()]).collect();
    for l in keep {
        if !heads.iter().any(|h| l.starts_with(h.as_str())) && !l.contains('→') {
            lines.push(l.to_string());
        }
    }
    Some((title, lines.join("\n"), buttons))
}

async fn wget(http: &reqwest::Client, aid: i64, path: &str, q: &[(&str, String)], secs: u64) -> Option<Value> {
    let url = format!("http://127.0.0.1:{}{path}", crate::WORKER_PORT_BASE + aid);
    tokio::time::timeout(std::time::Duration::from_secs(secs), async {
        let r = http.get(url).query(q).send().await.ok()?;
        if r.status().as_u16() != 200 { return None }
        r.json::<Value>().await.ok()
    }).await.ok().flatten()
}

/// _mult_lines - '이 체결을 N배 랏으로 했다면'
pub async fn mult_lines(data: &Path, http: &reqwest::Client, aid: i64, items: &[Item], mults: &[f64]) -> Option<Vec<String>> {
    let st = crate::settings::get(data).ok()?;
    let fx = fx(&st);
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let rows: Vec<(Option<Tr>, &Data)> = items.iter().map(|(id, d, _)| (load_tr(&c, *id), d)).collect();
    let (_, d0, t0) = items.last()?;
    let symbol = d0.symbol.clone();
    let vol = fsum(rows.iter().map(|(_, d)| d.volume));
    let info = wget(http, aid, "/account-info", &[], 3).await.filter(|v| v.is_object()).unwrap_or(json!({}));
    let bal = info.get("balance").and_then(|v| v.as_f64()).filter(|b| *b != 0.0);
    let free = info.get("margin_free").and_then(|v| v.as_f64());
    let pf = crate::backup::py_float;
    let margin = |side: String, lots: f64, px: f64| {
        let q = vec![("symbol", symbol.clone()), ("side", side), ("volume", pf(lots)), ("price_open", pf(px))];
        async move { wget(http, aid, "/calc", &q, 3).await.and_then(|c| c.get("margin").and_then(|m| m.as_f64())) }
    };
    let g = crate::pyfmt::g;
    let mut out = vec![];
    if d0.entry == "CLOSE" {
        let side = rows.iter().find_map(|(tr, _)| tr.as_ref().filter(|t| t.price_open.is_some()).map(|t| t.position.clone().unwrap_or_default()))
            .unwrap_or_else(|| if d0.position == "SELL" { "BUY".into() } else { "SELL".into() });
        let fee_of = |tr: &Option<Tr>, d: &Data| tr.as_ref().and_then(|t| t.commission).unwrap_or(d.commission);
        let profit = fsum(rows.iter().map(|(_, d)| d.profit));
        let fee = fsum(rows.iter().map(|(tr, d)| fee_of(tr, d)));
        let net = profit + fee;
        let opened: Vec<(&Tr, &Data)> = rows.iter().filter_map(|(tr, d)| tr.as_ref().filter(|t| t.price_open.is_some()).map(|t| (t, *d))).collect();
        let ao = if opened.is_empty() { d0.price } else { fsum(opened.iter().map(|(t, d)| t.price_open.unwrap() * d.volume)) / fsum(opened.iter().map(|(_, d)| d.volume)) };
        let base = bal.map(|b| b - net).filter(|b| *b != 0.0);
        let today = today_nets(&c, aid, *t0).map(|r| fsum(r.iter().map(|x| x.0)));
        for k in mults {
            let lots = vol * k;
            let m = margin(side.clone(), lots, ao).await;
            let pct = match base { Some(b) => format!(" (잔고 {:+.2}%)", net * k / b * 100.0), None => String::new() };
            out.push(format!("🧪 {}배였다면 {}lot: {}{pct}", g(*k), g(lots), fc(net * k, 2, true)));
            let mut sub = vec![format!("손익 {}{} · 수수료 {}", fc(profit * k, 2, true), fx.suffix(profit * k, true), fc(fee * k, 2, true))];
            if let Some(m) = m {
                sub.push(format!("필요 증거금 {}{}", fc(m, 2, false), if free.map(|f| m > f + m / k).unwrap_or(false) { " ⚠ 지금 여유 증거금보다 큼" } else { "" }));
            }
            if let Some(t) = today {
                sub.push(format!("오늘 누적 {}{}", fc(t * k, 2, true), fx.suffix(t * k, true)));
            }
            out.push(format!("   {}", sub.join(" · ")));
        }
    } else {
        let side = d0.position.clone();
        let avg = fsum(rows.iter().map(|(_, d)| d.price * d.volume)) / vol;
        let ps = wget(http, aid, "/positions-all", &[], 3).await.filter(|v| v.is_array()).unwrap_or(json!([]));
        observe(aid, &ps);
        let tickets: Vec<i64> = rows.iter().map(|(_, d)| d.ticket).collect();
        let mine: Vec<&Value> = ps.as_array().unwrap().iter().filter(|p| p.get("ticket").and_then(|t| t.as_i64()).map(|t| tickets.contains(&t)).unwrap_or(false)).collect();
        for k in mults {
            let lots = vol * k;
            let m = margin(side.clone(), lots, avg).await;
            let mut line = format!("🧪 {}배였다면 {}lot", g(*k), g(lots));
            if let Some(m) = m {
                line += &format!(": 필요 증거금 {}{}", fc(m, 2, false), free.map(|f| format!(" · 여유 {}", fc(f, 2, false))).unwrap_or_default());
                if free.map(|f| m > f + m / k).unwrap_or(false) {
                    line += " ⚠ 증거금 부족";
                }
            }
            let w: Vec<&&Value> = mine.iter().filter(|p| fnum(p.get("sl")) != 0.0).collect();
            if !w.is_empty() {
                let dd = if side == "BUY" { 1.0 } else { -1.0 };
                let v = fsum(w.iter().map(|p| (fnum(p.get("sl")) - fnum(p.get("price_open"))) * dd * fnum(p.get("volume")) * match fnum(p.get("contract_size")) { 0.0 => 1.0, x => x })) * k;
                line += &format!("\n   SL 닿으면 {}{}{}", fc(v, 2, true), fx.sltp_suffix(v), bal.map(|b| format!(" (잔고 {:+.2}%)", v / b * 100.0)).unwrap_or_default());
            }
            out.push(line);
        }
    }
    Some(out)
}

// ── 체결 알림 보내기 (api/trade.py _notify_trade) ──

static BATCH: Mutex<Option<HashMap<(i64, String, String, String), (Vec<Item>, f64)>>> = Mutex::new(None);

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// 같은 종목 · 방향으로 몇 초 안에 나눠 체결되면 하나로 (trade_batch_sec) - 먼저 온 쪽이 모아서 보냄 · 나중 것은 None
async fn gather(aid: i64, item: Item, wait: f64) -> Option<Vec<Item>> {
    if wait <= 0.0 {
        return Some(vec![item]);
    }
    let key = (aid, item.1.symbol.clone(), item.1.entry.clone(), item.1.position.clone());
    {
        let mut g = BATCH.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        if let Some(b) = m.get_mut(&key) {
            b.0.push(item);
            b.1 = now_s();
            return None;
        }
        m.insert(key.clone(), (vec![item], now_s()));
    }
    let start = now_s();
    loop {
        let last = BATCH.lock().unwrap().as_ref().and_then(|m| m.get(&key).map(|b| b.1)).unwrap_or(0.0);
        let t = now_s();
        if !(t - last < wait && t - start < wait * 3.0) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    BATCH.lock().unwrap().as_mut().and_then(|m| m.remove(&key)).map(|b| b.0)
}

/// _notify_trade - 체결 알림 (묶기 · 배수 시뮬레이션 · 진입 판단 · 보내기 · 근거방 · 체결 차트는 Python 에게)
pub async fn notify_trade(data: std::path::PathBuf, http: reqwest::Client, py: String, aid: i64, num: String, item: Item) {
    let st = crate::settings::get(&data).unwrap_or(Value::Null);
    let tg = &st["telegram"];
    let wait = match tg.get("trade_batch_sec") { None => 3.0, Some(v) => match crate::pyfmt::int(v) { Some(Ok(i)) => i as f64, _ => 0.0 } };
    // /묶기 기록 (api/trade.py _arrivals) - 도착 때 하나 · 보낼 때 몇 건 묶었나
    let rid = format!("rs{}-{}", item.0, now_s());
    let rec = json!({"id": rid, "arrive": now_s(), "deal": item.2 as f64 / 1e6, "symbol": item.1.symbol, "kind": item.1.entry,
                     "side": item.1.position, "vol": item.1.volume, "sent": Value::Null});
    crate::blog::arrive(&rec);
    let _ = http.post(format!("{py}/internal/arrival")).json(&rec).timeout(std::time::Duration::from_secs(3)).send().await;
    let Some(items) = gather(aid, item, wait).await else { return };
    crate::blog::sent(&rid, items.len());
    let _ = http.post(format!("{py}/internal/arrival")).json(&json!({"id": rid, "sent": items.len()})).timeout(std::time::Duration::from_secs(3)).send().await;
    let (tid, d, kst) = items.last().cloned().unwrap();
    let mut payload = json!({"trade_id": items[0].0});
    let built = if items.len() == 1 {
        let r = trade_message(&data, &http, aid, &num, tid, &d, kst).await;
        if r.is_some() {
            if let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) {
                if load_tr(&c, tid).and_then(|t| t.close_reason).as_deref() == Some("stopout") {
                    payload["type"] = json!("trade_stopout");
                }
            }
        }
        r
    } else {
        group_message(&data, &http, aid, &num, &items).await
    };
    let ok = built.is_some();
    let lead = items[0].1.clone();
    let (mut title, mut body, mut buttons) = match built {
        Some(x) => x,
        None => (format!("[{}] {}", lead.entry, lead.symbol), format!("{} {}lot 📍{}", lead.position, crate::pyfmt::g(lead.volume), crate::backup::py_float(lead.price)), None),
    };
    let d = lead;
    // 🧪 배수 시뮬레이션
    let sim_on = tg.get("trade_sim").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
    let mults: Vec<f64> = tg.get("trade_sim_mult").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| match x { Value::Number(n) => n.as_f64(), Value::Bool(b) => Some(*b as i64 as f64), _ => None }).collect()).unwrap_or_default();
    if ok && sim_on && !mults.is_empty() {
        if let Some(sim) = mult_lines(&data, &http, aid, &items, &mults).await.filter(|s| !s.is_empty()) {
            body += &format!("\n\n{}", sim.join("\n"));
            let mut b = buttons.and_then(|x| x.as_array().cloned()).unwrap_or_default();
            b.push(json!([{"text": "🙈 배수 시뮬레이션 끄기", "callback_data": "simoff"}]));
            buttons = Some(Value::Array(b));
        }
    }
    let mut notes: Vec<String> = vec![];
    let manual = crate::gp::kind_of(d.magic).is_none();       // 구간매매 주문은 계획된 것이라 빼고
    if d.entry == "OPEN" && manual {
        let vol = fsum(items.iter().map(|(_, x, _)| x.volume));
        let avg = if vol != 0.0 { fsum(items.iter().map(|(_, x, _)| x.price * x.volume)) / vol } else { d.price };
        let warn = |t: &mut String| if !t.starts_with("⚠️") { *t = format!("⚠️ {t}") };
        if let Ok(Some(w)) = tokio::time::timeout(std::time::Duration::from_secs(5), crate::en::countertrend(&data, &http, aid, &d.symbol, &d.position, avg, kst as f64 / 1e6)).await {
            title = format!("⚠️ {title}");
            body = format!("{w}\n\n{body}");
            notes.push(w);
        }
        let sym_pos = symbol_positions(&http, aid, &d.symbol).await;
        let cs = sym_pos.iter().find_map(|p| p.get("contract_size").filter(|v| crate::pyfmt::truthy(Some(v))).and_then(|v| v.as_f64()));
        let now = now_s();
        let v_or = if vol != 0.0 { vol } else { d.volume };
        if let Some(sz) = crate::en::size_rule(&data, aid, &d.symbol, &d.position, v_or, &sym_pos) {
            body = format!("{body}\n\n{sz}");
            notes.push(sz);
        }
        for f in 0..3 {
            let got = match f {
                0 => crate::en::week_low(&data, &http, aid, &d.symbol, &d.position, avg, now).await,
                1 => crate::et::warn_note(&data, &http, aid, &d.symbol, &d.position, now).await,
                _ => crate::en::avoid_zone(&data, &http, aid, &d.symbol, &d.position, avg, now).await,
            };
            if let Some(w) = got {
                body = format!("{w}\n\n{body}");
                warn(&mut title);
                notes.push(w);
            }
        }
        let bal = rusqlite::Connection::open_with_flags(data.join("equity.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()
            .and_then(|c| c.query_row("SELECT balance FROM equity WHERE account_id = ? ORDER BY ts DESC LIMIT 1", [aid], |r| r.get::<_, Option<f64>>(0)).ok().flatten()).unwrap_or(0.0);
        if let Ok(Some(n)) = tokio::time::timeout(std::time::Duration::from_secs(8), crate::zn::entry_note(&data, &http, aid, &d.symbol, &d.position, avg, v_or, cs, bal, now)).await {
            body = format!("{body}\n\n{n}");
            notes.push(n);
        }
    }
    if payload.get("type").is_none() {
        payload["type"] = json!(if d.entry == "CLOSE" { "trade_close" } else { "trade_open" });
    }
    let nc = crate::notify::Ctx { data: &data, http: &http, py: &py };
    if !crate::notify::push(&nc, &title, &body, &payload, buttons.as_ref()).await {
        let _ = http.post(format!("{py}/internal/push")).json(&json!({"title": title, "body": body, "type": payload["type"], "buttons": buttons}))
            .timeout(std::time::Duration::from_secs(30)).send().await;
    }
    // 📝 근거방 · 📈 체결 차트 (src/rc.rs · 끄면 Python - services/reason_room.py · trade_chart.py)
    if manual && crate::rc::enabled(&data) {
        crate::rc::post(data.clone(), http.clone(), py.clone(), aid, items.clone(), title.clone(), body.clone(), buttons.clone(), notes.clone()).await;
    } else if manual {
        let its: Vec<Value> = items.iter().map(|(id, x, _)| json!({"trade_id": id, "data": crate::tshadow::data_json(x)})).collect();
        let _ = http.post(format!("{py}/internal/reason-chart")).json(&json!({"account_id": aid, "items": its, "title": title, "body": body, "buttons": buttons, "notes": notes}))
            .timeout(std::time::Duration::from_secs(60)).send().await;
    }
}

// 🔒 잠금 중 진입 → tradeLock EA 강제청산 알림 모으기 (api/trade.py _forced_add · _forced_flush) - 첫 건 뒤 15초 (계속 오면 최대 60초)
struct Forced {
    items: Vec<(String, String, f64, f64, String)>,
    first: f64,
    last: f64,
    trade_id: i64,
}
static FORCED: Mutex<Option<HashMap<i64, Forced>>> = Mutex::new(None);

/// 잠금 사유 (get_lock_state 의 reason → 말) - 잠금 설정을 못 받았으면 None (Python 이 함)
pub(crate) fn lock_why(data: &Path, aid: i64) -> Option<String> {
    let (cfg, hl) = {
        let g = crate::front::LOCK_CFG.lock().ok()?;
        let (c, h, at) = g.as_ref()?;
        if at.elapsed().as_secs() > 600 {
            return None;
        }
        (c.clone(), h.clone())
    };
    let c = rusqlite::Connection::open(data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
    crate::lk::ensure_row(&c, aid).ok()?;
    let now = (now_s() * 1e6) as i64;
    let st = crate::lock::state(&crate::lock::Sqlite(&c), aid, now, &cfg, &hl).ok()?;
    let r = st.get("reason").and_then(|v| v.as_str()).unwrap_or("").to_string();
    Some(if r.starts_with("session_window") {
        st.get("session").and_then(|s| s.get("names")).and_then(|n| n.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("·")).unwrap_or_default() + " 집중 구간"
    } else {
        match ["restricted_window", "consec_loss", "manual"].iter().find(|k| r.starts_with(*k)) {
            Some(&"restricted_window") => "정기 재확인".into(),
            Some(&"consec_loss") => "연속 손절".into(),
            Some(&"manual") => "수동 잠금".into(),
            _ => r,
        }
    })
}
pub(crate) fn forced_add(data: std::path::PathBuf, http: reqwest::Client, py: String, aid: i64, trade_id: i64, item: (String, String, f64, f64, String)) {
    let now = now_s();
    let mut g = FORCED.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    let fresh = !m.contains_key(&aid);
    let b = m.entry(aid).or_insert(Forced { items: vec![], first: now, last: now, trade_id });
    b.items.push(item);
    b.last = now;
    if fresh {
        tokio::spawn(forced_flush(data, http, py, aid));
    }
}

async fn forced_flush(data: std::path::PathBuf, http: reqwest::Client, py: String, aid: i64) {
    let b = loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let mut g = FORCED.lock().unwrap();
        let Some(m) = g.as_mut() else { return };
        let Some(b) = m.get(&aid) else { return };
        let now = now_s();
        if now - b.last >= 15.0 || now - b.first >= 60.0 {
            break m.remove(&aid).unwrap();
        }
    };
    let st = crate::settings::get(&data).unwrap_or(Value::Null);
    let fx = fx(&st);
    let n = b.items.len();
    let total = crate::live::fsum(b.items.iter().map(|x| x.3));
    let mut groups: Vec<((String, String), (i64, f64, f64))> = vec![];
    for x in &b.items {
        let k = (x.0.clone(), x.1.clone());
        let i = match groups.iter().position(|g| g.0 == k) { Some(i) => i, None => { groups.push((k, (0, 0.0, 0.0))); groups.len() - 1 } };
        let g = &mut groups[i].1;
        g.0 += 1;
        g.1 += x.2;
        g.2 += x.3;
    }
    let lines: Vec<String> = groups.iter().map(|((sym, side), (cnt, vol, net))| {
        format!("{sym} {side} {}lot{} · 손익 {}{}", crate::pyfmt::g(*vol), if *cnt > 1 { format!(" ({cnt}건)") } else { String::new() },
                crate::live::fc(*net, 2, true), fx.suffix(*net, true))
    }).collect();
    let mut whys: Vec<&str> = vec![];
    for x in &b.items {
        if !x.4.is_empty() && !whys.contains(&x.4.as_str()) {
            whys.push(&x.4);
        }
    }
    let title = format!("🔒 잠금 중 진입 → 강제청산{}", if n > 1 { format!(" {n}건") } else { String::new() });
    let mut body = lines.join("\n");
    if groups.len() > 1 {
        body += &format!("\n합계 손익 {}{}", crate::live::fc(total, 2, true), fx.suffix(total, true));
    }
    if !whys.is_empty() {
        body += &format!("\n잠금 사유: {}", whys.join(" · "));
    }
    body += "\n거래 잠금 상태에서 들어간 포지션이라 tradeLock EA가 바로 청산했습니다.";
    if n > 1 {
        body += "\n잠금 중에는 진입할 때마다 바로 청산돼요. 잠금이 풀린 뒤 들어가세요.";
    }
    let payload = json!({"type": "trade_lock_forced_close", "symbol": b.items[0].0, "count": n, "trade_id": b.trade_id});
    let nc = crate::notify::Ctx { data: &data, http: &http, py: &py };
    if !crate::notify::push(&nc, &title, &body, &payload, None).await {
        let _ = http.post(format!("{py}/internal/push")).json(&json!({"title": title, "body": body, "type": "trade_lock_forced_close"}))
            .timeout(std::time::Duration::from_secs(30)).send().await;
    }
}
