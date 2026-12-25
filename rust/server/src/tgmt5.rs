//! 🔁 텔레그램 MT5 재시작 버튼 (services/telegram_mt5.py 를 옮김) - 실시간 현황 · EA 끊김 알림의 [🔁 MT5 재시작]
//!   mt5:ask[:<계좌id>]  → 확인 메시지 (계좌가 여럿이면 고르기)
//!   mt5:go:<계좌id>     → 재시작 (src/acct.rs restart), 끝나면 결과 알림
//!   mt5:no              → 버튼 지우기
//! 안전장치는 Python 과 같음: 등록된 대화에서만(tg.rs) · 한 번 더 확인 · 잠금 중 거절 · 이미 켜는 중이면 거절
//! Rust 가 계좌 MT5 를 켜고 끄지 않는 서버(acct::on 아님)면 None → Python 이 원래대로

use serde_json::{json, Value};
use std::path::Path;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// (id, 번호, 이름)
fn accounts(data: &Path) -> Option<Vec<(i64, String, String)>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut q = c.prepare("SELECT id, account_number, label FROM accounts WHERE lock_enabled = 1 ORDER BY id").ok()?;
    let rows = q.query_map([], |r| {
        let n: rusqlite::types::Value = r.get(1)?;
        Ok((r.get::<_, i64>(0)?,
            match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, _ => String::new() },
            r.get::<_, Option<String>>(2)?.unwrap_or_default()))
    }).ok()?.filter_map(|x| x.ok()).collect();
    Some(rows)
}

/// telegram_mt5._lock_reason - "" 이면 안 잠김
fn lock_reason(data: &Path, aid: i64) -> String {
    let st = rusqlite::Connection::open(data.join("traderos.db")).ok().and_then(|c| crate::lockx::full_state(data, &c, aid));
    let Some(st) = st else { return "잠금 상태 확인 실패".into() };
    if !crate::pyfmt::truthy(st.get("locked")) {
        return String::new();
    }
    let r = st.get("reason").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let names = [("session_window", "집중 구간"), ("restricted_window", "정기 재확인"), ("consec_loss", "연속 손절"), ("manual", "수동/손실 한도 잠금")];
    names.iter().find(|(k, _)| r.starts_with(k)).map(|(_, v)| v.to_string()).unwrap_or(if r.is_empty() { "잠금".into() } else { r })
}

async fn call(tg: &reqwest::Client, base: &str, token: &str, method: &str, body: Value) {
    let _ = tg.post(format!("{base}/bot{token}/{method}")).json(&body).timeout(std::time::Duration::from_secs(15)).send().await;
}

/// 처리했으면 Some(버튼 답)
#[allow(clippy::too_many_arguments)]
pub async fn button(data: &Path, http: &reqwest::Client, tg: &reqwest::Client, base: &str, token: &str, cid: &str, mid: &Value, d: &str) -> Option<String> {
    if !crate::acct::on(data) {
        return None;
    }
    let parts: Vec<&str> = d.split(':').collect();
    let act = parts.get(1).copied().unwrap_or("");
    let dd = data.to_path_buf();
    let accs = tokio::task::spawn_blocking(move || accounts(&dd)).await.ok()??;
    match act {
        "ask" => {
            let aid = parts.get(2).and_then(|x| x.parse::<i64>().ok());
            let targets: Vec<_> = accs.iter().filter(|a| aid.map(|i| i == a.0).unwrap_or(true)).collect();
            if targets.is_empty() {
                return Some("MT5 실행이 켜진 계좌가 없습니다".into());
            }
            let mut kb: Vec<Value> = targets.iter().map(|(id, num, label)| {
                let l = if label.is_empty() { String::new() } else { format!("{label} · ") };
                json!([{"text": format!("✅ {l}{num} 재시작"), "callback_data": format!("mt5:go:{id}")}])
            }).collect();
            kb.push(json!([{"text": "취소", "callback_data": "mt5:no"}]));
            crate::tg::send(tg, base, token, cid,
                "🔁 <b>MT5 재시작</b>\nMT5 를 정상 종료한 뒤 다시 띄우고 tradeLock EA·워커를 다시 붙입니다 (30초~1분).\n포지션·주문은 그대로입니다. 잠금 중에는 할 수 없습니다.",
                Some(json!({"inline_keyboard": kb}))).await;
            Some(String::new())
        }
        "no" => {
            call(tg, base, token, "editMessageReplyMarkup", json!({"chat_id": cid, "message_id": mid, "reply_markup": {"inline_keyboard": []}})).await;
            Some("취소했습니다".into())
        }
        "go" => {
            let aid: i64 = parts.get(2)?.parse().ok()?;
            let Some((_, num, _)) = accs.iter().find(|a| a.0 == aid).cloned() else { return Some("MT5 실행이 켜진 계좌가 아닙니다".into()) };
            let dd = data.to_path_buf();
            let why = tokio::task::spawn_blocking(move || lock_reason(&dd, aid)).await.unwrap_or_else(|_| "잠금 상태 확인 실패".into());
            if !why.is_empty() {
                let w: String = why.chars().take(40).collect();
                return Some(format!("잠금 중이라 재시작하지 않습니다 ({w}) - 풀린 뒤 다시").chars().take(190).collect());
            }
            if crate::acct::is_starting(aid) {
                return Some("이미 켜는 중입니다".into());
            }
            println!("[rs tg] 🔁 텔레그램 버튼으로 MT5 재시작 (account_id={aid})");
            crate::acct::bg(data, http, aid, "restart_terminal");
            call(tg, base, token, "editMessageText", json!({"chat_id": cid, "message_id": mid, "parse_mode": "HTML",
                "text": format!("🔁 <b>{}</b> MT5 재시작 중… 끝나면 알려 드립니다.", esc(&num))})).await;
            let (d2, tg2, b2, t2, c2) = (data.to_path_buf(), tg.clone(), base.to_string(), token.to_string(), cid.to_string());
            tokio::spawn(async move { follow(&d2, &tg2, &b2, &t2, &c2, aid, &num).await });
            Some("재시작합니다".into())
        }
        _ => None,
    }
}

/// telegram_mt5._follow - 끝나길 기다렸다가 결과 + EA 버전
async fn follow(data: &Path, tg: &reqwest::Client, base: &str, token: &str, cid: &str, aid: i64, num: &str) {
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    for _ in 0..60 {
        if !crate::acct::is_starting(aid) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
    if let Some((_, e)) = crate::acct::state().1.into_iter().find(|(a, _)| *a == aid) {
        let e: String = esc(&e).chars().take(300).collect();
        crate::tg::send(tg, base, token, cid, &format!("❌ {} MT5 재시작 실패: {e}", esc(num)), None).await;
        return;
    }
    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
    let vi = crate::ea::version_info(data, aid);
    let st = crate::ea::state(data, aid, crate::acct::started_at());
    let mut ea = if st.get("state").and_then(|x| x.as_str()) == Some("ok") { "EA 연결됨".to_string() } else { "EA 아직 연결 안 됨 (조금 더 기다려 보세요)".to_string() };
    let dup = vi.get("dup").and_then(|x| x.as_bool()).unwrap_or(false);
    if let Some(v) = vi.get("version").and_then(|x| x.as_str()).filter(|x| !x.is_empty()) {
        ea += &format!(" · v{v}");
        if vi.get("outdated").and_then(|x| x.as_bool()).unwrap_or(false) && !dup {
            ea += &format!(" (최신 v{} 아님)", vi.get("latest").and_then(|x| x.as_str()).unwrap_or(""));
        }
    }
    if dup {
        ea += " · ⚠️ 예전 EA 도 같이 돌고 있음 (다른 차트나 다른 PC 의 MT5 - 그 EA 를 빼야 함)";
    }
    crate::tg::send(tg, base, token, cid, &format!("✅ {} MT5 재시작 끝 · {}", esc(num), esc(&ea)), None).await;
    crate::lvl::force();
}
