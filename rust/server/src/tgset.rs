//! 💬 텔레그램 설정 명령 (인자 있는 것) - Rust 가 인자를 읽어 바꿀 값을 정하고, 저장은 Python 에게 부탁 (POST /internal/save)
//!   settings.json 은 Python 혼자 씀 (두 프로그램이 같이 쓰면 바꾼 것이 덮일 수 있어서) · 저장 규칙도 Python 모듈 그대로
//!   그 뒤 보이는 글은 Rust 가 (src/alerts.rs 보기 글과 같음)
//!   /출금 (큰수익 · 알림 바꾸기) · /자동손절 · /물타기 · /손절없음 · /트레일 · /목표 · /체결차트 · /장기 · /쌍봉 · /역방향 · /알림방 (추가 · 지우기) · /비중 · /손실률
//! 조금이라도 애매하면 None → Python 이 원래대로

use std::path::Path;

use serde_json::{json, Value};

pub struct Ctx<'a> {
    pub data: &'a Path,
    pub http: &'a reqwest::Client,
    pub py: &'a str,
    pub tg: &'a reqwest::Client,
    pub base: &'a str,
    pub token: &'a str,
    pub chat: &'a str,
}

pub(crate) fn py_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r' | '\x1c' | '\x1d' | '\x1e' | '\x1f' | ' ' | '\u{85}' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

fn split(s: &str) -> Vec<String> {
    s.split(py_space).filter(|x| !x.is_empty()).map(|x| x.to_string()).collect()
}

/// Python float(s) - Some(Ok) · Some(Err) = ValueError · None = 애매 (밑줄 · 무한 · 숫자 아님 글자)
fn fl(s: &str) -> Option<Result<f64, ()>> {
    if s.contains('_') || !s.is_ascii() {
        return if s.chars().any(|c| c.is_numeric() && !c.is_ascii_digit()) || s.contains('_') { None } else { Some(Err(())) };
    }
    match s.trim_matches(py_space).parse::<f64>() {
        Ok(x) if x.is_finite() => Some(Ok(x)),
        Ok(_) => None,
        Err(_) => Some(Err(())),
    }
}

/// Python int(s)
fn it(s: &str) -> Option<Result<i64, ()>> {
    if !s.is_ascii() {
        return if s.chars().any(|c| c.is_numeric()) { None } else { Some(Err(())) };
    }
    if s.contains('_') {
        return None;
    }
    match s.trim_matches(py_space).parse::<i64>() {
        Ok(x) => Some(Ok(x)),
        Err(_) => Some(Err(())),
    }
}

fn first_digit(x: &str) -> bool {
    x.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
}

/// '1.5배' 처럼 숫자로 시작하면 단위 글자를 뒤에서 뗌 (Python x.rstrip(chars) if x[:1].isdigit())
fn strip_units(w: Vec<String>, units: &[char]) -> Vec<String> {
    w.into_iter().map(|x| if first_digit(&x) { x.trim_end_matches(|c| units.contains(&c)).to_string() } else { x }).filter(|x| !x.is_empty()).collect()
}

async fn save(c: &Ctx<'_>, body: Value) -> Option<Value> {
    let d = c.data.to_path_buf();
    let b2 = body.clone();
    match tokio::task::spawn_blocking(move || crate::saves::local(&d, &b2)).await {
        Ok(crate::saves::Saved::Ok(v)) => return Some(v),
        Ok(crate::saves::Saved::Bad(_)) => return None,         // Python 이어도 저장 실패 (500)
        _ => {}
    }
    if crate::nopy() {
        return None;
    }
    let r = c.http.post(format!("{}/internal/save", c.py)).json(&body).timeout(std::time::Duration::from_secs(15)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.json().await.ok()
}

fn settings(data: &Path) -> Option<Value> {
    match std::fs::read(data.join("settings.json")) {
        Ok(b) => serde_json::from_slice(&b).ok(),
        Err(_) => Some(Value::Null),
    }
}

type Reply = (String, Option<Value>);

/// 명령 하나 처리 → (보낼 글, 버튼). cmd = 앞 명령(소문자, @봇 포함), arg = 나머지
pub async fn handle(c: &Ctx<'_>, text: &str, arg: &str, alert_ok: bool) -> Option<Reply> {
    if arg.chars().any(|ch| ch.is_numeric() && !ch.is_ascii_digit()) {
        return None;                                   // 다른 나라 숫자 글자 - Python 이 (숫자로 읽는 방식이 다를 수 있음)
    }
    let starts = |a: &str, b: &str| text.starts_with(a) || text.starts_with(b);
    if text.starts_with("/sim") && !c.data.join("rust_sim.off").exists() {
        // 🧪 /sim 끄기 · 켜기 · 배수 (telegram_live.sim 앞부분) - 시뮬레이션은 src/tgx.rs
        let a = arg.replace(',', "");
        let w = split(&a);
        let w0 = w.first().map(|x| x.as_str()).unwrap_or("");
        if ["끄기", "꺼", "off", "켜기", "켜", "on", "배수"].contains(&w0) {
            let patch = if w0 == "배수" {
                let mut m: Vec<f64> = vec![];
                let mut bad = false;
                for x in &w[1..] {
                    match crate::pyfmt::float(&json!(x.trim_end_matches(['배', 'x'])))? {
                        Ok(v) => m.push(v),
                        Err(()) => { bad = true; break; }
                    }
                }
                let m: Vec<Value> = if bad { vec![] } else { m.into_iter().filter(|x| *x > 0.0 && *x <= 1000.0).map(|x| if x == x.trunc() && x.abs() < 1e15 { json!(x as i64) } else { json!(x) }).collect() };
                if m.is_empty() {
                    return Some(("예: <code>/sim 배수 5 10</code>".into(), None));
                }
                json!({"telegram": {"trade_sim": true, "trade_sim_mult": m}})
            } else {
                { let on = ["켜기", "켜", "on"].contains(&w0); json!({"telegram": {"trade_sim": on}}) }
            };
            let st = match direct(c.data, &patch)? {
                Ok(v) => v,
                Err(m) => {
                    if w0 == "배수" {
                        return Some((format!("⚠️ {}", h(&m)), None));
                    }
                    return None;
                }
            };
            let tg = &st["telegram"];
            let on = tg.get("trade_sim").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
            let ms: Vec<String> = tg.get("trade_sim_mult").and_then(|v| v.as_array()).map(|a| a.iter().filter(|x| x.is_number()).map(|x| format!("{}배", crate::pyfmt::g(x.as_f64().unwrap_or(0.0)))).collect()).unwrap_or_default();
            return Some((if on { format!("🧪 체결 알림 아래 배수 시뮬레이션: <b>켜짐</b> ({})", ms.join(", ")) } else { "🙈 체결 알림 아래 배수 시뮬레이션: <b>꺼짐</b> (다시 켜기: /sim 켜기)".into() }, None));
        }
        return None;
    }
    if (text.starts_with("/묶기") || text.starts_with("/batch")) && !c.data.join("rust_batch.off").exists() {
        // 📦 나눠 체결 알림 묶기 시간 · 최근 체결 기록 (services/telegram_batch.py · 기록은 src/blog.rs)
        let a = arg.trim_matches(py_space).replace('초', "");
        if !a.is_empty() && a.chars().all(|ch| ch.is_ascii_digit()) {
            let t = a.trim_start_matches('0');
            let v = if t.is_empty() { 0 } else { t.parse::<i64>().unwrap_or(i64::MAX) }.clamp(0, 30);
            direct(c.data, &json!({"telegram": {"trade_batch_sec": v}}))?.ok()?;
        } else if a.chars().any(|ch| ch.is_numeric()) && a.chars().all(|ch| ch.is_numeric()) {
            return None;
        }
        return Some((crate::blog::report(&settings(c.data)?)?, None));
    }
    if text.starts_with("/update") {
        // ⬆️ 새 버전 확인 · 상태 (src/rupdate.rs) - data/rust_update.on 일 때만
        return crate::rupdate::tg_view(c.data, c.http, c.py).await;
    }
    if (text.starts_with("/잠금") || text.starts_with("/lock")) && crate::selflock::on(c.data) {
        // 🔒 스스로 잠그기 (src/selflock.rs) - 꺼진 채 (data/rust_selflock.on)
        return crate::selflock::cmd(c.data, arg);
    }
    if (text.starts_with("/표시") || text.starts_with("/show")) && lv_rust(c.data) {
        // ⚙️ 실시간 현황에 보일 것 (telegram_live._show_menu · show_button) - 현황은 Rust 가 고치는 중 (src/lvl.rs)
        let a = arg.trim_matches(py_space);
        if ["위", "위로", "고정", "top"].contains(&a) {
            lv_button(c.data, "lv:pos:top").await?;
            return Some(("📌 실시간 현황을 <b>맨 위에 고정</b>합니다.".into(), None));
        }
        if ["아래", "아래로", "bottom"].contains(&a) {
            lv_button(c.data, "lv:pos:bottom").await?;
            return Some(("⬇️ 실시간 현황을 <b>맨 아래</b>로 유지합니다 (다른 메시지가 오면 다시 맨 아래로).".into(), None));
        }
        let (t, kb) = live_menu(&settings(c.data)?);
        return Some((t, Some(kb)));
    }
    if starts("/출금", "/withdraw") {
        // 큰수익 · 알림 바꾸기만 (보기 · 출금 가능액은 src/tgx.rs → withdraw::cmd)
        let (p, big) = crate::withdraw::change_patch(arg)?;
        save(c, json!({"mod": "withdraw_notice", "patch": p})).await?;
        let st = settings(c.data)?;
        return Some((if big { crate::withdraw::big_view(&st) } else { crate::withdraw::notice_view(&st)? }, None));
    }
    if starts("/자동손절", "/autosl") {
        let w = strip_units(split(arg), &['배', '%', '초']);
        if !w.is_empty() {
            let w0 = w[0].as_str();
            let num = |i: usize| -> Option<Result<f64, ()>> { fl(&w[i]) };
            let patch = match w0 {
                "켜기" | "on" => Some(json!({"enabled": true})),
                "끄기" | "off" => Some(json!({"enabled": false})),
                "배수" | "atr" if w.len() > 1 => num(1)?.ok().map(|x| json!({"atr_k": x})),
                "최대" | "max" if w.len() > 1 => num(1)?.ok().map(|x| json!({"max_pct": x})),
                "합계" | "group" if w.len() > 1 => num(1)?.ok().map(|x| json!({"group_pct": x})),
                "묶음" | "group_mode" | "구간" => {
                    if w.len() > 1 { num(1)?.ok().map(|x| json!({"mode": "group", "group_pct": x})) } else { Some(json!({"mode": "group"})) }
                }
                "개별" | "each" => Some(json!({"mode": "each"})),
                "대기" | "wait" if w.len() > 1 => match num(1)? { Ok(x) if x.abs() < 1e15 => Some(json!({"delay_sec": x.trunc() as i64})), Ok(_) => return None, Err(()) => None },
                _ => None,
            };
            if let Some(p) = patch {
                save(c, json!({"mod": "auto_sl", "patch": p})).await?;
            }
        }
        return Some((crate::alerts::auto_sl_view(&settings(c.data)?)?, None));
    }
    if starts("/물타기", "/noavg") {
        let st = settings(c.data)?;
        let (patch, errm) = no_avg_parse(&st, arg)?;
        if let Some(p) = patch {
            save(c, json!({"mod": "no_avg", "patch": p})).await?;
        }
        let v = crate::alerts::no_avg_view(&settings(c.data)?)?;
        return Some((match errm { Some(e) => format!("⚠️ {e}\n\n{v}"), None => v }, None));
    }
    if starts("/손절없음", "/nosl") {
        let w = split(&arg.replace('%', " "));
        if !w.is_empty() {
            let patch = match w[0].as_str() {
                "켜기" | "on" => Some(json!({"enabled": true})),
                "끄기" | "off" => Some(json!({"enabled": false})),
                "대기" | "wait" if w.len() > 1 && !w[1].is_empty() && w[1].bytes().all(|b| b.is_ascii_digit()) => Some(json!({"countdown_sec": it(&w[1])?.ok()?})),
                _ => fl(&w[0])?.ok().map(|x| json!({"pct": x, "enabled": true})),
            };
            if let Some(p) = patch {
                save(c, json!({"mod": "nosl_guard", "patch": p})).await?;
            }
        }
        return Some((crate::alerts::nosl_view(&settings(c.data)?)?, None));
    }
    if starts("/트레일", "/trail") {
        let w = strip_units(split(arg), &['배', 'R']);
        let patch = match w.first().map(|s| s.as_str()) {
            Some("켜기") | Some("on") => Some(json!({"enabled": true})),
            Some("끄기") | Some("off") => Some(json!({"enabled": false})),
            Some("본절") | Some("be") if w.len() > 1 => fl(&w[1])?.ok().map(|x| json!({"be_r": x})),
            Some("거리") | Some("trail") if w.len() > 1 => fl(&w[1])?.ok().map(|x| json!({"trail_k": x})),
            Some("알림") | Some("notify") if w.len() > 1 => Some(json!({"notify_trail": w[1] == "켜기" || w[1] == "on"})),
            _ => None,
        };
        if let Some(p) = patch {
            save(c, json!({"mod": "trail_sl", "patch": p})).await?;
        }
        return Some((crate::alerts::trail_view(&settings(c.data)?)?, None));
    }
    if starts("/목표", "/target") {
        let w = strip_units(split(arg), &['R', '%', 'r']);
        let mut msg = "";
        let patch = match w.first().map(|s| s.as_str()) {
            Some("켜기") | Some("켜") | Some("on") => Some(json!({"enabled": true})),
            Some("끄기") | Some("꺼") | Some("off") => {
                msg = "\n<i>오늘 이미 걸린 잠금은 그대로예요 (다음 거래일에 풀림)</i>";
                Some(json!({"enabled": false}))
            }
            Some(x) if { let y = x.replacen('.', "", 1); !y.is_empty() && y.bytes().all(|b| b.is_ascii_digit()) } => {
                let v = fl(x)?.ok()?;
                if w.len() > 1 && (w[1] == "켜기" || w[1] == "on") { Some(json!({"target_r": v, "enabled": true})) } else { Some(json!({"target_r": v})) }
            }
            _ => None,
        };
        if let Some(p) = patch {
            save(c, json!({"mod": "profit_lock", "patch": p})).await?;
        }
        let st = settings(c.data)?;
        let accs = accounts(c.data)?;
        return Some((format!("{}{msg}", crate::alerts::target_view(&st, c.data, &accs)?), None));
    }
    if starts("/체결차트", "/tradechart") {
        let w = split(arg);
        let tf_in = |x: &str| -> Option<&'static str> {
            Some(match x.to_lowercase().as_str() {
                "2분" | "2m" => "2m", "3분" | "3m" => "3m", "5분" | "5m" => "5m", "10분" | "10m" => "10m",
                "1시간" | "1h" | "60분" => "1h", "2시간" | "2h" => "2h", "4시간" | "4h" => "4h", _ => return None,
            })
        };
        let patch = match w.first().map(|s| s.as_str()) {
            None => None,
            Some("끄기") | Some("off") => Some(json!({"on": false})),
            Some("켜기") | Some("on") => Some(json!({"on": true})),
            Some(_) => {
                let tfs: Option<Vec<&str>> = w.iter().map(|x| tf_in(x)).collect();
                let Some(tfs) = tfs else {
                    return Some(("❌ 시간봉은 2m · 3m · 5m · 10m · 1h · 2h · 4h 중에서 1~3개 (예: /체결차트 5m 1h)".into(), None));
                };
                let mut u: Vec<&str> = Vec::new();
                for t in tfs {
                    if !u.contains(&t) {
                        u.push(t);
                    }
                }
                u.truncate(3);
                Some(json!({"tfs": u, "on": true}))
            }
        };
        if let Some(p) = patch {
            save(c, json!({"mod": "trade_chart", "patch": p})).await?;
        }
        return Some((crate::alerts::trade_chart_view(&settings(c.data)?)?, None));
    }
    if starts("/장기", "/matouch") {
        let st = settings(c.data)?;
        let w = split(arg);
        let mut head = "";
        let mut patch: Option<Value> = None;
        let w0 = w.first().map(|s| s.as_str());
        match w0 {
            None => {}
            Some("켜기") | Some("on") => patch = Some(json!({"enabled": true})),
            Some("끄기") | Some("off") => patch = Some(json!({"enabled": false})),
            Some("다가옴") | Some("near") if w.len() > 1 => match fl(&w[1])? {
                Ok(x) => patch = Some(json!({"near": x})),
                Err(()) => head = "숫자로 적어 주세요 (예: /장기 다가옴 0.3)\n",
            },
            Some(s @ ("터치만" | "다가옴만" | "둘다")) => patch = Some(json!({"stage": match s { "터치만" => "touch", "다가옴만" => "near", _ => "both" }})),
            Some(s @ ("1시간" | "새벽")) if w.len() > 1 && (w[1] == "켜기" || w[1] == "끄기") => {
                patch = Some(json!({ (if s == "1시간" { "h1" } else { "night" }): w[1] == "켜기" }))
            }
            Some(x) => match gkey(&st, x)? {
                Some(g) => {
                    let (groups, tfm) = crate::alerts::ma_touch_cfg_groups_tf(&st)?;
                    let tf = if w.len() > 1 { match w[1].to_lowercase().as_str() { "3분" | "3m" | "m3" => Some("M3"), "5분" | "5m" | "m5" => Some("M5"), _ => None } } else { None };
                    if let Some(tf) = tf {
                        let mut m = serde_json::Map::new();
                        for (k, v) in &tfm {
                            m.insert(k.clone(), json!(v));
                        }
                        m.insert(g.clone(), json!(tf));
                        let mut gs = groups.clone();
                        if !gs.contains(&g) {
                            gs.push(g.clone());
                        }
                        patch = Some(json!({"tf": m, "groups": gs}));
                    } else if w.len() > 1 && w[1] == "빼기" {
                        let left: Vec<String> = groups.iter().filter(|x| **x != g).cloned().collect();
                        patch = Some(json!({"groups": if left.is_empty() { groups.clone() } else { left }}));
                    } else {
                        head = "예: /장기 골드 3분 · /장기 나스닥 5분 · /장기 골드 빼기\n";
                    }
                }
                None => head = "모르는 말이에요\n",
            },
        }
        if let Some(p) = patch {
            save(c, json!({"mod": "ma_touch", "patch": p})).await?;
        }
        return Some((format!("{head}{}", crate::alerts::ma_touch_view(&settings(c.data)?)?), None));
    }
    if starts("/쌍봉", "/double") {
        let st = settings(c.data)?;
        let w = split(arg);
        let mut head = "";
        let mut patch: Option<Value> = None;
        match w.first().map(|s| s.as_str()) {
            Some("켜기") | Some("on") => patch = Some(json!({"enabled": true})),
            Some("끄기") | Some("off") => patch = Some(json!({"enabled": false})),
            Some("시간봉") | Some("tf") => {
                let tfs: Vec<String> = w[1..].iter().map(|x| x.to_lowercase()).filter(|x| ["5m", "10m", "1h", "2h"].contains(&x.as_str())).collect();
                if tfs.is_empty() { head = "시간봉은 5m 10m 1h 2h 중에서 적어 주세요\n" } else { patch = Some(json!({"tfs": tfs})) }
            }
            Some("종목") | Some("groups") => {
                let mut gs = Vec::new();
                for x in &w[1..] {
                    if let Some(g) = gkey(&st, x)? {
                        gs.push(g);
                    }
                }
                if gs.is_empty() { head = "종목 이름을 못 찾았어요 (예: /쌍봉 종목 골드 나스닥)\n" } else { patch = Some(json!({"groups": gs})) }
            }
            Some("기준") | Some("tol") if w.len() > 1 => match fl(&w[1])? {
                Ok(x) => patch = Some(json!({"tol": x})),
                Err(()) => head = "숫자로 적어 주세요 (예: /쌍봉 기준 0.3)\n",
            },
            Some(s @ ("꺾임만" | "확정만" | "둘다")) => patch = Some(json!({"stage": match s { "꺾임만" => "turn", "확정만" => "neck", _ => "both" }})),
            _ => {}
        }
        if let Some(p) = patch {
            save(c, json!({"mod": "double_pattern", "patch": p})).await?;
        }
        return Some((format!("{head}{}", crate::alerts::double_view(&settings(c.data)?)?), None));
    }
    if starts("/역방향", "/countertrend") {
        let a = arg.trim_matches(py_space);
        if ["끄기", "꺼", "off", "켜기", "켜", "on"].contains(&a) {
            let on = ["켜기", "켜", "on"].contains(&a);
            save(c, json!({"mod": "countertrend", "patch": {"enabled": on}})).await?;
        } else if !a.is_empty() {
            let s = a.replace("ktr", "").replace("KTR", "");
            if s.contains('_') {
                return None;
            }
            match s.trim_matches(py_space).parse::<f64>() {
                Ok(m) if (0.2..=10.0).contains(&m) => {
                    save(c, json!({"mod": "countertrend", "patch": {"mult": m, "enabled": true}})).await?;
                }
                _ => return Some(("예: <code>/역방향 1.5</code> (0.2 ~ 10 KTR) · <code>/역방향 끄기</code>".into(), None)),
            }
        }
        return Some((crate::alerts::countertrend_view(c.data)?, None));
    }
    if starts("/비중", "/size") {
        // services/size_rule.py cmd - 잔고는 평가금 기록(equity.db, Rust 가 쓰는 중일 때만)
        if !crate::equity::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let w: Vec<String> = split(arg).into_iter().map(|x| x.trim_end_matches('%').to_string()).collect();
        let patch = match w.first().map(|x| x.as_str()) {
            Some("켜기") | Some("on") => Some(json!({"enabled": true})),
            Some("끄기") | Some("off") => Some(json!({"enabled": false})),
            Some("기준") | Some("pct") if w.len() > 1 => match fl(&w[1])? { Ok(x) => Some(json!({"pct": x})), Err(()) => None },
            _ => None,
        };
        if let Some(p) = patch {
            save(c, json!({"mod": "size_rule", "patch": p})).await?;
        }
        let st = settings(c.data)?;
        let raw = st.get("size_rule").filter(|v| truthy_v(v)).cloned().unwrap_or(json!({}));
        let pct = match raw.get("pct") {
            None => 1.0,
            Some(Value::Number(n)) => n.as_f64()?,
            Some(Value::Bool(b)) => if *b { 1.0 } else { 0.0 },
            Some(Value::String(x)) => match fl(x)? { Ok(v) => v, Err(()) => 1.0 },
            Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => 1.0,
        };
        if !pct.is_finite() {
            return None;
        }
        let pct = 10f64.min(0.1f64.max(pct));
        let en = raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
        let g = crate::pyfmt::g(pct);
        let mut lines = vec![format!("⚖️ <b>비중 {g}% 규칙 {}</b>", if en { "켜짐" } else { "꺼짐" }),
                             format!("{g}% = 한 칸(골드 10 · 나스닥 100 · 오일 1포인트)이 반대로 가면 잔고의 {g}% 를 잃는 크기"),
                             "진입 알림에 '이번 진입이 기준의 몇 배인지 · 한 칸 밀리면 잔고 몇 %' 가 붙어요 (1.5배 넘으면 ⚠️)".into(), String::new()];
        let eq = rusqlite::Connection::open_with_flags(c.data.join("equity.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok();
        for (id, num, archived) in accounts(c.data)? {
            if archived {
                continue;
            }
            let b: Option<f64> = eq.as_ref().and_then(|e| e.query_row("SELECT balance FROM equity WHERE account_id = ? ORDER BY ts DESC LIMIT 1", [id], |r| r.get::<_, Option<f64>>(0)).ok().flatten());
            let Some(b) = b.filter(|b| *b != 0.0) else { continue };
            lines.push(format!("• {num}: 잔고 ${} → 골드 {:.3}lot · 나스닥 {:.2}lot", crate::live::fc(b, 0, false), b * pct / 100.0 / 1000.0, b * pct / 100.0 / 100.0));
        }
        lines.extend(["".to_string(), "손절 10%(묶음 전체)는 <code>/자동손절 묶음 10</code>".into(), "<i>바꾸기: /비중 켜기 · 끄기 · /비중 기준 1</i>".into()]);
        return Some((lines.join("\n"), None));
    }
    if starts("/손실률", "/lossrate") {
        // services/float_loss.py cmd
        let a = arg.replace(',', " ").replace('%', " ");
        let words = split(&a);
        let patch = match words.first().map(|x| x.as_str()) {
            Some("끄기") | Some("off") => Some(json!({"enabled": false})),
            Some("켜기") | Some("on") => Some(json!({"enabled": true})),
            Some("다시") | Some("repeat") => match words.get(1) {
                None => None,
                Some(x) => match fl(x)? { Ok(v) => Some(json!({"repeat": (v.trunc() as i64).clamp(0, 240)})), Err(()) => None },
            },
            Some(_) => {
                let mut nums: Vec<f64> = vec![];
                for x in &words {
                    if let Ok(v) = fl(x)? {
                        if (0.5..=100.0).contains(&v) && !nums.contains(&v) {
                            nums.push(v);
                        }
                    }
                }
                nums.sort_by(|a, b| a.partial_cmp(b).unwrap());
                nums.truncate(6);
                if nums.is_empty() { None } else { Some(json!({"levels": nums, "enabled": true})) }
            }
            None => None,
        };
        if let Some(p) = patch {
            save(c, json!({"mod": "float_loss", "patch": p})).await?;
        }
        let st = settings(c.data)?;
        let g0 = st.get("guidelines").filter(|v| truthy_v(v)).cloned().unwrap_or(json!({}));
        let r = g0.get("rules").filter(|v| truthy_v(v)).and_then(|x| x.get("float_loss")).filter(|v| truthy_v(v)).cloned().unwrap_or(json!({}));
        let rule_on = r.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
        let all_on = g0.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
        let src: Vec<Value> = match r.get("levels").filter(|v| truthy_v(v)) {
            Some(Value::Array(a)) => a.clone(),
            Some(_) => return None,
            None => vec![json!(5), json!(10), json!(20)],
        };
        let mut lv: Vec<f64> = vec![];
        for v in src {
            let f = match v {
                Value::Number(n) => n.as_f64()?,
                Value::Bool(b) => if b { 1.0 } else { 0.0 },
                Value::String(x) => match fl(&x)? { Ok(f) => f, Err(()) => continue },
                _ => continue,
            };
            if !f.is_finite() {
                return None;
            }
            if 0.0 < f && f <= 100.0 && !lv.contains(&f) {
                lv.push(f);
            }
        }
        lv.sort_by(|a, b| a.partial_cmp(b).unwrap());
        lv.truncate(6);
        if lv.is_empty() {
            lv = vec![5.0, 10.0, 20.0];
        }
        let repeat: i64 = match r.get("repeat") {
            None | Some(Value::Null) => 0,
            Some(Value::Bool(b)) => *b as i64,
            Some(Value::Number(n)) => match n.as_i64() { Some(i) => i, None => { let f = n.as_f64()?; if !f.is_finite() { return None } f.trunc() as i64 } },
            Some(Value::String(x)) if x.is_empty() => 0,
            Some(_) => return None,      // 글자 숫자 등 - Python 이 (int("5") 는 되고 int("5.5") 는 오류)
        };
        let levels: Vec<String> = lv.iter().map(|v| format!("{}%", crate::pyfmt::g(*v))).collect();
        let mut lines = vec![format!("📉 평가손실 경고 <b>{}</b> · 잔고의 {} 넘으면 알림 (청산은 안 함){}{}",
            if rule_on && all_on { "켜짐" } else { "꺼짐" }, levels.join(" · "),
            if repeat != 0 { format!(" · 그 위에 있는 동안 {repeat}분마다 다시") } else { " · 단계마다 한 번".into() },
            if all_on { "" } else { "\n(지침 알림 전체가 꺼져 있어 안 옴 - 관리 화면 지침 탭)" })];
        for (id, num) in lock_accounts(c.data)? {
            let url = format!("http://127.0.0.1:{}/account-info", crate::WORKER_PORT_BASE + id);
            let info = async {
                let r = c.http.get(&url).timeout(std::time::Duration::from_secs(5)).send().await.ok()?;
                if r.status().as_u16() != 200 {
                    return None;
                }
                r.json::<Value>().await.ok()
            }.await;
            let numf = |v: Option<&Value>| -> Option<f64> {
                match v {
                    None | Some(Value::Null) => Some(0.0),
                    Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
                    Some(Value::Number(n)) => n.as_f64(),
                    Some(Value::String(x)) if x.is_empty() => Some(0.0),
                    Some(Value::String(x)) => x.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
                    _ => None,
                }
            };
            let e = crate::tgcmd::esc_pub(&num);
            match info.as_ref().filter(|i| i.is_object()).and_then(|i| Some((numf(i.get("balance"))?, numf(i.get("equity"))?))) {
                Some((bal, eqv)) => {
                    let f = eqv - bal;
                    lines.push(format!("{e}: 지금 평가손익 {}{}", crate::live::fc(f, 2, true), if bal > 0.0 { format!(" (잔고의 {:+.1}%)", f / bal * 100.0) } else { String::new() }));
                }
                None => lines.push(format!("{e}: MT5 연결 안 됨")),
            }
        }
        lines.push("<i>바꾸기: /손실률 5 10 20 · /손실률 끄기 · 켜기 · /손실률 다시 10 (분, 0 = 한 번만)</i>".into());
        return Some((lines.join("\n"), None));
    }
    if starts("/백업", "/backup") {
        if !crate::backup::claimed() {
            return None;
        }
        let w = split(arg);
        if let Some(on) = match w.first().map(|s| s.as_str()) { Some("켜기") | Some("on") => Some(true), Some("끄기") | Some("off") => Some(false), _ => None } {
            save(c, json!({"mod": "backup", "patch": {"enabled": on}})).await?;
            let (en, h, m) = crate::backup::cfg(&settings(c.data)?);
            return Some((format!("💾 매일 자동 백업 {} · 매일 {h:02}:{m:02}", if en { "켜짐" } else { "꺼짐" }), None));
        }
        // 오래 걸리니 따로 돌림 (그 사이 다른 명령도 받음) - 다 되면 결과만 (보냈으면 zip 이 곧 답)
        let (data, tg, base, token) = (c.data.to_path_buf(), c.tg.clone(), c.base.to_string(), c.token.to_string());
        let cid = c.chat.to_string();
        tokio::spawn(async move {
            let t0 = std::time::Instant::now();
            let res = crate::backup::run(data, "지금").await;
            if res != "보냈어요" {
                if t0.elapsed() < std::time::Duration::from_secs(2) {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;   // '만들고 있어요' 보다 먼저 가지 않게
                }
                crate::tg::send(&tg, &base, &token, &cid, &res, None).await;
            }
        });
        return Some(("💾 백업을 만들고 있어요…".into(), None));
    }
    if starts("/원화", "/krw") {
        if !crate::fx::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        if let Some(p) = crate::fx::parse(arg) {
            save(c, json!({"mod": "fx", "patch": p})).await?;
        }
        if crate::fx::rate().is_none() {
            crate::fx::refresh(c.http).await;
        }
        let (t, kb) = crate::fx::view(&settings(c.data)?);
        return Some((t, Some(kb)));
    }
    if starts("/중요도", "/alerts") {
        if !alert_ok {
            return None;
        }
        let w = split(arg);
        let patch = match w.first().map(|s| s.as_str()) {
            Some("긴급방") | Some("urgent") => {
                let v = w.get(1).cloned().unwrap_or_default();
                Some(json!({"urgent_chat_id": if v.is_empty() || v == "끄기" || v == "off" { String::new() } else { v }}))
            }
            Some("반복") | Some("repeat") => {
                let nums: Vec<i64> = w[1..].iter().filter(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit())).filter_map(|x| x.parse().ok()).collect();
                let mut p = serde_json::Map::new();
                if let Some(a) = nums.first() {
                    p.insert("repeat_min".into(), json!(a));
                }
                if let Some(b) = nums.get(1) {
                    p.insert("repeat_max".into(), json!(b));
                }
                if p.is_empty() { None } else { Some(Value::Object(p)) }
            }
            _ => None,
        };
        if let Some(p) = patch {
            save(c, json!({"mod": "alerts", "patch": p})).await?;
        }
        let (t, kb) = crate::alerts::view(&settings(c.data)?)?;
        return Some((t, Some(kb)));
    }
    if starts("/되돌림", "/retrace") {
        let w = split(arg);
        let mut head = String::new();
        let mut patch: Option<Value> = None;
        match w.first().map(|s| s.as_str()) {
            Some("켜기") | Some("on") => { patch = Some(json!({"enabled": true})); head = "✅ 알림을 켰어요\n".into(); }
            Some("끄기") | Some("off") => { patch = Some(json!({"enabled": false})); head = "🔕 알림을 껐어요 (/되돌림 으로 상태는 볼 수 있어요)\n".into(); }
            Some("알림") | Some("레벨") | Some("levels") => {
                let mut lv: Vec<f64> = Vec::new();
                for x in &w[1..] {
                    let x = x.trim_end_matches('%');
                    if let Ok(v) = fl(x)? {
                        let best = crate::retrace::LEVELS.iter().cloned().min_by(|a, b| (a - v).abs().partial_cmp(&(b - v).abs()).unwrap()).unwrap();
                        if (best - v).abs() <= 1.5 && !lv.contains(&best) {
                            lv.push(best);
                        }
                    }
                }
                lv.sort_by(|a, b| a.partial_cmp(b).unwrap());
                if lv.is_empty() {
                    head = "레벨을 못 읽었어요 (예: /되돌림 알림 50 100)\n".into();
                } else {
                    head = format!("✅ 알릴 레벨: {}\n", lv.iter().map(|x| crate::retrace::lvtxt(*x)).collect::<Vec<_>>().join(" · "));
                    patch = Some(json!({"alert_levels": lv}));
                }
            }
            Some("큰봉만") | Some("big") => { patch = Some(json!({"big_only": true})); head = "✅ 평소보다 큰 봉(최근 20봉 평균 이상)만 알려요\n".into(); }
            Some("모든봉") | Some("all") => { patch = Some(json!({"big_only": false})); head = "✅ 모든 1시간봉을 알려요\n".into(); }
            _ => {}
        }
        if let Some(p) = patch {
            save(c, json!({"mod": "retrace", "patch": p})).await?;
        }
        let v = crate::retrace::view(c.data.to_path_buf(), c.http.clone()).await?;
        return Some((format!("{head}{v}"), None));
    }
    if starts("/노트", "/notes") {
        let a = arg.trim_matches(py_space);
        if !(a.starts_with("추가") || a.starts_with("add")) {
            return None;
        }
        let body = match a.find(py_space) { Some(i) => a[i..].trim_start_matches(py_space).to_string(), None => String::new() };
        if body.is_empty() {
            return Some(("예: <code>/노트 추가 돌파봉 나오면 반대 포지션은 바로 정리</code>".into(), None));
        }
        crate::writes::add_memo(c.data, &body)?;
        let esc = body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
        return Some((format!("📘 메모에 더했어요: {esc}"), None));
    }
    if starts("/돌파", "/bob") || starts("/breakout", "/breakout") {
        if !crate::bob::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let w = split(arg);
        if w.len() > 1 && (w[0] == "종목" || w[0] == "groups") {
            let st = settings(c.data)?;
            let ok: Vec<String> = w[1..].iter().filter(|x| crate::syms::is_group(&st, x)).cloned().collect();
            if !ok.is_empty() {
                save(c, json!({"mod": "breakout", "patch": {"groups": ok}})).await?;
            }
        }
        let t = crate::bob::status_text(c.data, c.http).await?;
        let kb = crate::bob::markup(&crate::bob::view_cfg(c.data));
        return Some((t, Some(kb)));
    }
    if starts("/증거금", "/margin") {
        // services/margin_alert.py cmd
        let a2 = arg.replace(',', " ").replace('%', " ");
        let mut words: Vec<String> = split(&a2);
        if !matches!(words.first().map(|x| x.as_str()), Some("잠금") | Some("lock") | Some("알림") | Some("alert")) {
            words.clear();                             // 모르는 말 - 지금 설정만 보여 줌 (Python 과 같음)
        }
        let pf = |w: &str| -> Option<Option<f64>> {
            if !w.is_ascii() {
                return None;                          // 유니코드 숫자 등은 Python 이
            }
            match crate::pyfmt::float(&Value::String(w.to_string()))? { Ok(x) => Some(Some(x)), Err(()) => Some(None) }
        };
        if matches!(words.first().map(|x| x.as_str()), Some("잠금") | Some("lock")) {
            let v = words.get(1).cloned().unwrap_or_default();
            let patch = if v == "끄기" || v == "off" { Some(json!({"enabled": false})) }
                else if v == "켜기" || v == "on" { Some(json!({"enabled": true})) }
                else { pf(&v)?.map(|x| json!({"pct": x, "enabled": true})) };
            if let Some(p) = patch {
                save(c, json!({"mod": "margin_lock", "patch": p})).await?;
            }
            words.clear();
        }
        if matches!(words.first().map(|x| x.as_str()), Some("알림") | Some("alert")) {
            let rest = &words[1..];
            if matches!(rest.first().map(|x| x.as_str()), Some("끄기") | Some("off")) {
                save(c, json!({"mod": "margin_alert", "patch": {"enabled": false}})).await?;
            } else if matches!(rest.first().map(|x| x.as_str()), Some("켜기") | Some("on")) {
                save(c, json!({"mod": "margin_alert", "patch": {"enabled": true}})).await?;
            } else if !rest.is_empty() {
                let mut nums: Vec<f64> = vec![];
                for w in rest {
                    if let Some(x) = pf(w)? {
                        if x > 0.0 && x <= 100.0 && !nums.contains(&x) {
                            nums.push(x);
                        }
                    }
                }
                nums.sort_by(|a, b| a.partial_cmp(b).unwrap());
                nums.truncate(6);
                if !nums.is_empty() {
                    save(c, json!({"mod": "margin_alert", "patch": {"levels": nums, "enabled": true}})).await?;
                }
            }
        }
        let st = settings(c.data)?;
        let t = crate::margin::view(&st, c.data, c.http).await?;
        return Some((t, None));
    }
    // 📝 근거방 · 📍 매물대방 · 📒 일지방 · 📈 흐름방 정하기 (services/rooms.py cmd) - 📊 현황방은 현황을 바로 옮겨야 해서 Python
    let room = if starts("/매물대방", "/zoneroom") || starts("/트뷰방", "/tvroom") { Some("tv") }
        else if starts("/흐름방", "/flowroom") { Some("flow") }
        else if starts("/일지방", "/journalroom") { Some("journal") }
        else if starts("/근거방", "/reasonroom") { Some("reason") }
        else if starts("/현황방", "/liveroom") && lv_rust(c.data) { Some("live") }
        else { None };
    if let Some(name) = room {
        const NAMES: [(&str, &str, &str); 5] = [
            ("reason", "📝 근거방", "진입 · 청산할 때 근거만 짧게 (체결 알림은 메인방 그대로)"),
            ("tv", "📍 매물대방", "매물대 지지 · 저항 도착 · 익절 자리 (서버 계산 · 트뷰 웹훅)"),
            ("journal", "📒 일지방", "매매일지 그림 (묶음이 끝나면 자동)"),
            ("live", "📊 현황방", "실시간 현황 (메인방엔 더 안 올라옴)"),
            ("flow", "📈 흐름방", "원웨이 · 장 성격 · 우위표 · 쌍봉 · 120이평 터치 · 되돌림 · 시나리오 · 예측 · KTR 브리핑 · 지표 예정"),
        ];
        let (_, label, desc) = NAMES.iter().find(|x| x.0 == name).unwrap();
        let cmd = match name { "reason" => "/근거방", "tv" => "/매물대방", "journal" => "/일지방", "live" => "/현황방", _ => "/흐름방" };
        let w = split(arg);
        let v = w.first().cloned().unwrap_or_default();
        if v == "끄기" || v == "off" {
            save(c, json!({"mod": "room_chat", "name": name, "chat": ""})).await?;
            if name == "live" {
                crate::lvl::force();
            }
            return Some((format!("{label}을 껐어요. 이 알림은 다시 메인방으로 와요."), None));
        }
        if !v.is_empty() {
            let text: String = format!("{label}이 됐어요 - 여기로 {desc} 알림이 와요.").chars().take(4000).collect();
            let r = c.tg.post(format!("{}/bot{}/sendMessage", c.base, c.token))
                .json(&json!({"chat_id": v, "text": text, "disable_web_page_preview": true})).send().await;
            let ok = match r { Ok(r) => r.json::<Value>().await.ok().and_then(|x| x.get("ok").and_then(|o| o.as_bool())).unwrap_or(false), Err(_) => false };
            if !ok {
                return Some((format!("❌ {v} 로 보내지 못했어요. 봇을 그 그룹에 넣었는지, 그 그룹에서 /id 로 받은 숫자(보통 -100…)인지 확인해 주세요."), None));
            }
            save(c, json!({"mod": "room_chat", "name": name, "chat": v})).await?;
            if name == "live" {
                crate::lvl::force();
            }
            return Some((format!("✅ {label} 설정 완료 ({v})"), None));
        }
        let st = settings(c.data)?;
        let mut lines = vec!["<b>알림 전용 방</b>".to_string()];
        for (n, lb, d) in NAMES {
            let sect = if n == "reason" { st.get("reason_room").and_then(|r| r.get("chat_id")) } else { st.get("rooms").and_then(|r| r.get(n)) };
            let ch = crate::alerts::or_empty_pub(sect)?;
            lines.push(format!("{lb}: {}  <i>({d})</i>", if ch.is_empty() { "없음".to_string() } else { ch }));
        }
        lines.push(format!("\n<i>만들기: 텔레그램에서 그룹을 만들고 이 봇을 넣기 → 그 그룹에서 /id → 여기서 {cmd} -100…\n끄기: {cmd} 끄기</i>"));
        return Some((lines.join("\n"), None));
    }
    if starts("/알림방", "/alertroom") {
        if !alert_ok {
            return None;
        }
        let w = split(arg);
        if w.len() >= 3 && (w[0] == "추가" || w[0] == "add") {
            let name: String = w[1..w.len() - 1].join(" ").chars().take(20).collect();
            let v = w[w.len() - 1].clone();
            let ok_chat = { let b = v.as_bytes(); let digits = |s: &[u8]| (5..=20).contains(&s.len()) && s.iter().all(|x| x.is_ascii_digit());
                (if b.first() == Some(&b'-') { digits(&b[1..]) } else { digits(b) })
                || (b.first() == Some(&b'@') && (5..=32).contains(&(b.len() - 1)) && b[1..].iter().all(|x| x.is_ascii_alphanumeric() || *x == b'_')) };
            if !ok_chat {
                return Some(("❌ chat id 모양이 아니에요 (그룹이면 보통 -100 으로 시작하는 숫자)".into(), None));
            }
            // rooms.post 와 같게: 서식 없이 · 링크 미리보기 끔
            let r = c.tg.post(format!("{}/bot{}/sendMessage", c.base, c.token))
                .json(&json!({"chat_id": v, "text": format!("🗂 {name} 방이 됐어요 - /알림방 에서 고른 알림이 여기로 와요."), "disable_web_page_preview": true}))
                .send().await.ok()?;
            let ok = r.json::<Value>().await.ok().and_then(|x| x.get("ok").and_then(|o| o.as_bool())).unwrap_or(false);
            if !ok {
                return Some((format!("❌ {v} 로 보내지 못했어요. 봇을 그 그룹에 넣었는지 확인해 주세요."), None));
            }
            let res = save(c, json!({"mod": "rooms_add", "name": name, "chat": v})).await?;
            if res.get("ok") != Some(&Value::Bool(true)) {
                return Some((res.get("error")?.as_str()?.to_string(), None));
            }
        } else if w.len() >= 2 && ["지우기", "삭제", "del"].contains(&w[0].as_str()) {
            let res = save(c, json!({"mod": "rooms_del", "name": w[1..].join(" ")})).await?;
            if res.get("ok") != Some(&Value::Bool(true)) {
                return Some((res.get("error")?.as_str()?.to_string(), None));
            }
        }
        let (t, kb) = crate::alerts::rooms_view(&settings(c.data)?)?;
        return Some((t, Some(kb)));
    }
    None
}

/// Python `x or {}` - 비었거나 거짓이면 기본값
fn truthy_v(v: &Value) -> bool {
    crate::pyfmt::truthy(Some(v))
}

/// 잠금을 켠 계좌 (services/withdraw_notice._accounts - id 순)
fn lock_accounts(data: &Path) -> Option<Vec<(i64, String)>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut q = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY id").ok()?;
    let v = q.query_map([], |r| {
        let n: rusqlite::types::Value = r.get(1)?;
        Ok((r.get::<_, i64>(0)?, match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, _ => "None".into() }))
    }).ok()?.collect::<rusqlite::Result<Vec<_>>>().ok()?;
    Some(v)
}

fn accounts(data: &Path) -> Option<Vec<(i64, String, bool)>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut q = c.prepare("SELECT id, account_number, archived FROM accounts").ok()?;
    let v = q.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get::<_, Option<i64>>(2)?.unwrap_or(0) != 0)))
        .ok()?.collect::<rusqlite::Result<Vec<_>>>().ok()?;
    Some(v)
}

/// edge_table._gkey - 종목 이름 → key (Some(None) = 못 찾음 · None = 애매)
fn gkey(st: &Value, word: &str) -> Option<Option<String>> {
    let w = word.to_lowercase();
    let gl = crate::alerts::symbol_groups(st)?;
    Some(gl.into_iter().find(|(k, l)| w == k.to_lowercase() || w == l.to_lowercase()).map(|(k, _)| k))
}

/// services/no_avg.parse → (patch, 오류 글)
fn no_avg_parse(st: &Value, arg: &str) -> Option<(Option<Value>, Option<&'static str>)> {
    let w = split(arg);
    if w.is_empty() {
        return Some((None, None));
    }
    let a = w[0].to_lowercase();
    let rest = &w[1..];
    let off = !rest.is_empty() && ["끄기", "꺼", "off"].contains(&rest[rest.len() - 1].as_str());
    const NUM: &str = "숫자를 확인해 주세요";
    let numf = |s: &str| -> Option<Result<f64, ()>> { fl(s) };
    Some(match a.as_str() {
        "켜기" | "켜" | "on" => (Some(json!({"enabled": true})), None),
        "끄기" | "꺼" | "off" => (Some(json!({"enabled": false})), None),
        "방식" | "mode" => {
            let m = match rest.first().map(|s| s.as_str()) { Some("청산") | Some("close") => Some("close"), Some("경고") | Some("warn") => Some("warn"), Some("잠금") | Some("lock") => Some("lock"), _ => None };
            match m {
                None => (None, Some("방식은 청산 · 경고 · 잠금 중 하나예요")),
                Some("lock") if rest.len() > 1 => match it(&rest[1])? { Ok(n) => (Some(json!({"mode": "lock", "lock_min": n})), None), Err(()) => (None, Some(NUM)) },
                Some(m) => (Some(json!({"mode": m})), None),
            }
        }
        "허용" | "allow" => match rest.first() { None => (None, Some(NUM)), Some(x) => match it(x)? { Ok(n) => (Some(json!({"allow_n": n})), None), Err(()) => (None, Some(NUM)) } },
        "조건" | "combine" => (Some(json!({"combine": if rest.first().map(|s| s == "모두" || s == "all").unwrap_or(false) { "all" } else { "any" }})), None),
        "포인트" | "pts" | "point" => {
            if off && rest.len() == 1 {
                (Some(json!({"pts_on": false})), None)
            } else {
                let g = match rest.first() { Some(x) => no_avg_gkey(st, x)?, None => None };
                match g {
                    Some(g) if rest.len() >= 2 => match numf(&rest[1])? { Ok(x) => (Some(json!({"pts_on": true, "pts": {g: x}})), None), Err(()) => (None, Some(NUM)) },
                    _ => (None, Some("예: /물타기 포인트 나스닥 20")),
                }
            }
        }
        "잔고" | "pct" | "%" => {
            if off { (Some(json!({"pct_on": false})), None) } else {
                match rest.first() { None => (None, Some(NUM)), Some(x) => match numf(x.trim_end_matches('%'))? { Ok(v) => (Some(json!({"pct_on": true, "pct": v})), None), Err(()) => (None, Some(NUM)) } }
            }
        }
        "ktr" => {
            if off { (Some(json!({"ktr_on": false})), None) } else {
                match rest.first() {
                    None => (None, Some(NUM)),
                    Some(x) => match numf(x)? {
                        Ok(v) => { let mut p = json!({"ktr_on": true, "ktr": v}); if rest.len() > 1 { p["ktr_tf"] = json!(rest[1]); } (Some(p), None) }
                        Err(()) => (None, Some(NUM)),
                    },
                }
            }
        }
        "합계" | "max" => {
            if off { (Some(json!({"max_on": false})), None) } else {
                match rest.first() { None => (None, Some(NUM)), Some(x) => match numf(x)? { Ok(v) => (Some(json!({"max_on": true, "max_x": v})), None), Err(()) => (None, Some(NUM)) } }
            }
        }
        "종목" | "group" => {
            let g = match rest.first() { Some(x) => no_avg_gkey(st, x)?, None => None };
            match g {
                Some(g) if rest.len() >= 2 => (Some(json!({"groups": {g: !off}})), None),
                _ => (None, Some("예: /물타기 종목 골드 끄기")),
            }
        }
        _ => (None, Some("모르는 설정이에요")),
    })
}

/// no_avg._group_key (앞뒤 빈칸 떼고 소문자로 key · 이름 비교)
fn no_avg_gkey(st: &Value, word: &str) -> Option<Option<String>> {
    let w = word.trim_matches(py_space).to_lowercase();
    let gl = crate::alerts::symbol_groups(st)?;
    Some(gl.into_iter().find(|(k, l)| w == k.to_lowercase() || w == l.to_lowercase()).map(|(k, _)| k))
}


fn h(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// update_settings(patch) 를 Rust 가 바로 (rust_save.off 면 None = Python) → Ok(저장된 전체) · Err(확인 규칙 글)
pub(crate) fn direct(data: &Path, patch: &Value) -> Option<Result<Value, String>> {
    if data.join("rust_save.off").exists() {
        return None;
    }
    match crate::settings::update(data, patch, false, None) {
        Ok(v) => Some(Ok(v)),
        Err(crate::settings::E::Bad(m)) => Some(Err(m)),
        Err(_) => None,
    }
}

/// 실시간 현황을 Rust 가 고치는 중 (src/lvl.rs) - 아니면 /표시 · /현황방 · lv: 버튼은 Python
pub(crate) fn lv_rust(data: &Path) -> bool {
    crate::lvl::RUNNING.load(std::sync::atomic::Ordering::SeqCst) && crate::notify::ALERT_FP_OK.load(std::sync::atomic::Ordering::SeqCst)
        && !data.join("rust_show.off").exists()
}

const LIVE_PARTS: [(&str, &str); 11] = [
    ("oneway", "원웨이"), ("bob", "돌파캔들(BOB)"), ("ea", "EA 경고"), ("equity", "평가금·손익"), ("margin", "증거금"),
    ("withdraw", "출금 가능"), ("liq", "강제청산까지"), ("positions", "포지션"),
    ("split", "구간매매·직접 나눠 보기"), ("sltp", "SL·TP시 예상 손익"), ("buttons", "SL·TP 버튼"),
];

fn live_show(st: &Value) -> Vec<(&'static str, bool)> {
    let saved = st.get("live_show").filter(|v| crate::pyfmt::truthy(Some(v)));
    LIVE_PARTS.iter().map(|(k, _)| (*k, match saved.and_then(|m| m.get(*k)) { None => true, Some(v) => crate::pyfmt::truthy(Some(v)) })).collect()
}

/// telegram_live._show_menu
pub(crate) fn live_menu(st: &Value) -> (String, Value) {
    let sh = live_show(st);
    let mut kb: Vec<Value> = vec![];
    let mut row: Vec<Value> = vec![];
    for (i, (k, label)) in LIVE_PARTS.iter().enumerate() {
        row.push(json!({"text": format!("{}{label}", if sh[i].1 { "✅ " } else { "▫️ " }), "callback_data": format!("lv:t:{k}")}));
        if row.len() == 2 {
            kb.push(Value::Array(std::mem::take(&mut row)));
        }
    }
    if !row.is_empty() {
        kb.push(Value::Array(row));
    }
    kb.push(json!([{"text": "모두 켜기", "callback_data": "lv:all:1"}, {"text": "모두 끄기", "callback_data": "lv:all:0"}]));
    let pos = if st["telegram"].get("live_position").and_then(|v| v.as_str()) == Some("bottom") { "bottom" } else { "top" };
    kb.push(json!([{"text": format!("{}📌 맨 위 고정", if pos == "top" { "✅ " } else { "" }), "callback_data": "lv:pos:top"},
                   {"text": format!("{}⬇️ 맨 아래 유지", if pos == "bottom" { "✅ " } else { "" }), "callback_data": "lv:pos:bottom"}]));
    ("⚙️ <b>실시간 현황에 보일 것</b>\n누르면 켜고 끕니다. 현황에 바로 반영됩니다. (잠금 줄은 항상 보임)\n<b>위치</b> 📌 맨 위 고정: 대화방 위에 고정 · ⬇️ 맨 아래 유지: 다른 메시지가 오면 현황을 맨 아래로 다시 보냄".into(), json!({"inline_keyboard": kb}))
}

/// telegram_live.show_button (lv:t · lv:all · lv:pos) → (답, 고친 메뉴) · None = Python
pub(crate) async fn lv_button(data: &Path, d: &str) -> Option<(String, Option<(String, Value)>)> {
    let st = settings(data)?;
    let mut cur = match st.get("live_show") { Some(Value::Object(m)) => m.clone(), Some(v) if !crate::pyfmt::truthy(Some(v)) => serde_json::Map::new(), None => serde_json::Map::new(), _ => return None };
    let ans;
    let mut patch = None;
    if let Some(k) = d.strip_prefix("lv:t:") {
        let Some(i) = LIVE_PARTS.iter().position(|(x, _)| *x == k) else { return Some(("잘못된 버튼".into(), None)) };
        let on = !live_show(&st)[i].1;
        cur.insert(k.into(), json!(on));
        ans = format!("{} {}", LIVE_PARTS[i].1, if on { "켬" } else { "끔" });
        patch = Some(json!({"live_show": cur}));
    } else if d.starts_with("lv:all:") {
        let on = d.ends_with(":1");
        let m: serde_json::Map<String, Value> = LIVE_PARTS.iter().map(|(k, _)| (k.to_string(), json!(on))).collect();
        ans = (if on { "모두 켬" } else { "모두 끔" }).to_string();
        patch = Some(json!({"live_show": m}));
    } else if d.starts_with("lv:pos:") {
        let pos = if d.ends_with("bottom") { "bottom" } else { "top" };
        direct(data, &json!({"telegram": {"live_position": pos}}))?.ok()?;
        ans = (if pos == "top" { "📌 맨 위 고정" } else { "⬇️ 맨 아래 유지" }).to_string();
    } else {
        return Some((String::new(), None));
    }
    if let Some(p) = patch {
        direct(data, &p)?.ok()?;
    }
    crate::lvl::force();
    Some((ans, Some(live_menu(&settings(data)?))))
}
