//! 📏 장 시작 KTR 브리핑 (services/ktr_brief.py _brief_once 와 같은 글 · 같은 때)
//!   30초마다: 장 시작 + 10분 ~ 3시간 안이면 나스닥 · 금의 오늘 KTR (2분 · 5분 · 10분 · 1시간 · 2시간) 과 평소(지난 20거래일 평균) · 하루 ATR
//!   한 메시지를 고쳐 가며 채움 (data/ktr_brief.json) · 지난 장 KTR 은 data/analysis.db ktr 표 (Python /ktr 최근 과 같이 씀)
//!   /ktr 명령 · 버튼은 Python · data/rust_ktr_brief.off 가 있으면 안 함

use crate::sess;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const TFS: [&str; 5] = ["2m", "5m", "10m", "1h", "2h"];
const DAYS: usize = 7;
const AVG_DAYS: usize = 20;
const HOT: f64 = 1.3;
const COLD: f64 = 0.7;
const LOOP_SEC: u64 = 30;

fn tf_kr(tf: &str) -> &'static str {
    match tf { "2m" => "2분", "5m" => "5분", "10m" => "10분", "1h" => "1시간", _ => "2시간" }
}

fn short(sid: &str) -> &'static str {
    match sid { "asia" => "아시아", "euro" => "유로", _ => "미장" }
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// 고정폭 너비 (한글 · ord > 0x1100 은 2칸)
fn w(t: &str) -> usize {
    t.chars().map(|c| if c as u32 > 0x1100 { 2 } else { 1 }).sum()
}

fn pad(t: &str, n: usize, right: bool) -> String {
    let sp = " ".repeat(n.saturating_sub(w(t)));
    if right { format!("{sp}{t}") } else { format!("{t}{sp}") }
}

fn k(v: Option<f64>) -> String {
    match v {
        None => "-".into(),
        Some(v) => if v >= 1000.0 { format!("{v:.0}") } else if v >= 100.0 { format!("{v:.1}") } else if v >= 1.0 { format!("{v:.2}") } else { format!("{v:.3}") },
    }
}

fn mark(r: Option<f64>) -> &'static str {
    match r {
        Some(r) if r != 0.0 && r >= HOT => "🔥",
        Some(r) if r != 0.0 && r <= COLD => "💤",
        _ => "",
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn kst(t: i64) -> (i64, i64, i64, i64, i64) {
    let x = t + 9 * 3600;
    let (y, m, d) = crate::lock::civil_from_days(x.div_euclid(86400));
    let r = x.rem_euclid(86400);
    (y, m, d, r / 3600, r % 3600 / 60)
}

fn kst_iso(t: i64) -> String {
    let x = t + 9 * 3600;
    let (y, m, d) = crate::lock::civil_from_days(x.div_euclid(86400));
    let r = x.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+09:00", r / 3600, r % 3600 / 60, r % 60)
}

// ── 설정 ──
struct Cfg {
    enabled: bool,
    groups: Vec<String>,
}

fn cfg(st: &Value) -> Option<Cfg> {
    let c = match st.get("ktr_brief") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_object()?.clone(),
        _ => Map::new(),
    };
    let enabled = c.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
    let groups = match c.get("groups") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => {
            let mut g = vec![];
            for x in v.as_array()? {
                g.push(x.as_str()?.to_string());
            }
            g
        }
        _ => vec!["nasdaq".into(), "gold".into()],
    };
    Some(Cfg { enabled, groups })
}

/// symbols.group_by_key(g).get("label", g)
fn label(st: &Value, g: &str) -> String {
    let groups = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => a.clone(),
        _ => vec![json!({"key": "gold", "label": "골드"}), json!({"key": "nasdaq", "label": "나스닥"}), json!({"key": "oil", "label": "오일"}), json!({"key": "btc", "label": "비트"})],
    };
    match groups.into_iter().find(|x| x["key"].as_str() == Some(g)) {
        Some(x) => x.get("label").map(crate::settings::py_str).unwrap_or_else(|| g.to_string()),
        None => g.to_string(),
    }
}

// ── KTR 한 개 (analysis.db 에 저장) ──
fn adb(data: &Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open(data.join("analysis.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    c.execute("CREATE TABLE IF NOT EXISTS ktr (symbol TEXT, tf TEXT, open_ts INTEGER, ktr REAL, PRIMARY KEY (symbol, tf, open_ts))", []).ok()?;
    Some(c)
}

/// Ok(None) = 아직 / 봉 없음 · Err = 워커 문제
pub(crate) async fn ktr_on(data: &Path, http: &reqwest::Client, aid: i64, group: &str, sid: &str, opened: i64, tf: &str, now: f64) -> Result<Option<f64>, ()> {
    let span = sess::tf_min(tf) * 60;
    if now < (opened + span) as f64 {
        return Ok(None);
    }
    let sym = format!("group:{group}");
    {
        let c = adb(data).ok_or(())?;
        let r: Option<Option<f64>> = c.query_row("SELECT ktr FROM ktr WHERE symbol=? AND tf=? AND open_ts=?", rusqlite::params![sym, tf, opened], |r| r.get(0)).ok();
        if let Some(v) = r {
            return Ok(v.filter(|x| *x != 0.0));
        }
    }
    let start = opened - span * 3 - if sid == "asia" { 3 * 86400 } else { 0 };
    let cs = sess::candles(http, aid, group, tf, start as f64, (opened + span * 2) as f64).await.map_err(|_| ())?;
    let v = sess::ktr_from(&cs, sid, opened, tf);
    let old = now - opened as f64 > 26.0 * 3600.0;
    let pos = v.filter(|x| *x > 0.0);
    if pos.is_some() || old {
        if let Some(c) = adb(data) {
            let _ = c.execute("INSERT OR REPLACE INTO ktr VALUES (?,?,?,?)", rusqlite::params![sym, tf, opened, pos.unwrap_or(0.0)]);
        }
    }
    Ok(pos)
}

fn past_opens(sid: &str, now: f64, n: usize) -> Vec<i64> {
    let mut out = vec![];
    let mut t = now;
    for _ in 0..n * 2 + 4 {
        if out.len() >= n {
            break;
        }
        let Some(o) = sess::session_open(sid, t) else { break };
        out.push(o);
        t = (o - 60) as f64;
    }
    out
}

type Row = (i64, Vec<(String, Option<f64>)>);

async fn history(data: &Path, http: &reqwest::Client, aid: i64, group: &str, sid: &str, n: usize, now: f64) -> Result<Vec<Row>, ()> {
    let mut out = vec![];
    for o in past_opens(sid, now, n) {
        let mut d = vec![];
        for tf in TFS {
            d.push((tf.to_string(), ktr_on(data, http, aid, group, sid, o, tf, now).await?));
        }
        out.push((o, d));
    }
    Ok(out)
}

fn get(d: &[(String, Option<f64>)], tf: &str) -> Option<f64> {
    d.iter().find(|x| x.0 == tf).and_then(|x| x.1)
}

fn avg(rows: &[Row], tf: &str) -> Option<f64> {
    let v: Vec<f64> = rows.iter().filter_map(|(_, d)| get(d, tf)).filter(|x| *x != 0.0).collect();
    if v.len() >= 3 {
        let mut s = 0.0;
        for x in &v {
            s += x;
        }
        Some(s / v.len() as f64)
    } else {
        None
    }
}

/// grid.compute_atr(end=opened)["atr"]
async fn atr(http: &reqwest::Client, aid: i64, group: &str, tf: &str, end: i64) -> Option<f64> {
    let mins = sess::tf_min(tf);
    let bars = 14.max(1440 / mins);
    let span = mins * 60 * (bars + 2);
    let cs = sess::candles(http, aid, group, tf, (end - span - 3 * 86400) as f64, end as f64).await.ok()?;
    let done: Vec<&sess::Candle> = cs.iter().filter(|c| c.t + mins * 60 <= end).collect();
    let use_ = &done[done.len().saturating_sub(bars as usize + 1)..];
    if use_.len() < 15 {
        return None;
    }
    let mut trs = vec![];
    for i in 1..use_.len() {
        let (p, c) = (use_[i - 1], use_[i]);
        trs.push(match p.c { None => c.h - c.l, Some(pc) => c.h.max(pc) - c.l.min(pc) });
    }
    let mut s = 0.0;
    for x in &trs {
        s += x;
    }
    Some(s / trs.len() as f64)
}

struct G {
    key: String,
    today: Vec<(String, Option<f64>)>,
    avg: Vec<(String, Option<f64>)>,
    atr: Vec<(String, f64)>,
}

fn brief_text(st: &Value, sid: &str, opened: i64, groups: &[G]) -> String {
    let (_, mo, d, h, mi) = kst(opened);
    let mut out = vec![format!("📏 <b>{} 시작 KTR</b> · {mo:02}/{d:02} {h:02}:{mi:02}", short(sid))];
    for g in groups {
        let has_atr = !g.atr.is_empty();
        let atr_of = |tf: &str| g.atr.iter().find(|x| x.0 == tf).map(|x| x.1);
        let mut lines = vec![pad(&label(st, &g.key), 7, false) + &pad("오늘", 8, true) + &pad("평소", 8, true) + &if has_atr { pad("ATR", 8, true) } else { String::new() } + &pad("배", 6, true)];
        for tf in TFS {
            let (t, a) = (get(&g.today, tf), get(&g.avg, tf));
            match t {
                None => {
                    let due = opened + sess::tf_min(tf) * 60;
                    let (_, _, _, dh, dm) = kst(due);
                    lines.push(pad(tf_kr(tf), 7, false) + &pad("…", 8, true) + &pad(&k(a), 8, true)
                        + &if has_atr { pad(&k(atr_of(tf)), 8, true) } else { String::new() } + &pad(&format!("{dh:02}:{dm:02}"), 7, true));
                }
                Some(t) => {
                    let r = a.filter(|a| *a != 0.0).map(|a| t / a);
                    let rs = match r { Some(r) if r != 0.0 => format!("{r:.1}"), _ => "-".into() };
                    lines.push(pad(tf_kr(tf), 7, false) + &pad(&k(Some(t)), 8, true) + &pad(&k(a), 8, true)
                        + &if has_atr { pad(&k(atr_of(tf)), 8, true) } else { String::new() } + &pad(&rs, 6, true) + mark(r));
                }
            }
        }
        out.push(format!("<pre>{}</pre>", lines.iter().map(|x| esc(x)).collect::<Vec<_>>().join("\n")));
    }
    let any_atr = groups.iter().any(|g| !g.atr.is_empty());
    out.push(format!("<i>평소 = 지난 {AVG_DAYS}거래일 같은 장 평균 · 🔥 {HOT}배 넘음 · 💤 {COLD}배 안 됨 · … = 그 봉이 끝나는 시각에 채움{}</i>",
                     if any_atr { " · ATR = 장 시작 직전 하루치 봉 크기 평균 (참고용)" } else { "" }));
    out.join("\n")
}

fn first_working_accounts(data: &Path) -> Vec<i64> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id") else { return vec![] };
    q.query_map([], |r| r.get::<_, i64>(0)).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

async fn worker_account(data: &Path, http: &reqwest::Client) -> Option<i64> {
    for aid in first_working_accounts(data) {
        let url = format!("http://127.0.0.1:{}/account-info", crate::WORKER_PORT_BASE + aid);
        if let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(5), http.get(url).send()).await {
            if r.status().is_success() && r.json::<Value>().await.is_ok() {
                return Some(aid);
            }
        }
    }
    None
}

fn state_path(data: &Path) -> PathBuf {
    data.join("ktr_brief.json")
}

fn load_state(data: &Path) -> Map<String, Value> {
    std::fs::read(state_path(data)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

fn save_state(data: &Path, st: &Map<String, Value>) {
    let p = state_path(data);
    let tmp = data.join("ktr_brief.json.tmp");
    if let Ok(s) = serde_json::to_string(&Value::Object(st.clone())) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64) {
    let nc = crate::notify::Ctx { data, http, py };
    let Some((st, token, main)) = crate::notify::tg(&nc) else { return };
    let Some(c) = cfg(&st) else { return };
    let mut state = load_state(data);
    // 사흘 넘은 것 지우기 (Python 과 같게 - 다음에 저장할 때 반영)
    let old = kst_iso(now as i64 - 3 * 86400);
    state.retain(|k, _| k.split_once('|').map(|x| x.1).unwrap_or(k) >= old.as_str());
    if !c.enabled || c.groups.is_empty() {
        return;
    }
    for sid in ["asia", "euro", "us"] {
        let Some(opened) = sess::session_open(sid, now) else { continue };
        if !((opened + 600) as f64 <= now && now <= (opened + 3 * 3600) as f64) {
            continue;
        }
        let key = format!("{sid}|{}", kst_iso(opened));
        let existed = state.contains_key(&key);
        let mut s = match state.get(&key) {
            Some(Value::Object(m)) => m.clone(),
            Some(v) if crate::pyfmt::truthy(Some(v)) => return,       // 모양이 이상함 - Python 도 오류
            _ => Map::new(),
        };
        if crate::pyfmt::truthy(s.get("done")) {
            continue;
        }
        let Some(aid) = worker_account(data, http).await else { return };
        let mut groups = vec![];
        let mut atr_all = match s.get("atr") { Some(Value::Object(m)) => m.clone(), _ => Map::new() };
        for g in &c.groups {
            let mut today = vec![];
            for tf in TFS {
                today.push((tf.to_string(), ktr_on(data, http, aid, g, sid, opened, tf, now).await.ok().flatten()));
            }
            let Ok(hist) = history(data, http, aid, g, sid, AVG_DAYS + 1, now).await else { return };
            let past: Vec<Row> = hist.into_iter().filter(|(o, _)| *o < opened).take(AVG_DAYS).collect();
            let mut a = match atr_all.get(g) { Some(Value::Object(m)) => m.clone(), _ => Map::new() };
            for tf in TFS {
                if a.get(tf).map(|v| v.is_null()).unwrap_or(true) {
                    let v = atr(http, aid, g, tf, opened).await;
                    a.insert(tf.to_string(), v.map(|x| json!(x)).unwrap_or(Value::Null));
                }
            }
            atr_all.insert(g.clone(), Value::Object(a.clone()));
            let atrs: Vec<(String, f64)> = a.iter().filter_map(|(k, v)| v.as_f64().filter(|x| *x != 0.0).map(|x| (k.clone(), x))).collect();
            groups.push(G { key: g.clone(), today, avg: TFS.iter().map(|tf| (tf.to_string(), avg(&past, tf))).collect(), atr: atrs });
        }
        s.insert("atr".into(), Value::Object(atr_all));
        if !groups.iter().any(|g| g.today.iter().any(|x| x.1.is_some())) {
            if existed {
                state.insert(key, Value::Object(s));                      // Python 처럼 기억만 (저장은 다음에)
            }
            continue;                                                     // 휴장
        }
        let mut filled: Vec<String> = groups.iter().flat_map(|g| g.today.iter().filter(|x| x.1.is_some()).map(|x| x.0.clone())).collect();
        filled.sort();
        if s.get("filled") == Some(&json!(filled)) {
            if existed {
                state.insert(key, Value::Object(s));
            }
            continue;
        }
        let text = brief_text(&st, sid, opened, &groups);
        let markup = json!({"inline_keyboard": [c.groups.iter().map(|g| json!({"text": format!("📅 {} 최근 {DAYS}일", label(&st, g)), "callback_data": format!("ktr7:{g}:{sid}")})).collect::<Vec<_>>()]});
        let Some(lv) = crate::notify::level_of(&st, Some("ktr_brief")) else { return };
        let text = match lv.as_str() {
            "urgent" => {
                let (first, rest) = match text.split_once('\n') { Some((a, b)) => (a, Some(b)), None => (text.as_str(), None) };
                format!("<b>🔴🔴🔴 긴급 🔴🔴🔴</b>\n{first}\n━━━━━━━━━━━━━━{}", rest.map(|r| format!("\n{r}")).unwrap_or_default())
            }
            "high" => format!("🟠 <b>중요</b> · {text}"),
            "off" => return,
            _ => text,
        };
        if token.is_empty() || main.is_empty() {
            // telegram_cfg 가 없으면 Python _tg 는 아무것도 안 하고 {} → mid 없음
            if !crate::pyfmt::truthy(s.get("mid")) {
                s.insert("cid".into(), match crate::notify::rooms_to(&st, "ktr_brief", "") { Some(r) if !r.is_empty() => json!(r), _ => Value::Null });
                s.insert("mid".into(), Value::Null);
            }
        } else if crate::pyfmt::truthy(s.get("mid")) {
            let cid = match s.get("cid") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.clone(), _ => json!(main) };
            crate::notify::call(&nc, &token, "editMessageText", &json!({"chat_id": cid, "message_id": s["mid"], "text": text, "parse_mode": "HTML",
                "reply_markup": markup, "disable_web_page_preview": true})).await;
        } else {
            let Some(room) = crate::notify::rooms_to(&st, "ktr_brief", "") else { return };
            let cid = if room.is_empty() { Value::Null } else { json!(room) };
            let mut body = json!({"chat_id": if room.is_empty() { json!(main) } else { cid.clone() }, "text": text, "parse_mode": "HTML", "reply_markup": markup, "disable_web_page_preview": true});
            if lv == "quiet" {
                body["disable_notification"] = json!(true);
            }
            let r = crate::notify::call(&nc, &token, "sendMessage", &body).await;
            s.insert("cid".into(), cid);
            s.insert("mid".into(), r.and_then(|r| r.get("result").and_then(|x| x.get("message_id")).cloned()).unwrap_or(Value::Null));
        }
        s.insert("filled".into(), json!(filled));
        s.insert("done".into(), json!(groups.iter().all(|g| TFS.iter().all(|tf| get(&g.today, tf).is_some()))));
        state.insert(key, Value::Object(s));
        save_state(data, &state);
    }
}

// ── 📏 지표 KTR - 고영향 USD 지표가 나온 봉의 크기 (2분 · 5분 · 10분 · 1시간) ──
//   DB economic_events 의 발표 시각(같은 시각은 하나로 묶음)이 들어 있는 봉이 끝날 때마다 한 메시지를 고쳐 가며 채움
//   평소 = 발표 직전 같은 시간봉들의 봉 크기 평균 (2분 · 5분 · 10분 200개 · 1시간 48개) · 📈 흐름방 (ktr_brief 와 같은 중요도 · 방)
//   data/ev_ktr.json · data/rust_ev_ktr.off 가 있으면 안 함
const EV_TFS: [&str; 4] = ["2m", "5m", "10m", "1h"];

fn ev_state_path(data: &Path) -> PathBuf {
    data.join("ev_ktr.json")
}

/// ⚠️ 피해야 할 구간용 - 앞뒤 몇 시간 안 지표 (30초마다 ev_refresh 가 채움 · matouch::avoid_check 가 읽음)
pub static EV_NEAR: std::sync::Mutex<Vec<(i64, Vec<String>)>> = std::sync::Mutex::new(Vec::new());

fn ev_refresh(data: &Path, now: f64) {
    let v = ev_range(data, now - 2.0 * 3600.0, now + 3.0 * 3600.0);
    *EV_NEAR.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

/// t 앞뒤 1시간 안 고영향 지표 → 체크리스트 한 줄 (가장 가까운 것)
pub fn ev_flag(t: f64) -> Option<String> {
    let v = EV_NEAR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (at, names) = v.into_iter().filter(|x| ((x.0 as f64) - t).abs() <= 3600.0).min_by_key(|x| ((x.0 as f64) - t).abs() as i64)?;
    let nm = names.iter().take(2).cloned().collect::<Vec<_>>().join(", ") + if names.len() > 2 { " 외" } else { "" };
    let (_, _, _, h, mi) = kst(at);
    let d = ((at as f64 - t) / 60.0).round() as i64;
    Some(if d > 0 {
        format!("{h:02}:{mi:02} {nm} 발표 {d}분 전 - 고영향 지표 앞뒤 1시간은 쉬기")
    } else if d == 0 {
        format!("{h:02}:{mi:02} {nm} 지금 발표 - 고영향 지표 앞뒤 1시간은 쉬기")
    } else {
        format!("{h:02}:{mi:02} {nm} 발표 {}분 지남 - 지표 직후라 크게 흔들림", -d)
    })
}

/// 최근 3시간 안에 발표된 지표 (발표 시각 UTC 초, 이름들)
fn ev_recent(data: &Path, now: f64) -> Vec<(i64, Vec<String>)> {
    ev_range(data, now - 3.0 * 3600.0, now + 1.0)
}

/// 지표 발표 시각 (UTC 초) - 같은 시각은 하나로 · 📡 신호 성적표 '지표 ±1시간' 거르기
pub fn ev_times(data: &Path, from: f64, to: f64) -> Vec<i64> {
    ev_range(data, from, to).into_iter().map(|x| x.0).collect()
}

fn ev_range(data: &Path, from: f64, to: f64) -> Vec<(i64, Vec<String>)> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let _ = c.busy_timeout(std::time::Duration::from_secs(5));
    let fmt = |t: i64| {
        let (y, m, d) = crate::lock::civil_from_days(t.div_euclid(86400));
        let r = t.rem_euclid(86400);
        format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60)
    };
    let (a, b) = (fmt(from as i64), fmt(to as i64));
    let Ok(mut q) = c.prepare("SELECT event_time, event_name FROM economic_events WHERE event_time >= ? AND event_time <= ? ORDER BY event_time") else { return vec![] };
    let rows: Vec<(String, String)> = q.query_map(rusqlite::params![a, b], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default();
    let mut out: Vec<(i64, Vec<String>)> = vec![];
    for (t, name) in rows {
        // 'YYYY-MM-DD HH:MM:SS(.ffffff)' UTC
        let head: String = t.chars().take(19).collect();
        let Some(k) = crate::lock::parse_kst(&head) else { continue };          // KST 로 읽음 → 9시간 되돌려 UTC
        let ts = (k + 9 * 3_600_000_000).div_euclid(1_000_000);
        match out.iter_mut().find(|x| x.0 == ts) {
            Some(x) => if !x.1.contains(&name) { x.1.push(name) },
            None => out.push((ts, vec![name])),
        }
    }
    out
}

struct EvG {
    key: String,
    v: Vec<(String, Option<f64>, Option<f64>)>,     // (시간봉, 지표봉 크기, 평소)
}

fn ev_text(st: &Value, at: i64, names: &[String], groups: &[EvG]) -> String {
    let (_, mo, d, h, mi) = kst(at);
    let nm = names.iter().take(4).cloned().collect::<Vec<_>>().join(", ") + if names.len() > 4 { " 외" } else { "" };
    let mut out = vec![format!("📏 <b>지표 KTR</b> · {mo:02}/{d:02} {h:02}:{mi:02} · {}", esc(&nm))];
    for g in groups {
        let mut lines = vec![pad(&label(st, &g.key), 7, false) + &pad("지표봉", 9, true) + &pad("평소", 8, true) + &pad("배", 6, true)];
        for (tf, t, a) in &g.v {
            match t {
                None => {
                    let span = sess::tf_min(tf) * 60;
                    let (_, _, _, dh, dm) = kst(at.div_euclid(span) * span + span);
                    lines.push(pad(tf_kr(tf), 7, false) + &pad("…", 9, true) + &pad(&k(*a), 8, true) + &pad(&format!("{dh:02}:{dm:02}"), 7, true));
                }
                Some(t) => {
                    let r = a.filter(|a| *a != 0.0).map(|a| t / a);
                    let rs = match r { Some(r) if r != 0.0 => format!("{r:.1}"), _ => "-".into() };
                    lines.push(pad(tf_kr(tf), 7, false) + &pad(&k(Some(*t)), 9, true) + &pad(&k(*a), 8, true) + &pad(&rs, 6, true) + mark(r));
                }
            }
        }
        out.push(format!("<pre>{}</pre>", lines.iter().map(|x| esc(x)).collect::<Vec<_>>().join("\n")));
    }
    out.push(format!("<i>지표봉 = 발표 시각이 들어 있는 봉의 고가 - 저가 · 평소 = 발표 직전 같은 시간봉 평균 · 🔥 {HOT}배 넘음 · … = 그 봉이 끝나는 시각에 채움 · 지표 앞뒤로는 쉬는 게 기본</i>"));
    out.join("\n")
}

/// (지표봉 크기, 평소) - 봉이 아직 안 끝났으면 None
async fn ev_one(http: &reqwest::Client, aid: i64, g: &str, tf: &str, at: i64, now: f64) -> (Option<f64>, Option<f64>) {
    let span = sess::tf_min(tf) * 60;
    let start = at.div_euclid(span) * span;
    let n_avg: i64 = if tf == "1h" { 48 } else { 200 };
    let Ok(cs) = sess::candles(http, aid, g, tf, (start - span * (n_avg + 40)) as f64 - 3.0 * 86400.0, (start + span * 2) as f64).await else { return (None, None) };
    let before: Vec<&sess::Candle> = cs.iter().filter(|c| c.t < start && c.h > c.l).collect();
    let tail = &before[before.len().saturating_sub(n_avg as usize)..];
    let avg = if tail.len() >= 10 { Some(tail.iter().map(|c| c.h - c.l).sum::<f64>() / tail.len() as f64) } else { None };
    if now < (start + span) as f64 {
        return (None, avg);
    }
    let bar = cs.iter().find(|c| c.t == start).map(|c| c.h - c.l).filter(|x| *x > 0.0);
    (bar, avg)
}

pub async fn ev_check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64) {
    if data.join("rust_ev_ktr.off").exists() {
        return;
    }
    let nc = crate::notify::Ctx { data, http, py };
    let Some((st, token, main)) = crate::notify::tg(&nc) else { return };
    let Some(c) = cfg(&st) else { return };
    if !c.enabled || c.groups.is_empty() || token.is_empty() || main.is_empty() {
        return;
    }
    let evs = ev_recent(data, now);
    if evs.is_empty() {
        return;
    }
    let mut state: Map<String, Value> = std::fs::read(ev_state_path(data)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned()).unwrap_or_default();
    state.retain(|k, _| k.parse::<i64>().map(|t| now - (t as f64) < 3.0 * 86400.0).unwrap_or(false));
    let mut changed = false;
    for (at, names) in evs {
        let key = at.to_string();
        let mut s = match state.get(&key) { Some(Value::Object(m)) => m.clone(), _ => Map::new() };
        if crate::pyfmt::truthy(s.get("done")) {
            continue;
        }
        let Some(aid) = worker_account(data, http).await else { return };
        let mut groups = vec![];
        for g in &c.groups {
            let mut v = vec![];
            for tf in EV_TFS {
                let (t, a) = ev_one(http, aid, g, tf, at, now).await;
                v.push((tf.to_string(), t, a));
            }
            groups.push(EvG { key: g.clone(), v });
        }
        if !groups.iter().any(|g| g.v.iter().any(|x| x.1.is_some())) {
            continue;                                                     // 첫 2분봉이 아직 · 휴장
        }
        let mut filled: Vec<String> = groups.iter().flat_map(|g| g.v.iter().filter(|x| x.1.is_some()).map(|x| format!("{}{}", g.key, x.0))).collect();
        filled.sort();
        if s.get("filled") == Some(&json!(filled)) {
            continue;
        }
        let Some(lv) = crate::notify::level_of(&st, Some("ktr_brief")) else { return };
        let body = ev_text(&st, at, &names, &groups);
        let text = match lv.as_str() {
            "off" => return,
            "high" => format!("🟠 <b>중요</b> · {body}"),
            "urgent" => format!("<b>🔴🔴🔴 긴급 🔴🔴🔴</b>\n{body}"),
            _ => body,
        };
        if crate::pyfmt::truthy(s.get("mid")) {
            let cid = match s.get("cid") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.clone(), _ => json!(main) };
            crate::notify::call(&nc, &token, "editMessageText", &json!({"chat_id": cid, "message_id": s["mid"], "text": text, "parse_mode": "HTML", "disable_web_page_preview": true})).await;
        } else {
            let Some(room) = crate::notify::rooms_to(&st, "ktr_brief", "") else { return };
            let cid = if room.is_empty() { json!(main) } else { json!(room) };
            let mut b = json!({"chat_id": cid, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true});
            if lv == "quiet" {
                b["disable_notification"] = json!(true);
            }
            let r = crate::notify::call(&nc, &token, "sendMessage", &b).await;
            s.insert("cid".into(), cid);
            s.insert("mid".into(), r.and_then(|r| r.get("result").and_then(|x| x.get("message_id")).cloned()).unwrap_or(Value::Null));
        }
        s.insert("filled".into(), json!(filled));
        s.insert("done".into(), json!(groups.iter().all(|g| g.v.iter().all(|x| x.1.is_some())) || now - at as f64 > 2.0 * 3600.0));
        state.insert(key, Value::Object(s));
        changed = true;
    }
    if changed {
        let tmp = data.join("ev_ktr.json.tmp");
        if let Ok(b) = serde_json::to_vec(&Value::Object(state)) {
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(&tmp, ev_state_path(data));
            }
        }
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_ktr_brief.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_KTR_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(40))).await;
    loop {
        ev_refresh(&data, now_s());
        check_once(&data, &http, &py, now_s()).await;
        ev_check_once(&data, &http, &py, now_s()).await;
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}

// ── /ktr 최근 · /ktr 브리핑 · ktr7: 버튼 (services/ktr_brief.py cmd · recent_text · recent_markup · _parse · button) ──

fn kparse(st: &Value, args: &str) -> (Option<String>, Option<&'static str>, Option<&'static str>) {
    let mut sym = crate::tgrid::parse(st, args).sym;
    let has = |g: &str| crate::syms::groups(st).iter().any(|(k, _)| k == g);
    let (mut sid, mut onoff) = (None, None);
    for w in args.split(crate::tgset::py_space).filter(|x| !x.is_empty()) {
        let w = w.to_lowercase();
        let w = w.as_str();
        if sym.is_none() && ["금", "골드", "gold", "xau"].contains(&w) {
            sym = has("gold").then(|| "gold".to_string());
        } else if sym.is_none() && ["나스닥", "나스", "nasdaq", "nas", "nq"].contains(&w) {
            sym = has("nasdaq").then(|| "nasdaq".to_string());
        }
        if ["아시아", "아시아장", "asia"].contains(&w) {
            sid = Some("asia");
        } else if ["유로", "유로장", "유럽", "euro"].contains(&w) {
            sid = Some("euro");
        } else if ["미장", "미국", "뉴욕", "us"].contains(&w) {
            sid = Some("us");
        } else if ["켜기", "켬", "on"].contains(&w) {
            onoff = Some("on");
        } else if ["끄기", "끔", "off"].contains(&w) {
            onoff = Some("off");
        }
    }
    (sym, sid, onoff)
}

fn recent_text(st: &Value, rows: &[Row], group: &str, sid: &str) -> String {
    let week = &rows[..rows.len().min(DAYS)];
    let a7: Vec<Option<f64>> = TFS.iter().map(|tf| avg(week, tf)).collect();
    let a20: Vec<Option<f64>> = TFS.iter().map(|tf| avg(rows, tf)).collect();
    const W: usize = 6;
    let head = pad("", 6, false) + &TFS.iter().map(|tf| pad(tf_kr(tf), W, true)).collect::<String>();
    let mut lines = vec![];
    for (o, d) in week {
        let (_, mo, dd, _, _) = kst(*o);
        let day = format!("{mo:02}/{dd:02}");
        if !d.iter().any(|x| x.1.map(|v| v != 0.0).unwrap_or(false)) {
            lines.push(pad(&day, 6, false) + "  휴장 · 봉 없음");
            continue;
        }
        let r = match (get(d, "5m").filter(|x| *x != 0.0), a20[1].filter(|x| *x != 0.0)) { (Some(a), Some(b)) => Some(a / b), _ => None };
        lines.push(pad(&day, 6, false) + &TFS.iter().map(|tf| pad(&k(get(d, tf)), W, true)).collect::<String>() + " " + mark(r));
    }
    lines.push(pad("7일", 6, false) + &a7.iter().map(|v| pad(&k(*v), W, true)).collect::<String>());
    lines.push(pad("20일", 6, false) + &a20.iter().map(|v| pad(&k(*v), W, true)).collect::<String>());
    let first = week.first().map(|(o, _)| { let (_, _, _, h, m) = kst(*o); format!(" {h:02}:{m:02}") }).unwrap_or_default();
    format!("📅 <b>{} {} KTR · 최근 {DAYS}거래일</b> (MT5)\n<pre>{}\n{}</pre><i>날짜 = 장 시작(한국 시간){first} · 아시아장은 직전+첫 봉 · 🔥 5분 KTR 이 20일 평균의 {HOT}배 넘음 · 💤 {COLD}배 안 됨 · - = 아직 봉이 안 끝남</i>",
            esc(&label(st, group)), short(sid), esc(&head), lines.iter().map(|x| esc(x)).collect::<Vec<_>>().join("\n"))
}

fn recent_markup(st: &Value, group: &str, sid: &str) -> Value {
    let sess: Vec<Value> = ["asia", "euro", "us"].iter().map(|s| json!({"text": format!("{}{}", if *s == sid { "✓ " } else { "" }, short(s)), "callback_data": format!("ktr7:{group}:{s}")})).collect();
    let grp: Vec<Value> = crate::syms::groups(st).into_iter().take(5).map(|(k, _)| json!({"text": format!("{}{}", if k == group { "✓ " } else { "" }, crate::tgrid::label_of(st, &k)), "callback_data": format!("ktr7:{k}:{sid}")})).collect();
    json!({"inline_keyboard": [sess, grp, [{"text": "📏 오늘 표", "callback_data": format!("ktr:{group}:mt5")}, {"text": "🔄", "callback_data": format!("ktr7:{group}:{sid}")}]]})
}

/// /ktr 최근 · 브리핑 (message_id 가 있으면 그 메시지를 고침 - 버튼) · false = Python 에게
pub async fn cmd(data: &Path, http: &reqwest::Client, tg: &reqwest::Client, base: &str, token: &str, cid: &str, args: &str, message_id: Option<Value>) -> bool {
    if data.join("rust_ktr_cmd.off").exists() {
        return false;
    }
    let Ok(st) = crate::settings::get(data) else { return false };
    let Some(c) = cfg(&st) else { return false };
    let (sym, sid, onoff) = kparse(&st, args);
    if args.contains("브리핑") || args.to_lowercase().contains("brief") {
        let mut c = c;
        if let Some(o) = onoff {
            let patch = json!({"ktr_brief": {"enabled": o == "on", "groups": c.groups}});
            if crate::settings::update(data, &patch, false, None).is_err() {
                return false;
            }
            let Ok(st2) = crate::settings::get(data) else { return false };
            let Some(c2) = cfg(&st2) else { return false };
            c = c2;
        }
        let st2 = crate::settings::get(data).unwrap_or(st.clone());
        let t = format!("📏 장 시작 KTR 브리핑: <b>{}</b> · {}\n<i>/ktr 브리핑 끄기 · /ktr 브리핑 켜기</i>",
                        if c.enabled { "켜짐" } else { "꺼짐" }, c.groups.iter().map(|g| esc(&label(&st2, g))).collect::<Vec<_>>().join(" · "));
        crate::tg::send(tg, base, token, cid, &t, None).await;
        return true;
    }
    let group = sym.unwrap_or_else(|| c.groups.first().cloned().unwrap_or_else(|| "nasdaq".into()));
    let now = now_s();
    let Some(sid) = sid.or_else(|| sess::current_session(now)) else { return false };
    let mut mid = message_id.filter(|v| crate::pyfmt::truthy(Some(v)));
    let text = match worker_account(data, http).await {
        None => "❌ MT5 워커가 켜진 계좌가 없어 KTR 을 구하지 못했습니다.".to_string(),
        Some(aid) => {
            if mid.is_none() {
                let t = format!("📅 {} {} 최근 {DAYS}거래일 KTR 계산 중… (처음엔 20일치를 MT5 에서 받느라 조금 걸려요)", esc(&label(&st, &group)), short(sid));
                mid = crate::tg::send(tg, base, token, cid, &t, None).await.map(|m| json!(m));
            }
            match history(data, http, aid, &group, sid, AVG_DAYS, now).await {
                Ok(rows) => recent_text(&st, &rows, &group, sid),
                Err(()) => "❌ KTR 을 구하지 못했습니다: MT5 봉을 받지 못했습니다".to_string(),
            }
        }
    };
    let markup = recent_markup(&st, &group, sid);
    match mid {
        Some(m) => {
            let _ = tg.post(format!("{base}/bot{token}/editMessageText"))
                .json(&json!({"chat_id": cid, "message_id": m, "text": text, "parse_mode": "HTML", "reply_markup": markup})).timeout(std::time::Duration::from_secs(15)).send().await;
        }
        None => {
            crate::tg::send(tg, base, token, cid, &text, Some(markup)).await;
        }
    }
    true
}
