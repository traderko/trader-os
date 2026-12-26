//! 💬 텔레그램 버튼 중 Rust 가 직접 처리하는 것 (services/telegram_live.py handle_update 의 callback_query 와 같음)
//!   fx:  /원화 켜기 · 끄기 버튼 (저장은 Python /internal/save)
//!   al:  /중요도 알림마다 중요도 바꾸기 · 쪽 넘기기 (시험 al:t 는 Python)
//!   ar:  /알림방 알림마다 방 바꾸기 · 쪽 넘기기
//!   hp:  /도움말 문서 버튼
//!   메인 대화방 버튼만 · 모르는 것 · 애매한 것은 None → Python 이 원래대로

use serde_json::{json, Value};

pub struct Btn {
    pub answer: String,
    pub edit: Option<(String, Value)>,
    pub send: Option<(String, Option<Value>)>,   // 새 메시지로 보낼 것 (lv:menu)
    pub help: bool,          // 📖 도움말: 링크 미리보기 끔 · 못 고치면 새로 보냄 (telegram_help.button)
}

async fn save(data: &std::path::Path, http: &reqwest::Client, py: &str, body: Value) -> Option<()> {
    let d = data.to_path_buf();
    let b2 = body.clone();
    match tokio::task::spawn_blocking(move || crate::saves::local(&d, &b2)).await {
        Ok(crate::saves::Saved::Ok(_)) => return Some(()),
        Ok(crate::saves::Saved::Bad(_)) => return None,
        _ => {}
    }
    if crate::nopy() {
        return None;
    }
    let r = http.post(format!("{py}/internal/save")).json(&body).timeout(std::time::Duration::from_secs(15)).send().await.ok()?;
    r.status().is_success().then_some(())
}

fn settings(data: &std::path::Path) -> Option<Value> {
    match std::fs::read(data.join("settings.json")) {
        Ok(b) => serde_json::from_slice(&b).ok(),
        Err(_) => Some(Value::Null),
    }
}

/// (대화방, 버튼 data) → 처리했으면 Some
pub async fn handle(data: &std::path::Path, http: &reqwest::Client, py: &str, d: &str, alert_ok: bool) -> Option<Btn> {
    if d == "live:refresh" && crate::lvl::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        crate::lvl::force();                             // 🔄 실시간 현황 새로고침 (telegram_live self.force.set())
        return Some(Btn { answer: "갱신합니다".into(), edit: None, help: false, send: None });
    }
    if let Some(rest) = d.strip_prefix("fx:") {
        let (key, on, msg) = match rest {
            "s1" => ("krw_sltp", true, "예상 SL·TP 원화를 켰습니다"),
            "s0" => ("krw_sltp", false, "예상 SL·TP 원화를 껐습니다"),
            x if x.starts_with('s') => ("krw_sltp", false, "예상 SL·TP 원화를 껐습니다"),
            "b1" => ("krw_balance", true, "잔고 원화 표시를 켰습니다"),
            x if x.starts_with('b') => ("krw_balance", false, "잔고 원화 표시를 껐습니다"),
            "1" => ("krw", true, "원화 표시를 켰습니다"),
            _ => ("krw", false, "원화 표시를 껐습니다"),
        };
        save(data, http, py, json!({"mod": "fx", "patch": {key: on}})).await?;
        return Some(Btn { answer: msg.into(), edit: None, help: false, send: None });
    }
    if d.starts_with("ph:") {
        // 📝 /문구 종류 · 목록 보기 (src/tgguide.rs) - 바꾸는 버튼은 Python (잠금 중 막기 포함)
        let e = crate::tgguide::ph_button(data, d)?;
        return Some(Btn { answer: String::new(), edit: Some(e), help: true, send: None });
    }
    if d.starts_with("gd:") {
        // 📌 /지침 목록 쪽 넘기기 · 규칙 · 무작위 설정 화면 · 🎲 (src/tgguide.rs) - 바꾸는 버튼은 Python
        let e = crate::tgguide::button(data, d)?;
        return Some(Btn { answer: String::new(), edit: Some(e), help: true, send: None });
    }
    if d.starts_with("rp:") {
        // 📅 /손익 · /통계 기간 · 계좌 · 화면 바꾸기 (src/rp.rs)
        let (v, c, acc) = crate::rp::parse_btn(d);
        let now = crate::tgev::now_s().floor() as i64;
        let e = crate::rp::view(data, http, &v, &c, acc, now).await?;
        return Some(Btn { answer: String::new(), edit: Some(e), help: true, send: None });
    }
    if d.starts_with("ow:") {
        // 📏 /원웨이 지난 날짜 ◀ ▶ · 새로고침 (src/ow.rs) - 시간봉 · 알림 켜기 끄기는 Python
        let e = crate::ow::button(data, http, d, crate::ow::btn_now()).await?;
        return Some(Btn { answer: String::new(), edit: Some(e), help: true, send: None });
    }
    if d.starts_with("ev:") {
        // 📅 /지표 주요만 · 전체 · 새로고침 (src/tgev.rs)
        let key_only = d == "ev:key";
        let v = crate::tgev::view(data, key_only, crate::tgev::now_s())?;
        return Some(Btn { answer: (if key_only { "주요 지표만" } else { "전체" }).into(), edit: Some(v), help: true, send: None });
    }
    if let Some(rest) = d.strip_prefix("al:") {
        if !alert_ok {
            return None;
        }
        let parts: Vec<&str> = rest.split(':').collect();
        let pint = |s: &str| -> Option<i64> { let t = s.trim(); if t.is_empty() { None } else { t.parse().ok() } };
        if parts[0] == "c" && parts.len() >= 3 {
            let k = parts[1..parts.len() - 1].join(":");
            let page = pint(parts[parts.len() - 1])?;
            let st = settings(data)?;
            let cur = crate::alerts::level_now(&st, &k)?;
            let nxt = crate::alerts::next_level(&cur);
            save(data, http, py, json!({"mod": "alerts", "patch": {"levels": {k: nxt}}})).await?;
            let v = crate::alerts::view_page(&settings(data)?, page)?;
            return Some(Btn { answer: crate::alerts::level_label(nxt).into(), edit: Some(v), help: false, send: None });
        }
        if parts[0] == "p" && parts.len() >= 2 {
            let page = pint(parts[1])?;
            let v = crate::alerts::view_page(&settings(data)?, page)?;
            return Some(Btn { answer: String::new(), edit: Some(v), help: false, send: None });
        }
        return None;
    }
    if let Some(rest) = d.strip_prefix("bo:") {
        if !crate::bob::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let p: Vec<&str> = rest.split(':').collect();
        let mut ans = String::new();
        if p.len() >= 2 && p[0] == "tf" && crate::bob::TFS.iter().any(|t| t.0 == p[1]) {
            let c = crate::bob::view_cfg(data);
            let on = !c.tfs.iter().any(|x| x.0 == p[1] && x.1);
            save(data, http, py, json!({"mod": "breakout", "patch": {"tfs": {p[1]: on}}})).await?;
            ans = format!("{} {}", crate::bob::tf_kr(p[1]), if on { "켬" } else { "끔" });
        } else if p.len() >= 2 && p[0] == "all" {
            save(data, http, py, json!({"mod": "breakout", "patch": {"alert_all": p[1] == "1"}})).await?;
            ans = (if p[1] == "1" { "모든 BOB 알림" } else { "반대 포지션일 때만 알림" }).into();
        } else if p.len() >= 2 && p[0] == "on" {
            save(data, http, py, json!({"mod": "breakout", "patch": {"enabled": p[1] == "1"}})).await?;
            ans = (if p[1] == "1" { "켬" } else { "끔" }).into();
        }
        let t = crate::bob::status_text(data, http).await?;
        let kb = crate::bob::markup(&crate::bob::view_cfg(data));
        return Some(Btn { answer: ans, edit: Some((t, kb)), help: true, send: None });
    }
    if let Some(name) = d.strip_prefix("hp:") {
        let v = if name == "README" { crate::tgcmd::help_index() } else { crate::help::view(name) };
        return Some(Btn { answer: String::new(), edit: Some(v), help: true, send: None });
    }
    if d.starts_with("upd:") {
        // ⬆️ 업데이트 버튼 (src/rupdate.rs) - data/rust_update.on 일 때만
        let b = crate::rupdate::tg_button(data, http, py, d)?;
        return Some(Btn { answer: b.answer, edit: b.edit.map(|t| (h(&t), json!({"inline_keyboard": []}))), help: false, send: b.send.map(|(t, k)| (t, Some(k))) });
    }
    if d.starts_with("lk:") && crate::selflock::on(data) {
        // 🔒 스스로 잠그기 버튼 (src/selflock.rs) - 꺼진 채 (data/rust_selflock.on)
        return Some(match crate::selflock::button(data, http, py, d).await? {
            crate::selflock::Btn::Send(t, kb) => Btn { answer: String::new(), edit: None, help: false, send: Some((t, kb)) },
            crate::selflock::Btn::Edit(t, kb, ans) => Btn { answer: ans, edit: Some((t, kb.unwrap_or(json!({"inline_keyboard": []})))), help: true, send: None },
            crate::selflock::Btn::Nothing => Btn { answer: String::new(), edit: None, help: false, send: None },
        });
    }
    if d == "lv:menu" && crate::tgset::lv_rust(data) {
        return Some(Btn { answer: String::new(), edit: None, help: false, send: Some({ let (t, k) = crate::tgset::live_menu(&settings(data)?); (t, Some(k)) }) });
    }
    if d.starts_with("lv:") && d != "lv:menu" && crate::tgset::lv_rust(data) {
        // ⚙️ 실시간 현황에 보일 것 켜고 끄기 · 위치 (telegram_live.show_button) - 현황은 Rust 가 고치는 중
        let (ans, edit) = crate::tgset::lv_button(data, d).await?;
        return Some(Btn { answer: ans, edit, help: false, send: None });
    }
    if d == "simoff" && !data.join("rust_sim.off").exists() {
        // 🙈 체결 알림의 [배수 시뮬레이션 끄기] - 버튼 줄 빼기는 src/tg.rs
        crate::tgset::direct(data, &json!({"telegram": {"trade_sim": false}}))?.ok()?;
        return Some(Btn { answer: "🙈 배수 시뮬레이션을 껐어요 - 다시 켜려면 /sim 켜기".into(), edit: None, help: false, send: None });
    }
    if let Some(rest) = d.strip_prefix("ar:") {
        let parts: Vec<&str> = rest.split(':').collect();
        let pint = |s: &str| -> Option<i64> { let t = s.trim(); if t.is_empty() { None } else { t.parse().ok() } };
        if parts[0] == "c" && parts.len() == 3 {
            let (i, page) = (pint(parts[1])?, pint(parts[2])?);
            let (k, val, label) = crate::alerts::rooms_cycle(&settings(data)?, i)?;
            save(data, http, py, json!({"mod": "room_route", "patch": {k: val}})).await?;
            let v = crate::alerts::rooms_view_page(&settings(data)?, page)?;
            return Some(Btn { answer: label, edit: Some(v), help: false, send: None });
        }
        if parts[0] == "p" && parts.len() >= 2 {
            let page = pint(parts[1])?;
            let v = crate::alerts::rooms_view_page(&settings(data)?, page)?;
            return Some(Btn { answer: String::new(), edit: Some(v), help: false, send: None });
        }
        return None;
    }
    None
}

fn h(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
