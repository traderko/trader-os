//! 🔓 잠금 풀기 (확인 문구) · 🔒 수동 잠금 - api/trade_lock_router.py lock_confirm · manual_lock (services/trade_lock_service.py 와 같게)
//!   잠금 판단은 src/lock.rs (Python 과 맞춰 보는 그 판단) · 설정은 Python 이 마지막으로 보낸 것 (10분 안 - 아니면 Python 에게)
//!   trade_locks 표에 Python 과 같은 모양(한국 시각 · 시간대 없이)으로 씀 · 알림은 Python 과 같은 글
//!   ONCE 주소 - 쓰기 전에만 409
use serde_json::{json, Value};
use std::path::Path;

const US: i64 = 1_000_000;
const KST: i64 = 9 * 3600 * US;

pub enum Out {
    Ok(Value),
    Status(u16, String),
    Py,
}

fn now_us() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// UTC 마이크로초 → 한국 시각 (날짜, 시, 분, 초, 마이크로초)
fn kst_parts(us: i64) -> (i64, i64, i64, i64, i64, i64, i64) {
    let k = us + KST;
    let s = k.div_euclid(US);
    let f = k.rem_euclid(US);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    (y, m, d, r / 3600, r % 3600 / 60, r % 60, f)
}

/// DB 값 (SQLAlchemy DateTime - 시간대 없는 한국 시각, 마이크로초 6자리)
fn db_str(us: i64) -> String {
    let (y, m, d, h, mi, s, f) = kst_parts(us);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{f:06}")
}

/// datetime.isoformat() (시간대 없음 · 마이크로초가 0 이면 빼고)
fn iso(us: i64) -> String {
    let (y, m, d, h, mi, s, f) = kst_parts(us);
    let base = format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}");
    if f != 0 { format!("{base}.{f:06}") } else { base }
}

fn hm(us: i64) -> String {
    let (_, _, _, h, mi, _, _) = kst_parts(us);
    format!("{h:02}:{mi:02}")
}

fn py_round0(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 { (2.0 * (x / 2.0).round()) as i64 } else { r as i64 }
}

pub(crate) fn fresh_cfg() -> Option<(Value, Vec<String>)> {
    let g = crate::front::LOCK_CFG.lock().ok()?;
    let (c, h, at) = g.as_ref()?;
    if at.elapsed().as_secs() > 600 {
        return None;
    }
    Some((c.clone(), h.clone()))
}

fn open(data: &Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open(data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    Some(c)
}

fn account(c: &rusqlite::Connection, num: i64) -> Option<i64> {
    c.query_row("SELECT id FROM accounts WHERE account_number = ?", [num.to_string()], |r| r.get(0)).ok()
}

/// _get_or_create_lock - 없으면 기본값으로 만듦
pub(crate) fn ensure_row(c: &rusqlite::Connection, aid: i64) -> rusqlite::Result<()> {
    let n: i64 = c.query_row("SELECT COUNT(*) FROM trade_locks WHERE account_id = ?", [aid], |r| r.get(0))?;
    if n == 0 {
        c.execute("INSERT INTO trade_locks (account_id, consec_loss_active, updated_at) VALUES (?, 0, CURRENT_TIMESTAMP)", [aid])?;
    }
    Ok(())
}

async fn notify(data: &Path, http: &reqwest::Client, py: &str, title: &str, body: &str, payload: Value) {
    let nc = crate::notify::Ctx { data, http, py };
    if !crate::notify::push(&nc, title, body, &payload, None).await {
        let kind = payload["type"].as_str().unwrap_or("").to_string();
        let _ = http.post(format!("{py}/internal/push")).json(&json!({"title": title, "body": body, "type": kind}))
            .timeout(std::time::Duration::from_secs(30)).send().await;
    }
}

const REASON_KR: [(&str, &str); 6] = [("weekend", "주말"), ("restricted_window", "정기 재확인"), ("session_window", "집중 구간"),
                                       ("consec_loss", "연속손절"), ("manual", "수동 잠금"), ("off", "자동 잠금 꺼짐")];

/// POST /lock/confirm {account_number, phrase}
pub async fn confirm(data: &Path, http: &reqwest::Client, py: &str, body: &Value) -> Out {
    // pydantic: account_number int · phrase str - 정확히 그 모양만 (그 밖은 Python)
    let (Some(num), Some(phrase)) = (body.get("account_number").and_then(|v| v.as_i64()), body.get("phrase").and_then(|v| v.as_str())) else { return Out::Py };
    let Some((cfg, hl)) = fresh_cfg() else { return Out::Py };
    let phrase = phrase.to_string();
    let d = data.to_path_buf();
    let r = tokio::task::spawn_blocking(move || -> Result<Result<(String, String, Value), Out>, ()> {
        let c = open(&d).ok_or(())?;
        let Some(aid) = account(&c, num) else { return Ok(Err(Out::Status(404, format!("account_number={num}에 해당하는 계좌가 없습니다.")))) };
        ensure_row(&c, aid).map_err(|_| ())?;                  // get_lock_state 가 먼저 만듦 (_get_or_create_lock)
        let now = now_us();
        let st = crate::lock::state(&crate::lock::Sqlite(&c), aid, now, &cfg, &hl).map_err(|_| ())?;
        if st.get("locked") != Some(&Value::Bool(true)) {
            return Ok(Ok((String::new(), String::new(), json!({"status": "not_needed"}))));
        }
        let reason = st["reason"].as_str().ok_or(())?.to_string();
        if reason == "manual" {
            return Ok(Err(Out::Status(403, "수동 잠금은 확인 문구로 해제할 수 없습니다. 설정한 시간이 지나야 자동 해제됩니다.".into())));
        }
        let accepted: Vec<String> = st["phrase_types"].as_array().ok_or(())?.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        if accepted.is_empty() {
            return Err(());
        }
        let ph = vec!["?"; accepted.len()].join(",");
        let sql = format!("SELECT COUNT(*) FROM trade_lock_phrases WHERE phrase = ? AND is_active = 1 AND phrase_type IN ({ph})");
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&phrase];
        for a in &accepted {
            args.push(a);
        }
        let n: i64 = c.query_row(&sql, args.as_slice(), |r| r.get(0)).map_err(|_| ())?;
        if n > 1 {
            return Err(());                                    // Python: scalar_one_or_none 가 여러 개 → 500
        }
        if n == 0 {
            let t = accepted[0].split(':').next().unwrap_or("");
            return Ok(Err(Out::Status(400, match t {
                "session" => "집중 구간입니다. 전용 문구를 정확히 입력해야 합니다.",
                "consec_loss" => "연속 손절 잠금입니다. 손절 문구를 정확히 입력해야 합니다.",
                _ => "문구가 정확히 일치하지 않습니다.",
            }.into())));
        }
        let session = if reason == "session_window" { st.get("session").filter(|s| s.is_object()).cloned() } else { None };
        let until = if reason == "restricted_window" {
            let (bs, bm) = crate::lock::checkin_block(&cfg, now);
            bs + bm * 60 * US
        } else {
            let mins = if reason == "consec_loss" {
                cfg.get("consec_loss_unlock_minutes").and_then(|v| v.as_i64()).ok_or(())?
            } else if let Some(s) = &session {
                s["unlock_minutes"].as_i64().ok_or(())?
            } else {
                crate::lock::checkin_block(&cfg, now).1
            };
            now + mins * 60 * US
        };
        let minutes = py_round0((until - now) as f64 / 1e6 / 60.0).max(1);
        let key = match &session {
            Some(s) => format!("session_window:{}", s["ids"].as_array().ok_or(())?.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(",")),
            None => reason.clone(),
        };
        // ── 여기부터 씀 ──
        ensure_row(&c, aid).map_err(|_| ())?;
        c.execute("UPDATE trade_locks SET unlocked_until = ?, active_reason = ?, updated_at = CURRENT_TIMESTAMP WHERE account_id = ?",
                  rusqlite::params![db_str(until), key, aid]).map_err(|_| ())?;
        let reason_kr = match &session {
            Some(s) => format!("{} 집중 구간", s["names"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("·")).unwrap_or_default()),
            None => REASON_KR.iter().find(|x| x.0 == reason).map(|x| x.1.to_string()).unwrap_or(reason.clone()),
        };
        let msg = format!("계좌 {num}: {reason_kr} 잠금이 {}까지 ({minutes}분) 해제되었습니다.", hm(until));
        Ok(Ok(("거래 잠금 해제됨".into(), msg, json!({"status": "unlocked", "reason": reason, "unlock_minutes": minutes, "unlocked_until": iso(until)}))))
    }).await;
    match r {
        Ok(Ok(Ok((title, msg, out)))) => {
            if !title.is_empty() {
                notify(data, http, py, &title, &msg, json!({"type": "trade_lock_unlocked", "account_number": num.to_string()})).await;
            }
            Out::Ok(out)
        }
        Ok(Ok(Err(o))) => o,
        _ => Out::Py,
    }
}

/// POST /lock/manual-lock {account_number, minutes, until_day_end}
pub async fn manual(data: &Path, http: &reqwest::Client, py: &str, body: &Value) -> Out {
    let Some(num) = body.get("account_number").and_then(|v| v.as_i64()) else { return Out::Py };
    let minutes_in = match body.get("minutes") { None => 0, Some(v) => match v.as_i64() { Some(i) => i, None => return Out::Py } };
    let day_end = match body.get("until_day_end") { None => false, Some(Value::Bool(b)) => *b, Some(_) => return Out::Py };
    let Some((cfg, _)) = fresh_cfg() else { return Out::Py };
    let Some(maxm) = cfg.get("manual_lock_max_minutes").and_then(|v| v.as_i64()) else { return Out::Py };
    let d = data.to_path_buf();
    let r = tokio::task::spawn_blocking(move || -> Result<Result<(i64, Value, bool), Out>, ()> {
        let c = open(&d).ok_or(())?;
        let Some(aid) = account(&c, num) else { return Ok(Err(Out::Status(404, format!("account_number={num}에 해당하는 계좌가 없습니다.")))) };
        let now = now_us();
        let mins = if day_end {
            let nds = crate::withdraw::next_day_start(now as f64 / 1e6) * US;
            (((nds - now) as f64 / 1e6) / 60.0).ceil().max(1.0) as i64
        } else {
            minutes_in
        };
        if mins <= 0 || mins > maxm {
            return Ok(Err(Out::Status(400, format!("1~{maxm}분 사이로 설정해야 합니다."))));
        }
        let cur: Option<Option<String>> = c.query_row("SELECT manual_lock_until FROM trade_locks WHERE account_id = ?", [aid], |r| r.get(0)).ok();
        let cur_us = match cur.flatten() {
            None => None,
            Some(s) => Some(crate::lock::parse_kst(&s).ok_or(())?),
        };
        let want = now + mins * 60 * US;
        let kept = cur_us.map(|u| u > want).unwrap_or(false);
        ensure_row(&c, aid).map_err(|_| ())?;
        if !kept {
            if !cur_us.map(|u| u > now).unwrap_or(false) {
                c.execute("UPDATE trade_locks SET manual_lock_since = ?, manual_lock_until = ?, updated_at = CURRENT_TIMESTAMP WHERE account_id = ?",
                          rusqlite::params![db_str(now), db_str(want), aid]).map_err(|_| ())?;
            } else {
                c.execute("UPDATE trade_locks SET manual_lock_until = ?, updated_at = CURRENT_TIMESTAMP WHERE account_id = ?",
                          rusqlite::params![db_str(want), aid]).map_err(|_| ())?;
            }
            return Ok(Ok((mins, json!({"status": "locked", "minutes": mins, "locked_until": iso(want)}), true)));
        }
        Ok(Ok((mins, json!({"status": "locked", "minutes": mins, "locked_until": iso(cur_us.unwrap()), "kept": true}), false)))
    }).await;
    match r {
        Ok(Ok(Ok((mins, out, send)))) => {
            if send {
                notify(data, http, py, "거래 잠금 - 수동 잠금 설정됨", &format!("계좌 {num}: {mins}분간 스스로 거래를 잠갔습니다. 확인 문구로도 풀리지 않습니다."),
                       json!({"type": "trade_lock_manual", "account_number": num.to_string()})).await;
            }
            Out::Ok(out)
        }
        Ok(Ok(Err(o))) => o,
        _ => Out::Py,
    }
}
