//! 📝 /문구 바꾸기 - 잠금 풀기 확인 문구 추가 · 수정 · 지우기 · ★ (services/telegram_phrases.py button 의 바꾸는 쪽 · text_input 과 같은 글 · 같은 저장)
//!   보기(ph:l · ph:t)는 src/tgguide.rs · 잠겨 있는 동안에는 못 바꿈 (잠금 판단은 src/lock.rs - 모르면 Python)
//!   꺼진 채 - data/rust_phrase.on 이 있을 때만
use crate::tgtag::Ctx;
use serde_json::{json, Value};
use std::path::Path;

const MIN_LEN: usize = 8;
const MAX_LEN: usize = 200;

pub fn on(data: &Path) -> bool {
    data.join("rust_phrase.on").exists()
}

fn h(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn label(data: &Path, ptype: &str) -> Option<String> {
    let st = crate::settings::get(data).ok()?;
    Some(crate::tgguide::ph_types(&st)?.into_iter().find(|x| x.0 == ptype).map(|x| x.1).unwrap_or_else(|| ptype.to_string()))
}

/// _locked_now - 잠긴 계좌 번호 ("" = 안 잠김) · None = 모름 (Python 에게)
fn locked_now(data: &Path) -> Option<String> {
    for (_, num, _, st) in crate::tgp::states(data, None)? {
        if crate::pyfmt::truthy(st.get("locked")) {
            return Some(num);
        }
    }
    Some(String::new())
}

fn open(data: &Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open(data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    Some(c)
}

async fn send(c: &Ctx<'_>, cid: &str, text: &str, kb: Option<Value>) -> Option<i64> {
    crate::tg::send(c.tg, c.base, c.token, cid, text, kb).await
}

async fn edit_or_send(c: &Ctx<'_>, cid: &str, mid: &Value, text: &str, kb: Value) {
    if crate::pyfmt::truthy(Some(mid)) {
        let r: Value = match c.tg.post(format!("{}/bot{}/editMessageText", c.base, c.token))
            .json(&json!({"chat_id": cid, "message_id": mid, "text": text, "parse_mode": "HTML", "reply_markup": kb})).send().await {
            Ok(r) => r.json().await.unwrap_or(Value::Null),
            Err(_) => Value::Null,
        };
        if r.get("ok") == Some(&Value::Bool(true)) || r.get("description").map(|d| d.to_string().contains("not modified")).unwrap_or(false) {
            return;
        }
    }
    send(c, cid, text, Some(kb)).await;
}

struct Row {
    id: i64,
    phrase: String,
    active: bool,
    ptype: String,
    weight: Option<i64>,
}

fn get_row(db: &rusqlite::Connection, sql: &str, arg: &dyn rusqlite::ToSql) -> Option<Option<Row>> {
    match db.query_row(sql, [arg], |r| Ok(Row { id: r.get(0)?, phrase: r.get(1)?, active: r.get(2)?, ptype: r.get(3)?, weight: r.get(4)? })) {
        Ok(x) => Some(Some(x)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Some(None),
        Err(_) => None,
    }
}

const BY_ID: &str = "SELECT id, phrase, is_active, phrase_type, weight FROM trade_lock_phrases WHERE id = ?";
const BY_PHRASE: &str = "SELECT id, phrase, is_active, phrase_type, weight FROM trade_lock_phrases WHERE phrase = ?";

/// ph:a · ph:w · ph:e · ph:d · ph:dy → 답 (None = Python 에게 · 쓰기 전에만)
pub async fn button(c: &Ctx<'_>, cid: &str, d: &str, mid: &Value) -> Option<String> {
    let parts: Vec<&str> = d.splitn(3, ':').collect();
    let op = parts.get(1).copied().unwrap_or("");
    let arg = parts.get(2).copied().unwrap_or("");
    if !["a", "w", "e", "d", "dy"].contains(&op) {
        return None;
    }
    let data = c.data.to_path_buf();
    let locked = { let d2 = data.clone(); tokio::task::spawn_blocking(move || locked_now(&d2)).await.ok()?? };
    if !locked.is_empty() {
        send(c, cid, &format!("🔒 지금 거래가 잠겨 있어서({}) 문구를 바꿀 수 없습니다. 잠금이 풀린 뒤에 바꾸세요.", h(&locked)), None).await;
        return Some("잠금 중에는 못 바꿈".into());
    }
    if op == "a" {
        let lb = label(&data, arg)?;
        let r = send(c, cid, &format!("➕ <b>{}</b> 문구로 넣을 내용을 답장으로 보내세요.\n({MIN_LEN}~{MAX_LEN}자 한 줄 · 쉼표나 특수기호는 빼는 게 입력하기 편합니다 · 그만두려면 /cancel)", h(&lb)),
                     Some(json!({"force_reply": true, "input_field_placeholder": "새 문구"}))).await;
        if r.is_some() {
            crate::tgp::set_pub(c.http, c.py, cid, json!({"type": "phr", "op": "add", "ptype": arg, "msg": mid, "at": now_s()})).await;
        }
        return Some("문구를 보내세요".into());
    }
    let a = arg.trim();
    let pid: i64 = match a.trim_start_matches(['+', '-']).chars().all(|ch| ch.is_ascii_digit()) && !a.trim_start_matches(['+', '-']).is_empty() {
        true => a.parse().ok()?,
        false => return Some("잘못된 버튼".into()),
    };
    let db = open(&data)?;
    let Some(row) = get_row(&db, BY_ID, &pid)?.filter(|r| r.active) else { return Some("이미 없는 문구입니다".into()) };
    if op == "w" {
        let w = row.weight.filter(|x| *x != 0).unwrap_or(1).clamp(1, 5);
        let nw = if w >= 5 { 1 } else { w + 1 };
        db.execute("UPDATE trade_lock_phrases SET weight = ? WHERE id = ?", rusqlite::params![if nw == 1 { None } else { Some(nw) }, pid]).ok()?;
        drop(db);
        let (t, kb) = crate::tgguide::ph_type_view(&data, &row.ptype)?;
        edit_or_send(c, cid, mid, &t, kb).await;
        return Some(format!("★{nw}"));
    }
    if op == "e" {
        drop(db);
        let r = send(c, cid, &format!("✏️ 지금 문구:\n<blockquote>{}</blockquote>\n바꿀 문구를 답장으로 보내세요. ({MIN_LEN}~{MAX_LEN}자 · 그만두려면 /cancel)", h(&row.phrase)),
                     Some(json!({"force_reply": true, "input_field_placeholder": "바꿀 문구"}))).await;
        if r.is_some() {
            crate::tgp::set_pub(c.http, c.py, cid, json!({"type": "phr", "op": "edit", "id": pid, "ptype": row.ptype, "msg": mid, "at": now_s()})).await;
        }
        return Some("문구를 보내세요".into());
    }
    if ["checkin", "session"].contains(&row.ptype.as_str()) {
        let n: i64 = db.query_row("SELECT count(*) FROM trade_lock_phrases WHERE is_active = 1 AND phrase_type = ?", [&row.ptype], |r| r.get(0)).ok()?;
        if n <= 1 {
            return Some(format!("{}의 마지막 문구라 지울 수 없습니다", label(&data, &row.ptype)?));
        }
    }
    if op == "d" {
        drop(db);
        send(c, cid, &format!("🗑 이 문구를 지울까요?\n<blockquote>{}</blockquote>", h(&row.phrase)),
             Some(json!({"inline_keyboard": [[{"text": "🗑 지우기", "callback_data": format!("ph:dy:{pid}")}, {"text": "그대로 두기", "callback_data": crate::tgguide::cut64(&format!("ph:t:{}", row.ptype))}]]}))).await;
        return Some(String::new());
    }
    db.execute("UPDATE trade_lock_phrases SET is_active = 0 WHERE id = ?", [pid]).ok()?;
    drop(db);
    let (t, kb) = crate::tgguide::ph_type_view(&data, &row.ptype)?;
    edit_or_send(c, cid, mid, &format!("🗑 지웠습니다.\n\n{t}"), kb).await;
    Some("지웠습니다".into())
}

enum Done {
    Say(String, bool),            // (글, 기다림 빼기)
    Ok(String, String),           // (글, 종류)
}

/// text_input - 저장까지 (DB) · None = Python 에게
fn save(data: &Path, p: &Value, phrase: &str) -> Option<Done> {
    let locked = locked_now(data)?;
    if !locked.is_empty() {
        return Some(Done::Say("🔒 그 사이 거래가 잠겨서 문구를 바꾸지 않았습니다.".into(), true));
    }
    let db = open(data)?;
    let same = get_row(&db, BY_PHRASE, &phrase)?;
    let tx = db.unchecked_transaction().ok()?;
    let (ptype, mut msg);
    if p["op"].as_str() == Some("edit") {
        let Some(pid) = p["id"].as_i64() else { return Some(Done::Say("그 문구는 이미 없어졌습니다.".into(), true)) };
        let Some(row) = get_row(&tx, BY_ID, &pid)?.filter(|r| r.active) else { return Some(Done::Say("그 문구는 이미 없어졌습니다.".into(), true)) };
        if let Some(s) = same.as_ref().filter(|s| s.id != row.id) {
            if s.active {
                return Some(Done::Say("똑같은 문구가 이미 있습니다. 다른 문구로 보내 주세요.".into(), false));
            }
            tx.execute("DELETE FROM trade_lock_phrases WHERE id = ?", [s.id]).ok()?;
        }
        tx.execute("UPDATE trade_lock_phrases SET phrase = ? WHERE id = ?", rusqlite::params![phrase, pid]).ok()?;
        ptype = row.ptype;
        msg = "✏️ 바꿨습니다.".to_string();
    } else {
        ptype = match p.get("ptype") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => "checkin".into() };
        match &same {
            Some(s) if s.active => return Some(Done::Say("똑같은 문구가 이미 있습니다. 다른 문구로 보내 주세요.".into(), false)),
            Some(s) => { tx.execute("UPDATE trade_lock_phrases SET is_active = 1, phrase_type = ? WHERE id = ?", rusqlite::params![ptype, s.id]).ok()?; }
            None => { tx.execute("INSERT INTO trade_lock_phrases (phrase, phrase_type, is_active, created_at) VALUES (?, ?, 1, CURRENT_TIMESTAMP)", rusqlite::params![phrase, ptype]).ok()?; }
        }
        msg = "➕ 추가했습니다.".to_string();
    }
    tx.commit().ok()?;
    if p["op"].as_str() != Some("edit") && ptype == "checkin" {
        if let Ok(st) = crate::settings::get(data) {
            if crate::pyfmt::truthy(st["guidelines"].get("sync_phrases")) {
                if crate::admin::add_texts_data(data, &[(phrase.to_string(), None)]).is_err() {
                    eprintln!("[guidelines] 지침에 자동 추가 실패");
                }
                msg += " (지침 목록에도 추가)";
            }
        }
    }
    let _ = &same.map(|s| s.weight);
    Some(Done::Ok(msg, ptype))
}

/// 문구 답장 - Rust 가 처리했으면 true
pub async fn text(c: &Ctx<'_>, cid: &str, p: &Value, raw: &str) -> bool {
    let phrase = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = phrase.chars().count();
    if raw.trim().contains('\n') || !(MIN_LEN..=MAX_LEN).contains(&n) {
        send(c, cid, &format!("문구는 {MIN_LEN}~{MAX_LEN}자 한 줄로 보내 주세요. (지금 {n}자 · 그만두려면 /cancel)"), None).await;
        return true;
    }
    let (d2, p2, ph) = (c.data.to_path_buf(), p.clone(), phrase.clone());
    let Ok(Some(r)) = tokio::task::spawn_blocking(move || save(&d2, &p2, &ph)).await else {
        if crate::nopy() {
            // Python 없이 켰을 때는 넘길 곳이 없어서 - 아무 답 없이 끝나지 않게
            send(c, cid, "⚠️ 문구를 저장하지 못했어요 (DB 를 열지 못함). 잠시 뒤 다시 보내 주세요. (그만두려면 /cancel)", None).await;
            return true;
        }
        return false;
    };
    match r {
        Done::Say(t, pop) => {
            if pop {
                crate::tgp::pop_pub(c.http, c.py, cid).await;
            }
            send(c, cid, &t, None).await;
        }
        Done::Ok(msg, ptype) => {
            crate::tgp::pop_pub(c.http, c.py, cid).await;
            match crate::tgguide::ph_type_view(c.data, &ptype) {
                Some((t, kb)) => { send(c, cid, &format!("{msg}\n\n{t}"), Some(kb)).await; }
                None => { send(c, cid, &msg, None).await; }
            }
        }
    }
    true
}
