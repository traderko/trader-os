//! 🏷 체결 알림의 진입 · 청산 근거 고르기 (services/telegram_tags.py button_pressed · text_input 과 같은 글 · 같은 저장)
//!   tg:<o|c>:<거래 번호들>:<show | q.id | t.id | new | memo | m | md.id | mx.id | mv.id.to | mr.id | cp | cp.id | back | done>
//!   [➕ 새 근거] · [✏️ 메모] · 이름 바꾸기 뒤에 보낸 글도 (기다림은 src/tgp.rs 에 type "tag")
//!   끄기: data/rust_tags.off 를 만들면 Python 이 다시 함
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Value};
use std::path::Path;

pub fn enabled(data: &Path) -> bool {
    !data.join("rust_tags.off").exists()
}

pub struct Ctx<'a> {
    pub data: &'a Path,
    pub http: &'a reqwest::Client,
    pub py: &'a str,
    pub tg: &'a reqwest::Client,
    pub base: &'a str,
    pub token: &'a str,
}

fn kind_of(k: &str) -> Option<(&'static str, &'static [&'static str], &'static str)> {
    match k {
        "o" => Some(("진입", &["entry"], "entry_reason")),
        "c" => Some(("청산", &["exit", "loss"], "exit_reason")),
        _ => None,
    }
}

fn h(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// TZDateTime 저장 모양 (UTC · 시간대 없이)
pub(crate) fn db_now() -> String {
    let us = (now_s() * 1e6) as i64;
    let s = us.div_euclid(1_000_000);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:06}", r / 3600, r % 3600 / 60, r % 60, us.rem_euclid(1_000_000))
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

pub(crate) fn decode(tok: &str) -> Vec<i64> {
    let mut out = vec![];
    for seg in tok.split('.') {
        if let Some((a, b)) = seg.split_once('-') {
            if digits(a) && digits(b) {
                if let (Ok(a), Ok(b)) = (a.parse::<i64>(), b.parse::<i64>()) {
                    if b - a < 500 {
                        out.extend(a..=b);
                    }
                }
            }
        } else if digits(seg) {
            if let Ok(x) = seg.parse() {
                out.push(x);
            }
        }
    }
    out
}

pub(crate) fn open(data: &Path) -> Option<Connection> {
    let c = Connection::open(data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    Some(c)
}

fn qs(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// _members - 웹에서 묶은 거래면 묶음 전부 (청산이면 청산된 것만) → (번호들, 늘어난 수)
fn members(c: &Connection, kind: &str, ids: &[i64]) -> Option<(Vec<i64>, usize)> {
    let mut st = c.prepare(&format!("SELECT group_id FROM trades WHERE id IN ({})", qs(ids.len()))).ok()?;
    let gids: Vec<i64> = st.query_map(params_from_iter(ids.iter()), |r| r.get::<_, Option<i64>>(0)).ok()?.collect::<rusqlite::Result<Vec<_>>>().ok()?
        .into_iter().flatten().filter(|g| *g != 0).collect();
    let mut all: Vec<i64> = ids.to_vec();
    if !gids.is_empty() {
        let mut st = c.prepare(&format!("SELECT id FROM trades WHERE group_id IN ({})", qs(gids.len()))).ok()?;
        let more: Vec<i64> = st.query_map(params_from_iter(gids.iter()), |r| r.get(0)).ok()?.collect::<rusqlite::Result<_>>().ok()?;
        all.extend(more);
    }
    all.sort();
    all.dedup();
    let mut extra: Vec<i64> = all.iter().filter(|i| !ids.contains(i)).cloned().collect();
    if kind == "c" && !extra.is_empty() {
        let mut st = c.prepare(&format!("SELECT id FROM trades WHERE id IN ({}) AND close_time IS NOT NULL", qs(extra.len()))).ok()?;
        let closed: Vec<i64> = st.query_map(params_from_iter(extra.iter()), |r| r.get(0)).ok()?.collect::<rusqlite::Result<_>>().ok()?;
        extra.retain(|i| closed.contains(i));
    }
    let mut out: Vec<i64> = ids.iter().chain(extra.iter()).cloned().collect();
    out.sort();
    out.dedup();
    Some((out, extra.len()))
}

struct Tag {
    id: i64,
    name: String,
    ty: String,
}

/// 근거 정렬 - 시간봉(5m · 1h …) 없는 것 먼저, 그다음 짧은 시간봉부터, 같은 시간봉 안에서는 이름 가나다 · abc 순
/// (웹 index.html 의 tagCmp 와 같은 규칙)
pub fn tag_key(name: &str) -> (u32, String, String) {
    let n = name.trim();
    let d = n.bytes().take_while(|b| b.is_ascii_digit()).count();
    if d > 0 && d < 5 {
        let mut it = n[d..].chars();
        if let Some(u) = it.next() {
            let unit = match u.to_ascii_lowercase() { 'm' => 1, 'h' => 60, 'd' => 1440, 'w' => 10080, _ => 0 };
            let rest = it.as_str();
            if unit > 0 && !rest.trim().is_empty() {
                if let Ok(k) = n[..d].parse::<u32>() {
                    return (k.max(1) * unit, rest.trim().to_lowercase(), n.to_string());
                }
            }
        }
    }
    (0, n.to_lowercase(), n.to_string())
}

fn tags_of(c: &Connection, types: &[&str]) -> Option<Vec<Tag>> {
    let mut st = c.prepare(&format!("SELECT id, name, type FROM trade_tags WHERE type IN ({}) ORDER BY type, id", qs(types.len()))).ok()?;
    let mut v = st.query_map(params_from_iter(types.iter()), |r| Ok(Tag { id: r.get(0)?, name: r.get::<_, Option<String>>(1)?.unwrap_or_default(), ty: r.get(2)? })).ok()?
        .collect::<rusqlite::Result<Vec<_>>>().ok()?;
    if v.iter().any(|t| !["entry", "exit", "loss"].contains(&t.ty.as_str())) {
        return None;
    }
    v.sort_by(|a, b| a.ty.cmp(&b.ty).then_with(|| tag_key(&a.name).cmp(&tag_key(&b.name))).then(a.id.cmp(&b.id)));
    Some(v)
}

fn tag_get(c: &Connection, id: i64) -> Option<Option<Tag>> {
    match c.query_row("SELECT id, name, type FROM trade_tags WHERE id = ?", [id], |r| Ok(Tag { id: r.get(0)?, name: r.get::<_, Option<String>>(1)?.unwrap_or_default(), ty: r.get(2)? })) {
        Ok(t) => Some(Some(t)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Some(None),
        Err(_) => None,
    }
}

/// _screen
fn screen(c: &Connection, kind: &str, ids: &[i64], tok: &str) -> Option<(String, Value)> {
    let (label, types, field) = kind_of(kind)?;
    let (ids, grouped) = members(c, kind, ids)?;
    struct T { id: i64, symbol: Option<String>, position: Option<String>, volume: Option<f64>, profit: Option<f64>, commission: Option<f64>, closed: bool }
    let mut trades = vec![];
    for i in &ids {
        match c.query_row("SELECT id, symbol, position, volume, profit, commission, close_time IS NOT NULL FROM trades WHERE id = ?", [i], |r| {
            Ok(T { id: r.get(0)?, symbol: r.get(1)?, position: r.get(2)?, volume: r.get(3)?, profit: r.get(4)?, commission: r.get(5)?, closed: r.get(6)? })
        }) {
            Ok(t) => trades.push(t),
            Err(rusqlite::Error::QueryReturnedNoRows) => {}
            Err(_) => return None,
        }
    }
    if trades.is_empty() {
        return Some(("거래 기록을 찾지 못했습니다.".into(), json!({"inline_keyboard": []})));
    }
    let t0 = &trades[0];
    let mut net = 0.0;
    for t in trades.iter().filter(|t| t.closed) {
        net += t.profit.unwrap_or(0.0) + t.commission.unwrap_or(0.0);
    }
    let tags = tags_of(c, types)?;
    let mut st = c.prepare("SELECT tag_id, auto FROM trade_tag_map WHERE trade_id = ?").ok()?;
    let maps: Vec<(Option<i64>, Option<i64>)> = st.query_map([t0.id], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
    let chosen: Vec<i64> = maps.iter().filter_map(|m| m.0).collect();
    let guessed: Vec<i64> = maps.iter().filter(|m| m.1.unwrap_or(0) != 0).filter_map(|m| m.0).collect();
    let memo: Option<String> = match c.query_row(&format!("SELECT {field} FROM trade_notes WHERE trade_id = ?"), [t0.id], |r| r.get::<_, Option<String>>(0)) {
        Ok(v) => v,
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(_) => return None,
    };
    let mut vol = 0.0;
    for t in &trades {
        vol += t.volume.unwrap_or(0.0);
    }
    let n = trades.len();
    let head = format!("🏷 <b>{label} 근거</b> · {} {} {}lot{}{}", h(t0.symbol.as_deref().unwrap_or("")), t0.position.as_deref().unwrap_or("None"), crate::pyfmt::g(vol),
                       if grouped > 0 { format!(" (📦 묶음 {n}건)") } else if n > 1 { format!(" ({n}건)") } else { String::new() },
                       if kind == "c" { format!(" · {}", crate::live::fc(net, 2, true)) } else { String::new() });
    let picked: Vec<&Tag> = tags.iter().filter(|g| chosen.contains(&g.id)).collect();
    let mut lines = vec![head, format!("선택: {}", if picked.is_empty() { "없음".to_string() } else {
        picked.iter().map(|g| format!("{}{}", h(&g.name), if guessed.contains(&g.id) { " (추정)" } else { "" })).collect::<Vec<_>>().join(", ") })];
    if let Some(m) = memo.as_deref().filter(|m| !m.is_empty()) {
        lines.push(format!("메모: {}", h(m)));
    }
    if tags.is_empty() {
        lines.push(format!("\n아직 {label} 근거가 없습니다. [➕ 새 근거] 로 만들면 다음부터 버튼으로 나옵니다."));
    } else {
        lines.push(format!("\n누를 때마다 켜고 끕니다 (바로 저장).{}", if tags.iter().any(|g| guessed.contains(&g.id)) { "\n❔ = 차트로 추정한 근거 · 누르면 확정(✅), 한 번 더 누르면 뺌" } else { "" }));
    }
    let mut kb: Vec<Value> = vec![];
    let mut row: Vec<Value> = vec![];
    for g in &tags {
        let mark = if guessed.contains(&g.id) { "❔ " } else if chosen.contains(&g.id) { "✅ " } else { "" };
        let pre = if g.ty == "loss" { "🔻" } else { "" };
        row.push(json!({"text": cut(&format!("{mark}{pre}{}", g.name), 40), "callback_data": format!("tg:{kind}:{tok}:t.{}", g.id)}));
        if row.len() == 2 {
            kb.push(Value::Array(std::mem::take(&mut row)));
        }
    }
    if !row.is_empty() {
        kb.push(Value::Array(row));
    }
    kb.push(json!([{"text": "➕ 새 근거", "callback_data": format!("tg:{kind}:{tok}:new")}, {"text": "✏️ 메모", "callback_data": format!("tg:{kind}:{tok}:memo")},
                   {"text": "⚙️ 관리", "callback_data": format!("tg:{kind}:{tok}:m")}, {"text": "✅ 완료", "callback_data": format!("tg:{kind}:{tok}:done")}]));
    kb.push(json!([{"text": format!("📋 다른 거래의 {label} 근거 복사"), "callback_data": format!("tg:{kind}:{tok}:cp")}]));
    if tags.iter().any(|g| g.ty == "loss") {
        lines.push("🔻 = 손실 근거".into());
    }
    Some((lines.join("\n"), json!({"inline_keyboard": kb})))
}

fn usage(c: &Connection) -> Option<std::collections::HashMap<i64, i64>> {
    let mut st = c.prepare("SELECT tag_id, count(DISTINCT trade_id) FROM trade_tag_map GROUP BY tag_id").ok()?;
    let v: Vec<(Option<i64>, i64)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
    Some(v.into_iter().filter_map(|(a, b)| a.map(|a| (a, b))).collect())
}

/// _manage_screen
fn manage(c: &Connection, kind: &str, tok: &str, act: &str) -> Option<(String, Value)> {
    let (label, types, _) = kind_of(kind)?;
    let tags = tags_of(c, types)?;
    let used = usage(c)?;
    let back = json!({"text": "◀ 돌아가기", "callback_data": format!("tg:{kind}:{tok}:back")});
    if let Some(x) = act.strip_prefix("md.") {
        if !digits(x) {
            return None;
        }
        let tid: i64 = x.parse().ok()?;
        let Some(tag) = tags.iter().find(|g| g.id == tid) else { return Some(("이미 지워진 근거입니다.".into(), json!({"inline_keyboard": [[back]]}))) };
        let n = used.get(&tid).cloned().unwrap_or(0);
        let others: Vec<&Tag> = tags.iter().filter(|g| g.ty == tag.ty && g.id != tid).collect();
        let text = format!("🗑 <b>'{}'</b> 근거를 지울까요?\n{}", h(&tag.name),
                           if n != 0 { format!("이 근거가 <b>{n}건</b> 거래에 붙어 있습니다. 그냥 지우면 그 거래들에서 빠지고, 다른 근거로 옮기고 지울 수도 있습니다.") } else { "아직 어느 거래에도 안 붙어 있습니다.".into() });
        let mut kb = vec![json!([{"text": format!("🗑 지우기{}", if n != 0 { " (근거에서 빼기)" } else { "" }), "callback_data": format!("tg:{kind}:{tok}:mx.{tid}")}])];
        if n != 0 {
            for g in others.iter().take(6) {
                kb.push(json!([{"text": cut(&format!("→ '{}' 쪽으로 옮기고 지우기", g.name), 60), "callback_data": format!("tg:{kind}:{tok}:mv.{tid}.{}", g.id)}]));
            }
        }
        kb.push(json!([{"text": "취소", "callback_data": format!("tg:{kind}:{tok}:m")}]));
        return Some((text, json!({"inline_keyboard": kb})));
    }
    let text = format!("⚙️ <b>{label} 근거 관리</b>\n✏️ 이름 바꾸기 · 🗑 지우기 (괄호 = 붙은 거래 수){}{}",
                       if tags.iter().any(|g| g.ty == "loss") { "\n🔻 = 손실 근거" } else { "" },
                       if tags.is_empty() { format!("\n\n아직 {label} 근거가 없습니다.") } else { String::new() });
    let mut kb: Vec<Value> = tags.iter().map(|g| json!([
        {"text": cut(&format!("✏️ {}{} ({})", if g.ty == "loss" { "🔻" } else { "" }, g.name, used.get(&g.id).cloned().unwrap_or(0)), 50), "callback_data": format!("tg:{kind}:{tok}:mr.{}", g.id)},
        {"text": "🗑", "callback_data": format!("tg:{kind}:{tok}:md.{}", g.id)}])).collect();
    kb.push(json!([back]));
    Some((text, json!({"inline_keyboard": kb})))
}

async fn call(c: &Ctx<'_>, method: &str, body: Value) -> Value {
    match c.tg.post(format!("{}/bot{}/{method}", c.base, c.token)).json(&body).send().await {
        Ok(r) => r.json().await.unwrap_or(Value::Null),
        Err(_) => Value::Null,
    }
}

async fn send(c: &Ctx<'_>, cid: &str, text: &str, kb: Option<Value>) -> Option<i64> {
    crate::tg::send(c.tg, c.base, c.token, cid, text, kb).await
}

fn ok_or_same(r: &Value) -> bool {
    r.get("ok") == Some(&Value::Bool(true)) || r.get("description").map(|d| d.to_string().contains("not modified")).unwrap_or(false)
}

/// _edit_or_send · _show
async fn edit_or_send(c: &Ctx<'_>, cid: &str, mid: &Value, text: &str, kb: Value) {
    if crate::pyfmt::truthy(Some(mid)) {
        let r = call(c, "editMessageText", json!({"chat_id": cid, "message_id": mid, "text": text, "parse_mode": "HTML", "reply_markup": kb})).await;
        if ok_or_same(&r) {
            return;
        }
    }
    send(c, cid, text, Some(kb)).await;
}

/// button_pressed → 답 (None = Python 에게 · DB 를 쓰기 전에만)
fn button_plan(data: &Path, d: &str, mid: &Value) -> Option<(String, Vec<Op>)> {
    let mut ops: Vec<Op> = vec![];
    let parts: Vec<&str> = d.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let (kind, tok, act) = (parts[1], parts[2], parts[3..].join(":"));
    let ids = decode(tok);
    let Some((label, types, _field)) = kind_of(kind) else { return Some(("잘못된 버튼입니다".into(), vec![])) };
    if ids.is_empty() {
        return Some(("잘못된 버튼입니다".into(), ops));
    }
    let num = |p: &str| -> Option<i64> { if digits(p) { p.parse().ok() } else { None } };
    let db = open(data)?;
    if act == "show" {
        let (t, kb) = screen(&db, kind, &ids, tok)?;
        ops.push(Op::Send(t, Some(kb)));
        return Some((String::new(), ops));
    }
    if let Some(x) = act.strip_prefix("q.").or_else(|| act.strip_prefix("t.")) {
        let quick = act.starts_with("q.");
        let tid = num(x)?;
        let Some(tag) = tag_get(&db, tid)? else { return Some(("지워진 근거입니다".into(), vec![])) };
        let (mids, _) = members(&db, kind, &ids)?;
        let mut st = db.prepare(&format!("SELECT trade_id, auto FROM trade_tag_map WHERE tag_id = ? AND trade_id IN ({})", qs(mids.len()))).ok()?;
        let mut args: Vec<i64> = vec![tid];
        args.extend(mids.iter());
        let rows: Vec<(Option<i64>, Option<i64>)> = st.query_map(params_from_iter(args.iter()), |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
        drop(st);
        let have: Vec<i64> = rows.iter().filter_map(|r| r.0).collect();
        let tx = db.unchecked_transaction().ok()?;
        let upd = |tx: &rusqlite::Transaction| tx.execute(&format!("UPDATE trade_tag_map SET auto = NULL WHERE tag_id = ? AND trade_id IN ({})", qs(mids.len())), params_from_iter(args.iter()));
        let add = |tx: &rusqlite::Transaction| -> rusqlite::Result<()> {
            for i in &mids {
                if !have.contains(i) {
                    tx.execute("INSERT INTO trade_tag_map (trade_id, tag_id) VALUES (?, ?)", [*i, tid])?;
                }
            }
            Ok(())
        };
        if quick {
            if rows.iter().any(|r| r.1.unwrap_or(0) != 0) {
                upd(&tx).ok()?;
            }
            add(&tx).ok()?;
            tx.commit().ok()?;
            return Some((cut(&format!("✅ {} 저장 (빼거나 더 고르려면 🏷 진입 근거)", tag.name), 190), ops));
        }
        let msg = if rows.iter().any(|r| r.0 == Some(mids[0]) && r.1.unwrap_or(0) != 0) {
            upd(&tx).ok()?;
            format!("{} 확정", tag.name)
        } else if have.contains(&mids[0]) {
            tx.execute(&format!("DELETE FROM trade_tag_map WHERE tag_id = ? AND trade_id IN ({})", qs(mids.len())), params_from_iter(args.iter())).ok()?;
            format!("{} 뺌", tag.name)
        } else {
            add(&tx).ok()?;
            format!("{} 저장", tag.name)
        };
        tx.commit().ok()?;
        let (t, kb) = screen(&db, kind, &mids, tok)?;
        ops.push(Op::Edit((t).to_string(), kb));
        return Some((msg, ops));
    }
    let back = json!({"text": "◀ 돌아가기", "callback_data": format!("tg:{kind}:{tok}:back")});
    if act == "cp" {
        let (mids, _) = members(&db, kind, &ids)?;
        let src = crate::misc::sources(&db, Some(kind), &mids, 8).ok()?;
        let src = src.as_array()?.clone();
        if src.is_empty() {
            ops.push(Op::Edit((format!("📋 {label} 근거가 적힌 다른 거래가 아직 없습니다.")).to_string(), json!({"inline_keyboard": [[back]]})));
            return Some((String::new(), ops));
        }
        let mut lines = vec![format!("📋 <b>어느 거래의 {label} 근거를 복사할까요?</b>"), "지금 고른 근거는 그 거래 것으로 바뀌고, 메모는 그 거래에 메모가 있으면 덮어씁니다.\n".to_string()];
        let mut kb = vec![];
        for (i, x) in src.iter().enumerate() {
            let i = i + 1;
            let when = match x["open_time"].as_str() {
                Some(s) => {
                    let us = crate::misc::parse_iso_aware(s)?;
                    let k = (us.div_euclid(1_000_000)) + 9 * 3600;
                    let (_, m, dd) = crate::lock::civil_from_days(k.div_euclid(86400));
                    let r = k.rem_euclid(86400);
                    format!("{m:02}/{dd:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
                }
                None => String::new(),
            };
            let names: Vec<String> = types.iter().flat_map(|ty| x["tags"][*ty].as_array().cloned().unwrap_or_default()).map(|g| g["name"].as_str().unwrap_or("None").to_string()).collect();
            let fields: Vec<&str> = if kind == "c" { vec!["exit_reason", "loss_reason"] } else { vec!["entry_reason"] };
            let memo = fields.iter().filter_map(|f| x[*f].as_str().filter(|s| !s.is_empty())).collect::<Vec<_>>().join(" · ");
            let sym = x["symbol"].as_str().unwrap_or("");
            let pos = x["position"].as_str().unwrap_or("");
            let nm = names.join(", ");
            lines.push(format!("{i}. {when} {} {pos} - {}{}", h(sym), h(if nm.is_empty() { "(태그 없음)" } else { &nm }),
                               if memo.is_empty() { String::new() } else { format!("\n   메모: {}", h(&cut(&memo, 80))) }));
            kb.push(json!([{"text": cut(&format!("{i}. {when} {sym} {pos} · {}", if nm.is_empty() { "메모만" } else { &nm }), 60), "callback_data": format!("tg:{kind}:{tok}:cp.{}", x["id"])}]));
        }
        kb.push(json!([back]));
        ops.push(Op::Edit((lines.join("\n")).to_string(), json!({"inline_keyboard": kb})));
        return Some((String::new(), ops));
    }
    if let Some(x) = act.strip_prefix("cp.") {
        let src = num(x)?;
        let (mids, _) = members(&db, kind, &ids)?;
        let (names, texts) = copy(&db, kind, src, &mids)?;
        let (t, kb) = screen(&db, kind, &ids, tok)?;
        ops.push(Op::Edit((t).to_string(), kb));
        return Some((cut(&format!("📋 복사했어요: {}{}", if names.is_empty() { "태그 없음".to_string() } else { names.join(", ") }, if texts > 0 { " + 메모" } else { "" }), 190), ops));
    }
    if act == "back" {
        let (t, kb) = screen(&db, kind, &ids, tok)?;
        ops.push(Op::Edit((t).to_string(), kb));
        return Some((String::new(), ops));
    }
    if act == "m" || act.starts_with("md.") {
        let (t, kb) = manage(&db, kind, tok, &act)?;
        ops.push(Op::Edit((t).to_string(), kb));
        return Some((String::new(), ops));
    }
    if act.starts_with("mx.") || act.starts_with("mv.") {
        let nums: Vec<&str> = act[3..].split('.').collect();
        let tid = num(nums[0])?;
        let to = match nums.get(1) { Some(x) => Some(num(x)?).filter(|v| *v != 0), None => None };
        let Some(tag) = tag_get(&db, tid)? else { return Some(("이미 지워진 근거입니다".into(), vec![])) };
        let dest = match to { Some(t) => tag_get(&db, t)?, None => None };
        if to.is_some() && to != Some(tid) && dest.is_none() {
            return Some(("실패: 404: 옮길 근거를 찾지 못했습니다.".into(), ops));
        }
        let mut st = db.prepare("SELECT trade_id FROM trade_tag_map WHERE tag_id = ?").ok()?;
        let tids: Vec<Option<i64>> = st.query_map([tid], |r| r.get(0)).ok()?.collect::<rusqlite::Result<_>>().ok()?;
        drop(st);
        let mut set: Vec<Option<i64>> = tids.clone();
        set.sort();
        set.dedup();
        let tx = db.unchecked_transaction().ok()?;
        if let Some(t) = to.filter(|t| *t != tid) {
            let real: Vec<i64> = set.iter().flatten().cloned().collect();
            let have: Vec<i64> = if real.is_empty() { vec![] } else {
                let mut st = tx.prepare(&format!("SELECT trade_id FROM trade_tag_map WHERE tag_id = ? AND trade_id IN ({})", qs(real.len()))).ok()?;
                let mut a = vec![t];
                a.extend(real.iter());
                let v: Vec<Option<i64>> = st.query_map(params_from_iter(a.iter()), |r| r.get(0)).ok()?.collect::<rusqlite::Result<_>>().ok()?;
                v.into_iter().flatten().collect()
            };
            for i in set.iter() {
                if i.map(|x| !have.contains(&x)).unwrap_or(true) {
                    tx.execute("INSERT INTO trade_tag_map (trade_id, tag_id) VALUES (?, ?)", rusqlite::params![i, t]).ok()?;
                }
            }
        }
        tx.execute("DELETE FROM trade_tag_map WHERE tag_id = ?", [tid]).ok()?;
        tx.execute("DELETE FROM trade_tags WHERE id = ?", [tid]).ok()?;
        tx.commit().ok()?;
        let n = set.len();
        let (t, kb) = manage(&db, kind, tok, "m")?;
        ops.push(Op::Edit((t).to_string(), kb));
        let tail = match &dest { Some(dg) if n > 0 => format!(" · {n}건을 '{}' 쪽으로 옮김", dg.name), _ if n > 0 => format!(" · {n}건에서 빠짐"), _ => String::new() };
        return Some((cut(&format!("'{}' 지움{tail}", tag.name), 190), ops));
    }
    if let Some(x) = act.strip_prefix("mr.") {
        let tid = num(x)?;
        let Some(tag) = tag_get(&db, tid)? else { return Some(("이미 지워진 근거입니다".into(), vec![])) };
        ops.push(Op::Pending(json!({"type": "tag", "act": "rename", "tag": tid, "kind": kind, "ids": ids, "tok": tok, "mid": mid, "at": now_s()})));
        ops.push(Op::Send(format!("'<b>{}</b>' 의 새 이름을 보내 주세요. 이미 붙은 거래에도 새 이름으로 보입니다. (그만두려면 /cancel)", h(&tag.name)), None));
        return Some(("새 이름을 보내 주세요".into(), ops));
    }
    if act == "new" || act == "memo" {
        ops.push(Op::Pending(json!({"type": "tag", "act": act, "kind": kind, "ids": ids, "tok": tok, "mid": mid, "at": now_s()})));
        let t = if act == "new" { format!("새 {label} 근거 이름을 보내 주세요. (예: 시가박스 상단 돌파 · 그만두려면 /cancel)") }
                else { format!("{label} 근거 메모를 보내 주세요. 웹 거래 상세의 '{label} 근거' 칸에 들어갑니다. (그만두려면 /cancel)") };
        ops.push(Op::Send(t, None));
        return Some(("채팅으로 보내 주세요".into(), ops));
    }
    if act == "done" {
        let (t, _) = screen(&db, kind, &ids, tok)?;
        let t = t.split("\n\n").next().unwrap_or("").replacen("🏷", "✅", 1);
        ops.push(Op::Raw("editMessageText", json!({"message_id": mid, "text": t, "parse_mode": "HTML"})));
        return Some(("저장했습니다".into(), ops));
    }
    Some((String::new(), ops))
}

pub enum Op {
    Send(String, Option<Value>),
    Edit(String, Value),
    Raw(&'static str, Value),
    Pending(Value),
}

async fn run_ops(c: &Ctx<'_>, cid: &str, mid: &Value, ops: Vec<Op>) {
    for o in ops {
        match o {
            Op::Send(t, kb) => { send(c, cid, &t, kb).await; }
            Op::Edit(t, kb) => edit_or_send(c, cid, mid, &t, kb).await,
            Op::Raw(m, mut b) => {
                b["chat_id"] = json!(cid);
                call(c, m, b).await;
            }
            Op::Pending(e) => crate::tgp::set_pub(c.http, c.py, cid, e).await,
        }
    }
}

/// button_pressed → 답 (None = Python 에게 · DB 를 쓰기 전에만)
pub async fn button(c: &Ctx<'_>, cid: &str, d: &str, mid: &Value) -> Option<String> {
    let (d2, m2, data) = (d.to_string(), mid.clone(), c.data.to_path_buf());
    let (ans, ops) = tokio::task::spawn_blocking(move || button_plan(&data, &d2, &m2)).await.ok()??;
    run_ops(c, cid, mid, ops).await;
    Some(ans)
}

/// reason_copy.copy → (복사한 태그 이름들, 덮어쓴 글 칸 수)
pub(crate) fn copy(db: &Connection, kind: &str, src: i64, dst: &[i64]) -> Option<(Vec<String>, usize)> {
    let mut d: Vec<i64> = vec![];
    for i in dst {
        if *i != 0 && *i != src && !d.contains(i) {
            d.push(*i);
        }
    }
    if d.is_empty() {
        return Some((vec![], 0));
    }
    let (types, fields): (&[&str], &[&str]) = match kind {
        "c" => (&["exit", "loss"], &["exit_reason", "loss_reason"]),
        "o" => (&["entry"], &["entry_reason"]),
        _ => (&["entry", "exit", "loss"], &["entry_reason", "exit_reason", "loss_reason"]),
    };
    let mut st = db.prepare(&format!("SELECT trade_tags.id, trade_tags.name FROM trade_tags JOIN trade_tag_map ON trade_tag_map.tag_id = trade_tags.id \
                                      WHERE trade_tag_map.trade_id = ? AND trade_tag_map.auto IS NULL AND trade_tags.type IN ({})", qs(types.len()))).ok()?;
    let mut a: Vec<rusqlite::types::Value> = vec![src.into()];
    a.extend(types.iter().map(|t| rusqlite::types::Value::Text(t.to_string())));
    let src_tags: Vec<(i64, Option<String>)> = st.query_map(params_from_iter(a.iter()), |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
    drop(st);
    let tx = db.unchecked_transaction().ok()?;
    let mut a: Vec<rusqlite::types::Value> = d.iter().map(|x| (*x).into()).collect();
    a.extend(types.iter().map(|t| rusqlite::types::Value::Text(t.to_string())));
    tx.execute(&format!("DELETE FROM trade_tag_map WHERE trade_tag_map.trade_id IN ({}) AND trade_tag_map.tag_id IN (SELECT trade_tags.id FROM trade_tags WHERE trade_tags.type IN ({}))",
                        qs(d.len()), qs(types.len())), params_from_iter(a.iter())).ok()?;
    for i in &d {
        for (tid, _) in &src_tags {
            tx.execute("INSERT INTO trade_tag_map (trade_id, tag_id) VALUES (?, ?)", [*i, *tid]).ok()?;
        }
    }
    let note: Option<Vec<Option<String>>> = match tx.query_row(&format!("SELECT {} FROM trade_notes WHERE trade_id = ?", fields.join(", ")), [src], |r| {
        (0..fields.len()).map(|k| r.get::<_, Option<String>>(k)).collect::<rusqlite::Result<Vec<_>>>()
    }) {
        Ok(v) => Some(v),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(_) => return None,
    };
    let vals: Vec<(&str, String)> = match &note {
        Some(v) => fields.iter().zip(v.iter()).filter(|(_, x)| !x.as_deref().unwrap_or("").trim().is_empty()).map(|(f, x)| (*f, x.clone().unwrap_or_default())).collect(),
        None => vec![],
    };
    if !vals.is_empty() {
        for i in &d {
            let has = tx.query_row("SELECT 1 FROM trade_notes WHERE trade_id = ?", [i], |_| Ok(())).is_ok();
            if !has {
                let now = db_now();
                tx.execute("INSERT INTO trade_notes (trade_id, created_at, updated_at) VALUES (?, ?, ?)", rusqlite::params![i, now, now]).ok()?;
            }
            for (f, v) in &vals {
                tx.execute(&format!("UPDATE trade_notes SET {f} = ? WHERE trade_id = ?"), rusqlite::params![v, i]).ok()?;
            }
        }
    }
    tx.commit().ok()?;
    Some((src_tags.into_iter().map(|x| x.1.unwrap_or_else(|| "None".into())).collect(), vals.len()))
}

/// text_input - [➕ 새 근거] · [✏️ 메모] · 이름 바꾸기 뒤에 보낸 글
pub async fn text(c: &Ctx<'_>, cid: &str, p: &Value, raw: &str) {
    crate::tgp::pop_pub(c.http, c.py, cid).await;
    let mid = p.get("mid").cloned().unwrap_or(Value::Null);
    let (p2, r2, data) = (p.clone(), raw.to_string(), c.data.to_path_buf());
    let Ok(ops) = tokio::task::spawn_blocking(move || text_plan(&data, &p2, &r2)).await else { return };
    run_ops(c, cid, &mid, ops).await;
}

fn text_plan(data: &Path, p: &Value, raw: &str) -> Vec<Op> {
    let mut ops = vec![];
    let kind = p["kind"].as_str().unwrap_or("");
    let ids: Vec<i64> = p["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
    let tok = p["tok"].as_str().unwrap_or("").to_string();
    let Some((_label, types, field)) = kind_of(kind) else { return ops };
    if ids.is_empty() {
        return ops;
    }
    let text = raw.trim();
    let Some(db) = open(data) else { return ops };
    let mid = p.get("mid").cloned().unwrap_or(Value::Null);
    let del = |ops: &mut Vec<Op>| if crate::pyfmt::truthy(Some(&mid)) { ops.push(Op::Raw("deleteMessage", json!({"message_id": mid}))) };
    if p["act"].as_str() == Some("rename") {
        let name = cut(text, 40);
        let Some(Some(tag)) = p["tag"].as_i64().and_then(|t| tag_get(&db, t)) else {
            ops.push(Op::Send("이미 지워진 근거입니다.".into(), None));
            return ops;
        };
        let dup = db.query_row("SELECT id FROM trade_tags WHERE name = ? AND type = ? AND id != ?", rusqlite::params![name, tag.ty, tag.id], |_| Ok(())).is_ok();
        if name.is_empty() || dup {
            ops.push(Op::Pending(p.clone()));
            ops.push(Op::Send(if name.is_empty() { "이름을 보내 주세요.".to_string() } else { format!("'{}' 근거가 이미 있습니다. 다른 이름을 보내 주세요. (그만두려면 /cancel)", h(&name)) }, None));
            return ops;
        }
        if db.execute("UPDATE trade_tags SET name = ? WHERE id = ?", rusqlite::params![name, tag.id]).is_err() {
            return ops;
        }
        let Some((t, kb)) = manage(&db, kind, &tok, "m") else { return ops };
        del(&mut ops);
        ops.push(Op::Send(format!("✏️ '{}' → '<b>{}</b>'\n\n{t}", h(&tag.name), h(&name)), Some(kb)));
        return ops;
    }
    let Some((mids, _)) = members(&db, kind, &ids) else { return ops };
    let ok = (|| -> Option<()> {
        let tx = db.unchecked_transaction().ok()?;
        if p["act"].as_str() == Some("new") {
            let name = cut(text, 40);
            let mut st = tx.prepare("SELECT id, type FROM trade_tags WHERE name = ?").ok()?;
            let found: Vec<(i64, String)> = st.query_map([&name], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
            drop(st);
            let tid = match found.iter().find(|(_, t)| types.contains(&t.as_str())) {
                Some((id, _)) => *id,
                None => {
                    tx.execute("INSERT INTO trade_tags (name, type, created_at) VALUES (?, ?, ?)", rusqlite::params![name, types[0], db_now()]).ok()?;
                    tx.last_insert_rowid()
                }
            };
            for i in &mids {
                let has = tx.query_row("SELECT 1 FROM trade_tag_map WHERE tag_id = ? AND trade_id = ?", [tid, *i], |_| Ok(())).is_ok();
                if !has {
                    tx.execute("INSERT INTO trade_tag_map (trade_id, tag_id) VALUES (?, ?)", [*i, tid]).ok()?;
                }
            }
        } else {
            for i in &mids {
                let has = tx.query_row("SELECT 1 FROM trade_notes WHERE trade_id = ?", [i], |_| Ok(())).is_ok();
                if !has {
                    let now = db_now();
                    tx.execute("INSERT INTO trade_notes (trade_id, created_at, updated_at) VALUES (?, ?, ?)", rusqlite::params![i, now, now]).ok()?;
                }
                tx.execute(&format!("UPDATE trade_notes SET {field} = ? WHERE trade_id = ?"), rusqlite::params![text, i]).ok()?;
            }
        }
        tx.commit().ok()
    })();
    if ok.is_none() {
        eprintln!("[rs tags] 근거를 저장하지 못함");
        return ops;
    }
    del(&mut ops);
    if let Some((t, kb)) = screen(&db, kind, &mids, &tok) {
        ops.push(Op::Send(t, Some(kb)));
    }
    ops
}

/// rooms.trusted - 메인 · 정해 둔 알림 전용 방
pub fn trusted(data: &Path, main_chat: &str, cid: &str) -> bool {
    if cid.is_empty() {
        return false;
    }
    if cid == main_chat {
        return true;
    }
    let Ok(st) = crate::settings::get(data) else { return false };
    let s = |v: Option<&Value>| match v { None | Some(Value::Null) => String::new(), Some(v) if !crate::pyfmt::truthy(Some(v)) => String::new(), Some(v) => crate::settings::py_str(v).trim().to_string() };
    let mut chats = vec![s(st.get("reason_room").and_then(|r| r.get("chat_id")))];
    for k in ["tv", "journal", "live", "flow"] {
        chats.push(s(st.get("rooms").and_then(|r| r.get(k))));
    }
    if let Some(Value::Array(xs)) = st.get("rooms_extra") {
        let mut n = 0;
        for x in xs.iter().filter(|x| x.is_object()) {
            let key = s(x.get("key"));
            let name = s(x.get("name"));
            if key.starts_with('x') && !name.is_empty() && n < 5 {
                chats.push(s(x.get("chat")));
                n += 1;
            }
        }
    }
    chats.iter().any(|c| c == cid)
}

#[cfg(test)]
mod tag_sort_tests {
    use super::tag_key;
    #[test]
    fn order() {
        let mut v = vec!["1hBOB", "KTR", "2mBOB", "5m기본더블비", "10/100p추가진입", "뇌동매매", "4h원비", "1h원비", "10mBOB", "5mBOB", "2h원비", "3m장기이평", "1h20이평"];
        v.sort_by_key(|n| tag_key(n));
        assert_eq!(v, vec!["10/100p추가진입", "KTR", "뇌동매매", "2mBOB", "3m장기이평", "5mBOB", "5m기본더블비", "10mBOB", "1h20이평", "1hBOB", "1h원비", "2h원비", "4h원비"]);
    }
}
