//! 🟢 진입 알림에 붙는 판단 (api/trade.py _notify_trade 의 진입 쪽) - Python 과 같은 글
//!   week_low (services/week_low.py) · countertrend (services/countertrend.py)
//!   봉을 못 받는 등 판단할 수 없으면 None (Python 도 조용히 넘어감)
use crate::live::{fc, fsum};
use serde_json::Value;
use std::path::Path;

const DAY_KR: [&str; 7] = ["월", "화", "수", "목", "금", "토", "일"];

fn settings(data: &Path) -> Value {
    crate::settings::get(data).unwrap_or(Value::Null)
}

// ── 목 · 금 주간 저점 근처 숏 (services/week_low.py) ──

struct WlCfg {
    enabled: bool,
    k: f64,
    weekdays: Vec<i64>,
}

fn wl_cfg(st: &Value) -> WlCfg {
    let raw = st.get("week_low").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(Value::Null);
    let k = match raw.get("k") {
        None => 1.0,
        Some(v) => match crate::pyfmt::float(v) { Some(Ok(x)) => x.clamp(0.1, 5.0), _ => 1.0 },
    };
    let weekdays = match raw.get("weekdays") {
        Some(Value::Array(a)) => a.iter().filter_map(|x| {
            let s = match x { Value::String(s) => s.clone(), Value::Number(n) if n.is_i64() => n.to_string(), _ => return None };
            if !s.chars().all(|c| c.is_ascii_digit()) || s.is_empty() { return None }
            let i: i64 = s.parse().ok()?;
            (0..=4).contains(&i).then_some(i)
        }).collect(),
        _ => vec![3, 4],
    };
    WlCfg { enabled: raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true), k, weekdays }
}

fn wl_atr(h1: &[crate::sess::Candle]) -> Option<f64> {
    let mut trs: Vec<f64> = vec![];
    for w in h1.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        let ac = a.c.filter(|c| *c != 0.0);
        let x = b.h - b.l;
        let y = ac.map(|c| (b.h - c).abs()).unwrap_or(0.0);
        let z = ac.map(|c| (b.l - c).abs()).unwrap_or(0.0);
        let mut m = x;
        if y > m { m = y; }
        if z > m { m = z; }
        trs.push(m);
    }
    let n = trs.len().saturating_sub(14);
    let trs = &trs[n..];
    if trs.is_empty() { None } else { Some(fsum(trs.iter().copied()) / trs.len() as f64) }
}

fn wl_text(price: f64, low: f64, atr: Option<f64>, k: f64, wd: i64, digits: usize, ktr: Option<f64>) -> Option<String> {
    let atr = atr.filter(|a| *a > 0.0)?;
    let dist = price - low;
    if dist > k * atr {
        return None;
    }
    let f = |v: f64| fc(v, digits, false);
    let where_ = if dist < 0.0 {
        format!("주간 저점 {} 보다 {} 아래", f(low), f(-dist))
    } else {
        format!("주간 저점 {} 위 {} (1시간 ATR {:.1}배{})", f(low), f(dist), dist / atr,
                match ktr { Some(kt) if kt != 0.0 => format!(" · KTR {:.1}배", dist / kt), _ => String::new() })
    };
    Some(format!("⚠️ {}요일 주간 저점 근처 숏 - {where_}\n저점 아래로 꼬리를 찍고 되돌려 올라가면 물타기 말고 바로 자르세요. \
                  저점 아래 꼬리 뒤 되돌림에 물리기 쉬운 자리예요 (내 목 · 금 성적은 /통계 요일별).", DAY_KR[wd as usize]))
}

pub async fn week_low(data: &Path, http: &reqwest::Client, aid: i64, symbol: &str, side: &str, price: f64, now: f64) -> Option<String> {
    let st = settings(data);
    let c = wl_cfg(&st);
    if !c.enabled || side.to_uppercase() != "SELL" {
        return None;
    }
    let td = crate::withdraw::trading_day(now);
    let wd = crate::lock::weekday(td);
    let start = crate::withdraw::ny18(td - wd - 1);
    if !c.weekdays.contains(&wd) {
        return None;
    }
    let g = crate::syms::group_of(&st, symbol)?;
    let h1 = tokio::time::timeout(std::time::Duration::from_secs(6),
                                  crate::sess::candles(http, aid, &g, "1h", (start - 4 * 86400) as f64, now)).await.ok()?.ok()?;
    let week: Vec<&crate::sess::Candle> = h1.iter().filter(|b| b.t >= start).collect();
    if week.is_empty() {
        return None;
    }
    let low = week.iter().map(|b| b.l).fold(f64::INFINITY, |a, x| if x < a { x } else { a });
    let digits = if price < 10000.0 { 2 } else { 1 };
    wl_text(price, low, wl_atr(&h1), c.k, wd, digits, crate::dbl::ktr_now(data, &g, "1h", now))
}

// ── 역방향 진입 (services/countertrend.py) ──

const STRONG: f64 = 3.0;
const MA: usize = 20;
const SLOPE: usize = 5;

pub async fn countertrend(data: &Path, http: &reqwest::Client, aid: i64, symbol: &str, side: &str, price: f64, now: f64) -> Option<String> {
    let raw: Value = std::fs::read(data.join("countertrend.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let enabled = raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
    if !enabled {
        return None;
    }
    let mult = match raw.get("mult") { None => 1.0, Some(Value::Number(n)) => n.as_f64()?, Some(_) => return None };
    let opened = crate::sess::session_open("asia", now)?;
    let start = (opened as f64 - 15.0 * 60.0).min(now - 300.0 * (MA + SLOPE + 3) as f64);
    let monday = crate::lock::weekday((opened + 9 * 3600).div_euclid(86400)) == 0;
    let from = start - if monday { 3.0 * 86400.0 } else { 2.0 * 3600.0 };
    let cs = crate::sess::candles(http, aid, symbol, "5m", from, now).await.ok()?;
    let ktr = crate::sess::ktr_from(&cs, "asia", opened, "5m")?;
    if !(ktr > 0.0) {
        return None;
    }
    let first = cs.iter().find(|c| c.t <= opened && opened < c.t + 300).or_else(|| cs.iter().find(|c| c.t >= opened))?;
    let op = first.o?;
    let done: Vec<f64> = cs.iter().filter(|c| (c.t + 300) as f64 <= now).filter_map(|c| c.c).collect();
    if done.len() < MA + SLOPE {
        return None;
    }
    let n = done.len();
    let ma_now = fsum(done[n - MA..].iter().copied()) / MA as f64;
    let ma_old = fsum(done[n - MA - SLOPE..n - SLOPE].iter().copied()) / MA as f64;
    let buy = side.to_uppercase() == "BUY";
    let sg = if buy { 1.0 } else { -1.0 };
    let dist = (price - op) / ktr * sg;
    let slope = (ma_now - ma_old) * sg;
    if dist > -mult || slope >= 0.0 {
        return None;
    }
    let sell = side.to_uppercase() == "SELL";
    Some(format!("⚠️ {}역방향 진입 - 오늘 시작가 {}보다 {:.1} KTR {}에서 {} · 5분 20이평 {} 중\n(지난 1년 이런 진입은 손실, 나머지 진입은 이익이었어요)",
                 if dist <= -STRONG { "크게 " } else { "" }, fc(op, 2, false), dist.abs(), if sell { "위" } else { "아래" },
                 if sell { "매도" } else { "매수" }, if sell { "상승" } else { "하락" }))
}

// ── 피해야 할 구간 (services/avoid_zone.py entry_note) ──

pub async fn avoid_zone(data: &Path, http: &reqwest::Client, aid: i64, symbol: &str, side: &str, price: f64, now: f64) -> Option<String> {
    let st = settings(data);
    let raw = st.get("avoid_zone").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(Value::Null);
    if !raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
        return None;
    }
    let groups: Vec<String> = match raw.get("groups") {
        Some(Value::Array(a)) if !a.is_empty() => a.iter().map(|g| match g { Value::String(s) => s.clone(), v => v.to_string() }).collect(),
        _ => vec!["gold".into(), "nasdaq".into()],
    };
    let g = crate::syms::group_of(&st, symbol)?;
    if !groups.contains(&g) {
        return None;
    }
    crate::matouch::avoid_note(http, aid, &g, side.to_uppercase() == "BUY", price, now).await
}

// ── 비중 1% 규칙 (services/size_rule.py entry_note) ──

fn equity_latest(data: &Path, aid: i64) -> Option<Option<f64>> {
    let c = rusqlite::Connection::open_with_flags(data.join("equity.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let r: Option<f64> = c.query_row("SELECT balance FROM equity WHERE account_id = ? ORDER BY ts DESC LIMIT 1", [aid], |r| r.get(0)).ok()?;
    Some(r)
}

pub fn size_rule(data: &Path, aid: i64, symbol: &str, side: &str, vol: f64, positions: &[Value]) -> Option<String> {
    let st = settings(data);
    let raw = st.get("size_rule").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(Value::Null);
    if !raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
        return None;
    }
    let pct = match raw.get("pct") { None => 1.0, Some(v) => match crate::pyfmt::float(v) { Some(Ok(x)) => x.clamp(0.1, 10.0), _ => 1.0 } };
    let g = crate::syms::group_of(&st, symbol)?;
    let (step, label, ml) = match g.as_str() {
        "gold" => (10.0, "골드", 0.01),
        "nasdaq" => (100.0, "나스닥", 0.1),
        "oil" => (1.0, "오일", 0.01),
        _ => return None,
    };
    let bal = match equity_latest(data, aid) { None => 0.0, Some(Some(b)) => b, Some(None) => return None };
    let cs_pos = positions.iter().find_map(|p| p.get("contract_size").filter(|v| crate::pyfmt::truthy(Some(v))).and_then(|v| v.as_f64()));
    let cs = match cs_pos.filter(|x| *x != 0.0) { Some(x) => x, None => crate::syms::point_of(&st, &g) };
    let t = if side.to_uppercase() == "BUY" { 0 } else { 1 };
    let sv = fsum(positions.iter().filter(|p| p.get("type").and_then(|x| x.as_i64()) == Some(t)).map(|p| p.get("volume").and_then(|v| v.as_f64()).unwrap_or(0.0)));
    let side_vol = (sv != 0.0).then_some(sv);
    if bal <= 0.0 || cs <= 0.0 || vol <= 0.0 {
        return None;
    }
    let g_ = crate::pyfmt::g;
    let unit = bal * pct / 100.0 / (step * cs);
    let per = step * cs;
    let loss = vol * per;
    let x = vol / unit;
    let mut out = vec![format!("⚖️ 비중: 이번 {}lot = {}% 기준 {:.3}lot 의 {:.1}배 · {label} {}포인트 밀리면 -${} (잔고 {:.1}%)",
                               g_(vol), g_(pct), unit, x, g_(step), fc(loss, 2, false), loss / bal * 100.0)];
    if let Some(s) = side_vol.filter(|s| *s > vol + 1e-9) {
        out.push(format!("같은 방향 전체 {}lot · {}포인트에 잔고 {:.1}%", g_(s), g_(step), s * per / bal * 100.0));
    }
    if unit < ml {
        out.push(format!("잔고 ${} 에서는 최소 랏 {}lot 도 {:.1}% 예요 ({}% 를 지키려면 잔고 ${} 이상).", fc(bal, 0, false), g_(ml),
                         ml * per / bal * 100.0, g_(pct), fc(ml * per * 100.0 / pct, 0, false)));
    }
    if x > 1.5 && vol > ml + 1e-9 {
        out.push(format!("⚠️ {}% 규칙보다 {:.1}배 커요 - 손절 10% 까지 버틸 칸이 그만큼 줄어요. 다음 진입은 {:.2}lot 으로.", g_(pct), x, if unit > ml { unit } else { ml }));
    }
    Some(out.join("\n"))
}

/// 텔레그램 /비중 (services/size_rule.py cmd) - None = Python 에게
pub fn cmd_size(data: &Path, arg: &str) -> Option<String> {
    let w: Vec<String> = arg.split_whitespace().map(|x| x.trim_end_matches('%').to_string()).collect();
    let mut patch: Option<Value> = None;
    match w.first().map(|s| s.as_str()) {
        Some("켜기") | Some("on") => patch = Some(serde_json::json!({"enabled": true})),
        Some("끄기") | Some("off") => patch = Some(serde_json::json!({"enabled": false})),
        Some("기준") | Some("pct") if w.len() > 1 => match crate::pyfmt::float(&Value::String(w[1].clone())) {
            Some(Ok(x)) => patch = Some(serde_json::json!({"pct": x})),
            Some(Err(())) => {}            // ValueError - 그대로
            None => return None,
        },
        _ => {}
    }
    if let Some(p) = patch {
        match crate::saves::local(data, &serde_json::json!({"mod": "size_rule", "patch": p})) {
            crate::saves::Saved::Ok(_) => {}
            _ => return None,
        }
    }
    let st = settings(data);
    let raw = st.get("size_rule").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(Value::Null);
    let enabled = raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
    let pct = match raw.get("pct") { None => 1.0, Some(v) => match crate::pyfmt::float(v) { Some(Ok(x)) => x.clamp(0.1, 10.0), Some(Err(())) => 1.0, None => return None } };
    let g = crate::pyfmt::g;
    let p = g(pct);
    let mut lines = vec![
        format!("⚖️ <b>비중 {p}% 규칙 {}</b>", if enabled { "켜짐" } else { "꺼짐" }),
        format!("{p}% = 한 칸(골드 10 · 나스닥 100 · 오일 1포인트)이 반대로 가면 잔고의 {p}% 를 잃는 크기"),
        "진입 알림에 '이번 진입이 기준의 몇 배인지 · 한 칸 밀리면 잔고 몇 %' 가 붙어요 (1.5배 넘으면 ⚠️)".to_string(),
        String::new(),
    ];
    if let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) {
        if let Ok(mut q) = c.prepare("SELECT id, account_number, archived FROM accounts") {
            let rows: Vec<(i64, rusqlite::types::Value, Option<i64>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default();
            for (id, num, arch) in rows {
                if arch.unwrap_or(0) != 0 {
                    continue;
                }
                let b = match equity_latest(data, id) { Some(Some(b)) if b != 0.0 => b, _ => continue };
                let n = match num { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, rusqlite::types::Value::Real(f) => crate::backup::py_float(f), _ => "None".into() };
                lines.push(format!("• {n}: 잔고 ${} → 골드 {:.3}lot · 나스닥 {:.2}lot", fc(b, 0, false), b * pct / 100.0 / 1000.0, b * pct / 100.0 / 100.0));
            }
        }
    }
    lines.push(String::new());
    lines.push("손절 10%(묶음 전체)는 <code>/자동손절 묶음 10</code>".into());
    lines.push("<i>바꾸기: /비중 켜기 · 끄기 · /비중 기준 1</i>".into());
    Some(lines.join("\n"))
}
