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
const DEFAULT_OFF: [&str; 10] = ["oneway", "zone", "ktr_brief", "scenario", "regime", "forecast", "edge_table", "retrace", "double_pattern", "weather"];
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
    let level = |k: &str| -> String {
        match lv.get(k).and_then(|x| x.as_str()) {
            Some(l) if LEVELS.contains(&l) => l.to_string(),
            _ => default_level(k).to_string(),
        }
    };
    let n = CATEGORIES.len();
    let pages = (n - 1) / PER + 1;
    let mut rows: Vec<Value> = Vec::new();
    for (k, label, _, _) in CATEGORIES.iter().take(PER) {
        let l = level(k);
        let head = level_kr(&l).split(' ').next().unwrap_or("");
        let t: String = format!("{head} {label}").chars().take(60).collect();
        rows.push(json!([{"text": t, "callback_data": format!("al:c:{k}:0")}]));
    }
    let mut nav = vec![json!({"text": format!("1/{pages}"), "callback_data": "al:p:0"})];
    if pages > 1 {
        nav.push(json!({"text": "▶", "callback_data": "al:p:1"}));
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
