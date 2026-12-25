//! 💬 Python 만 하던 텔레그램 버튼들 (Python 없이 켰을 때 안 되던 것 - 2026-12 전수조사)
//!   ua:  🔴 긴급 알림 [✅ 확인] (alert_level.ack)          la:  손실회피 체크 예 · 아니오 (la_answer.button)
//!   nsl: 손절 없는 포지션 [✋ 버티기] [🗡 지금 청산] (nosl_guard.decide - 워커가 data/nosl_guard/<id>.json 을 읽음)
//!   ac:  /계좌 기본 계좌 · MT5 켜고 끄기 (telegram_accounts.button)   al:t  긴급 알림 시험
//!   fc:  오늘 장 예측 - 내 예측 (forecast.button)           jr:  /일지 나쁜순 번호 → 그 묶음 그림
//!   ow:tf · ow:on  /원웨이 시간봉 · 알림 켜기 끄기       ad:c  추가 리밋 취소
use crate::tgtag::Ctx;
use serde_json::{json, Value};
use std::path::Path;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

async fn call(c: &Ctx<'_>, method: &str, body: Value) -> Option<Value> {
    c.tg.post(format!("{}/bot{}/{method}", c.base, c.token)).json(&body).timeout(std::time::Duration::from_secs(20)).send().await.ok()?.json().await.ok()
}

async fn edit(c: &Ctx<'_>, cid: &str, mid: &Value, text: &str, kb: Option<Value>) {
    let mut b = json!({"chat_id": cid, "message_id": mid, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true});
    if let Some(k) = &kb {
        b["reply_markup"] = k.clone();
    }
    let r = call(c, "editMessageText", b).await;
    let ok = r.as_ref().and_then(|v| v.get("ok")).and_then(|x| x.as_bool()).unwrap_or(false);
    let nm = r.as_ref().map(|v| v.get("description").map(|d| d.to_string()).unwrap_or_default().contains("not modified")).unwrap_or(false);
    if !ok && !nm {
        crate::tg::send(c.tg, c.base, c.token, cid, text, kb).await;
    }
}

/// 메시지 버튼 중 prefix 로 시작하는 줄 빼기
async fn drop_rows(c: &Ctx<'_>, cid: &str, msg: &Value, prefix: &str) {
    let rows: Vec<Value> = msg.get("reply_markup").and_then(|r| r.get("inline_keyboard")).and_then(|k| k.as_array()).cloned().unwrap_or_default()
        .into_iter().filter(|r| !r.as_array().map(|bs| bs.iter().any(|b| b.get("callback_data").and_then(|x| x.as_str()).map(|x| x.starts_with(prefix)).unwrap_or(false))).unwrap_or(false)).collect();
    call(c, "editMessageReplyMarkup", json!({"chat_id": cid, "message_id": msg.get("message_id"), "reply_markup": {"inline_keyboard": rows}})).await;
}

fn db(data: &Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open(data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    Some(c)
}

// ── la: 손실회피 체크 ──
fn la_markup(tok: &str, chosen: &str) -> Value {
    let mark = |v: &str| if chosen == v { "✅ " } else { "" };
    json!({"inline_keyboard": [[{"text": format!("{}예 (잃기 싫어서)", mark("yes")), "callback_data": format!("la:{tok}:y")},
                                 {"text": format!("{}아니오 (계획대로)", mark("no")), "callback_data": format!("la:{tok}:n")}]]})
}

/// la_answer._expand - 알림에 담긴 거래 + 이어서 체결된 같은 종목 · 방향 거래 → 저장
fn la_save(data: &Path, ids: &[i64], val: &str) -> Result<usize, String> {
    let c = db(data).ok_or("DB")?;
    let gap = crate::settings::get(data).ok().and_then(|st| st.get("guidelines").and_then(|g| g.get("entry_gap_sec")).and_then(|v| v.as_f64())).unwrap_or(60.0);
    let mut out: std::collections::BTreeSet<i64> = Default::default();
    let mut groups: Vec<(i64, String, String)> = vec![];
    for id in ids {
        if let Ok((a, s, p)) = c.query_row("SELECT account_id, symbol, position FROM trades WHERE id = ?", [id],
                                          |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get::<_, Option<String>>(2)?.unwrap_or_default()))) {
            out.insert(*id);
            if !groups.contains(&(a, s.clone(), p.clone())) {
                groups.push((a, s, p));
            }
        }
    }
    if out.is_empty() {
        return Ok(0);
    }
    let idl = out.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",");
    for (a, s, p) in &groups {
        let Ok(start) = c.query_row(&format!("SELECT min(open_time) FROM trades WHERE id IN ({idl}) AND account_id = ? AND symbol = ? AND position = ? AND open_time IS NOT NULL"),
                                    rusqlite::params![a, s, p], |r| r.get::<_, Option<String>>(0)) else { continue };
        let Some(start) = start else { continue };
        let mut q = c.prepare("SELECT id, (julianday(open_time) - julianday(?1)) * 86400.0 FROM trades WHERE account_id = ?2 AND symbol = ?3 AND position = ?4 \
                               AND julianday(open_time) >= julianday(?1) AND julianday(open_time) <= julianday(?1) + 0.25 ORDER BY open_time").map_err(|e| e.to_string())?;
        let rows: Vec<(i64, f64)> = q.query_map(rusqlite::params![start, a, s, p], |r| Ok((r.get(0)?, r.get::<_, Option<f64>>(1)?.unwrap_or(0.0)))).map_err(|e| e.to_string())?.filter_map(|x| x.ok()).collect();
        let mut last: Option<f64> = None;
        for (id, t) in rows {
            if last.map(|l| t - l <= gap).unwrap_or(true) {
                out.insert(id);
                last = Some(t);
            } else {
                break;
            }
        }
    }
    let idl = out.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",");
    c.execute(&format!("UPDATE trades SET loss_aversion = ? WHERE id IN ({idl})"), [val]).map_err(|e| e.to_string())?;
    Ok(out.len())
}

// ── nsl: 손절 없는 포지션 결정 ──
fn nsl_decide(data: &Path, aid: i64, sym: &str, decision: &str) -> bool {
    let p = data.join("nosl_guard").join(format!("{aid}.json"));
    let Ok(b) = std::fs::read(&p) else { return false };
    let Ok(mut st) = serde_json::from_slice::<Value>(&b) else { return false };
    let Some(s) = st.get_mut(sym).and_then(|x| x.as_object_mut()) else { return false };
    if !crate::pyfmt::truthy(s.get("deadline")) {
        return false;
    }
    s.insert("decision".into(), json!(decision));
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&st).unwrap_or_default()).is_ok() && std::fs::rename(&tmp, &p).is_ok()
}

/// (번호, 이름, MT5 켜짐)
fn account(data: &Path, id: i64) -> Option<(String, bool)> {
    let c = db(data)?;
    c.query_row("SELECT account_number, lock_enabled FROM accounts WHERE id = ?", [id], |r| {
        let n: rusqlite::types::Value = r.get(0)?;
        Ok((match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, _ => String::new() }, r.get::<_, Option<bool>>(1)?.unwrap_or(false)))
    }).ok()
}

async fn ac_view(c: &Ctx<'_>, cid: &str, mid: &Value, head: &str) {
    let d = c.data.to_path_buf();
    let v = tokio::task::spawn_blocking(move || crate::tgx::accounts_view(&d)).await.ok().flatten();
    if let Some((t, kb)) = v {
        edit(c, cid, mid, &format!("{head}{t}"), Some(kb)).await;
    }
}

/// 처리했으면 Some(버튼 답)
pub async fn button(c: &Ctx<'_>, cid: &str, d: &str, msg: &Value) -> Option<String> {
    let mid = msg.get("message_id").cloned().unwrap_or(Value::Null);
    let p: Vec<&str> = d.split(':').collect();
    let data = c.data;
    match p[0] {
        "ua" => {
            let id = &d[3..];
            if !id.is_empty() && id.chars().all(|ch| ch.is_ascii_alphanumeric()) {
                let _ = std::fs::remove_file(data.join("urgent").join(format!("{id}.json")));
            }
            drop_rows(c, cid, msg, "ua:").await;
            Some("✅ 확인했어요 - 다시 알림을 멈춥니다".into())
        }
        "la" => {
            if p.len() != 3 || !["y", "n"].contains(&p[2]) {
                return Some("알 수 없는 버튼입니다".into());
            }
            let val = if p[2] == "y" { "yes" } else { "no" };
            let ids = crate::tgtag::decode(p[1]);
            if ids.is_empty() {
                return Some("거래 번호를 읽지 못했습니다".into());
            }
            let (d2, v2) = (data.to_path_buf(), val.to_string());
            match tokio::task::spawn_blocking(move || la_save(&d2, &ids, &v2)).await.ok()? {
                Ok(0) => Some("거래를 찾지 못했습니다 (지워졌을 수 있어요)".into()),
                Ok(_) => {
                    call(c, "editMessageReplyMarkup", json!({"chat_id": cid, "message_id": mid, "reply_markup": la_markup(p[1], val)})).await;
                    Some(format!("🧠 '{}'로 기록했어요 - 거래내역에 표시됩니다", if val == "yes" { "예" } else { "아니오" }))
                }
                Err(e) => Some(format!("실패: {e}").chars().take(190).collect()),
            }
        }
        "nsl" => {
            let parts: Vec<&str> = d.splitn(4, ':').collect();
            if parts.len() < 4 || !parts[2].chars().all(|ch| ch.is_ascii_digit()) || parts[2].is_empty() {
                return Some("잘못된 버튼".into());
            }
            let keep = parts[1] == "keep";
            if !nsl_decide(data, parts[2].parse().ok()?, parts[3], if keep { "keep" } else { "now" }) {
                return Some("이미 끝난 알림이에요 (청산됐거나 취소됨)".into());
            }
            Some(if keep { "✋ 이번엔 버팁니다 - 더 커지면 다시 물어요" } else { "🗡 지금 청산합니다 (2초 안에)" }.into())
        }
        "al" if p.get(1) == Some(&"t") => {
            let nc = crate::notify::Ctx { data, http: c.http, py: c.py };
            crate::notify::push(&nc, "🔔 긴급 알림 시험", "이렇게 보입니다. [✅ 확인] 을 누르면 다시 알림이 멈춥니다.", &json!({"type": "__test_urgent"}), None).await;
            Some("긴급 알림 시험을 보냈어요".into())
        }
        "fc" => {
            let allowed = |k: &str, v: &str| match k { "size" => ["big", "mid", "small"].contains(&v), "shape" => ["trend", "mid", "box"].contains(&v), "dir" => ["up", "down", "none"].contains(&v), _ => false };
            if p.len() != 4 || !allowed(p[2], p[3]) {
                return Some("잘못된 버튼".into());
            }
            let (d2, g, k, v) = (data.to_path_buf(), p[1].to_string(), p[2].to_string(), p[3].to_string());
            let r = tokio::task::spawn_blocking(move || crate::fc::set_mine(&d2, &g, &[(k, v)], None)).await.ok()?;
            Some(match r {
                Ok(m) => {
                    let st = crate::settings::get(data).unwrap_or(Value::Null);
                    let lab = crate::views::glabel_pub(&st, p[1]).map(|v| crate::settings::py_str(&v)).unwrap_or_else(|| p[1].to_string());
                    let kr = |map: &[(&str, &str)], k: &str| map.iter().find(|x| x.0 == k).map(|x| x.1.to_string()).unwrap_or_else(|| k.to_string());
                    let s = |k: &str| m.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                    format!("✍️ {lab} 내 예측: {} · {} · {}", kr(&[("big", "큰 장"), ("mid", "보통"), ("small", "작은 장")], &s("size")),
                            kr(&[("trend", "추세일"), ("mid", "보통"), ("box", "박스일")], &s("shape")), kr(&[("up", "상승"), ("down", "하락"), ("none", "모름")], &s("dir")))
                }
                Err(Some(e)) => e,
                Err(None) => "예측 기록을 읽지 못했어요".into(),
            })
        }
        "jr" => {
            let key = d[3..].to_string();
            let (d2, h, tg, b, t, ci) = (data.to_path_buf(), c.http.clone(), c.tg.clone(), c.base.to_string(), c.token.to_string(), cid.to_string());
            tokio::spawn(async move { crate::jn::send_key(&d2, &h, &tg, &b, &t, &ci, &key).await });
            Some("📒 그림 보내는 중… (처음이면 조금 걸려요)".into())
        }
        "ow" if p.len() >= 3 && (p[1] == "tf" || p[1] == "on") => {
            let ans = crate::ow::toggle(data, d)?;
            let now = crate::tgev::now_s();
            if let Some((t, kb)) = crate::ow::button(data, c.http, "ow:r", now).await {
                edit(c, cid, &mid, &t, Some(kb)).await;
            }
            Some(ans)
        }
        "ad" if p.get(1) == Some(&"c") && p.len() >= 4 => {
            let (Ok(aid), Ok(magic)) = (p[2].parse::<i64>(), p[3].parse::<i64>()) else { return Some("잘못된 버튼".into()) };
            match crate::ad::wpost(c.http, aid, "/grid/addon-cancel", &json!({"magic": magic})).await {
                Err(e) => Some(format!("취소 실패: {e}").chars().take(190).collect()),
                Ok(r) => {
                    let n = r.get("cancelled").and_then(|x| x.as_i64()).unwrap_or(0);
                    let note = if n > 0 { format!("리밋 {n}개를 취소했습니다") } else { "이미 체결됐거나 취소된 주문입니다".into() };
                    call(c, "editMessageReplyMarkup", json!({"chat_id": cid, "message_id": mid, "reply_markup": {"inline_keyboard": []}})).await;
                    crate::tg::send(c.tg, c.base, c.token, cid, &format!("❌ 추가 리밋: {note}"), None).await;
                    Some(note)
                }
            }
        }
        "ad" if ["p", "k", "n"].contains(p.get(1).unwrap_or(&"")) => {
            // Rust 가 만든 제안이 아니면 (서버가 다시 켜짐 등)
            call(c, "editMessageReplyMarkup", json!({"chat_id": cid, "message_id": mid, "reply_markup": {"inline_keyboard": []}})).await;
            Some("오래된 버튼입니다 (서버 재시작 등)".into())
        }
        "ac" => {
            let act = p.get(1).copied().unwrap_or("");
            let id = p.get(2).and_then(|x| x.parse::<i64>().ok());
            match (act, id) {
                ("ask", Some(id)) => {
                    let Some((num, le)) = account(data, id) else { return Some("계좌를 찾을 수 없습니다".into()) };
                    edit(c, cid, &mid, &format!("★ <b>{}</b> 을(를) 기본 계좌로 바꿀까요?{}", esc(&num), if le { "" } else { "\nMT5 실행이 꺼져 있어서 <b>같이 켭니다</b> (이 계좌에도 거래 잠금이 적용됨)" }),
                         Some(json!({"inline_keyboard": [[{"text": "★ 바꾸기", "callback_data": format!("ac:go:{id}")}, {"text": "그만두기", "callback_data": "ac:list"}]]}))).await;
                    Some(String::new())
                }
                ("m5", Some(id)) if p.len() > 3 => {
                    let Some((num, _)) = account(data, id) else { return Some("계좌를 찾을 수 없습니다".into()) };
                    let on = p[3] == "1";
                    let m = if on { format!("▶ <b>{}</b> MT5 실행을 켤까요?\n워커와 MT5 가 뜨고(1~2분) 이 계좌에도 거래 잠금이 적용됩니다.", esc(&num)) }
                            else { format!("⏹ <b>{}</b> MT5 실행을 끌까요?\n이 계좌의 MT5·워커가 꺼지고 <b>잠금 · 자동 청산 · 실시간 현황이 멈춥니다</b>. 잠겨 있는 동안에는 끌 수 없습니다.", esc(&num)) };
                    edit(c, cid, &mid, &m, Some(json!({"inline_keyboard": [[{"text": if on { "▶ 켜기" } else { "⏹ 끄기" }, "callback_data": format!("ac:m5go:{id}:{}", p[3])}, {"text": "그만두기", "callback_data": "ac:list"}]]}))).await;
                    Some(String::new())
                }
                ("m5go", Some(id)) if p.len() > 3 => {
                    let Some((num, _)) = account(data, id) else { return Some("계좌를 찾을 수 없습니다".into()) };
                    let on = p[3] == "1";
                    let head = match crate::acct::set_mt5(data, c.http, num.parse().ok()?, on).await {
                        crate::acct::Web::Ok(v) if crate::pyfmt::truthy(v.get("changed")) => format!("{} {num} MT5 실행을 {}", if on { "▶" } else { "⏹" }, if on { "켰습니다 (1~2분 걸림)" } else { "껐습니다" }),
                        crate::acct::Web::Ok(_) => format!("{num} 은(는) 이미 {} 있습니다", if on { "켜져" } else { "꺼져" }),
                        crate::acct::Web::Err(_, e) => format!("⚠️ {e}"),
                        crate::acct::Web::Py => "⚠️ 이 서버에서는 지금 MT5 실행을 바꿀 수 없어요 (관리 화면 계좌 탭에서 해 주세요)".into(),
                    };
                    ac_view(c, cid, &mid, &format!("{}\n\n", esc(&head))).await;
                    Some(if on { "켰습니다" } else { "처리했습니다" }.into())
                }
                ("go", Some(id)) => {
                    let Some((num, _)) = account(data, id) else { ac_view(c, cid, &mid, "").await; return Some("계좌를 찾을 수 없습니다".into()) };
                    let head = match crate::acct::set_default(data, c.http, num.parse().ok()?).await {
                        crate::acct::Web::Ok(_) => format!("✅ 기본 계좌: {}\n\n", esc(&num)),
                        crate::acct::Web::Err(_, e) => format!("⚠️ {}\n\n", esc(&e)),
                        crate::acct::Web::Py => {
                            // 계좌 MT5 를 Rust 가 켜고 끄지 않는 서버 - 기본만 바꿈
                            let d2 = data.to_path_buf();
                            let ok = tokio::task::spawn_blocking(move || -> Option<()> {
                                let mut cn = db(&d2)?;
                                let tx = cn.transaction().ok()?;
                                tx.execute("UPDATE accounts SET is_default = 0 WHERE id != ?", [id]).ok()?;
                                tx.execute("UPDATE accounts SET is_default = 1 WHERE id = ?", [id]).ok()?;
                                tx.commit().ok()
                            }).await.ok().flatten().is_some();
                            if ok { format!("✅ 기본 계좌: {}\n\n", esc(&num)) } else { "⚠️ 저장하지 못했어요\n\n".into() }
                        }
                    };
                    ac_view(c, cid, &mid, &head).await;
                    Some("바꿨습니다".into())
                }
                _ => {
                    ac_view(c, cid, &mid, "").await;
                    Some(String::new())
                }
            }
        }
        _ => None,
    }
}
