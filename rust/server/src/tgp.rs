//! 💬 텔레그램 '입력 기다리는 중' (services/telegram_live.py self.pending) - Python 과 같은 목록을 나눠 가짐
//!   Python 이 넣고 빼면 /rs/tg/pending 으로 알려 줌 · Rust 가 넣으면 Python 에게도 넣음 ("rs": true 표시)
//!   글이 오면: Rust 가 넣은 것이고 Rust 가 아는 종류면 Rust 가 · 아니면 Python 이 (Rust 가 꺼져도 Python 이 같은 모양으로 이어 받음)
//!   🔓 /unlock · [🔓 잠금 풀기] 버튼 → 문구 보여 주고 직접 입력한 문구로 풀기 (start_unlock · try_unlock 그대로)

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

const UNLOCK_TTL: f64 = 300.0;
const TYPE_SEC_PER_CHAR: f64 = 0.15;

static PENDING: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Python 이 넣고 뺀 것 (entry = null 이면 뺌)
pub fn mirror(cid: &str, entry: &Value) {
    let mut g = PENDING.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if entry.is_null() {
        m.remove(cid);
    } else {
        m.insert(cid.to_string(), entry.clone());
    }
}

pub fn get(cid: &str) -> Option<Value> {
    PENDING.lock().unwrap().as_ref().and_then(|m| m.get(cid).cloned())
}

pub fn dump() -> Value {
    PENDING.lock().unwrap().as_ref().map(|m| json!(m)).unwrap_or(json!({}))
}

async fn tell_py(http: &reqwest::Client, py: &str, cid: &str, entry: &Value) {
    if !crate::nopy() { let _ = http.post(format!("{py}/internal/tg-pending")).json(&json!({"cid": cid, "entry": entry}))
        .timeout(std::time::Duration::from_secs(5)).send().await; }
}

async fn set(http: &reqwest::Client, py: &str, cid: &str, mut entry: Value) {
    entry["rs"] = json!(true);
    mirror(cid, &entry);
    tell_py(http, py, cid, &entry).await;
}

async fn pop(http: &reqwest::Client, py: &str, cid: &str) {
    mirror(cid, &Value::Null);
    tell_py(http, py, cid, &Value::Null).await;
}

pub(crate) async fn set_pub(http: &reqwest::Client, py: &str, cid: &str, entry: Value) {
    set(http, py, cid, entry).await
}

pub(crate) async fn pop_pub(http: &reqwest::Client, py: &str, cid: &str) {
    pop(http, py, cid).await
}

/// 이 대화의 기다림을 Rust 가 맡나 (Rust 가 넣었고 Rust 가 아는 종류 - 잠금 풀기 · SL/TP)
fn mine(data: &Path, cid: &str) -> Option<Value> {
    let p = get(cid)?;
    if !crate::pyfmt::truthy(p.get("rs")) {
        return None;
    }
    match p.get("type").and_then(|v| v.as_str()).unwrap_or("") {
        "" => Some(p),
        "pos" if crate::tpos::enabled(data) => Some(p),
        "grid" if crate::tgrid::enabled(data) => Some(p),
        "tag" if crate::tgtag::enabled(data) => Some(p),
        "phr" if crate::tgphr::on(data) => Some(p),
        "gdl" => Some(p),
        _ => None,
    }
}

pub struct Tg<'a> {
    pub data: &'a Path,
    pub http: &'a reqwest::Client,
    pub py: &'a str,
    pub tg: &'a reqwest::Client,
    pub base: &'a str,
    pub token: &'a str,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// _hm
fn hm(sec: f64) -> String {
    let sec = (sec.max(0.0)) as i64;
    let (h, m) = ((sec / 60) / 60, (sec / 60) % 60);
    if h != 0 { format!("{h}시간 {m}분") } else { format!("{m}분") }
}

fn num_of(v: Option<&Value>) -> f64 {
    match v { Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0), Some(Value::Bool(b)) => *b as i64 as f64, _ => 0.0 }
}

/// _lock_line
pub(crate) fn lock_line(s: &Value) -> String {
    let reason = s.get("reason").map(crate::settings::py_str).filter(|x| !x.is_empty() && x != "None").unwrap_or_default();
    let why = if reason.starts_with("session_window") {
        let names: Vec<String> = s.get("session").and_then(|x| x.get("names")).and_then(|x| x.as_array()).map(|a| a.iter().map(crate::settings::py_str).collect()).unwrap_or_default();
        format!("{}집중 구간", if names.is_empty() { String::new() } else { format!("{} ", names.join("·")) })
    } else {
        [("restricted_window", "정기 재확인"), ("consec_loss", "연속 손절"), ("manual", "수동 잠금")].iter().find(|(k, _)| reason.starts_with(k)).map(|x| x.1.to_string()).unwrap_or(reason.clone())
    };
    let d = s.get("daily_loss").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    let daily = if crate::pyfmt::truthy(d.get("enabled")) { format!(" · 오늘 {:+.1}%", -num_of(d.get("pct"))) } else { String::new() };
    let locked = crate::pyfmt::truthy(s.get("locked"));
    let rem = num_of(s.get("remaining_sec"));
    if reason == "off" && !locked {
        return format!("자동 잠금 꺼짐 (관리 화면 · 잠금 규칙){daily}");
    }
    if reason == "weekend" && !locked {
        return format!("주말 · 잠금 쉼 ({} 뒤 다시){daily}", hm(rem));
    }
    if locked {
        if reason == "manual" {
            let mk = s.get("manual_kind").and_then(|v| v.as_str()).unwrap_or("");
            if mk == "margin" {
                return format!("<b>증거금 잠금</b> · 사용률이 내려가면 풀림 (추가 진입은 바로 청산){daily}");
            }
            let what = match mk { "loss_limit" => "손실 한도 잠금", "whipsaw" => "양방향 손절 잠금", _ => "수동 잠금" };
            return format!("<b>{what}</b> · {} 뒤 해제{daily}", hm(rem));
        }
        return format!("<b>잠김</b> · {}{daily}", esc(&why));
    }
    format!("거래 가능 · {} 뒤 재확인{daily}", hm(rem))
}

fn lock_cfg() -> Option<(Value, Vec<String>)> {
    crate::lockx::fresh_cfg()
}

/// 계좌들 잠금 상태 (lock_enabled 인 것) - (id, 번호, 이름, 상태)
pub(crate) fn states(data: &Path, only: Option<i64>) -> Option<Vec<(i64, String, Option<String>, Value)>> {
    let (cfg, hl) = lock_cfg()?;
    let c = rusqlite::Connection::open(data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
    let rows: Vec<(i64, String, Option<String>)> = match only {
        Some(id) => {
            let r = c.query_row("SELECT id, account_number, label FROM accounts WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
            match r { Ok(x) => vec![x], Err(rusqlite::Error::QueryReturnedNoRows) => vec![], Err(_) => return None }
        }
        None => {
            let mut q = c.prepare("SELECT id, account_number, label FROM accounts WHERE lock_enabled IS 1 ORDER BY id").ok()?;
            let v = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?.filter_map(|x| x.ok()).collect();
            v
        }
    };
    let now = (now_s() * 1e6) as i64;
    let mut out = vec![];
    for (id, num, label) in rows {
        crate::lk::ensure_row(&c, id).ok()?;
        let st = crate::lock::state(&crate::lock::Sqlite(&c), id, now, &cfg, &hl).ok()?;
        out.push((id, num, label, st));
    }
    Some(out)
}

pub(crate) fn phrases(data: &Path, types: &[String]) -> Option<Vec<(String, Value)>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    if types.is_empty() {
        return Some(vec![]);
    }
    let q = format!("SELECT phrase, weight FROM trade_lock_phrases WHERE is_active = 1 AND phrase_type IN ({})", vec!["?"; types.len()].join(", "));
    let mut s = c.prepare(&q).ok()?;
    let v = s.query_map(rusqlite::params_from_iter(types.iter()), |r| {
        let w: rusqlite::types::Value = r.get(1)?;
        Ok((r.get::<_, String>(0)?, match w { rusqlite::types::Value::Integer(i) => json!(i), rusqlite::types::Value::Real(f) => json!(f), rusqlite::types::Value::Text(t) => json!(t), _ => Value::Null }))
    }).ok()?.filter_map(|x| x.ok()).collect();
    Some(v)
}

// ── phrase_pick.pick - 중요도(★)가 높을수록 자주 · 묶음마다 한 바퀴 ──
static BAGS: Mutex<Option<Vec<(Vec<(String, i64)>, Vec<String>)>>> = Mutex::new(None);
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn rand01() -> f64 {
    use sha2::Digest;
    let s = format!("{}|{}", now_s(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let h = sha2::Sha256::digest(s.as_bytes());
    (u64::from_le_bytes(h[..8].try_into().unwrap()) >> 11) as f64 / (1u64 << 53) as f64
}

fn weight_of(w: &Value) -> i64 {
    if !crate::pyfmt::truthy(Some(w)) {
        return 1;
    }
    match crate::pyfmt::int(w) { Some(Ok(i)) => i.clamp(1, 5), _ => 1 }
}

fn cycle(items: &[(String, i64)]) -> Vec<String> {
    let mut order = items.to_vec();
    for i in (1..order.len()).rev() {
        let j = (rand01() * (i + 1) as f64) as usize;
        order.swap(i, j.min(i));
    }
    let total: i64 = order.iter().map(|x| x.1).sum();
    let mut cur: Vec<f64> = order.iter().map(|_| rand01()).collect();
    let mut seq = vec![];
    for _ in 0..total {
        for (k, (_, w)) in order.iter().enumerate() {
            cur[k] += *w as f64;
        }
        let mut best = 0;
        for k in 1..order.len() {
            if cur[k] > cur[best] {
                best = k;
            }
        }
        cur[best] -= total as f64;
        seq.push(order[best].0.clone());
    }
    seq
}

pub(crate) fn pick(rows: &[(String, Value)]) -> Option<String> {
    let mut items: Vec<(String, i64)> = vec![];
    for (p, w) in rows {
        match items.iter_mut().find(|x| &x.0 == p) { Some(x) => x.1 = weight_of(w), None => items.push((p.clone(), weight_of(w))) }
    }
    items.sort();
    if items.is_empty() {
        return None;
    }
    let mut g = BAGS.lock().unwrap();
    let bags = g.get_or_insert_with(Vec::new);
    let i = match bags.iter().position(|b| b.0 == items) {
        Some(i) if !bags[i].1.is_empty() => i,
        Some(i) => {
            bags[i].1 = cycle(&items);
            i
        }
        None => {
            bags.push((items.clone(), cycle(&items)));
            bags.len() - 1
        }
    };
    let out = bags[i].1.remove(0);
    if bags.len() > 50 {
        let keep = bags.remove(i);
        let n = bags.len();
        bags.drain(..n.saturating_sub(19));
        bags.push(keep);
    }
    Some(out)
}

async fn say(t: &Tg<'_>, cid: &str, text: &str, kb: Option<Value>) -> Option<i64> {
    crate::tg::send(t.tg, t.base, t.token, cid, text, kb).await
}

/// start_unlock - 사유에 맞는 문구를 보여 주고 답을 기다림. false = Python 이 (잠금 설정을 못 받음 등)
pub async fn start_unlock(t: &Tg<'_>, cid: &str, account_id: Option<i64>) -> bool {
    let d = t.data.to_path_buf();
    let Some(Some(sts)) = tokio::task::spawn_blocking(move || states(&d, account_id)).await.ok() else { return false };
    let (aid, num, st) = match account_id {
        None => {
            let cands: Vec<_> = sts.into_iter().filter(|x| crate::pyfmt::truthy(x.3.get("locked"))).collect();
            if cands.is_empty() {
                say(t, cid, "🔓 잠긴 계좌가 없습니다.", None).await;
                return true;
            }
            if cands.len() > 1 {
                let kb: Vec<Value> = cands.iter().map(|(id, num, label, _)| json!([{"text": format!("🔓 {}{num}", label.as_ref().filter(|l| !l.is_empty()).map(|l| format!("{l} · ")).unwrap_or_default()),
                                                                                       "callback_data": format!("unlock:{id}")}])).collect();
                say(t, cid, "어느 계좌의 잠금을 풀까요?", Some(json!({"inline_keyboard": kb}))).await;
                return true;
            }
            let (id, num, _, st) = cands.into_iter().next().unwrap();
            (id, num, st)
        }
        Some(_) => match sts.into_iter().next() {
            None => {
                say(t, cid, "계좌를 찾을 수 없습니다.", None).await;
                return true;
            }
            Some((id, num, _, st)) => (id, num, st),
        },
    };
    let n = esc(&num);
    if !crate::pyfmt::truthy(st.get("locked")) {
        say(t, cid, &format!("🔓 {n} 은(는) 지금 잠겨 있지 않습니다."), None).await;
        return true;
    }
    if st.get("reason").and_then(|v| v.as_str()) == Some("manual") {
        let mk = match st.get("manual_kind").and_then(|v| v.as_str()) { Some("loss_limit") => "일일 손실 한도 잠금", Some("margin") => "증거금 잠금", Some("whipsaw") => "양방향 손절 잠금", _ => "수동 잠금" };
        say(t, cid, &format!("🔒 {n} 은(는) {mk}입니다. 문구로 풀 수 없고 {} 뒤에 풀립니다.", hm(num_of(st.get("remaining_sec")))), None).await;
        return true;
    }
    let types: Vec<String> = match st.get("phrase_types").and_then(|v| v.as_array()).filter(|a| !a.is_empty()) {
        Some(a) => a.iter().map(crate::settings::py_str).collect(),
        None => vec![st.get("phrase_type").map(crate::settings::py_str).unwrap_or_default()],
    };
    let d = t.data.to_path_buf();
    let Some(Some(rows)) = tokio::task::spawn_blocking(move || phrases(&d, &types)).await.ok() else { return false };
    let Some(phrase) = pick(&rows) else {
        say(t, cid, "이 잠금에 쓸 문구가 없습니다. 관리 화면 확인 문구 탭에서 먼저 추가하세요.", None).await;
        return true;
    };
    let why = lock_line(&st).replace("<b>잠김</b> · ", "");
    let text = format!("🔒 <b>{n}</b> · {why} 잠금\n\n아래 문구를 띄어쓰기까지 똑같이 <b>직접 입력</b>해서 보내세요. (5분 안에, 복사·붙여넣기 말고)\n\n<blockquote>{}</blockquote>\n그만두려면 /cancel", esc(&phrase));
    if say(t, cid, &text, Some(json!({"force_reply": true, "input_field_placeholder": "문구를 직접 입력"}))).await.is_some() {
        set(t.http, t.py, cid, json!({"account_id": aid, "account_number": num, "phrase": phrase, "at": now_s()})).await;
    }
    true
}

/// try_unlock - false = Python 이 (같은 기다림을 갖고 있음)
async fn try_unlock(t: &Tg<'_>, cid: &str, p: &Value, text: &str, sent_at: i64) -> bool {
    let at = num_of(p.get("at"));
    if now_s() - at > UNLOCK_TTL {
        pop(t.http, t.py, cid).await;
        say(t, cid, "⏱ 5분이 지났습니다. 다시 [🔓 잠금 풀기] 를 누르거나 /unlock 을 보내세요.", None).await;
        return true;
    }
    let phrase = p.get("phrase").and_then(|v| v.as_str()).unwrap_or("");
    let need = 2i64.max((phrase.chars().count() as f64 * TYPE_SEC_PER_CHAR) as i64);
    if sent_at - (at as i64) < need {
        say(t, cid, "너무 빨리 왔습니다. 붙여넣기 말고 직접 입력해서 다시 보내세요.", None).await;
        let mut np = p.clone();
        np["at"] = json!(now_s());
        set(t.http, t.py, cid, np).await;
        return true;
    }
    let num = p.get("account_number").map(crate::settings::py_str).unwrap_or_default();
    // Python 없이 켰을 때는 넘길 곳이 없어서 - 아무 답 없이 끝나지 않게 알려 줌
    const NOT_NOW: &str = "⚠️ 지금은 잠금 풀기를 처리하지 못했어요 (잠금 설정을 아직 못 읽었어요). 잠시 뒤 같은 문구를 다시 보내 주세요. (그만두려면 /cancel)";
    let Ok(n) = num.trim().parse::<i64>() else {
        if crate::nopy() {
            pop(t.http, t.py, cid).await;
            say(t, cid, "⚠️ 계좌 번호를 읽지 못했어요. [🔓 잠금 풀기] 를 다시 누르거나 /unlock 을 보내 주세요.", None).await;
            return true;
        }
        return false;
    };
    let body = json!({"account_number": n, "phrase": crate::tgcmd::py_strip_pub(text)});
    match crate::lk::confirm(t.data, t.http, t.py, &body).await {
        crate::lk::Out::Py if crate::nopy() => {
            say(t, cid, NOT_NOW, None).await;
            true
        }
        crate::lk::Out::Py => false,
        crate::lk::Out::Status(400, _) => {
            say(t, cid, "❌ 문구가 다릅니다. 띄어쓰기까지 똑같이 다시 입력하세요. (그만두려면 /cancel)", None).await;
            true
        }
        crate::lk::Out::Status(403, _) => {
            pop(t.http, t.py, cid).await;
            say(t, cid, "수동 잠금은 문구로 풀 수 없습니다. 설정한 시간이 지나야 풀립니다.", None).await;
            true
        }
        crate::lk::Out::Status(_, _) => {
            say(t, cid, "⚠️ 잠금 해제 중 오류가 났습니다. 잠시 뒤 다시 해보세요.", None).await;
            true
        }
        crate::lk::Out::Ok(r) => {
            pop(t.http, t.py, cid).await;
            if r.get("status").and_then(|v| v.as_str()) == Some("not_needed") {
                say(t, cid, "🔓 이미 풀려 있습니다.", None).await;
            }
            crate::lvl::force();
            true
        }
    }
}

/// 메인 대화의 글 - Rust 가 처리했으면 true
pub async fn on_text(t: &Tg<'_>, cid: &str, raw: &str, sent_at: i64) -> bool {
    if raw.is_empty() || raw.starts_with('/') {
        return false;
    }
    let Some(p) = mine(t.data, cid) else { return false };
    if p.get("type").and_then(|v| v.as_str()) == Some("grid") {
        let st = crate::settings::get(t.data).unwrap_or(Value::Null);
        let c = crate::tgrid::Ctx { data: t.data, http: t.http, py: t.py, tg: t.tg, base: t.base, token: t.token, st: &st };
        return crate::tgrid::wiz_text(&c, cid, &p, raw).await;
    }
    if p.get("type").and_then(|v| v.as_str()) == Some("phr") {
        let c = crate::tgtag::Ctx { data: t.data, http: t.http, py: t.py, tg: t.tg, base: t.base, token: t.token };
        return crate::tgphr::text(&c, cid, &p, raw).await;
    }
    if p.get("type").and_then(|v| v.as_str()) == Some("gdl") {
        let c = crate::tgtag::Ctx { data: t.data, http: t.http, py: t.py, tg: t.tg, base: t.base, token: t.token };
        return crate::tgguidew::text(&c, cid, &p, raw).await;
    }
    if p.get("type").and_then(|v| v.as_str()) == Some("tag") {
        let c = crate::tgtag::Ctx { data: t.data, http: t.http, py: t.py, tg: t.tg, base: t.base, token: t.token };
        crate::tgtag::text(&c, cid, &p, raw).await;
        return true;
    }
    if p.get("type").and_then(|v| v.as_str()) == Some("pos") {
        let st = crate::settings::get(t.data).unwrap_or(Value::Null);
        let c = crate::tpos::Ctx { data: t.data, http: t.http, py: t.py, tg: t.tg, base: t.base, token: t.token, st: &st };
        crate::tpos::text(&c, cid, &p, raw).await;
        return true;
    }
    try_unlock(t, cid, &p, raw, sent_at).await
}

/// /cancel - Rust 가 넣은 기다림이면 Rust 가
pub async fn cancel(t: &Tg<'_>, cid: &str) -> bool {
    let Some(p) = mine(t.data, cid) else {
        // 그만둘 입력이 없으면 Python 도 아무 말 안 함 - Python 이 없을 때(rust_tg_self)만 여기서 끝냄
        return t.data.join("rust_tg_self.on").exists() && get(cid).is_none();
    };
    pop(t.http, t.py, cid).await;
    let msg = match p.get("type").and_then(|v| v.as_str()).unwrap_or("") {
        "pos" => "SL/TP 설정을 그만뒀습니다.",
        "grid" => "직접 입력을 그만뒀습니다. 설정 메시지의 버튼은 그대로 쓸 수 있습니다.",
        "tag" => "입력을 그만뒀습니다. 근거 메시지의 버튼은 그대로 쓸 수 있습니다.",
        "phr" => "문구 입력을 그만뒀습니다.",
        "gdl" => "지침 입력을 그만뒀습니다.",
        _ => "잠금 풀기를 그만뒀습니다.",
    };
    say(t, cid, msg, None).await;
    true
}

/// 잠금 설정을 받아 둬서 잠금 상태를 볼 수 있나
pub fn ready() -> bool {
    lock_cfg().is_some()
}

/// 메인 대화의 글 (cid, 앞뒤 공백 뺀 글, 보낸 시각) - 고정 메시지 알림 · 글 아닌 것은 빼고
pub fn message_of(u: &Value, main_chat: &str) -> Option<(String, String, i64)> {
    let msg = u.get("message")?;
    let cid = match msg.get("chat")?.get("id")? { Value::Number(n) => n.to_string(), Value::String(s) => s.clone(), _ => return None };
    if cid != main_chat || msg.get("pinned_message").is_some() {
        return None;
    }
    let raw = crate::tgcmd::py_strip_pub(msg.get("text")?.as_str()?);
    let date = msg.get("date").and_then(|v| v.as_i64()).unwrap_or_else(|| now_s() as i64);
    Some((cid, raw, date))
}
