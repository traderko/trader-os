//! 📌 텔레그램 /지침 (목록 · 규칙 · 무작위 설정 보기) · /무작위 · 버튼 gd:p · gd:g · gd:a · gd:r (services/telegram_guides.py 와 같은 글)
//!   바꾸는 것(★ 올리기 · 규칙 켜고 끄기 · 간격 · 개수 · 추가 · 고치기 · 지우기)은 Python
//!   /무작위 · 🎲 는 Rust 가 지침 주기 확인을 맡고 있을 때만 (무작위 지침과 같은 순서를 Rust 가 들고 있음)

use serde_json::{json, Value};
use std::path::Path;

const PER: usize = 10;
const WD: [&str; 7] = ["월", "화", "수", "목", "금", "토", "일"];
pub const RULES: [(&str, &str, bool); 13] = [
    ("revenge", "손절 직후 재진입", false), ("overtrade", "과매매", false), ("same_price", "뇌동매매 (비슷한 가격 반복 진입)", false),
    ("size_jump", "비중 급증", false), ("loss_aversion", "손실회피 체크", false), ("asia_counter", "아시아장 역매매", false),
    ("no_sl", "손절 미설정", false), ("event_hold", "지표·장 시작 전 포지션 보유", false), ("margin_use", "증거금 경고", false),
    ("float_loss", "평가손실 경고", false), ("loss_warn", "일일 손실 경고", false), ("random_items", "무작위 지침", true), ("first_entry", "그날 첫 진입", false),
];

fn esc(s: &str) -> String {
    crate::et::esc(s)
}

fn gcfg(st: &Value) -> Value {
    st.get("guidelines").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}))
}

/// (지침 문구들, 중요도) - 문구가 글자가 아니면 None
fn items(st: &Value) -> Option<(Vec<String>, Value)> {
    let g = gcfg(st);
    let mut out = vec![];
    if let Some(v) = g.get("items").filter(|v| crate::pyfmt::truthy(Some(v))) {
        for x in v.as_array()? {
            let s = x.as_str()?;
            if !s.trim().is_empty() {
                out.push(s.to_string());
            }
        }
    }
    Some((out, g.get("item_weights").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}))))
}

fn weight(ws: &Value, t: &str) -> Option<i64> {
    match ws.get(t) {
        None => Some(1),
        Some(v) => Some(crate::pyfmt::int(v)?.ok()?.clamp(1, 5)),
    }
}

fn stars(w: i64) -> String {
    "★".repeat(w as usize) + &"☆".repeat((5 - w).max(0) as usize)
}

fn int_of(r: &Value, k: &str, d: i64) -> Option<i64> {
    match r.get(k) { None => Some(d), Some(v) => crate::pyfmt::int(v)?.ok() }
}

fn rand_cfg(st: &Value) -> (Value, Value) {
    let rs = gcfg(st).get("rules").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    let f = |k: &str| rs.get(k).filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    (f("random_items"), f("first_entry"))
}

fn mins(m: i64) -> String {
    if m >= 60 { format!("{}시간{}", m.div_euclid(60), if m.rem_euclid(60) != 0 { format!(" {}분", m.rem_euclid(60)) } else { String::new() }) } else { format!("{m}분") }
}

fn gap_txt(r: &Value) -> Option<String> {
    let (lo, hi) = (int_of(r, "gap_min", 60)?, int_of(r, "gap_max", 180)?);
    Some(if lo >= hi { format!("{}마다", mins(lo)) } else { format!("{} ~ {} 사이 무작위", mins(lo), mins(hi)) })
}

fn sval(r: &Value, k: &str, d: &str) -> String {
    r.get(k).map(crate::settings::py_str).unwrap_or_else(|| d.to_string())
}

fn rand_line(st: &Value) -> Option<String> {
    let (r, _) = rand_cfg(st);
    if !crate::pyfmt::truthy(r.get("enabled")) {
        return Some("⏰ 무작위 지침: <b>꺼짐</b>".into());
    }
    Some(format!("⏰ 무작위 지침: <b>{}</b> · 한 번에 <b>{}개</b> · {}~{}", gap_txt(&r)?, int_of(&r, "count", 1)?, sval(&r, "start", "08:00"), sval(&r, "end", "23:00")))
}

pub fn list_view(st: &Value, page: i64) -> Option<(String, Value)> {
    list_mode(st, page, "t")
}

/// mode: t = ★ 바꾸기 · e = 고칠 문구 고르기 · d = 지울 문구 고르기
pub fn list_mode(st: &Value, page: i64, mode: &str) -> Option<(String, Value)> {
    let (it, ws) = items(st)?;
    if it.is_empty() {
        return Some(("📌 <b>지침</b>\n지침 목록이 비어 있습니다. 관리 화면 '지침' 탭에서 넣어 주세요.".into(), json!({"inline_keyboard": []})));
    }
    let mut total = 0;
    for t in &it {
        total += weight(&ws, t)?;
    }
    let pages = ((it.len() - 1) / PER + 1) as i64;
    let page = page.min(pages - 1).max(0);
    let pg = if pages > 1 { format!(" ({}/{pages})", page + 1) } else { String::new() };
    let mut lines = match mode {
        "e" => vec![format!("✏️ <b>지침 고치기</b> · {}개{pg}", it.len()), "고칠 문구를 누르세요. 새 문구를 답장으로 받습니다 (★ 는 그대로).".into(), String::new()],
        "d" => vec![format!("🗑 <b>지침 지우기</b> · {}개{pg}", it.len()), "지울 문구를 누르세요. 한 번 더 확인한 뒤 지웁니다.".into(), String::new()],
        _ => vec![format!("📌 <b>지침 중요도</b> · {}개{pg}", it.len()),
                  "문구를 누를 때마다 ★ 가 하나씩 올라갑니다 (★5 다음은 ★1). ★ 가 많을수록 자주 나옵니다.".into(), String::new()],
    };
    let mut kb: Vec<Value> = vec![];
    let p = page as usize;
    for i in p * PER..it.len().min((p + 1) * PER) {
        let t = &it[i];
        let w = weight(&ws, t)?;
        let pct = crate::settings::py_round(w as f64 / total as f64 * 100.0, 0) as i64;
        lines.push(format!("<b>{}.</b> {} {pct}% · {}", i + 1, stars(w), esc(t)));
        let ch: Vec<char> = t.chars().collect();
        let short: String = if ch.len() <= 22 { t.clone() } else { ch[..21].iter().collect::<String>() + "…" };
        kb.push(match mode {
            "e" => json!([{"text": format!("✏️ {}. {short}", i + 1), "callback_data": format!("gd:e:{i}:{page}")}]),
            "d" => json!([{"text": format!("🗑 {}. {short}", i + 1), "callback_data": format!("gd:x:{i}:{page}")}]),
            _ => json!([{"text": format!("{} {short}", stars(w)), "callback_data": format!("gd:t:{i}:{page}")}]),
        });
    }
    let navcb = |p: i64| if mode == "t" { format!("gd:p:{p}") } else { format!("gd:m:{mode}:{p}") };
    if mode == "t" {
        lines.push(String::new());
        lines.push(rand_line(st)?);
        lines.push("<i>✏️ /지침 추가 문구 · /지침 고치기 3 새 문구 · /지침 지우기 3 · /지침 규칙 · /지침 간격 60 180 · /지침 개수 2</i>".into());
        kb.insert(0, json!([{"text": "➕ 추가", "callback_data": "gd:n"}, {"text": "✏️ 수정", "callback_data": format!("gd:m:e:{page}")}, {"text": "🗑 삭제", "callback_data": format!("gd:m:d:{page}")}]));
        kb.insert(0, json!([{"text": "🎲 하나 보기", "callback_data": "gd:r"}, {"text": "⏰ 간격 · 개수", "callback_data": "gd:a"}, {"text": "⚙️ 상황 규칙", "callback_data": "gd:g"}]));
    } else {
        kb.insert(0, json!([{"text": "↩ 중요도 화면으로", "callback_data": format!("gd:p:{page}")}]));
    }
    let mut nav = vec![];
    if page > 0 {
        nav.push(json!({"text": "◀", "callback_data": navcb(page - 1)}));
    }
    if page < pages - 1 {
        nav.push(json!({"text": "▶", "callback_data": navcb(page + 1)}));
    }
    if !nav.is_empty() {
        kb.push(Value::Array(nav));
    }
    Some((crate::rp::cut(&lines.join("\n")), json!({"inline_keyboard": kb})))
}

pub fn rules_view(st: &Value) -> Option<(String, Value)> {
    let g = gcfg(st);
    let on_all = g.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
    let rs = g.get("rules").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    let mut lines = vec![format!("⚙️ <b>상황 지침 규칙</b> · 전체 {}", if on_all { "켜짐" } else { "<b>꺼짐</b>" }),
                         "그 상황이 생긴 순간 보내는 지침이에요. 버튼으로 켜고 끕니다.".into(), String::new()];
    let mut kb = vec![json!([{"text": if on_all { "🟢 전체 켜짐 (누르면 끄기)" } else { "⚪ 전체 꺼짐 (누르면 켜기)" }, "callback_data": "gd:k:_all"}])];
    for (i, (key, label, notext)) in RULES.iter().enumerate() {
        let r = rs.get(*key).filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
        let on = crate::pyfmt::truthy(r.get("enabled"));
        let txt = match r.get("text") { Some(Value::String(s)) => s.trim().to_string(), Some(v) if crate::pyfmt::truthy(Some(v)) => return None, _ => String::new() };
        lines.push(format!("<b>{}.</b> {} <b>{}</b>", i + 1, if on { "🟢" } else { "⚪" }, esc(label)));
        if !notext {
            lines.push(format!("   └ {}", if txt.is_empty() { "<i>(문구 없음 - 기본 동작)</i>".to_string() } else { esc(&txt) }));
        }
        kb.push(json!([{"text": format!("{} {}. {label}", if on { "🟢" } else { "⚪" }, i + 1), "callback_data": format!("gd:k:{key}")}]));
    }
    lines.push(String::new());
    lines.push("<i>문구 바꾸기: /지침 규칙 2 새 문구 · /지침 규칙 2 비우기\n분 · 횟수 같은 기준값은 관리 화면 '지침' 탭</i>".into());
    kb.push(json!([{"text": "📋 지침 목록 · 중요도", "callback_data": "gd:p:0"}]));
    Some((crate::rp::cut(&lines.join("\n")), json!({"inline_keyboard": kb})))
}

pub fn rand_view(st: &Value) -> Option<(String, Value)> {
    let (r, fe) = rand_cfg(st);
    let on = crate::pyfmt::truthy(r.get("enabled"));
    let wd: Vec<i64> = match r.get("weekdays") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => { let mut w = vec![]; for x in v.as_array()? { let i = x.as_i64()?; if !(0..7).contains(&i) { return None } w.push(i) } w }
        _ => vec![],
    };
    let (lo, hi, n) = (int_of(&r, "gap_min", 60)?, int_of(&r, "gap_max", 180)?, int_of(&r, "count", 1)?);
    let days = if wd.is_empty() || wd.len() == 7 { "매일".to_string() } else { let mut s = wd.clone(); s.sort(); s.iter().map(|i| WD[*i as usize]).collect::<String>() };
    let lines = vec![
        "⏰ <b>무작위 지침</b> - 지침 목록에서 무작위 시각마다 (★ 많을수록 자주)".to_string(), String::new(),
        format!("• 상태: <b>{}</b>", if on { "켜짐" } else { "꺼짐" }),
        format!("• 간격: <b>{}</b>", gap_txt(&r)?),
        format!("• 한 번에: <b>{n}개</b>"),
        format!("• 시간대: <b>{} ~ {}</b> · {days}", sval(&r, "start", "08:00"), sval(&r, "end", "23:00")),
        format!("• 그날 첫 진입 때: <b>{}개</b>{}", int_of(&fe, "count", 1)?, if crate::pyfmt::truthy(fe.get("enabled")) { "" } else { " (꺼짐)" }), String::new(),
        "<i>직접: /지침 간격 60 180 · /지침 간격 120 (딱 2시간마다) · /지침 개수 2 · /지침 시간 08:00 23:00 · /지침 첫진입 2</i>".into(),
    ];
    let mark = |c: bool, t: &str| format!("{}{t}", if c { "✅ " } else { "" });
    let g = |a: (i64, i64), t: &str| json!({"text": mark((lo, hi) == a, t), "callback_data": format!("gd:a:g:{}:{}", a.0, a.1)});
    let nrow: Vec<Value> = [1, 2, 3, 5].iter().map(|k| json!({"text": mark(n == *k, &format!("{k}개씩")), "callback_data": format!("gd:a:n:{k}")})).collect();
    let kb = json!([
        [{"text": if on { "🟢 켜짐 (누르면 끄기)" } else { "⚪ 꺼짐 (누르면 켜기)" }, "callback_data": "gd:a:on"}],
        [g((30, 60), "30분~1시간"), g((60, 120), "1~2시간"), g((60, 180), "1~3시간")],
        [g((60, 60), "딱 1시간"), g((120, 120), "딱 2시간"), g((180, 180), "딱 3시간")],
        nrow,
        [{"text": "📋 지침 목록", "callback_data": "gd:p:0"}, {"text": "🎲 하나 보기", "callback_data": "gd:r"}]
    ]);
    Some((lines.join("\n"), json!({"inline_keyboard": kb})))
}

/// /무작위 · 🎲 - Rust 가 지침을 맡고 있을 때만
pub fn random_view(st: &Value) -> Option<(String, Value)> {
    if !(crate::gd::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && crate::notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst)) {
        return None;
    }
    items(st)?;
    let pick = crate::gd::pick_items(st, 1);
    if pick.is_empty() {
        return Some(("📌 지침 목록이 비어 있습니다. 관리 화면 '지침' 탭에서 넣어 주세요.".into(), json!({"inline_keyboard": []})));
    }
    Some((format!("📌 <b>지침</b>\n\n□ {}", esc(&pick[0])), json!({"inline_keyboard": [[{"text": "🎲 하나 더", "callback_data": "gd:r"}, {"text": "📋 목록 · 중요도", "callback_data": "gd:p:0"}]]})))
}

/// /지침 [무작위 · 규칙] - 그 밖의 인자는 Python
pub fn cmd(data: &Path, arg: &str) -> Option<(String, Value)> {
    let st = crate::settings::get(data).ok()?;
    let a = arg.trim_matches(crate::tgset::py_space);
    match a {
        "" => list_view(&st, 0),
        "무작위" | "간격" | "개수" | "random" => rand_view(&st),
        "규칙" | "rule" | "rules" => rules_view(&st),
        _ => crate::tgguidew::cmd(data, a),
    }
}

/// 보기만 하는 버튼 (gd:p:N · gd:g · gd:a · gd:r) → (답, 글, 버튼)
pub fn button(data: &Path, d: &str) -> Option<(String, Value)> {
    let st = crate::settings::get(data).ok()?;
    let p: Vec<&str> = d.split(':').collect();
    match p.as_slice() {
        ["gd", "p", n] => list_view(&st, n.trim().parse::<i64>().ok()?),
        ["gd", "m", m, n] if ["e", "d", "t"].contains(m) => list_mode(&st, n.trim().parse::<i64>().ok()?, m),
        ["gd", "g"] | ["gd", "g", ..] => rules_view(&st),
        ["gd", "a"] => rand_view(&st),
        ["gd", "r"] | ["gd", "r", ..] => random_view(&st),
        _ => None,
    }
}

// ── /문구 (services/telegram_phrases.py _menu · _type_view) - 보기만 · 바꾸는 버튼은 Python ──
pub(crate) fn ph_types(st: &Value) -> Option<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = vec![("checkin".into(), "정기 재확인".into()), ("consec_loss".into(), "연속 손절".into()), ("session".into(), "집중 구간 공통".into())];
    if let Some(a) = st["lock"].get("sessions").filter(|v| crate::pyfmt::truthy(Some(v))) {
        for s in a.as_array()? {
            let id = crate::settings::py_str(s.get("id")?);
            let name = match s.get("name") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => id.clone() };
            out.push((format!("session:{id}"), format!("{name} 전용")));
        }
    }
    out.push(("session:event".into(), "지표 발표일 전용".into()));
    Some(out)
}

pub(crate) fn cut64(s: &str) -> String {
    s.chars().take(64).collect()
}

fn ph_db(data: &Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    Some(c)
}

pub fn ph_menu(data: &Path) -> Option<(String, Value)> {
    let st = crate::settings::get(data).ok()?;
    let c = ph_db(data)?;
    let mut q = c.prepare("SELECT phrase_type, count(*) FROM trade_lock_phrases WHERE is_active = 1 GROUP BY phrase_type").ok()?;
    let cnt: std::collections::HashMap<String, i64> = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
    let kb: Vec<Value> = ph_types(&st)?.into_iter().map(|(t, name)| json!([{"text": format!("{name} · {}개", cnt.get(&t).copied().unwrap_or(0)), "callback_data": cut64(&format!("ph:t:{t}"))}])).collect();
    Some(("📝 <b>잠금 풀기 확인 문구</b>\n볼 종류를 고르세요.".into(), json!({"inline_keyboard": kb})))
}

pub fn ph_type_view(data: &Path, ptype: &str) -> Option<(String, Value)> {
    let st = crate::settings::get(data).ok()?;
    let types = ph_types(&st)?;
    let label = types.iter().find(|x| x.0 == ptype).map(|x| x.1.clone()).unwrap_or_else(|| ptype.to_string());
    let c = ph_db(data)?;
    let mut q = c.prepare("SELECT id, phrase, weight FROM trade_lock_phrases WHERE is_active = 1 AND phrase_type = ? ORDER BY id").ok()?;
    let rows: Vec<(i64, String, Option<i64>)> = q.query_map([ptype], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
    let mut lines = vec![format!("📝 <b>{}</b> 문구 {}개", esc(&label), rows.len())];
    if ptype == "consec_loss" && rows.is_empty() {
        lines.push("<i>없으면 정기 재확인 문구로 풉니다.</i>".into());
    }
    if ptype.starts_with("session:") && rows.is_empty() {
        lines.push("<i>없으면 집중 구간 공통 문구로 풉니다.</i>".into());
    }
    let wt = |w: Option<i64>| match w { Some(x) if x != 0 => x.clamp(1, 5), _ => 1 };
    let total: i64 = rows.iter().map(|r| wt(r.2)).sum::<i64>().max(1);
    if !rows.is_empty() {
        lines.push("<i>★ = 중요도 - 높을수록 잠금 풀 때 자주 나옴. [★n] 을 누를 때마다 하나씩 올라감 (★5 다음 ★1)</i>".into());
    }
    let mut kb: Vec<Value> = vec![];
    for (i, (id, ph, w)) in rows.iter().enumerate() {
        let i = i + 1;
        let w = wt(*w);
        let pct = crate::settings::py_round(w as f64 / total as f64 * 100.0, 0) as i64;
        lines.push(format!("\n<b>{i}.</b> {} {pct}% · {}", stars(w), esc(ph)));
        kb.push(json!([{"text": format!("★{w} {i}"), "callback_data": format!("ph:w:{id}")}, {"text": format!("✏️ {i} 수정"), "callback_data": format!("ph:e:{id}")},
                       {"text": format!("🗑 {i} 삭제"), "callback_data": format!("ph:d:{id}")}]));
    }
    kb.push(json!([{"text": "➕ 추가", "callback_data": cut64(&format!("ph:a:{ptype}"))}, {"text": "⬅ 종류", "callback_data": "ph:l"}]));
    Some((crate::rp::cut_n(&lines.join("\n"), 3900), json!({"inline_keyboard": kb})))
}

/// ph:l · ph:t:<종류> 버튼
pub fn ph_button(data: &Path, d: &str) -> Option<(String, Value)> {
    let parts: Vec<&str> = d.splitn(3, ':').collect();
    match (parts.get(1).copied(), parts.get(2).copied()) {
        (Some("l"), _) => ph_menu(data),
        (Some("t"), a) => ph_type_view(data, a.unwrap_or("")),
        _ => None,
    }
}
