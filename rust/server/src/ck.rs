//! 단타 점검표 7칸 (services/checklist7.py 와 같게) - 텔레그램 /점검표 [종목...]
use crate::et::C;
use serde_json::{json, Value};
use std::path::Path;

const MA_FAST: usize = 22;
const MA_SLOW: usize = 120;
const PV: usize = 3;
const PASS_PCT: f64 = 60.0;

struct Row {
    k: &'static str,
    name: &'static str,
    tf: &'static str,
    v: i64,
    txt: String,
    grp: &'static str,
}

fn day_candle(d1: &[C]) -> (i64, String) {
    let Some(b) = d1.last() else { return (0, "일봉 없음".into()) };
    if b.c > b.o {
        (1, "오늘 일봉 양봉".into())
    } else if b.c < b.o {
        (-1, "오늘 일봉 음봉".into())
    } else {
        (0, "오늘 일봉 보합".into())
    }
}

fn ma_align(cs: &[C]) -> (i64, String) {
    let xs: Vec<f64> = cs.iter().map(|c| c.c).collect();
    let f = if xs.is_empty() { None } else { *crate::et::ma_series(&xs, MA_FAST, "SMA").last().unwrap() };
    let s = if xs.is_empty() { None } else { *crate::et::ma_series(&xs, MA_SLOW, "SMA").last().unwrap() };
    let (Some(f), Some(s)) = (f, s) else { return (0, format!("봉이 모자라요 ({MA_SLOW}개 필요)")) };
    if f > s {
        (1, format!("{MA_FAST}이평 {f:.2} > {MA_SLOW}이평 {s:.2} 정배열"))
    } else if f < s {
        (-1, format!("{MA_FAST}이평 {f:.2} < {MA_SLOW}이평 {s:.2} 역배열"))
    } else {
        (0, "두 이평이 같음".into())
    }
}

fn trend_line(cs: &[C]) -> (i64, String) {
    let cs = &cs[cs.len().saturating_sub(150)..];
    if cs.len() < 2 * PV + 5 {
        return (0, "봉이 모자라요".into());
    }
    let (highs, lows) = crate::et::pivots_pub(cs, PV);
    let n = cs.len() - 1;
    let p = cs[n].c;
    let at = |a: (usize, f64), b: (usize, f64)| b.1 + (b.1 - a.1) / (b.0 as f64 - a.0 as f64) * (n as f64 - b.0 as f64);
    let k = lows.len();
    if k >= 2 && lows[k - 1].1 > lows[k - 2].1 {
        let line = at(lows[k - 2], lows[k - 1]);
        return if p >= line { (1, format!("상승 추세선 {line:.2} 위")) } else { (-1, format!("상승 추세선 {line:.2} 아래로 깸")) };
    }
    let k = highs.len();
    if k >= 2 && highs[k - 1].1 < highs[k - 2].1 {
        let line = at(highs[k - 2], highs[k - 1]);
        return if p <= line { (-1, format!("하락 추세선 {line:.2} 아래")) } else { (1, format!("하락 추세선 {line:.2} 위로 뚫음")) };
    }
    (0, "오르는 저점 · 내려오는 고점이 없음 (추세선 없음)".into())
}

fn mn(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

fn mx(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

fn wick(cs: &[C]) -> (i64, String) {
    let Some(b) = cs.last() else { return (0, "봉 없음".into()) };
    let r = b.h - b.l;
    if r <= 0.0 {
        return (0, "움직임 없음".into());
    }
    let (lo, up) = (mn(b.o, b.c) - b.l, b.h - mx(b.o, b.c));
    if lo >= 0.4 * r && lo >= 2.0 * up {
        return (1, format!("아래꼬리 길게 ({:.0}%)", lo / r * 100.0));
    }
    if up >= 0.4 * r && up >= 2.0 * lo {
        return (-1, format!("위꼬리 길게 ({:.0}%)", up / r * 100.0));
    }
    (0, "긴 꼬리 없음".into())
}

fn double_band(cs: &[C]) -> (i64, String) {
    let look = 3;
    if cs.len() < 25 {
        return (0, "봉이 모자라요".into());
    }
    for j in 0..look {
        let sub = &cs[..cs.len() - j];
        let closes: Vec<f64> = sub.iter().map(|c| c.c).collect();
        let opens: Vec<f64> = sub.iter().map(|c| c.o).collect();
        let (Some(a), Some(b)) = (crate::et::bb(&closes, 20, 2.0), crate::et::bb(&opens, 4, 4.0)) else { continue };
        let x = sub[sub.len() - 1];
        let when = if j == 0 { "방금 봉".to_string() } else { format!("{j}봉 전") };
        if x.l <= mn(a.2, b.2) {
            return (1, format!("두 밴드 하단에 닿음 ({when})"));
        }
        if x.h >= mx(a.1, b.1) {
            return (-1, format!("두 밴드 상단에 닿음 ({when})"));
        }
    }
    (0, format!("최근 {look}봉 두 밴드에 같이 닿지 않음"))
}

fn text(label: &str, rows: &[Row]) -> String {
    let buy = rows.iter().filter(|r| r.v > 0).count();
    let sell = rows.iter().filter(|r| r.v < 0).count();
    let side = if buy > sell { "매수" } else if sell > buy { "매도" } else { "" };
    let pct = crate::settings::py_round(buy.max(sell) as f64 / rows.len() as f64 * 100.0, 2);
    let pass = !side.is_empty() && pct >= PASS_PCT;
    let verdict = if side.is_empty() { "중립".to_string() } else { format!("{side} 우위") };
    let ic = |v: i64| if v > 0 { "🟢 매수" } else if v < 0 { "🔴 매도" } else { "⚪ —" };
    let mut l = vec![format!("📋 <b>{} 단타 점검표</b>", crate::et::esc(label))];
    let mut last = "";
    for x in rows {
        if x.grp != last {
            let n = rows.iter().filter(|y| y.grp == x.grp).count();
            l.push(format!("\n<b>{} 신호 {n}칸</b>", x.grp));
            last = x.grp;
        }
        l.push(format!("{} · {} ({}) - {}", ic(x.v), x.name, x.tf, crate::et::esc(&x.txt)));
    }
    l.push(format!("\n매수 <b>{buy}</b> · 매도 <b>{sell}</b> → <b>{} {pct:.2}%</b>{}", crate::et::esc(&verdict), if pass { " ✅ 60% 넘음" } else { "" }));
    l.push(format!("<i>% 는 {}칸 중 맞은 칸 비율 (이길 확률 아님) · 웹 실시간 차트 아래에서 칸을 눌러 직접 바꿀 수 있어요</i>", rows.len()));
    l.join("\n")
}

async fn rates(http: &reqwest::Client, aid: i64, group: &str, tf: &str, count: usize, now: f64) -> Option<Vec<C>> {
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = http.get(url).query(&[("symbol", group), ("timeframe", tf), ("count", &count.to_string()), ("from_ts", &crate::sess::iso_utc(now - 86400.0)), ("to_ts", &crate::sess::iso_utc(now + 60.0))])
        .timeout(std::time::Duration::from_secs(20)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let rows: Value = r.json().await.ok()?;
    let fl = |v: Option<&Value>| -> Option<f64> {
        match v { None | Some(Value::Null) => Some(0.0), Some(Value::Number(n)) => n.as_f64(), _ => None }
    };
    let mut out = vec![];
    for x in rows.as_array()? {
        let c = fl(x.get("close"))?;
        let o = fl(x.get("open"))?;
        out.push(C { t: x.get("time")?.as_f64()?.trunc() as i64, o: if o != 0.0 { o } else { c }, h: x.get("high")?.as_f64()?, l: x.get("low")?.as_f64()?, c });
    }
    out.sort_by_key(|x| x.t);
    Some(out)
}

fn label(st: &Value, g: &str) -> Option<String> {
    let groups = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => a.clone(),
        _ => vec![json!({"key": "gold", "label": "골드"}), json!({"key": "nasdaq", "label": "나스닥"}), json!({"key": "oil", "label": "오일"}), json!({"key": "btc", "label": "비트"})],
    };
    let x = groups.into_iter().find(|x| x["key"].as_str() == Some(g)).unwrap_or(json!({}));
    match x.get("label") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_str().map(String::from),
        _ => Some(g.to_string()),
    }
}

/// checklist7.build → 칸들 (봉을 못 받으면 None · 봉이 모자라면 Some(Err))
async fn build_rows(http: &reqwest::Client, aid: i64, g: &str, now: f64) -> Option<Result<(Vec<Row>, i64), ()>> {
    let raw = rates(http, aid, g, "M5", MA_SLOW + 60, now).await?;
    let d1 = rates(http, aid, g, "D1", MA_SLOW + 40, now).await?;
    let h1 = rates(http, aid, g, "H1", 60, now).await?;
    let cs: Vec<C> = raw.into_iter().filter(|x| (x.t + 300) as f64 <= now).collect();
    let h1: Vec<C> = h1.into_iter().filter(|x| (x.t + 3600) as f64 <= now).collect();
    if cs.len() < 30 {
        return Some(Err(()));
    }
    let mk = |k: &'static str, name: &'static str, tf: &'static str, (v, txt): (i64, String), grp: &'static str| Row { k, name, tf, v, txt, grp };
    let rows = vec![
        mk("일봉캔들", "일봉 캔들", "일봉", day_candle(&d1), "우위"),
        mk("이평선", "이평선", "5분봉", ma_align(&cs), "우위"),
        mk("이평선", "이평선", "일봉", ma_align(&d1), "우위"),
        mk("추세선", "추세선", "5분봉", trend_line(&cs), "우위"),
        mk("추세선", "추세선", "일봉", trend_line(&d1), "우위"),
        mk("캔들", "캔들", "5분봉", wick(&cs), "진입"),
        mk("캔들", "캔들", "1시간봉", wick(&h1), "진입"),
        mk("볼린저", "볼린저 밴드", "5분봉", double_band(&cs), "진입"),
        mk("볼린저", "볼린저 밴드", "1시간봉", double_band(&h1), "진입"),
    ];
    let closed = cs[cs.len() - 1].t + 300;
    Some(Ok((rows, closed)))
}

/// /점검표 [종목...] → 보낼 글들 (못 받으면 None → Python)
pub async fn cmd(data: &Path, http: &reqwest::Client, st: &Value, gs: Vec<String>, aid: i64, now: f64) -> Option<Vec<String>> {
    let mut out = vec![];
    for g in gs {
        let lab = label(st, &g)?;
        match build_rows(http, aid, &g, now).await? {
            Err(()) => out.push(format!("📋 {lab} 점검표를 못 만들었어요: 봉이 모자라요 (MT5 가 켜져 있어야 해요)")),
            Ok((rows, _)) => out.push(text(&lab, &rows)),
        }
    }
    let _ = data;
    Some(out)
}

/// 웹 GET /live/{계좌}/check - (상태, JSON) · None = 봉을 못 받음 (Python 이 오류 글까지)
pub async fn web(http: &reqwest::Client, aid: i64, g: &str, now: f64) -> Option<(u16, Value)> {
    match build_rows(http, aid, g, now).await? {
        Err(()) => Some((400, json!({"detail": "봉이 모자라요"}))),
        Ok((rows, closed)) => {
            let buy = rows.iter().filter(|r| r.v > 0).count();
            let sell = rows.iter().filter(|r| r.v < 0).count();
            let side = if buy > sell { "매수" } else if sell > buy { "매도" } else { "" };
            let pct = crate::settings::py_round(buy.max(sell) as f64 / rows.len() as f64 * 100.0, 2);
            let pass = !side.is_empty() && pct >= PASS_PCT;
            let verdict = format!("{}{}", if side.is_empty() { "중립".to_string() } else { format!("{side} 우위") }, if pass { " · 60% 넘음" } else { "" });
            let rs: Vec<Value> = rows.iter().map(|r| json!({"k": r.k, "name": r.name, "tf": r.tf, "v": r.v, "txt": r.txt, "grp": r.grp})).collect();
            Some((200, json!({"rows": rs, "buy": buy, "sell": sell, "side": side, "pct": pct, "pass": pass, "verdict": verdict,
                              "group": g, "tf": "5m", "closed_t": closed})))
        }
    }
}
