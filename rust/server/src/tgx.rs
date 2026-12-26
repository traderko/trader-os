//! 💬 텔레그램 보기 명령 중 시세를 물어 계산하는 것 (여러 메시지) - 계산을 다 끝낸 뒤 보냄 (하나라도 실패하면 None → Python 이 원래대로)
//!   /장성격 · /손익 · /통계 · /계좌 · /매물대 [종목] [N일] · /날씨 · /시나리오 [종목] · /예측 (보기) · /우위표 [종목] [1h|2h] (services/edge_table.py cmd 의 보기)  - 설정 바꾸기 · 검증 · 경고는 Python

use serde_json::Value;
use std::path::Path;

pub type Msgs = Vec<(String, Option<Value>)>;

fn split(s: &str) -> Vec<String> {
    s.split(crate::tgset::py_space).filter(|x| !x.is_empty()).map(String::from).collect()
}

fn now_s() -> f64 {
    crate::tgev::now_s()
}

/// symbols.groups() 의 key 또는 이름(label)과 같으면 key (대소문자 무시)
pub(crate) fn gkey(st: &Value, word: &str) -> Option<String> {
    let w = word.to_lowercase();
    let groups = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => a.clone(),
        _ => ["gold:골드", "nasdaq:나스닥", "oil:오일", "btc:비트"].iter().map(|s| { let (k, l) = s.split_once(':').unwrap(); serde_json::json!({"key": k, "label": l}) }).collect(),
    };
    for g in groups {
        let k = g.get("key").map(crate::settings::py_str).unwrap_or_default();
        let l = g.get("label").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_default();
        if w == k.to_lowercase() || w == l.to_lowercase() {
            return Some(k);
        }
    }
    None
}

const EDGE_HELP: &str = "<i>/우위표 - 지금 표 (설정한 종목)\n/우위표 골드 2h - 그 종목 · 시간봉으로 한 번\n/우위표 켜기 · 끄기 - 봉이 마감할 때마다 자동으로\n/우위표 주기 1h | 2h\n/우위표 종목 나스닥 골드\n/우위표 강할때만 · 다보내기 - 합계 ±5 이상일 때만 자동으로 보낼지\n/우위표 검증 [일수] - 지난 1년(기본) 표가 맞았는지 · 칸별 · 내 거래와 비교\n/우위표 경고 - 표와 강하게 반대로 진입하면 ⚠️ (기본 나스닥만 · 켜기 · 끄기 · 기준 4 · 종목)</i>";

pub(crate) fn lock_aid(data: &Path) -> Option<Option<i64>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    match c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0)) {
        Ok(v) => Some(Some(v)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Some(None),
        Err(_) => None,
    }
}

async fn edge(data: &Path, http: &reqwest::Client, arg: &str, at: Option<f64>) -> Option<Msgs> {
    let w = split(arg);
    const SET: [&str; 17] = ["켜기", "on", "끄기", "off", "주기", "시간봉", "tf", "강할때만", "strong", "다보내기", "all", "경고", "warn", "검증", "check", "backtest", "종목"];
    if w.first().map(|x| SET.contains(&x.as_str()) || x == "groups").unwrap_or(false) {
        // 설정 바꾸기 (edge_table.cmd · save_cfg) - 검증 · 경고는 Python
        let w0 = w[0].as_str();
        if ["경고", "warn"].contains(&w0) {
            return Some(vec![(crate::etc::warn_cmd(data, &w[1..]), None)]);     // ⚠️ 경고 설정 (src/etc.rs)
        }
        if ["검증", "check", "backtest"].contains(&w0) {
            // 🔬 지난 N일 다시 매겨 보기 (src/etc.rs) - 오래 걸리니 따로 돌리고 끝나면 보냄
            let rest = w[1..].join(" ");
            let now = at.unwrap_or_else(now_s);
            let creds = crate::backup::CREDS.lock().unwrap().clone();
            if let Some((token, chat, base)) = creds {
                let (d2, h2) = (data.to_path_buf(), http.clone());
                let mut days = 365i64;
                for x in rest.split_whitespace() {
                    let x = x.trim_end_matches('일');
                    if !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()) {
                        days = x.parse::<i64>().unwrap_or(365).clamp(60, 730);
                    }
                }
                tokio::spawn(async move {
                    let out = crate::etc::cmd(&d2, &h2, &rest, now).await;
                    for t in out.into_iter().skip(1) {
                        crate::tg::send(&h2, &base, &token, &chat, &t, None).await;
                    }
                });
                return Some(vec![(format!("🔬 지난 {days}일 우위표를 다시 매겨 보고 있어요 (1~3분)…"), None)]);
            }
            return Some(crate::etc::cmd(data, http, &rest, now).await.into_iter().map(|t| (t, None)).collect());
        }
        let st = crate::settings::get(data).ok()?;
        let tfk = |t: &str| if t == "2h" { "2시간" } else { "1시간" };
        let (patch, head): (Option<Value>, String) = match w0 {
            "켜기" | "on" => (Some(serde_json::json!({"enabled": true})), "✅ 켰어요 - 봉이 마감할 때마다 보냅니다\n".into()),
            "끄기" | "off" => (Some(serde_json::json!({"enabled": false})), "🔕 껐어요 (/우위표 로 지금 표는 볼 수 있어요)\n".into()),
            "주기" | "시간봉" | "tf" => {
                let t = w.get(1).map(|x| x.to_lowercase().replace("시간", "h").replace('분', "m")).filter(|t| t == "1h" || t == "2h");
                match t {
                    Some(t) => (Some(serde_json::json!({"tf": t})), format!("✅ {}봉이 마감할 때마다 · 표도 {}봉 기준으로 만듭니다\n", tfk(&t), tfk(&t))),
                    None => (None, "주기는 1h 또는 2h 로 적어 주세요\n".into()),
                }
            }
            "강할때만" | "strong" => (Some(serde_json::json!({"only_strong": true})), String::new()),
            "다보내기" | "all" => (Some(serde_json::json!({"only_strong": false})), "✅ 봉이 마감할 때마다 다 보냅니다\n".into()),
            _ => {
                let gs: Vec<String> = w[1..].iter().filter_map(|x| gkey(&st, x)).collect();
                if gs.is_empty() { (None, "종목 이름을 못 찾았어요 (예: /우위표 종목 나스닥 골드)\n".into()) } else { let h = format!("✅ 종목: {}\n", gs.join(", ")); (Some(serde_json::json!({"groups": gs})), h) }
            }
        };
        if let Some(p) = patch {
            crate::settings::update(data, &serde_json::json!({"edge_table": p}), false, None).ok()?;
        }
        let c = crate::et::cfg(&crate::settings::get(data).ok()?);
        let head = if ["강할때만", "strong"].contains(&w0) { format!("✅ 합계가 ±{} 이상일 때만 자동으로 보냅니다\n", c.strong) } else { head };
        let status = format!("⏰ 자동 발송 <b>{}</b> · {}봉 마감마다 · {}{}", if c.enabled { "켜짐" } else { "꺼짐" }, tfk(&c.tf), c.groups.join(", "),
                             if c.only_strong { format!(" · 합계 ±{} 이상일 때만", c.strong) } else { String::new() });
        return Some(vec![(format!("{head}{status}\n\n{EDGE_HELP}"), None)]);
    }
    let st = crate::settings::get(data).ok()?;
    let mut groups: Option<Vec<String>> = None;
    let mut tf: Option<String> = None;
    for x in &w {
        if let Some(k) = gkey(&st, x) {
            groups.get_or_insert_with(Vec::new).push(k);
        } else {
            let t = x.to_lowercase().replace("시간", "h").replace('분', "m");
            if t == "1h" || t == "2h" {
                tf = Some(t);
            }
        }
    }
    let c = crate::et::cfg(&st);
    let tfk = |t: &str| if t == "2h" { "2시간" } else { "1시간" };
    let status = format!("⏰ 자동 발송 <b>{}</b> · {}봉 마감마다 · {}{}", if c.enabled { "켜짐" } else { "꺼짐" }, tfk(&c.tf), c.groups.join(", "),
                         if c.only_strong { format!(" · 합계 ±{} 이상일 때만", c.strong) } else { String::new() });
    let Some(aid) = lock_aid(data)? else { return Some(vec![("잠금을 켠 계좌가 없어 시세를 못 받아요".into(), None)]) };
    let tf = tf.unwrap_or_else(|| c.tf.clone());
    let mut out: Msgs = vec![];
    for g in groups.unwrap_or_else(|| c.groups.clone()) {
        let now = at.unwrap_or_else(now_s);
        let r = tokio::time::timeout(std::time::Duration::from_secs(60), crate::et::build(data, http, &st, aid, &g, &tf, now, now, &c)).await.ok()?.ok()?;
        out.push((r.0, None));
    }
    if !out.is_empty() {
        out.push((format!("{status}\n{EDGE_HELP}"), None));
    }
    Some(out)
}

// ── /계좌 (services/telegram_accounts.py _view) ──
pub(crate) fn accounts_view(data: &Path) -> Option<(String, Value)> {
    let st = crate::settings::get(data).ok()?;
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    let mut q = c.prepare("SELECT a.id, a.account_number, a.label, a.is_default, a.lock_enabled, b.name FROM accounts a LEFT JOIN brokers b ON b.id = a.broker_id \
                           WHERE a.archived = 0 ORDER BY a.is_default DESC, a.id").ok()?;
    let rows: Vec<(i64, Option<String>, Option<String>, bool, bool, Option<String>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0, r.get::<_, i64>(4)? != 0, r.get(5)?)))
        .ok()?.collect::<rusqlite::Result<_>>().ok()?;
    let eq = rusqlite::Connection::open_with_flags(data.join("equity.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok();
    let fx = crate::live::Fx { rate: crate::fx::rate().map(|x| x.0), krw: false, bal: crate::pyfmt::truthy(st["display"].get("krw_balance")), sltp_raw: false };
    let esc = crate::et::esc;
    let mut lines = vec!["🏦 <b>계좌</b>  (★ = 기본 계좌)".to_string()];
    let mut kb: Vec<Value> = vec![];
    for (id, num, label, dflt, lock, br) in &rows {
        let num = num.clone().unwrap_or_else(|| "None".into());
        let lab = label.clone().filter(|x| !x.is_empty());
        let name = match &lab { Some(l) => format!("{l} · {num}"), None => num.clone() };
        let m: Option<(Option<f64>, Option<f64>, f64)> = match &eq {
            Some(e) => match e.query_row("SELECT balance, equity, ts FROM equity WHERE account_id = ? ORDER BY ts DESC LIMIT 1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))) {
                Ok(v) => Some(v),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(_) => return None,
            },
            None => None,
        };
        let money = match m {
            None => "잔고 기록 없음".to_string(),
            Some((b, e, ts)) => {
                let b = b?;
                let mut s = format!("잔고 ${}{}", crate::live::fc(b, 2, false), fx.bal_suffix_pub(b));
                if (e.unwrap_or(0.0) - b).abs() >= 0.01 {
                    let e = e?;
                    s += &format!(" · 평가 ${}{}", crate::live::fc(e, 2, false), fx.bal_suffix_pub(e));
                }
                if !lock {
                    let k = ts.floor() as i64 + 9 * 3600;
                    let (_, mo, d) = crate::lock::civil_from_days(k.div_euclid(86400));
                    s += &format!(" ({mo:02}/{d:02} 기준)");
                }
                s
            }
        };
        lines.push(format!("{} <b>{}</b>{}{}\n   {money}", if *dflt { "★" } else { "·" }, esc(&name),
                           br.as_ref().filter(|x| !x.is_empty()).map(|b| format!(" · {}", esc(b))).unwrap_or_default(), if *lock { "" } else { "  (MT5 실행 꺼짐)" }));
        let short = lab.clone().unwrap_or_else(|| { let c: Vec<char> = num.chars().collect(); c[c.len().saturating_sub(4)..].iter().collect() });
        let mut row = vec![serde_json::json!({"text": format!("{}{short}", if *lock { "⏹ MT5 끄기 · " } else { "▶ MT5 켜기 · " }), "callback_data": format!("ac:m5:{id}:{}", if *lock { 0 } else { 1 })})];
        if !dflt {
            row.insert(0, serde_json::json!({"text": format!("★ 기본으로 · {short}"), "callback_data": format!("ac:ask:{id}")}));
        }
        kb.push(Value::Array(row));
    }
    lines.push("\n<i>기본 계좌 = 계좌 번호 없이 오는 요청 · 텔레그램 구간매매 기본값 · 웹을 처음 열 때 계좌. 잠금·포지션에는 영향 없음</i>\n<i>이름 붙이기: /계좌 이름 번호끝4자리 메인  (지우기: /계좌 이름 번호끝4자리)</i>".into());
    Some((lines.join("\n"), serde_json::json!({"inline_keyboard": kb})))
}

/// 사진이 들어가는 명령 (글, 사진) - /일지
/// 사진 종류: "journal" = journal.png · "chart" = chart.png 조용히 · 빈 버튼 (trade_chart._tg_photo)
pub async fn handle_media(data: &Path, http: &reqwest::Client, text: &str, arg: &str, at: Option<f64>) -> Option<Vec<(String, Option<Vec<u8>>, &'static str)>> {
    if text.starts_with("/복리") || text.starts_with("/compound") {
        let (t, png) = crate::cmp::run(arg)?;
        return Some(vec![(t, None, ""), ("💹 계좌 성장 (회색 = 납입원금)".into(), Some(png), "chart")]);
    }
    if (text.starts_with("/일지") || text.starts_with("/journal")) && !text.starts_with("/일지방") && !text.starts_with("/journalroom") {
        return crate::jn::cmd_media(data, http, arg, at.unwrap_or_else(now_s)).await;
    }
    None
}

/// (소문자 명령 글, 인자) → 보낼 메시지들
pub async fn handle(data: &Path, http: &reqwest::Client, text: &str, arg: &str, at: Option<f64>) -> Option<Msgs> {
    if text.starts_with("/sim") && !data.join("rust_sim.off").exists() {
        // 🧪 /sim 방향 진입가 청산가 랏 [종목] - 이 가격에 청산하면 오는 알림 미리 보기 (src/simu.rs) · 켜기 · 끄기 · 배수 는 Python
        return Some(vec![(sim(data, http, arg, at.unwrap_or_else(now_s)).await?, None)]);
    }
    if (text.starts_with("/컨디션") || text.starts_with("/condition")) && !data.join("rust_cond.off").exists() {
        // 🩺 컨디션 기록 · 컨디션별 손익 보기 (src/cond.rs) - 인자는 Python 도 안 봄
        let (t, kb) = crate::cond::view(data)?;
        return Some(vec![(t, Some(kb))]);
    }
    if text.starts_with("/장성격") || text.starts_with("/regime") {
        let w = split(arg);
        if !w.is_empty() {
            // 켜기 · 끄기 · 방식 · 민감도 · 직접 · 시간봉 (regime.cmd · save_cfg) - 내 판단 · 기록은 Python
            let a = w[0].to_lowercase();
            let patch: Option<Value> = match a.as_str() {
                "켜기" | "on" => Some(serde_json::json!({"enabled": true})),
                "끄기" | "off" => Some(serde_json::json!({"enabled": false})),
                "방식" if w.len() > 1 => Some([("상태판", "board"), ("신호", "signal"), ("브리핑", "brief"), ("둘다", "both"), ("둘", "both")].iter().find(|x| x.0 == w[1]).map(|x| serde_json::json!({"mode": x.1})).unwrap_or(serde_json::json!({}))),
                "민감도" if w.len() > 1 => Some([("빠르게", "fast"), ("균형", "bal"), ("정확하게", "acc"), ("직접", "custom")].iter().find(|x| x.0 == w[1]).map(|x| serde_json::json!({"sens": x.1})).unwrap_or(serde_json::json!({}))),
                "직접" => {
                    let keys = [("효율", "er"), ("순이동", "net"), ("되돌림", "pb"), ("박스", "hold"), ("확인", "confirm")];
                    let mut c = serde_json::Map::new();
                    let mut i = 1;
                    while i + 1 < w.len() {
                        if let (Some(k), Ok(v)) = (keys.iter().find(|x| x.0 == w[i]), w[i + 1].parse::<f64>()) {
                            c.insert(k.1.into(), serde_json::json!(v));
                        }
                        i += 2;
                    }
                    Some(if c.is_empty() { serde_json::json!({}) } else { serde_json::json!({"custom": c, "sens": "custom"}) })
                }
                "시간봉" => {
                    let tfs: Vec<&String> = w[1..].iter().filter(|t| ["5m", "10m", "1h"].contains(&t.as_str())).collect();
                    Some(if tfs.is_empty() { serde_json::json!({}) } else { serde_json::json!({"tfs": tfs}) })
                }
                "방식" | "민감도" => Some(serde_json::json!({})),
                _ => None,
            };
            let st0 = crate::settings::get(data).ok()?;
            const MW: [(&str, &str); 18] = [("상승", "up"), ("위", "up"), ("up", "up"), ("하락", "down"), ("아래", "down"), ("down", "down"), ("횡보", "range"),
                ("박스", "range"), ("range", "range"), ("확대", "vol"), ("변동성", "vol"), ("vol", "vol"), ("응축", "quiet"), ("조용", "quiet"), ("quiet", "quiet"),
                ("지우기", "none"), ("없음", "none"), ("none", "none")];
            const MS: [(&str, &str); 6] = [("up", "↗ 상승 추세"), ("down", "↘ 하락 추세"), ("range", "↔ 횡보"), ("vol", "⚡ 변동성 확대"), ("quiet", "💤 응축"), ("none", "판단 지우기")];
            let ms = |k: &str| MS.iter().find(|x| x.0 == k).map(|x| x.1.to_string()).unwrap_or_else(|| k.to_string());
            let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            if let Some(g) = gkey(&st0, &w[0]) {
                if let Some(stt) = w.get(1).and_then(|x| MW.iter().find(|m| m.0 == x.to_lowercase()).map(|m| m.1)) {
                    // ✍️ 내 판단 (regime.manual_set)
                    let now = at.unwrap_or_else(now_s);
                    let body = serde_json::json!({"group": g, "state": stt, "note": w[2..].join(" ")});
                    let note = match crate::rg::manual_put(data, http, &body, now).await {
                        crate::rg::Manual::Py => return None,
                        crate::rg::Manual::Bad => return None,
                        _ => format!("✍️ {} 내 판단: <b>{}</b> 저장했어요\n\n", esc(&crate::rg::glabel(&st0, &g)), esc(&ms(stt))),
                    };
                    return Some(vec![(format!("{note}{}", crate::rg::cmd_view(data, http, now).await?), None)]);
                }
            }
            if a == "기록" {
                let d: Value = std::fs::read(data.join("regime_manual.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(serde_json::json!({}));
                let log = d.get("log").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                let mut lines = vec!["✍️ <b>내 판단 기록</b> (최근 15개)".to_string()];
                for x in log.iter().rev().take(15) {
                    let t = x.get("t").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64 + 9 * 3600;
                    let (_, mo, dd) = crate::lock::civil_from_days(t.div_euclid(86400));
                    let s = t.rem_euclid(86400);
                    let note = x.get("note").and_then(|v| v.as_str()).filter(|v| !v.is_empty()).map(|v| format!(" - {}", esc(v))).unwrap_or_default();
                    lines.push(format!("· {mo:02}/{dd:02} {:02}:{:02} {} {}{note}", s / 3600, s % 3600 / 60,
                                       esc(&crate::rg::glabel(&st0, x.get("group").and_then(|v| v.as_str()).unwrap_or(""))), esc(&ms(x.get("state").and_then(|v| v.as_str()).unwrap_or("")))));
                }
                return Some(vec![(lines.join("\n"), None)]);
            }
            let Some(patch) = patch else {
                return Some(vec![(crate::rg::cmd_view(data, http, at.unwrap_or_else(now_s)).await?, None)]);     // 모르는 말 - 상태판만 (Python 과 같음)
            };
            if patch.as_object().map(|m| !m.is_empty()).unwrap_or(false) {
                crate::settings::update(data, &serde_json::json!({"regime": patch}), false, None).ok()?;
            }
        }
        return Some(vec![(crate::rg::cmd_view(data, http, at.unwrap_or_else(now_s)).await?, None)]);
    }
    if text.starts_with("/손익") || text.starts_with("/pnl") || text.starts_with("/통계") || text.starts_with("/stats") {
        let v = if text.starts_with("/손익") || text.starts_with("/pnl") { "p" } else { "s" };
        let now = at.unwrap_or_else(now_s).floor() as i64;
        let (t, kb) = crate::rp::cmd(data, http, v, arg, now).await?;
        return Some(vec![(t, Some(kb))]);
    }
    if text.starts_with("/계좌") || text.starts_with("/accounts") {
        let head = if split(arg).first().map(|x| x == "이름" || x == "name").unwrap_or(false) {
            format!("{}\n\n", crate::tgcfg::account_rename(data, arg))       // 이름 붙이기 (src/tgcfg.rs)
        } else { String::new() };
        let (t, kb) = accounts_view(data)?;
        return Some(vec![(format!("{head}{t}"), Some(kb))]);
    }
    if (text.starts_with("/매물대") || text.starts_with("/zones")) && !text.starts_with("/매물대방") {
        let now = at.unwrap_or_else(now_s);
        let v = crate::zn::cmd_view(data, http, arg, now, now).await?;
        return Some(v.into_iter().map(|t| (t, None)).collect());
    }
    if text.starts_with("/휴장") || text.starts_with("/holiday") {
        return Some(vec![(crate::mw::cmd_view(data, http, at.unwrap_or_else(now_s)).await?, None)]);
    }
    if text.starts_with("/출금") || text.starts_with("/withdraw") {
        return crate::withdraw::cmd(data, http, arg).await;     // 설정 바꾸기는 None → Python
    }
    if text.starts_with("/날씨") || text.starts_with("/weather") {
        return crate::weather::cmd(data, http, arg).await;     // 보기 · 켜기 · 끄기 · 시간 · 동네 정하기 · 도움말 (src/weather.rs cmd)
    }
    if text.starts_with("/시나리오") || text.starts_with("/scenario") {
        let w = split(arg);
        const SET: [&str; 8] = ["끄기", "off", "켜기", "on", "시간", "time", "피할구간", "avoid"];
        if w.first().map(|x| SET.contains(&x.as_str())).unwrap_or(false) {
            return Some(vec![(crate::tgcfg::scenario(data, &w)?, None)]);    // 켜기 · 끄기 · 시간 · 피할구간 (src/tgcfg.rs)
        }
        let st = crate::settings::get(data).ok()?;
        let gs: Vec<String> = w.iter().filter_map(|x| gkey(&st, x)).collect();
        let t = crate::sc::cmd_text(data, http, if gs.is_empty() { None } else { Some(gs) }, at.unwrap_or_else(now_s)).await?;
        let mut out: Msgs = vec![("🧭 주봉부터 1시간봉까지 보고 있어요…".into(), None)];
        out.push((t.unwrap_or_else(|| "잠금을 켠 계좌가 없어 시세를 못 받아요".into()), None));
        return Some(out);
    }
    if text.starts_with("/예측") || text.starts_with("/forecast") {
        if !split(arg).is_empty() {
            let (t, kb) = crate::tgcfg::forecast(data, http, arg).await?;    // 켜기 · 끄기 · 기록 · 내 예측 (src/tgcfg.rs)
            return Some(vec![(t, kb)]);
        }
        let (t, kb) = crate::fc::cmd_view(data, http).await?;
        return Some(vec![(t, Some(kb))]);
    }
    if text.starts_with("/백업") || text.starts_with("/backup") {
        if split(arg).first().map(|x| ["켜기", "on", "끄기", "off"].contains(&x.as_str())).unwrap_or(false) {
            return None;                               // 켜기 · 끄기는 Python
        }
        if !crate::backup::claimed() {
            return None;
        }
        let (token, chat, base) = crate::backup::CREDS.lock().unwrap().clone()?;
        // 백업 파일보다 안내가 먼저 가게 바로 보냄 (Python 과 같은 순서)
        crate::tg::send(http, &base, &token, &chat, "💾 백업을 만들고 있어요…", None).await;
        let res = crate::backup::run(data.to_path_buf(), "지금").await;
        return Some(if res == "보냈어요" { vec![] } else { vec![(res, None)] });
    }
    if text.starts_with("/원웨이") || text.starts_with("/oneway") {
        return crate::ow::cmd_view(data, http, arg, at.unwrap_or_else(now_s)).await;
    }
    if text.starts_with("/수렴") || text.starts_with("/squeeze") {
        let aid = lock_aid(data)?;
        return Some(crate::sq::cmd(data, http, arg, aid, at.unwrap_or_else(now_s)).await?.into_iter().map(|t| (t, None)).collect());
    }
    if text.starts_with("/점검표") || text.starts_with("/checklist") {
        let st = crate::settings::get(data).ok()?;
        let mut gs: Vec<String> = split(arg).iter().filter_map(|x| gkey(&st, x)).collect();
        if gs.is_empty() {
            gs = crate::et::cfg(&st).groups;
        }
        let Some(aid) = lock_aid(data)? else { return Some(vec![("잠금을 켠 계좌가 없어 시세를 못 받아요".into(), None)]) };
        return Some(crate::ck::cmd(data, http, &st, gs, aid, at.unwrap_or_else(now_s)).await?.into_iter().map(|t| (t, None)).collect());
    }
    if text.starts_with("/손절원인") || text.starts_with("/losscause") {
        return Some(crate::jn::losscause_cmd(data, http, arg, at.unwrap_or_else(now_s)).await?.into_iter().map(|t| (t, None)).collect());
    }
    if text.starts_with("/시기") || text.starts_with("/periods") {
        let (d, a, t) = (data.to_path_buf(), arg.to_string(), at.unwrap_or_else(now_s));
        let out = tokio::task::spawn_blocking(move || crate::jn::periods_cmd(&d, &a, t)).await.ok()??;
        return Some(vec![(out, None)]);
    }
    if text.starts_with("/베스트") || text.starts_with("/best") {
        return Some(vec![(crate::jn::best_cmd(data, http, arg, at.unwrap_or_else(now_s)).await?, None)]);
    }
    if (text.starts_with("/일지") || text.starts_with("/journal")) && !text.starts_with("/일지방") && !text.starts_with("/journalroom") {
        let w = split(arg);
        if w.first().map(|x| crate::jn::WORST_WORDS.contains(&x.as_str())).unwrap_or(false) {
            return crate::jn::worst_cmd(data, http, &w[1..].join(" "), at.unwrap_or_else(now_s)).await;
        }
        if arg.trim().starts_with("자동") {
            return Some(vec![(crate::tgcfg::journal_auto(data, &w[1..]), None)]);    // /일지 자동 켜기 · 끄기 (src/tgcfg.rs)
        }
        return None;
    }
    if text.starts_with("/우위표") || text.starts_with("/edge") {
        return edge(data, http, arg, at).await;
    }
    None
}

const SIM_HELP: &str = "<b>/sim 사용법</b> - 이 가격에 청산하면 오는 알림을 미리 봅니다\n• <code>/sim sell 30673 30589 0.2</code> - 방향 진입가 청산가 랏\n• <code>/sim buy 2650 2670 0.5 골드</code> - 종목을 정해서 (안 정하면 가격이 비슷한 보유 종목, 없으면 골드)\n증거금·여유 증거금·최대 랏도 같이 보여 줍니다.\n\n<b>체결 알림 아래 'N배였다면' 줄</b>\n• <code>/sim 끄기</code> · <code>/sim 켜기</code> - 끄고 켜기 (알림의 [🙈 배수 시뮬레이션 끄기] 버튼도 같음)\n• <code>/sim 배수 5 10</code> - 몇 배로 볼지";

fn h(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// telegram_live.sim (시뮬레이션 부분) - None = Python 에게
async fn sim(data: &Path, http: &reqwest::Client, arg: &str, now: f64) -> Option<String> {
    let a = arg.replace(',', "");
    let ps: Vec<String> = split(&a);
    let parts: Vec<&str> = ps.iter().map(|x| x.as_str()).collect();
    if let Some(p0) = parts.first() {
        if ["끄기", "꺼", "off", "켜기", "켜", "on", "배수"].contains(p0) {
            return None;                                   // 설정 바꾸기 - Python
        }
    }
    let sides = ["buy", "sell", "b", "s", "매수", "매도", "롱", "숏", "long", "short"];
    if parts.len() < 4 || !sides.contains(&parts[0].to_lowercase().as_str()) {
        return Some(SIM_HELP.into());
    }
    let side = if ["buy", "b", "매수", "롱", "long"].contains(&parts[0].to_lowercase().as_str()) { "BUY" } else { "SELL" };
    let mut nums = vec![];
    if parts[1..4].iter().any(|x| !x.is_ascii()) {
        return None;                                       // 유니코드 숫자 - Python 이
    }
    for x in &parts[1..4] {
        match crate::pyfmt::float(&serde_json::json!(x))? {
            Ok(v) => nums.push(v),
            Err(()) => return Some(SIM_HELP.into()),
        }
    }
    let (entry, close, lot) = (nums[0], nums[1], nums[2]);
    if !(entry > 0.0 && close > 0.0 && lot > 0.0) {
        return None;                                       // 0 · 음수 - Python 이 (워커 답 그대로)
    }
    let want = parts[4..].join(" ").trim_matches(crate::tgset::py_space).to_lowercase();
    let d = data.to_path_buf();
    let acc: Option<(i64, String)> = tokio::task::spawn_blocking(move || -> Option<Option<(i64, String)>> {
        let c = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        Some(c.query_row("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY is_default DESC, id LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).ok())
    }).await.ok()??;
    let Some((aid, num)) = acc else { return Some("MT5 가 켜진 계좌가 없습니다.".into()) };
    let symbol = if !want.is_empty() {
        let gs = crate::admin::symbol_groups(data)?;
        let hit = gs.as_array()?.iter().find(|g| {
            g["key"].as_str() == Some(want.as_str()) || g.get("label").and_then(|x| x.as_str()).unwrap_or("").to_lowercase() == want
                || g["names"].as_array().map(|ns| ns.iter().any(|n| n.as_str().map(|n| n.to_lowercase().contains(&want)).unwrap_or(false))).unwrap_or(false)
        });
        match hit { Some(g) => g["key"].as_str()?.to_string(), None => want.to_uppercase() }
    } else {
        let rows = crate::gd::wget(http, aid, "/positions-all", 5).await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
        let near = rows.iter().find(|p| match p.get("price_current").and_then(|x| x.as_f64()) { Some(pc) if pc != 0.0 => ((entry - pc).abs() / pc) < 0.25, _ => false });
        match near { Some(p) => p["symbol"].as_str()?.to_string(), None => "gold".into() }
    };
    let q = crate::simu::Q { symbol, side: side.into(), volume: lot, price_open: entry, price_close: close, hold_min: None };
    let r = crate::simu::run(data, http, aid, &num, &q, now).await?;
    let body: Vec<String> = r["lines"].as_array()?.iter().map(|x| x.as_str().map(h)).collect::<Option<_>>()?;
    let extra: Vec<String> = r["extra"].as_array()?.iter().map(|x| x.as_str().map(h)).collect::<Option<_>>()?;
    let extra = extra.join("\n");
    Some(format!("🧪 <i>시뮬레이션</i>\n<b>{}</b>\n{}{}\n<i>수수료는 최근 평균(랏당 {}) 추정 · 스왑·스프레드 제외</i>",
                 h(r["title"].as_str()?), body.join("\n"), if extra.is_empty() { String::new() } else { format!("\n\n{extra}") }, crate::live::fc(r["fee_per_lot"].as_f64()?, 2, true)))
}
