//! 🔔 /중요도 보기 (services/alert_level.py cmd 인자 없음 · _view(0)) - 텔레그램 2단계
//!   알림 목록(CATEGORIES)은 Python 과 똑같이 옮겨 적음 → Python 이 넘겨받기 때문에 목록 지문(fingerprint)을 줌,
//!   다르면 (Python 에 새 알림이 생겼는데 Rust 가 아직 모름) Rust 는 답하지 않고 Python 이 답함

use serde_json::{json, Value};

/// (kind, 이름, 기본 중요도, 묶음) - services/alert_level.py CATEGORIES 그대로
pub const CATEGORIES: [(&str, &str, &str, &str); 55] = [
    ("trade_lock_forced_close", "잠금 중 진입 → 강제청산", "urgent", "잠금"),
    ("trade_stopout", "증거금 부족 강제청산 (스탑아웃)", "urgent", "체결"),
    ("daily_loss_block", "일일 손실 한도 - 새 진입 차단", "urgent", "손실 한도"),
    ("daily_loss_close", "일일 손실 한도 - 전부 청산", "urgent", "손실 한도"),
    ("margin_lock", "증거금 잠금 걸림", "urgent", "증거금"),
    ("mt5_down", "MT5 응답 없음", "urgent", "서버 · MT5"),
    ("nosl_guard", "손절 없는 포지션 자동청산 카운트다운", "urgent", "체결"),
    ("nosl_result", "손절 없는 포지션 청산 · 버팀 · 취소", "high", "체결"),
    ("auto_sl", "자동 손절 걸었음 · 못 걸었음", "high", "체결"),
    ("trail_sl", "이익 중 자동 스탑 (본절 이동 · SL 따라감)", "high", "체결"),
    ("profit_lock", "오늘 목표 이익 달성 - 새 진입 잠금", "high", "손실 한도"),
    ("no_avg", "물타기 차단 (손실 중 추가 진입 청산)", "high", "체결"),
    ("guide:margin_use", "증거금 경고 (10 · 20 · 30%)", "high", "증거금"),
    ("daily_loss_warn", "일일 손실 경고", "high", "손실 한도"),
    ("guide:float_loss", "평가손실 경고 (잔고의 5 · 10 · 20%)", "high", "손실 한도"),
    ("breakout", "돌파캔들(BOB) · 반대 포지션", "high", "시장"),
    ("trade_lock_consec_loss", "연속 손절 잠금", "high", "잠금"),
    ("trade_lock_whipsaw", "양방향 손절 잠금", "high", "잠금"),
    ("loss_reentry", "손실 직후 빠른 재진입", "high", "체결"),
    ("ea_outdated", "EA 예전 버전 · 두 개 실행", "high", "서버 · MT5"),
    ("market", "휴장 · 조기 종료 · 거래 멈춤", "high", "시장"),
    ("market_info", "휴장 예정 - 포지션 없는 종목", "quiet", "시장"),
    ("guide:no_sl", "지침 - 손절 미설정", "high", "지침"),
    ("guide:event_hold", "지침 - 지표 · 장 시작 전 포지션", "high", "지침"),
    ("guide:revenge", "지침 - 손절 직후 재진입", "high", "지침"),
    ("guide:loss_aversion", "지침 - 손실회피 체크 (물타기 · 만회 진입)", "high", "지침"),
    ("guide", "지침 - 나머지 (과매매 · 비중 급증 등)", "normal", "지침"),
    ("trade_open", "체결 알림 - 진입", "normal", "체결"),
    ("trade_close", "체결 알림 - 청산", "normal", "체결"),
    ("trade_lock_checkin_block", "정기 재확인 잠금", "normal", "잠금"),
    ("trade_lock_session", "집중 구간 잠금", "normal", "잠금"),
    ("trade_lock_manual", "수동 잠금", "normal", "잠금"),
    ("trade_lock_unlocked", "잠금 풀림 · 연속 손절 풀림", "normal", "잠금"),
    ("margin_unlock", "증거금 잠금 풀림", "normal", "증거금"),
    ("daily_loss_release", "손실 한도 잠금 풀림", "normal", "손실 한도"),
    ("mt5_up", "MT5 다시 연결됨", "normal", "서버 · MT5"),
    ("withdraw", "출금 가능 · 출금 확인", "normal", "돈"),
    ("withdraw_big", "큰 수익 출금 알림", "high", "돈"),
    ("deposit", "계좌 입금", "normal", "돈"),
    ("donate", "기부 몫 (출금한 돈의 %)", "normal", "돈"),
    ("wallet", "지갑 입금", "normal", "돈"),
    ("oneway", "원웨이 장", "normal", "시장"),
    ("zone", "매물대 · 120이평 도착", "quiet", "시장"),
    ("zone_tp", "익절 자리 도착 (이익 중 포지션이 매물대에)", "high", "체결"),
    ("event", "지표 발표 예정", "normal", "시장"),
    ("grid", "구간매매 시작 · 추가 리밋", "normal", "체결"),
    ("ktr_brief", "장 시작 KTR 브리핑", "quiet", "시장"),
    ("scenario", "아침 시나리오 카드 (주봉 ~ 1시간봉 · 매물대)", "normal", "시장"),
    ("regime", "장 성격 (신호 · 1시간 뒤 브리핑)", "normal", "시장"),
    ("forecast", "오늘 장 예측 (일봉 · 주봉, 아침 한 번)", "quiet", "시장"),
    ("edge_table", "더캔이지추격깨 우위표 (1시간 · 2시간봉 마감마다)", "normal", "시장"),
    ("retrace", "1시간봉 되돌림 (레벨에 닿을 때)", "normal", "시장"),
    ("double_pattern", "더블탑 · 더블바텀 (꺾임 · 넥라인 확정)", "normal", "시장"),
    ("ma_touch", "3분 · 5분 120이평 터치 (다가옴 · 터치)", "normal", "시장"),
    ("weather", "아침 날씨 · 컨디션 체크", "normal", "생활"),
];
pub(crate) const DEFAULT_OFF_PUB: [&str; 10] = DEFAULT_OFF;
const DEFAULT_OFF: [&str; 10] = ["oneway", "zone", "ktr_brief", "scenario", "regime", "forecast", "edge_table", "retrace", "double_pattern", "weather"];
pub(crate) const ON_V2_PUB: [&str; 1] = ON_V2;
const ON_V2: [&str; 1] = ["ma_touch"];
const LEVELS: [&str; 5] = ["urgent", "high", "normal", "quiet", "off"];
const PER: usize = 10;

fn level_kr(l: &str) -> &'static str {
    match l { "urgent" => "🔴 긴급", "high" => "🟠 중요", "normal" => "⚪ 보통", "quiet" => "🔕 조용", _ => "🚫 끔" }
}

/// 목록 지문 - 'kind|이름|기본|묶음' 줄들의 FNV-1a 64 (Python services/alert_level.fingerprint 와 같게)
pub fn fingerprint() -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for (k, l, v, g) in CATEGORIES.iter() {
        for b in format!("{k}|{l}|{v}|{g}\n").bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    format!("{h:016x}")
}

pub(crate) fn default_level_pub(k: &str) -> &'static str {
    default_level(k)
}

fn default_level(k: &str) -> &'static str {
    if DEFAULT_OFF.contains(&k) {
        return "off";
    }
    CATEGORIES.iter().find(|c| c.0 == k).map(|c| c.2).unwrap_or("normal")
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python int(x) - 숫자 · 숫자 글자만 (그 밖은 None → Python 이 답함)
fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// /중요도 글 · 버튼 (Python _view(0) 과 같음) - 설정이 애매하면 None
pub fn view(settings: &Value) -> Option<(String, Value)> {
    view_page(settings, 0)
}

/// 지금 중요도 (Python cfg()["levels"]) - 설정이 애매하면 None
pub fn level_now(settings: &Value, key: &str) -> Option<String> {
    if !CATEGORIES.iter().any(|c| c.0 == key) {
        return Some("normal".into());          // Python .get(k, "normal")
    }
    let (_, _, lv) = parts(settings)?;
    Some(lv(key))
}

pub fn level_label(l: &str) -> &'static str {
    level_kr(l)
}

pub fn next_level(l: &str) -> &'static str {
    let i = LEVELS.iter().position(|x| *x == l).unwrap_or(2);
    LEVELS[(i + 1) % LEVELS.len()]
}

#[allow(clippy::type_complexity)]
fn parts(settings: &Value) -> Option<(String, (i64, i64), Box<dyn Fn(&str) -> String>)> {
    let raw = match settings.get("alerts") { Some(Value::Object(_)) => settings["alerts"].clone(), Some(Value::Null) | None => json!({}), Some(v) if !truthy(Some(v)) => json!({}), _ => return None };
    let uc = match raw.get("urgent_chat_id") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(v) if !truthy(Some(v)) => String::new(),
        _ => return None,
    };
    let rmin = match raw.get("repeat_min") { None => 3, Some(v) => py_int(v)?.clamp(1, 60) };
    let rmax = match raw.get("repeat_max") { None => 5, Some(v) => py_int(v)?.clamp(0, 20) };
    let mut lv: serde_json::Map<String, Value> = match raw.get("levels") {
        Some(Value::Object(m)) => m.clone(),
        None | Some(Value::Null) => serde_json::Map::new(),
        Some(v) if !truthy(Some(v)) => serde_json::Map::new(),
        _ => return None,
    };
    if !truthy(raw.get("off_v1")) {
        for k in DEFAULT_OFF {
            lv.insert(k.into(), json!("off"));
        }
    }
    if !truthy(raw.get("on_v2")) {
        for k in ON_V2 {
            if matches!(lv.get(k), None | Some(Value::String(_))) && lv.get(k).and_then(|x| x.as_str()).map(|x| x == "off").unwrap_or(true) {
                lv.insert(k.into(), json!(default_level(k)));
            }
        }
    }
    let level = move |k: &str| -> String {
        match lv.get(k).and_then(|x| x.as_str()) {
            Some(l) if LEVELS.contains(&l) => l.to_string(),
            _ => default_level(k).to_string(),
        }
    };
    Some((uc, (rmin, rmax), Box::new(level)))
}

/// 🔔 알림 보내기(src/notify.rs) 용 - (긴급방, (다시 알림 분, 최대 번), 중요도)
#[allow(clippy::type_complexity)]
pub(crate) fn parts_pub(settings: &Value) -> Option<(String, (i64, i64), Box<dyn Fn(&str) -> String>)> {
    parts(settings)
}

pub(crate) fn is_category(k: &str) -> bool {
    CATEGORIES.iter().any(|c| c.0 == k)
}

pub(crate) fn kind_room_pub(k: &str) -> Option<&'static str> {
    kind_room(k)
}

/// /중요도 글 · 버튼 page 쪽 (Python _view(page))
pub fn view_page(settings: &Value, page: i64) -> Option<(String, Value)> {
    let (uc, (rmin, rmax), level) = parts(settings)?;
    let n = CATEGORIES.len();
    let pages = (n - 1) / PER + 1;
    let page = page.min(pages as i64 - 1).max(0) as usize;
    let mut rows: Vec<Value> = Vec::new();
    for (k, label, _, _) in CATEGORIES.iter().skip(page * PER).take(PER) {
        let l = level(k);
        let head = level_kr(&l).split(' ').next().unwrap_or("");
        let t: String = format!("{head} {label}").chars().take(60).collect();
        rows.push(json!([{"text": t, "callback_data": format!("al:c:{k}:{page}")}]));
    }
    let mut nav = vec![];
    if page > 0 {
        nav.push(json!({"text": "◀", "callback_data": format!("al:p:{}", page - 1)}));
    }
    nav.push(json!({"text": format!("{}/{pages}", page + 1), "callback_data": format!("al:p:{page}")}));
    if page < pages - 1 {
        nav.push(json!({"text": "▶", "callback_data": format!("al:p:{}", page + 1)}));
    }
    rows.push(Value::Array(nav));
    rows.push(json!([{"text": "🔔 긴급 알림 시험", "callback_data": "al:t"}]));
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
    let text = format!(
        "🔔 <b>알림 중요도</b> — 버튼을 누를 때마다 🔴 긴급 → 🟠 중요 → ⚪ 보통 → 🔕 조용 → 🚫 끔 순서로 바뀜\n🔴 긴급: 큰 머리말 + [✅ 확인] 누를 때까지 {rmin}분마다 다시 (최대 {rmax}번){}\n🟠 중요: 머리말 · ⚪ 보통: 그대로 · 🔕 조용: 알림음 없이 · 🚫 끔: 안 보냄\n<i>매물대 · 원웨이 · 우위표 같은 시장 분석 알림은 기본 🚫 끔 - 필요한 것만 눌러 켜세요</i>\n\n<i>긴급 전용 대화방: 그룹을 만들어 이 봇을 넣고, 그 그룹에서 /id → /중요도 긴급방 &lt;chat id&gt;\n다시 알림: /중요도 반복 3 5 (3분마다 최대 5번)</i>",
        if uc.is_empty() { String::new() } else { format!(" · 긴급 대화방 {} 에도", esc(&uc)) }
    );
    Some((text, json!({"inline_keyboard": rows})))
}

// ── 📮 /알림방 보기 (services/rooms.py cmd_route 인자 없음 · _view(0)) ──
const ROOM_NAMES: [(&str, &str); 5] = [("reason", "📝 근거방"), ("tv", "📍 매물대방"), ("journal", "📒 일지방"), ("live", "📊 현황방"), ("flow", "📈 흐름방")];
const FLOW_KINDS: [&str; 11] = ["oneway", "regime", "regime_brief", "edge_table", "double_pattern", "ma_touch", "retrace", "scenario", "forecast", "ktr_brief", "event"];

fn kind_room(k: &str) -> Option<&'static str> {
    if ["zone", "zone_tp", "tv_zone", "tv_zone_tp", "tv_band"].contains(&k) {
        Some("tv")
    } else if FLOW_KINDS.contains(&k) {
        Some("flow")
    } else {
        None
    }
}

/// Python str(v) 중 같은 글이 나오는 것만 (글자 · 정수) - 그 밖은 None
fn py_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
        _ => None,
    }
}

pub(crate) fn or_empty_pub(v: Option<&Value>) -> Option<String> {
    or_empty(v)
}

/// str(x or "").strip()
fn or_empty(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => Some(String::new()),
        Some(x) if !truthy(Some(x)) => Some(String::new()),
        Some(x) => py_str(x).map(|s| s.trim().to_string()),
    }
}

struct Rooms {
    extras: Vec<(String, String, String)>,   // key, name, chat
    st: Value,
    routes: Vec<(String, String)>,
}

impl Rooms {
    fn load(st: &Value) -> Option<Rooms> {
        let mut extras = Vec::new();
        match st.get("rooms_extra") {
            None | Some(Value::Null) => {}
            Some(v) if !truthy(Some(v)) => {}
            Some(Value::Array(a)) => {
                for x in a {
                    let Value::Object(o) = x else { continue };
                    let key = or_empty(o.get("key"))?;
                    let name = or_empty(o.get("name"))?;
                    if key.starts_with('x') && !name.is_empty() {
                        extras.push((key, name.chars().take(20).collect(), or_empty(o.get("chat"))?));
                    }
                }
            }
            _ => return None,
        }
        extras.truncate(5);
        let routes = match st.get("room_route") {
            None | Some(Value::Null) => vec![],
            Some(v) if !truthy(Some(v)) => vec![],
            Some(Value::Object(m)) => m.iter().map(|(k, v)| Some((k.clone(), py_str(v)?))).collect::<Option<Vec<_>>>()?,
            Some(_) => vec![],
        };
        Some(Rooms { extras, st: st.clone(), routes })
    }
    fn all(&self) -> Vec<(String, String)> {
        ROOM_NAMES.iter().map(|(k, l)| (k.to_string(), l.to_string())).chain(self.extras.iter().map(|(k, n, _)| (k.clone(), format!("🗂 {n}")))).collect()
    }
    fn chat(&self, name: &str) -> Option<String> {
        if name.starts_with('x') {
            return Some(self.extras.iter().find(|x| x.0 == name).map(|x| x.2.clone()).unwrap_or_default());
        }
        let sect = if name == "reason" { self.st.get("reason_room").and_then(|r| r.get("chat_id")) } else { self.st.get("rooms").and_then(|r| r.get(name)) };
        or_empty(sect)
    }
    fn label(&self, key: Option<&str>) -> String {
        match key {
            None | Some("main") => "💬 메인".into(),
            Some(k) => self.all().into_iter().find(|x| x.0 == k).map(|x| x.1).unwrap_or_else(|| k.to_string()),
        }
    }
    fn route_key(&self, kind: &str) -> Option<String> {
        let mut ks = vec![kind.to_string()];
        if kind == "regime_brief" {
            ks.push("regime".into());
        }
        if kind.starts_with("guide:") {
            ks.push("guide".into());
        }
        for k in &ks {
            if let Some((_, v)) = self.routes.iter().find(|(rk, _)| rk == k) {
                return if v == "main" { None } else { Some(v.clone()) };
            }
        }
        ks.iter().find_map(|k| kind_room(k).map(|x| x.to_string()))
    }
}

pub fn rooms_view(st: &Value) -> Option<(String, Value)> {
    rooms_view_page(st, 0)
}

/// [ar:c:i] 버튼 - (알림 종류, 저장할 값 (None = 기본 방으로), 새 방 이름) · services/rooms.py button
pub fn rooms_cycle(st: &Value, i: i64) -> Option<(String, Option<String>, String)> {
    let r = Rooms::load(st)?;
    for (k, _) in r.all() {
        r.chat(&k)?;
    }
    let (k, _, _, _) = CATEGORIES.get(usize::try_from(i).ok()?)?;
    let ch: Vec<String> = std::iter::once("main".to_string()).chain(r.all().into_iter().map(|x| x.0).filter(|k| !r.chat(k).unwrap_or_default().is_empty())).collect();
    let rk = r.route_key(k);
    let cur = match &rk { Some(x) if !r.chat(x).unwrap_or_default().is_empty() => x.clone(), _ => "main".into() };
    let nxt = match ch.iter().position(|x| *x == cur) { Some(j) => ch[(j + 1) % ch.len()].clone(), None => "main".into() };
    let dflt = kind_room(k).unwrap_or("main");
    let val = if nxt == dflt { None } else { Some(nxt.clone()) };
    Some((k.to_string(), val, r.label(Some(&nxt))))
}

pub fn rooms_view_page(st: &Value, page: i64) -> Option<(String, Value)> {
    let r = Rooms::load(st)?;
    // 이상한 값이 섞여 있으면 (방 설정이 글자가 아님) Python
    for (k, _) in r.all() {
        r.chat(&k)?;
    }
    let pages = (CATEGORIES.len() - 1) / PER + 1;
    let page = page.min(pages as i64 - 1).max(0) as usize;
    let mut rows: Vec<Value> = Vec::new();
    for (i, (k, lb, _, _)) in CATEGORIES.iter().enumerate().skip(page * PER).take(PER) {
        let rk = r.route_key(k);
        let has = rk.as_deref().map(|x| !r.chat(x).unwrap_or_default().is_empty()).unwrap_or(false);
        let rl = r.label(if has { rk.as_deref() } else { None });
        let first = rl.split_whitespace().next().unwrap_or("").to_string();
        rows.push(json!([{"text": format!("{first} {lb}").chars().take(60).collect::<String>(), "callback_data": format!("ar:c:{i}:{page}")}]));
    }
    let mut nav = vec![];
    if page > 0 {
        nav.push(json!({"text": "◀", "callback_data": format!("ar:p:{}", page - 1)}));
    }
    nav.push(json!({"text": format!("{}/{pages}", page + 1), "callback_data": format!("ar:p:{page}")}));
    if page < pages - 1 {
        nav.push(json!({"text": "▶", "callback_data": format!("ar:p:{}", page + 1)}));
    }
    rows.push(Value::Array(nav));
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
    let have: Vec<String> = r.all().iter().map(|(k, lb)| {
        let c = r.chat(k).unwrap_or_default();
        if c.is_empty() { format!("{lb} (없음)") } else { format!("{lb} <code>{}</code>", esc(&c)) }
    }).collect();
    let text = format!(
        "📮 <b>알림방</b> — 알림 버튼을 누를 때마다 💬 메인 → 정해 둔 방들 순서로 바뀜 (chat id 가 있는 방만)\n{}\n\n\
<i>방 정하기: /매물대방 · /흐름방 · /일지방 · /현황방 · /근거방 -100…\n\
내 방 만들기 (최대 5개): /알림방 추가 이름 -100…  · 지우기: /알림방 지우기 이름\n\
그룹을 만들어 이 봇을 넣고 그 그룹에서 /id 로 chat id 확인 · 웹 관리 화면 텔레그램 탭에서도 바꿀 수 있어요</i>",
        have.join("\n")
    );
    Some((text, json!({"inline_keyboard": rows})))
}

// ── 🛡 /자동손절 보기 (services/auto_sl.py cmd 인자 없음) ──
pub fn auto_sl_view(st: &Value) -> Option<String> {
    use crate::pyfmt::{float, g, int};
    let raw = match st.get("auto_sl") {
        Some(Value::Object(_)) => st["auto_sl"].clone(),
        Some(v) if !truthy(Some(v)) => json!({}),
        None => json!({}),
        _ => return None,
    };
    let enabled = match raw.get("enabled") { None => false, v => truthy(v) };
    let num = |k: &str, d: f64, lo: f64, hi: f64| -> Option<f64> {
        match raw.get(k) {
            None => Some(d.clamp(lo, hi)),
            Some(v) => match float(v)? { Ok(x) => Some(x.clamp(lo, hi)), Err(()) => Some(d) },
        }
    };
    let atr_k = num("atr_k", 1.5, 0.3, 10.0)?;
    let max_pct = num("max_pct", 3.0, 0.2, 50.0)?;
    let small_k = num("small_k", 0.5, 0.0, 5.0)?;
    let group_pct = num("group_pct", 5.0, 0.0, 100.0)?;
    let group = raw.get("mode").and_then(|m| m.as_str()) == Some("group");
    let delay = match raw.get("delay_sec") { None => 10, Some(v) => match int(v)? { Ok(i) => i.clamp(0, 600), Err(()) => 10 } };
    let onoff = if enabled { "켜짐" } else { "꺼짐" };
    if group {
        return Some(format!(
            "🛡 <b>자동 손절 {onoff}</b> · <b>묶음 손절 모드</b>\n\
같은 종목 · 같은 방향 포지션 전체에 <b>하나의 손절 가격</b>을 같이 겁니다\n\
• 그 가격에 닿으면 묶음 전체 손실 = 잔고의 <b>{}%</b>\n\
• 구간을 더 들어갈 때마다 손절 가격이 가까워져요 - 알림에 '남은 거리'가 보입니다\n\
• 진입하고 {delay}초 안에 직접 SL 을 걸면 그 포지션은 손대지 않음 (그 위험은 먼저 뺌)\n\
• 이미 그 가격을 지났으면 걸지 않고 알림만\n\n\
<i>바꾸기: /자동손절 합계 10 · /자동손절 개별 (포지션마다 ATR 방식) · /자동손절 켜기 · 끄기 · 대기 10</i>", g(group_pct)));
    }
    let gl = if group_pct != 0.0 {
        format!("• 같은 종목 · 같은 방향 묶음의 <b>합계 위험</b>(SL 이 다 걸리면 잃는 돈)이 잔고의 <b>{}%</b> 를 넘지 않게 새 포지션 SL 을 좁힘 (다다다 대비)\n", g(group_pct))
    } else {
        "• 합계 위험 한도: 꺼짐\n".into()
    };
    Some(format!(
        "🛡 <b>자동 손절 {onoff}</b>\n\
SL 없이 진입하면 <b>{delay}초</b> 뒤 서버가 SL 을 걸어 줍니다\n\
• 거리 = 1시간봉 ATR × <b>{}</b>\n\
• 그 거리에서 손실이 잔고의 <b>{}%</b> 를 넘으면 {}% 가 되는 거리로 좁힘\n\
• 좁힌 거리가 ATR × {} 보다 짧으면 '랏이 너무 큼' 경고\n\
{gl}• 직접 건 SL 은 건드리지 않음 · 이미 그 거리보다 더 손실 중이면 걸지 않고 알림만\n\n\
<i>바꾸기: /자동손절 켜기 · 끄기 · /자동손절 배수 0.6 · /자동손절 최대 3 · /자동손절 합계 5 (0 = 끄기) · /자동손절 대기 10\n\
구간매매(비중 1% · 손절 10%)면: /자동손절 묶음 10</i>", g(atr_k), g(max_pct), g(max_pct), g(small_k)))
}

// ── 🚫 /물타기 보기 (services/no_avg.py cmd 인자 없음) ──
pub fn symbol_groups(st: &Value) -> Option<Vec<(String, String)>> {
    sym_groups(st)
}

fn sym_groups(st: &Value) -> Option<Vec<(String, String)>> {
    let dflt = vec![("gold", "골드"), ("nasdaq", "나스닥"), ("oil", "오일"), ("btc", "비트")];
    match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|g| truthy(g.get("key")) && truthy(g.get("names"))) => {
            a.iter().map(|g| {
                let k = g.get("key")?.as_str()?.to_string();
                let l = match g.get("label") { Some(Value::String(s)) if !s.is_empty() => s.clone(), None | Some(Value::Null) | Some(Value::String(_)) => k.clone(), _ => return None };
                Some((k, l))
            }).collect()
        }
        _ => Some(dflt.into_iter().map(|(k, l)| (k.to_string(), l.to_string())).collect()),
    }
}

pub fn no_avg_view(st: &Value) -> Option<String> {
    use crate::pyfmt::{float, g};
    let raw = match st.get("no_avg") {
        Some(Value::Object(_)) => st["no_avg"].clone(),
        Some(v) if !truthy(Some(v)) => json!({}),
        None => json!({}),
        _ => return None,
    };
    // _num(v, lo, hi, d): float 실패면 d, 아니면 lo..hi
    let num = |v: Option<&Value>, lo: f64, hi: f64, d: f64| -> Option<f64> {
        match v {
            None => Some(d),
            Some(x) => match float(x)? { Ok(f) => Some(f.max(lo).min(hi)), Err(()) => Some(d) },
        }
    };
    let enabled = match raw.get("enabled") { None => false, v => truthy(v) };
    let mode = match raw.get("mode").and_then(|m| m.as_str()) { Some(m @ ("close" | "warn" | "lock")) => m, _ => "close" };
    let lock_min = num(raw.get("lock_min"), 1.0, 1440.0, 30.0)?.trunc() as i64;
    let allow_n = num(raw.get("allow_n"), 0.0, 20.0, 0.0)?.trunc() as i64;
    let combine_all = raw.get("combine").and_then(|m| m.as_str()) == Some("all");
    let pts_on = truthy(raw.get("pts_on"));
    let pct_on = truthy(raw.get("pct_on"));
    let pct = num(raw.get("pct"), 0.01, 100.0, 1.0)?;
    let ktr_on = truthy(raw.get("ktr_on"));
    let ktr = num(raw.get("ktr"), 0.01, 20.0, 0.5)?;
    let ktr_tf = match raw.get("ktr_tf").and_then(|m| m.as_str()) { Some(t @ ("2m" | "5m" | "10m" | "1h" | "2h")) => t, _ => "5m" };
    let max_on = truthy(raw.get("max_on"));
    let max_x = num(raw.get("max_x"), 0.1, 1000.0, 5.0)?;
    let mut pts: Vec<(String, f64)> = vec![("nasdaq".into(), 20.0), ("gold".into(), 3.0), ("oil".into(), 0.3), ("btc".into(), 300.0)];
    if let Some(Value::Object(m)) = raw.get("pts") {
        for (k, v) in m {
            let x = num(Some(v), 0.0, 1e7, 0.0)?;
            match pts.iter_mut().find(|p| &p.0 == k) { Some(p) => p.1 = x, None => pts.push((k.clone(), x)) }
        }
    }
    let pts: Vec<(String, f64)> = pts.into_iter().map(|(k, v)| (k, v.max(0.0).min(1e7))).collect();
    let groups_off: Vec<String> = match raw.get("groups") {
        Some(Value::Object(m)) => m.iter().filter(|(_, v)| !truthy(Some(v))).map(|(k, _)| k.clone()).collect(),
        _ => vec![],
    };
    let gl = sym_groups(st)?;
    let pget = |k: &str| pts.iter().find(|p| p.0 == k).map(|p| p.1).unwrap_or(0.0);
    let mut crit = Vec::new();
    if pts_on {
        crit.push(format!("포인트 {}", gl.iter().filter(|(k, _)| pget(k) > 0.0).map(|(k, l)| format!("{l} {}", g(pget(k)))).collect::<Vec<_>>().join(" · ")));
    }
    if pct_on {
        crit.push(format!("평가손실 잔고 {}%", g(pct)));
    }
    if ktr_on {
        crit.push(format!("KTR({ktr_tf}) {}배", g(ktr)));
    }
    let off: Vec<String> = gl.iter().filter(|(k, _)| groups_off.contains(k)).map(|(_, l)| l.clone()).collect();
    let mode_kr = match mode { "close" => "바로 청산", "warn" => "경고만", _ => "청산 + 종목 잠금" };
    let summary = [
        format!("방식: <b>{mode_kr}</b>{}", if mode == "lock" { format!(" ({lock_min}분)") } else { String::new() }),
        format!("손실 기준: 평균가보다 스프레드 넘게 밀림{}", if crit.is_empty() { String::new() } else { format!(" + {} 중 {} 넘을 때", crit.join(" / "), if combine_all { "모두" } else { "하나라도" }) }),
        if allow_n != 0 { format!("허용 횟수: 묶음마다 {allow_n}번") } else { "허용 횟수: 0번 (첫 물타기부터)".into() },
        if max_on { format!("최대 합계 랏: 비중 기준의 {}배", g(max_x)) } else { "최대 합계 랏: 안 씀".into() },
        format!("보는 종목: {}", if off.is_empty() { "전부".to_string() } else { format!("전부, 빼고 {}", off.join(" · ")) }),
    ].join("\n");
    Some(format!(
        "🚫 <b>물타기 차단 {}</b>\n{summary}\n\n\
· 이익 중일 때 더 들어가는 것(불타기) · 구간매매 주문은 손실 기준으로 막지 않아요\n\
· 막힐 때마다 스프레드만큼 작은 손실이 생겨요\n\n\
<i>바꾸기: /물타기 켜기 · 끄기\n\
/물타기 방식 청산 | 경고 | 잠금 30\n\
/물타기 허용 1 (묶음마다 N번까지 허용, 0 = 바로 막기)\n\
/물타기 포인트 나스닥 20 · /물타기 포인트 끄기\n\
/물타기 잔고 1 · /물타기 잔고 끄기\n\
/물타기 ktr 0.5 5m · /물타기 ktr 끄기\n\
/물타기 조건 모두 | 하나\n\
/물타기 합계 5 · /물타기 합계 끄기\n\
/물타기 종목 골드 끄기 | 켜기</i>", if enabled { "켜짐" } else { "꺼짐" }))
}

/// raw 설정에서 Python cfg() 처럼 숫자 하나 (없으면 기본 → 범위 · 못 읽으면 기본 · 애매하면 None)
fn cfg_num(raw: &Value, k: &str, d: f64, lo: f64, hi: f64) -> Option<f64> {
    match raw.get(k) {
        None => Some(d.max(lo).min(hi)),
        Some(v) => match crate::pyfmt::float(v)? { Ok(x) => Some(x.max(lo).min(hi)), Err(()) => Some(d) },
    }
}

fn section(st: &Value, k: &str) -> Option<Value> {
    match st.get(k) {
        Some(Value::Object(_)) => Some(st[k].clone()),
        Some(v) if !truthy(Some(v)) => Some(json!({})),
        None => Some(json!({})),
        _ => None,
    }
}

// ── 🧯 /손절없음 보기 (services/nosl_guard.py cmd 인자 없음) ──
pub fn nosl_view(st: &Value) -> Option<String> {
    use crate::pyfmt::{g, int};
    let raw = section(st, "nosl_guard")?;
    let enabled = match raw.get("enabled") { None => false, v => truthy(v) };
    let pct = cfg_num(&raw, "pct", 10.0, 1.0, 90.0)?;
    let step = cfg_num(&raw, "step", 10.0, 1.0, 50.0)?;
    let cd = match raw.get("countdown_sec") { None => 60, Some(v) => match int(v)? { Ok(i) => i.clamp(10, 600), Err(()) => 60 } };
    Some(format!(
        "🧯 <b>손절 없는 포지션 자동청산 {}</b>\n\
한 종목의 SL 없는 포지션 손실이 잔고의 <b>{}%</b>를 넘으면 🔴 긴급 알림 → <b>{cd}초</b> 안에 안 누르면 그 포지션만 청산\n\
✋ 버티기를 누르면 +{}%p 마다 다시 물어봄\n\n\
<i>바꾸기: /손절없음 켜기 · 끄기 · /손절없음 10 (%) · /손절없음 대기 60 (초)</i>",
        if enabled { "켜짐" } else { "꺼짐" }, g(pct), g(step)))
}

// ── 🎯 /트레일 보기 (services/trail_sl.py cmd 인자 없음) ──
pub fn trail_view(st: &Value) -> Option<String> {
    use crate::pyfmt::g;
    let raw = section(st, "trail_sl")?;
    let enabled = match raw.get("enabled") { None => false, v => truthy(v) };
    let notify = match raw.get("notify_trail") { None => false, v => truthy(v) };
    let be_r = cfg_num(&raw, "be_r", 1.0, 0.2, 10.0)?;
    let trail_k = cfg_num(&raw, "trail_k", 1.5, 0.0, 10.0)?;
    let r_atr_k = cfg_num(&raw, "r_atr_k", 1.5, 0.3, 10.0)?;
    cfg_num(&raw, "min_step_k", 0.1, 0.0, 2.0)?;
    Some(format!(
        "🎯 <b>이익 중 자동 스탑 {}</b>\n\
1) 이익이 <b>+{}R</b> 이 되면 SL 을 <b>본절</b>로 (진입가 + 수수료 · 스왑만큼 - 닿아도 순손익 0 근처)\n\
\x20\x20\x20R = 처음 SL 까지 거리 (SL 이 없으면 1시간봉 ATR × {})\n\
{}\
• 모든 포지션 · SL 은 이익 쪽으로만 · TP 는 그대로\n\
• 알림: 본절 이동 때 {}\n\
\n<i>/트레일 켜기 · 끄기 · /트레일 본절 1 · /트레일 거리 1.5 (0 = 본절만) · /트레일 알림 켜기 · 끄기</i>",
        if enabled { "켜짐" } else { "꺼짐" }, g(be_r), g(r_atr_k),
        if trail_k > 0.0 { format!("2) 그 뒤로는 가장 좋았던 가격에서 <b>1시간봉 ATR × {}</b> 뒤를 따라감\n", g(trail_k)) } else { "2) 트레일링 꺼짐 - 본절 이동만\n".to_string() },
        if notify { "· 트레일링 때마다" } else { "(트레일링은 조용히)" }))
}

// ── 🎯 /목표 보기 (services/profit_lock.py cmd 인자 없음) - 계좌마다 오늘 R ──
/// 거래일 (loss_limit.trading_day) = 뉴욕 시각 + 6시간의 날짜 = 브로커 시각 - 1시간의 날짜
fn trading_day(now_utc_s: i64) -> String {
    // 미국 서머타임이면 뉴욕 = UTC-4, 아니면 UTC-5 (브로커 오프셋 3 · 2 와 같은 날짜 규칙)
    let off = crate::lock_broker_off_s(now_utc_s);
    let t = now_utc_s + off - 3600;     // 브로커(UTC+3/+2) - 1시간 = 뉴욕 + 6시간
    let (y, m, d) = crate::lock::civil_from_days(t.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn target_view(st: &Value, data: &std::path::Path, accounts: &[(i64, String, bool)]) -> Option<String> {
    use crate::pyfmt::{float, g};
    let raw = section(st, "profit_lock")?;
    let enabled = match raw.get("enabled") { None => false, v => truthy(v) };
    let tr = cfg_num(&raw, "target_r", 3.0, 0.1, 100.0)?;
    let mut l = vec![
        format!("🎯 <b>오늘 목표 이익 잠금 {}</b> · 목표 <b>+{}R</b>", if enabled { "켜짐" } else { "꺼짐" }, g(tr)),
        format!("그날 이익이 +{}R (시작 평가금의 {}%) 에 닿으면 다음 거래일까지 새 진입을 막아요", g(tr), g(tr)),
        "들고 있는 포지션 평가손익도 포함 · 지금 포지션은 그대로 · 문구로 풀 수 없음".into(),
        String::new(),
    ];
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    let day = trading_day(now);
    for (id, num, archived) in accounts {
        if *archived {
            continue;
        }
        let s: Value = match std::fs::read(data.join("loss_limit").join(format!("{id}.json"))) {
            Err(_) => continue,
            Ok(b) => match serde_json::from_slice(&b) { Ok(v) => v, Err(_) => return None },
        };
        let Value::Object(o) = &s else { return None };
        if o.get("day").and_then(|d| d.as_str()) != Some(day.as_str()) || !o.contains_key("pct") {
            if o.get("day").map(|d| !d.is_string() && !d.is_null()).unwrap_or(false) {
                return None;
            }
            continue;
        }
        let pct = match o.get("pct") { Some(v) if truthy(Some(v)) => match float(v)? { Ok(x) => x, Err(()) => return None }, _ => 0.0 };
        let r = -pct;
        let bar = if truthy(o.get("profit_locked")) { "🔒 오늘 잠김".to_string() } else { format!("목표까지 {:.1}R", (tr - r).max(0.0)) };
        l.push(format!("• {num}: 오늘 {r:+.1}R · {bar}"));
    }
    l.push("\n<i>/목표 켜기 · 끄기 · /목표 3 (3R 로 바꾸기)</i>".into());
    Some(l.join("\n"))
}

// ── 📈 /체결차트 보기 (services/trade_chart.py cmd 인자 없음) ──
pub fn trade_chart_view(st: &Value) -> Option<String> {
    let raw = section(st, "trade_chart")?;
    let on = match raw.get("on") { None => true, v => truthy(v) };
    let all = ["2m", "3m", "5m", "10m", "1h", "2h", "4h"];
    let mut tfs: Vec<String> = Vec::new();
    match raw.get("tfs") {
        None => {}
        Some(v) if !truthy(Some(v)) => {}
        Some(Value::Array(a)) => {
            for t in a {
                match t {
                    Value::String(s) if all.contains(&s.as_str()) => tfs.push(s.clone()),
                    Value::Array(_) | Value::Object(_) => return None,      // Python: 목록 안 목록 → 오류
                    _ => {}
                }
            }
        }
        Some(Value::String(s)) => {
            for ch in s.chars() {                                     // Python 은 글자 하나씩 봄
                if all.contains(&ch.to_string().as_str()) {
                    tfs.push(ch.to_string());
                }
            }
        }
        _ => return None,
    }
    tfs.truncate(3);
    if tfs.is_empty() {
        tfs = vec!["5m".into(), "1h".into()];
    }
    Some(format!(
        "📈 <b>체결 차트</b> {} · 기본 {}\n\
진입 · 청산 때 근거방 글에 그림을 붙여서 (근거방이 없으면 체결 알림 방으로 그림만)\n\
형광녹색 20이평 · 흰색 볼린저(20,2 · 안쪽 채움) · 빨강 볼린저(4,4 시가) · 주황 120이평 · 회색 매물대 · 점선 박스 시가박스\n\
그림은 시간봉마다 한 칸씩 위아래로 합친 한 장 · 아래 버튼으로 맨 위 칸 시간봉을 바꿀 수 있어요.\n\
<i>/체결차트 5m 1h (1~3개) · /체결차트 끄기 · 켜기</i>",
        if on { "켜짐" } else { "꺼짐" }, tfs.join(" · ")))
}

// ── 🎯 /장기 보기 (services/ma_touch.py cmd 인자 없음) ──
pub fn ma_touch_view(st: &Value) -> Option<String> {
    use crate::pyfmt::g;
    let raw = section(st, "ma_touch")?;
    let enabled = match raw.get("enabled") { None => true, v => truthy(v) };
    let mut groups: Vec<String> = vec!["gold".into(), "nasdaq".into()];
    if let Some(Value::Array(a)) = raw.get("groups") {
        if !a.is_empty() {
            groups = a.iter().map(|x| x.as_str().map(|s| s.to_string())).collect::<Option<Vec<_>>>()?;
            groups.truncate(6);
        }
    }
    let mut tf: Vec<(String, String)> = vec![("gold".into(), "M3".into()), ("nasdaq".into(), "M5".into())];
    if let Some(Value::Object(m)) = raw.get("tf") {
        for (k, v) in m {
            if let Some(s) = v.as_str().filter(|s| *s == "M3" || *s == "M5") {
                match tf.iter_mut().find(|x| &x.0 == k) { Some(x) => x.1 = s.into(), None => tf.push((k.clone(), s.into())) }
            }
        }
    }
    let near = cfg_num(&raw, "near", 0.3, 0.0, 2.0)?;
    let stage = match raw.get("stage").and_then(|s| s.as_str()) { Some("near") => "다가올 때만", Some("touch") => "닿을 때만", _ => "다가올 때 · 닿을 때" };
    let h1 = match raw.get("h1") { None => true, v => truthy(v) };
    let night = match raw.get("night") { None => true, v => truthy(v) };
    let tfs: Vec<String> = groups.iter().map(|gk| {
        let t = tf.iter().find(|x| &x.0 == gk).map(|x| x.1.as_str()).unwrap_or("M5");
        format!("{} {}", crate::retrace::label(st, gk), if t == "M3" { "3분" } else { "5분" })
    }).collect();
    let oo = |b: bool| if b { "켜짐" } else { "꺼짐" };
    Some(format!(
        "🎯 <b>120이평 터치 알림 {}</b>\n{} · {stage} (다가옴 {}칸)\n1시간 같은 방향만 {} · 새벽 2~8시 쉼 {}\n\
<i>/장기 켜기 · 끄기 · /장기 골드 3분 · /장기 나스닥 5분 · /장기 다가옴 0.3 (칸 · 0이면 끔)\n\
/장기 터치만 · 다가옴만 · 둘다 · /장기 1시간 끄기 · 켜기 (반대 방향도 알림) · /장기 새벽 끄기 · 켜기</i>",
        oo(enabled), tfs.join(" · "), g(near), oo(h1), oo(night)))
}

// ── 📉📈 /쌍봉 보기 (services/double_pattern.py cmd 인자 없음) ──
pub fn double_view(st: &Value) -> Option<String> {
    use crate::pyfmt::g;
    let raw = section(st, "double_pattern")?;
    let enabled = match raw.get("enabled") { None => true, v => truthy(v) };
    let mut groups: Vec<String> = vec!["gold".into(), "nasdaq".into()];
    if let Some(Value::Array(a)) = raw.get("groups") {
        if !a.is_empty() {
            groups = a.iter().map(|x| x.as_str().map(|s| s.to_string())).collect::<Option<Vec<_>>>()?;
            groups.truncate(6);
        }
    }
    let kr = |t: &str| match t { "5m" => Some("5분"), "10m" => Some("10분"), "1h" => Some("1시간"), "2h" => Some("2시간"), _ => None };
    let mut tfs: Vec<&str> = vec!["1시간", "2시간"];
    if let Some(Value::Array(a)) = raw.get("tfs") {
        tfs = Vec::new();
        for t in a {
            match t {
                Value::String(s) => { if let Some(k) = kr(s) { tfs.push(k); } }
                Value::Array(_) | Value::Object(_) => return None,
                _ => {}
            }
        }
    }
    let tol = cfg_num(&raw, "tol", 0.3, 0.05, 2.0)?;
    let stage = match raw.get("stage").and_then(|s| s.as_str()) { Some("turn") => "꺾일 때만", Some("neck") => "넥라인 깨고 마감할 때만", _ => "꺾일 때 · 넥라인 깨고 마감할 때" };
    Some(format!(
        "📉📈 <b>더블탑 · 더블바텀 알림 {}</b>\n종목 {} · 시간봉 {}\n두 고점(저점) 차이 ATR {}배 안 · 알림: {stage}\n\
<i>/쌍봉 켜기 · 끄기 · /쌍봉 시간봉 5m 10m 1h 2h · /쌍봉 종목 골드 나스닥\n\
/쌍봉 기준 0.3 (두 고점 차이 ATR 배수) · /쌍봉 꺾임만 · 확정만 · 둘다</i>",
        if enabled { "켜짐" } else { "꺼짐" }, groups.join(", "), if tfs.is_empty() { "없음".to_string() } else { tfs.join(" · ") }, g(tol)))
}

// ── ⚠️ /역방향 보기 (services/countertrend.py cmd 인자 없음 · 설정은 data/countertrend.json) ──
pub fn countertrend_view(data: &std::path::Path) -> Option<String> {
    let f: Value = match std::fs::read(data.join("countertrend.json")) {
        Err(_) => json!({}),
        Ok(b) => match serde_json::from_slice::<Value>(&b) { Ok(v @ Value::Object(_)) => v, Ok(_) => return None, Err(_) => json!({}) },
    };
    let enabled = match f.get("enabled") { None => true, v => truthy(v) };
    let mult = match f.get("mult") { None => 1.0, Some(Value::Number(n)) => n.as_f64()?, Some(Value::Bool(b)) => *b as i64 as f64, _ => return None };
    let m = if f.get("mult").map(|v| v.is_boolean()).unwrap_or(false) { if mult != 0.0 { "1".to_string() } else { "0".to_string() } } else { crate::pyfmt::g(mult) };
    Some(format!(
        "⚠️ <b>역방향 진입 경고</b>: {}\n\
오늘 시작가(아시아장)에서 <b>{m} KTR</b> 넘게 반대로 간 뒤, 5분 20이평도 반대인데 들어가면 진입 알림 맨 위에 경고 줄을 붙입니다. (3 KTR 넘으면 '크게')\n\
<i>지난 1년 이런 진입은 손실, 나머지 진입은 이익이었어요</i>\n\
<i>/역방향 끄기 · /역방향 켜기 · /역방향 2 (기준 KTR 배수)</i>",
        if enabled { "켜짐" } else { "꺼짐" }))
}

/// ma_touch.cfg() 의 groups · tf (설정 바꾸기에 씀)
pub fn ma_touch_cfg_groups_tf(st: &Value) -> Option<(Vec<String>, Vec<(String, String)>)> {
    let raw = section(st, "ma_touch")?;
    let mut groups: Vec<String> = vec!["gold".into(), "nasdaq".into()];
    if let Some(Value::Array(a)) = raw.get("groups") {
        if !a.is_empty() {
            groups = a.iter().map(|x| x.as_str().map(|s| s.to_string())).collect::<Option<Vec<_>>>()?;
            groups.truncate(6);
        }
    }
    let mut tf: Vec<(String, String)> = vec![("gold".into(), "M3".into()), ("nasdaq".into(), "M5".into())];
    if let Some(Value::Object(m)) = raw.get("tf") {
        for (k, v) in m {
            if let Some(s) = v.as_str().filter(|s| *s == "M3" || *s == "M5") {
                match tf.iter_mut().find(|x| &x.0 == k) { Some(x) => x.1 = s.into(), None => tf.push((k.clone(), s.into())) }
            }
        }
    }
    Some((groups, tf))
}
