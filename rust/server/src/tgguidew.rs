//! 📌 /지침 바꾸기 - ★ 올리기 · 상황 규칙 켜고 끄기 · 무작위 간격 · 개수 · 추가 · 고치기 · 지우기
//!   (services/telegram_guides.py edit · button 의 바꾸는 쪽을 옮김 · 저장은 src/settings.rs update = update_settings)
//!   + 버튼으로 추가 · 수정 · 삭제 (gd:n · gd:m:e · gd:m:d → gd:e · gd:x · gd:xy) - 새 문구는 답장으로 (기다림 type "gdl")
use crate::tgtag::Ctx;
use serde_json::{json, Value};
use std::path::Path;

fn esc(s: &str) -> String {
    crate::et::esc(s)
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 문구 확인용 짧은 표시 (번호가 그사이 바뀌었는지)
fn tag(t: &str) -> String {
    use sha2::Digest;
    let h = sha2::Sha256::digest(t.as_bytes());
    h[..4].iter().map(|b| format!("{b:02x}")).collect()
}

/// update_settings - 실패하면 보여 줄 말
fn save(data: &Path, patch: Value) -> Result<(), String> {
    match crate::settings::update(data, &patch, false, None) {
        Ok(_) => Ok(()),
        Err(crate::settings::E::Bad(m)) => Err(m),
        Err(_) => Err("설정을 저장하지 못했습니다. 잠시 뒤 다시 해 보세요.".into()),
    }
}

fn gcfg(data: &Path) -> Value {
    crate::settings::get(data).ok().and_then(|st| st.get("guidelines").cloned()).filter(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(json!({}))
}

/// (문구들, 중요도)
fn items(data: &Path) -> (Vec<String>, serde_json::Map<String, Value>) {
    let g = gcfg(data);
    let it = g.get("items").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).filter(|x| !x.trim().is_empty()).map(String::from).collect()).unwrap_or_default();
    let ws = g.get("item_weights").and_then(|v| v.as_object()).cloned().unwrap_or_default();
    (it, ws)
}

fn weight(ws: &serde_json::Map<String, Value>, t: &str) -> i64 {
    ws.get(t).and_then(|v| crate::pyfmt::int(v)).and_then(|x| x.ok()).unwrap_or(1).clamp(1, 5)
}

fn stars(w: i64) -> String {
    "★".repeat(w as usize) + &"☆".repeat((5 - w).max(0) as usize)
}

fn num(w: &str, n: usize) -> Option<usize> {
    let w = w.trim_end_matches(['번', '.']);
    let v: usize = if !w.is_empty() && w.chars().all(|c| c.is_ascii_digit()) { w.parse().ok()? } else { return None };
    (1..=n).contains(&v).then(|| v - 1)
}

fn mins(m: i64) -> String {
    if m >= 60 { format!("{}시간{}", m / 60, if m % 60 != 0 { format!(" {}분", m % 60) } else { String::new() }) } else { format!("{m}분") }
}

fn gap_txt(lo: i64, hi: i64) -> String {
    if lo >= hi { format!("{}마다", mins(lo)) } else { format!("{} ~ {} 사이 무작위", mins(lo), mins(hi)) }
}

fn hhmm(w: &str) -> Option<String> {
    let w = w.replace('시', ":");
    let w = w.trim_end_matches(':');
    let (h, m) = match w.split_once(':') { Some((a, b)) => (a, b), None => (w, "") };
    let dig = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    if !(dig(h) && (m.is_empty() || dig(m))) {
        return None;
    }
    let (h, m): (i64, i64) = (h.parse().ok()?, if m.is_empty() { 0 } else { m.parse().ok()? });
    ((0..=24).contains(&h) && (0..60).contains(&m)).then(|| format!("{:02}:{m:02}", h % 24))
}

/// _rand_edit - 이 명령이 아니면 None
fn rand_edit(data: &Path, head: &str, rest: &str) -> Option<String> {
    let w: Vec<String> = rest.replace('~', " ").replace('-', " ").replace('분', " ").split_whitespace().map(String::from).collect();
    let rd = |r: Result<(), String>, ok: String| match r { Ok(()) => ok, Err(e) => format!("⚠️ {}", esc(&e)) };
    match head {
        "간격" | "gap" => {
            let v: Vec<i64> = w.iter().take(2).map(|x| match x.strip_suffix("시간") { Some(h) => h.parse::<f64>().ok().map(|f| (f * 60.0) as i64), None => x.parse::<i64>().ok() }).collect::<Option<Vec<_>>>().unwrap_or_default();
            if v.is_empty() || !v.iter().all(|x| (5..=1440).contains(x)) {
                return Some("예: <code>/지침 간격 60 180</code> (60~180분 사이 무작위) · <code>/지침 간격 120</code> (딱 2시간마다) · 5~1440분".into());
            }
            let (lo, hi) = (*v.iter().min()?, *v.iter().max()?);
            Some(rd(save(data, json!({"guidelines": {"rules": {"random_items": {"gap_min": lo, "gap_max": hi, "enabled": true}}}})),
                    format!("⏰ 무작위 지침 간격: <b>{}</b> (다음 지침부터)", gap_txt(lo, hi))))
        }
        "개수" | "갯수" | "count" | "첫진입" | "first" => {
            let n = w.first().map(|x| x.trim_end_matches('개').to_string()).unwrap_or_default();
            let ok = !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && n.parse::<i64>().map(|x| (1..=10).contains(&x)).unwrap_or(false);
            let first = ["첫진입", "first"].contains(&head);
            if !ok {
                return Some(if first { "예: <code>/지침 첫진입 2</code> (그날 첫 진입 때 1~10개)".into() } else { "예: <code>/지침 개수 2</code> (한 번에 1~10개)".into() });
            }
            let n: i64 = n.parse().ok()?;
            Some(if first {
                rd(save(data, json!({"guidelines": {"rules": {"first_entry": {"count": n, "enabled": true}}}})), format!("📌 그날 첫 진입 때 지침 <b>{n}개</b>"))
            } else {
                rd(save(data, json!({"guidelines": {"rules": {"random_items": {"count": n, "enabled": true}}}})), format!("⏰ 무작위 지침: 한 번에 <b>{n}개</b>"))
            })
        }
        "시간" | "시간대" | "time" => {
            let t: Vec<Option<String>> = rest.replace('~', " ").split_whitespace().take(2).map(hhmm).collect();
            if t.len() < 2 || t.iter().any(|x| x.is_none()) {
                return Some("예: <code>/지침 시간 08:00 23:00</code> (자정 넘겨도 됨: <code>/지침 시간 08:00 02:00</code>)".into());
            }
            let (a, b) = (t[0].clone()?, t[1].clone()?);
            Some(rd(save(data, json!({"guidelines": {"rules": {"random_items": {"start": a, "end": b}}}})), format!("⏰ 무작위 지침 시간대: <b>{a} ~ {b}</b>")))
        }
        _ => None,
    }
}

fn add(data: &Path, text: &str) -> String {
    let (it, _) = items(data);
    let mut new: Vec<String> = vec![];
    for x in text.split('\n').map(norm) {
        if !x.is_empty() && !it.contains(&x) && !new.contains(&x) {
            new.push(x);
        }
    }
    if new.is_empty() {
        return "예: <code>/지침 추가 손절가 없으면 진입하지 않는다</code> (여러 줄이면 줄마다 하나씩 · 이미 있는 문구는 건너뜀)".into();
    }
    let mut all = it.clone();
    all.extend(new.iter().cloned());
    match save(data, json!({"guidelines": {"items": all}})) {
        Ok(()) => format!("➕ {}개 추가 · 지금 {}개\n{}", new.len(), it.len() + new.len(), new.iter().map(|x| format!("□ {}", esc(x))).collect::<Vec<_>>().join("\n")),
        Err(e) => format!("⚠️ {}", esc(&e)),
    }
}

fn change(data: &Path, i: usize, t: &str) -> String {
    let (mut it, ws) = items(data);
    let t = norm(t);
    if i >= it.len() || t.is_empty() {
        return "예: <code>/지침 고치기 3 새 문구</code> (번호는 /지침 목록의 숫자)".into();
    }
    if let Some(j) = it.iter().position(|x| *x == t) {
        if j != i {
            return "같은 문구가 이미 있어요.".into();
        }
    }
    let old = it[i].clone();
    it[i] = t.clone();
    let mut patch = json!({"items": it});
    if let Some(w) = ws.get(&old).filter(|v| crate::pyfmt::truthy(Some(v))) {
        patch["item_weights"] = json!({ t.clone(): w });      // ★ 그대로
    }
    match save(data, json!({"guidelines": patch})) {
        Ok(()) => format!("✏️ {}번 고침\n<s>{}</s>\n→ {}", i + 1, esc(&old), esc(&t)),
        Err(e) => format!("⚠️ {}", esc(&e)),
    }
}

fn remove(data: &Path, idx: &[usize]) -> String {
    let (it, _) = items(data);
    let gone: Vec<String> = idx.iter().filter_map(|i| it.get(*i).cloned()).collect();
    let keep: Vec<String> = it.iter().enumerate().filter(|(j, _)| !idx.contains(j)).map(|(_, x)| x.clone()).collect();
    match save(data, json!({"guidelines": {"items": keep}})) {
        Ok(()) => format!("🗑 {}개 지움 · 남은 지침 {}개\n{}", gone.len(), it.len() - gone.len(), gone.iter().map(|x| format!("<s>{}</s>", esc(x))).collect::<Vec<_>>().join("\n")),
        Err(e) => format!("⚠️ {}", esc(&e)),
    }
}

/// /지침 <인자> 중 바꾸는 것 (edit) - 결과 글 · "" = 바꾸는 명령 아님
pub fn edit(data: &Path, arg: &str) -> String {
    let a = arg.trim();
    let (mut head, mut rest) = match a.split_once(' ') { Some((h, r)) => (h.to_string(), r.to_string()), None => (a.to_string(), String::new()) };
    if let Some((h, more)) = head.clone().split_once('\n') {
        head = h.to_string();
        rest = if rest.is_empty() { more.to_string() } else { format!("{more} {rest}") };
    }
    let rest = rest.trim().to_string();
    let head = head.as_str();
    if let Some(m) = rand_edit(data, head, &rest) {
        return m;
    }
    match head {
        "추가" | "더하기" | "add" => add(data, &rest),
        "고치기" | "수정" | "바꾸기" | "edit" => {
            let (n, t) = rest.split_once(' ').unwrap_or((rest.as_str(), ""));
            match num(n, items(data).0.len()) {
                Some(i) if !norm(t).is_empty() => change(data, i, t),
                _ => "예: <code>/지침 고치기 3 새 문구</code> (번호는 /지침 목록의 숫자)".into(),
            }
        }
        "지우기" | "삭제" | "del" | "delete" => {
            let n = items(data).0.len();
            let mut idx: Vec<usize> = rest.replace(',', " ").split_whitespace().filter_map(|w| num(w, n)).collect();
            idx.sort();
            idx.dedup();
            if idx.is_empty() {
                return "예: <code>/지침 지우기 3</code> · <code>/지침 지우기 3 5 7</code> (번호는 /지침 목록의 숫자)".into();
            }
            remove(data, &idx)
        }
        "규칙" | "rule" | "rules" if !rest.is_empty() => {
            let rules = crate::tgguide::RULES;
            let (n, t) = rest.split_once(' ').unwrap_or((rest.as_str(), ""));
            let Some(i) = num(n, rules.len()).filter(|_| !t.trim().is_empty()) else {
                return "예: <code>/지침 규칙 2 새 문구</code> · <code>/지침 규칙 2 비우기</code> (번호는 /지침 규칙 목록의 숫자)".into();
            };
            let (key, label, notext) = rules[i];
            if notext {
                return format!("'{}' 은 문구 없이 지침 목록에서 골라 보내요.", esc(label));
            }
            let t = if ["비우기", "지우기", "없음"].contains(&t.trim()) { String::new() } else { norm(t) };
            match save(data, json!({"guidelines": {"rules": {key: {"text": t}}}})) {
                Ok(()) => format!("✏️ {}. {} 문구 → {}", i + 1, esc(label), if t.is_empty() { "<i>(비움 - 기본 동작)</i>".to_string() } else { esc(&t) }),
                Err(e) => format!("⚠️ {}", esc(&e)),
            }
        }
        _ => String::new(),
    }
}

/// /지침 <인자> 전체 (telegram_guides.cmd) - 결과 글 + 이어서 보여 줄 화면을 한 메시지로
pub fn cmd(data: &Path, arg: &str) -> Option<(String, Value)> {
    let a = arg.trim();
    let first = a.split_whitespace().next().unwrap_or("");
    let msg = edit(data, a);
    let st = crate::settings::get(data).ok()?;
    if msg.is_empty() {
        if !a.chars().all(|c| c.is_ascii_digit()) {
            return Some(("예: <code>/지침</code> · <code>/지침 추가 문구</code> · <code>/지침 고치기 3 새 문구</code> · <code>/지침 지우기 3</code> · <code>/지침 규칙</code>".into(), json!({"inline_keyboard": []})));
        }
        return crate::tgguide::list_view(&st, 0);
    }
    let (t, kb) = if ["간격", "gap", "개수", "갯수", "count", "첫진입", "first", "시간", "시간대", "time"].contains(&first) {
        crate::tgguide::rand_view(&st)?
    } else if a.starts_with("규칙") || a.starts_with("rule") {
        crate::tgguide::rules_view(&st)?
    } else {
        crate::tgguide::list_view(&st, 0)?
    };
    Some((crate::rp::cut(&format!("{msg}\n\n{t}")), kb))
}

async fn send(c: &Ctx<'_>, cid: &str, text: &str, kb: Option<Value>) -> Option<i64> {
    crate::tg::send(c.tg, c.base, c.token, cid, text, kb).await
}

async fn edit_or_send(c: &Ctx<'_>, cid: &str, mid: &Value, text: &str, kb: Value) {
    let r: Option<Value> = match c.tg.post(format!("{}/bot{}/editMessageText", c.base, c.token))
        .json(&json!({"chat_id": cid, "message_id": mid, "text": text, "parse_mode": "HTML", "reply_markup": kb, "disable_web_page_preview": true})).send().await {
        Ok(r) => r.json().await.ok(),
        Err(_) => None,
    };
    let ok = r.as_ref().and_then(|v| v.get("ok")).and_then(|x| x.as_bool()).unwrap_or(false);
    let nm = r.as_ref().map(|v| v.get("description").map(|d| d.to_string()).unwrap_or_default().contains("not modified")).unwrap_or(false);
    if !ok && !nm {
        send(c, cid, text, Some(kb)).await;
    }
}

async fn show(c: &Ctx<'_>, cid: &str, mid: &Value, view: Option<(String, Value)>) {
    if let Some((t, kb)) = view {
        edit_or_send(c, cid, mid, &t, kb).await;
    }
}

fn st(data: &Path) -> Value {
    crate::settings::get(data).unwrap_or(Value::Null)
}

/// 바꾸는 버튼 (gd:t · gd:k · gd:a:* · gd:n · gd:e · gd:x · gd:xy) - 처리했으면 Some(버튼 답)
pub async fn button(c: &Ctx<'_>, cid: &str, d: &str, mid: &Value) -> Option<String> {
    let p: Vec<&str> = d.split(':').collect();
    let data = c.data;
    let pi = |k: usize| p.get(k).and_then(|x| x.parse::<i64>().ok());
    match p.get(1).copied()? {
        "t" if p.len() >= 4 => {
            let (i, page) = (pi(2)? as usize, pi(3)?);
            let (it, ws) = items(data);
            let ans = match it.get(i) {
                None => "목록이 바뀌었습니다. 다시 불러왔습니다".to_string(),
                Some(t) => {
                    let w = weight(&ws, t);
                    let nw = if w >= 5 { 1 } else { w + 1 };
                    match save(data, json!({"guidelines": {"item_weights": {t.clone(): nw}}})) { Ok(()) => format!("{} 저장", stars(nw)), Err(e) => e.chars().take(150).collect() }
                }
            };
            show(c, cid, mid, crate::tgguide::list_view(&st(data), page)).await;
            Some(ans)
        }
        "k" if p.len() >= 3 => {
            let g = gcfg(data);
            let key = p[2];
            let ans = if key == "_all" {
                let on = !g.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
                match save(data, json!({"guidelines": {"enabled": on}})) { Ok(()) => format!("지침 전체 {}", if on { "켜짐" } else { "꺼짐" }), Err(e) => e }
            } else if crate::tgguide::RULES.iter().any(|r| r.0 == key) {
                let on = !crate::pyfmt::truthy(g.get("rules").and_then(|r| r.get(key)).and_then(|r| r.get("enabled")));
                match save(data, json!({"guidelines": {"rules": {key: {"enabled": on}}}})) { Ok(()) => (if on { "켜짐" } else { "꺼짐" }).to_string(), Err(e) => e }
            } else {
                String::new()
            };
            show(c, cid, mid, crate::tgguide::rules_view(&st(data))).await;
            Some(ans.chars().take(190).collect())
        }
        "a" if p.len() >= 3 => {
            let r = gcfg(data).get("rules").and_then(|x| x.get("random_items")).cloned().unwrap_or(json!({}));
            let res = match p[2] {
                "on" => {
                    let on = !crate::pyfmt::truthy(r.get("enabled"));
                    save(data, json!({"guidelines": {"rules": {"random_items": {"enabled": on}}}})).map(|_| (if on { "켜짐" } else { "꺼짐" }).to_string())
                }
                "g" if p.len() >= 5 => {
                    let (lo, hi) = (pi(3)?, pi(4)?);
                    save(data, json!({"guidelines": {"rules": {"random_items": {"gap_min": lo, "gap_max": hi, "enabled": true}}}})).map(|_| gap_txt(lo, hi))
                }
                "n" if p.len() >= 4 => {
                    let n = pi(3)?;
                    save(data, json!({"guidelines": {"rules": {"random_items": {"count": n, "enabled": true}}}})).map(|_| format!("한 번에 {n}개"))
                }
                _ => return None,
            };
            show(c, cid, mid, crate::tgguide::rand_view(&st(data))).await;
            Some(res.unwrap_or_else(|e| e).chars().take(190).collect())
        }
        "n" => {
            let r = send(c, cid, "➕ <b>지침 추가</b>\n넣을 문구를 이 메시지에 답장으로 보내세요. 여러 줄이면 줄마다 하나씩 들어갑니다. (그만두려면 /cancel)",
                         Some(json!({"force_reply": true, "input_field_placeholder": "새 지침"}))).await;
            if r.is_some() {
                crate::tgp::set_pub(c.http, c.py, cid, json!({"type": "gdl", "op": "add", "msg": mid, "page": 0, "at": now_s()})).await;
            }
            Some("문구를 보내세요".into())
        }
        "e" if p.len() >= 4 => {
            let (i, page) = (pi(2)? as usize, pi(3)?);
            let (it, _) = items(data);
            let Some(t) = it.get(i) else {
                show(c, cid, mid, crate::tgguide::list_mode(&st(data), page, "e")).await;
                return Some("목록이 바뀌었습니다. 다시 불러왔습니다".into());
            };
            let r = send(c, cid, &format!("✏️ <b>{}번 지침 고치기</b>\n지금 문구:\n<blockquote>{}</blockquote>\n바꿀 문구를 이 메시지에 답장으로 보내세요. ★ 는 그대로입니다. (그만두려면 /cancel)", i + 1, esc(t)),
                         Some(json!({"force_reply": true, "input_field_placeholder": "바꿀 문구"}))).await;
            if r.is_some() {
                crate::tgp::set_pub(c.http, c.py, cid, json!({"type": "gdl", "op": "edit", "i": i, "h": tag(t), "msg": mid, "page": page, "at": now_s()})).await;
            }
            Some("문구를 보내세요".into())
        }
        "x" if p.len() >= 4 => {
            let (i, page) = (pi(2)? as usize, pi(3)?);
            let (it, _) = items(data);
            let Some(t) = it.get(i) else {
                show(c, cid, mid, crate::tgguide::list_mode(&st(data), page, "d")).await;
                return Some("목록이 바뀌었습니다. 다시 불러왔습니다".into());
            };
            edit_or_send(c, cid, mid, &format!("🗑 <b>{}번 지침을 지울까요?</b>\n<blockquote>{}</blockquote>", i + 1, esc(t)),
                         json!({"inline_keyboard": [[{"text": "🗑 지우기", "callback_data": format!("gd:xy:{i}:{page}:{}", tag(t))},
                                                     {"text": "그대로 두기", "callback_data": format!("gd:m:d:{page}")}]]})).await;
            Some(String::new())
        }
        "xy" if p.len() >= 5 => {
            let (i, page) = (pi(2)? as usize, pi(3)?);
            let (it, _) = items(data);
            let ans = match it.get(i) {
                Some(t) if tag(t) == p[4] => {
                    let r = remove(data, &[i]);
                    if r.starts_with('⚠') { r.chars().take(150).collect() } else { "지웠습니다".to_string() }
                }
                _ => "목록이 바뀌어서 지우지 않았습니다. 다시 골라 주세요".into(),
            };
            let s = st(data);
            show(c, cid, mid, if items(data).0.is_empty() { crate::tgguide::list_view(&s, 0) } else { crate::tgguide::list_mode(&s, page, "d") }).await;
            Some(ans)
        }
        _ => None,
    }
}

/// 답장으로 받은 문구 (기다림 type "gdl") - 처리했으면 true
pub async fn text(c: &Ctx<'_>, cid: &str, p: &Value, raw: &str) -> bool {
    let data = c.data;
    let op = p.get("op").and_then(|x| x.as_str()).unwrap_or("");
    let mid = p.get("msg").cloned().unwrap_or(Value::Null);
    let page = p.get("page").and_then(|x| x.as_i64()).unwrap_or(0);
    let msg = match op {
        "add" => {
            let r = add(data, raw);
            if r.starts_with("예:") {
                send(c, cid, "넣을 문구가 없어요. 이미 있는 문구는 건너뜁니다. 다시 보내 주세요. (그만두려면 /cancel)", None).await;
                return true;
            }
            r
        }
        "edit" => {
            if norm(raw).is_empty() || raw.trim().contains('\n') {
                send(c, cid, "한 줄로 보내 주세요. (그만두려면 /cancel)", None).await;
                return true;
            }
            let i = p.get("i").and_then(|x| x.as_u64()).unwrap_or(u64::MAX) as usize;
            let (it, _) = items(data);
            match it.get(i) {
                Some(t) if Some(tag(t).as_str()) == p.get("h").and_then(|x| x.as_str()) => {
                    let r = change(data, i, raw);
                    if r.starts_with("같은 문구") {
                        send(c, cid, "같은 문구가 이미 있어요. 다른 문구로 보내 주세요. (그만두려면 /cancel)", None).await;
                        return true;
                    }
                    r
                }
                _ => "목록이 바뀌어서 고치지 않았습니다. 지침 목록에서 다시 골라 주세요.".into(),
            }
        }
        _ => return false,
    };
    crate::tgp::pop_pub(c.http, c.py, cid).await;
    send(c, cid, &msg, None).await;
    if !mid.is_null() {
        let s = st(data);
        show(c, cid, &mid, if op == "edit" { crate::tgguide::list_mode(&s, page, "e") } else { crate::tgguide::list_view(&s, page) }).await;
    }
    true
}
