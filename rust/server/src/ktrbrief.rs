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

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_ktr_brief.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_KTR_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(40))).await;
    loop {
        check_once(&data, &http, &py, now_s()).await;
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}
