//! 🧭 아침 시나리오 카드 (services/scenario.py 와 같은 계산) - 매일 아침 정한 시각(기본 08:30)에 텔레그램으로
//!   주봉 → 일봉 → 8 · 4 · 2 · 1시간 이평 · 더블비 · 수축 + 가까운 매물대(src/zn.rs) + 오늘 할 일
//!   보낸 날은 settings "scenario.sent" 에 (Python 과 같은 곳) · /시나리오 명령 · 웹 화면은 그대로 Python
//!   data/rust_scenario.off 가 있으면 안 함

use crate::et::C;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
static SENT_DAY: Mutex<Option<String>> = Mutex::new(None);
const TFS: [(&str, &str, i64, &str, f64); 6] = [("1w", "W1", 7 * 86400, "주봉", 1.0), ("1d", "D1", 86400, "일봉", 2.0), ("8h", "H8", 8 * 3600, "8시간", 1.5),
                                                 ("4h", "H4", 4 * 3600, "4시간", 1.5), ("2h", "H2", 2 * 3600, "2시간", 1.0), ("1h", "H1", 3600, "1시간", 1.0)];
const COUNT: i64 = 170;
const CROSS_N: usize = 15;
const TOUCH_N: usize = 3;
const TOUCH_K: f64 = 0.25;
const SQ_HIST: usize = 120;
const SQ_PCT: f64 = 0.2;
const FAR_KAN: f64 = 2.0;
const LEAN: f64 = 2.0;
const LOOP_SEC: u64 = 60;

pub fn reset() {
    *SENT_DAY.lock().unwrap() = None;
}

fn kan_of(g: &str) -> Option<f64> {
    match g { "gold" => Some(10.0), "nasdaq" => Some(100.0), _ => None }
}

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

/// checklist7._rates - 최근 봉 count 개 (시간 순) · 실패하면 None (Python 은 오류)
async fn rates(http: &reqwest::Client, aid: i64, group: &str, tf: &str, count: i64, wall: f64) -> Option<Vec<C>> {
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = tokio::time::timeout(std::time::Duration::from_secs(20),
        http.get(url).query(&[("symbol", group), ("timeframe", tf), ("count", &count.to_string()),
                              ("from_ts", &crate::sess::iso_utc(wall - 86400.0)), ("to_ts", &crate::sess::iso_utc(wall + 60.0))]).send()).await.ok()?.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let rows: Value = r.json().await.ok()?;
    let fl = |v: &Value| match v { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse().ok(), Value::Bool(b) => Some(*b as i64 as f64), _ => None };
    let mut out = vec![];
    for x in rows.as_array()? {
        let c = match x.get("close") { None | Some(Value::Null) => 0.0, Some(v) => fl(v)? };
        let o = match x.get("open") { None | Some(Value::Null) => 0.0, Some(v) => fl(v)? };
        out.push(C { t: fl(x.get("time")?)?.trunc() as i64, o: if o != 0.0 { o } else { c }, h: fl(x.get("high")?)?, l: fl(x.get("low")?)?, c });
    }
    out.sort_by_key(|b| b.t);
    Some(out)
}

fn atr(cs: &[C], n: usize) -> Option<f64> {
    if cs.len() < n + 1 {
        return None;
    }
    let a = &cs[cs.len() - n - 1..];
    let b = &cs[cs.len() - n..];
    Some(fsum(a.iter().zip(b.iter()).map(|(a, b)| b.h.max(a.c) - b.l.min(a.c))) / n as f64)
}

struct TfRow {
    tf: &'static str,
    label: &'static str,
    w: f64,
    v: i64,
    tags: Vec<String>,
}

fn tf_row(cs: &[C]) -> (i64, Vec<String>) {
    let r = tf_row_x(cs);
    (r.0, r.1)
}

/// (v, tags, score, txt) - scenario.tf_row 그대로
fn tf_row_x(cs: &[C]) -> (i64, Vec<String>, f64, String) {
    if cs.len() < 30 {
        return (0, vec!["봉 모자람".into()], 0.0, "봉이 모자라요".into());
    }
    let mut why: Vec<String> = vec![];
    let cl: Vec<f64> = cs.iter().map(|b| b.c).collect();
    let (m20, m120) = (crate::et::ma_series(&cl, 20, "SMA"), crate::et::ma_series(&cl, 120, "SMA"));
    let n = cs.len() - 1;
    let mut tags: Vec<String> = vec![];
    let mut score = 0.0f64;
    if let Some(m120n) = m120[n] {
        let m20n = m20[n].unwrap();
        let align: i64 = if m20n > m120n { 1 } else if m20n < m120n { -1 } else { 0 };
        tags.push(if align > 0 { "정배열" } else if align < 0 { "역배열" } else { "이평 겹침" }.into());
        score += 0.5 * align as f64;
        let (mut cross_i, mut cross_s): (Option<usize>, i64) = (None, 0);
        let mut i = n;
        while i > 0 {
            let Some(p120) = m120[i - 1] else { break };
            let (a, b) = (m20[i - 1].unwrap() - p120, m20[i].unwrap() - m120[i].unwrap());
            if (a <= 0.0 && 0.0 < b) || (a >= 0.0 && 0.0 > b) {
                cross_i = Some(i);
                cross_s = if b > 0.0 { 1 } else { -1 };
                break;
            }
            i -= 1;
        }
        let nm = if cross_s > 0 { "골크" } else { "데크" };
        if let Some(ci) = cross_i {
            if n - ci < CROSS_N {
                tags.push(if n > ci { format!("{nm} {}봉 전", n - ci) } else { format!("{nm} 방금") });
                score += cross_s as f64;
            }
        }
        let a = atr(cs, 14);
        if let (Some(ci), Some(a)) = (cross_i, a.filter(|a| *a != 0.0)) {
            if cross_s == align {
                let mut first = None;
                for i in ci + 1..=n {
                    let m = m120[i].unwrap();
                    let hit = if cross_s > 0 { cs[i].l <= m + TOUCH_K * a } else { cs[i].h >= m - TOUCH_K * a };
                    if hit {
                        first = Some(i);
                        break;
                    }
                }
                if let Some(fi) = first {
                    if n - fi < TOUCH_N {
                        tags.push(format!("⭐ {nm} 뒤 첫 120이평"));
                        score += 2.0 * cross_s as f64;
                        why.push(format!("{nm} 뒤 처음 120이평에 닿음"));
                    }
                }
            }
        }
    }
    let d = crate::et::double_bb(cs, 20, "SMA");
    if d.v != 0 {
        let nm = d.txt.split(" - ").next().unwrap_or("").replace("⭐ ", "");
        tags.push(format!("{}{nm}", if d.v > 0 { "▲ " } else { "▼ " }));
        score += d.v as f64;
        why.push(d.txt.clone());
    }
    let mut ws = vec![];
    for j in 20usize.max(cl.len().saturating_sub(SQ_HIST + 1))..=cl.len() {
        if let Some(b) = crate::et::bb(&cl[..j], 20, 2.0) {
            ws.push(b.1 - b.2);
        }
    }
    if ws.len() > 30 {
        let w = *ws.last().unwrap();
        let pct = ws[..ws.len() - 1].iter().filter(|x| **x < w).count() as f64 / (ws.len() - 1) as f64;
        if pct <= SQ_PCT {
            tags.push("밴드 수축".into());
        }
    }
    let v = if score >= 1.0 { 1 } else if score <= -1.0 { -1 } else { 0 };
    let txt = if why.is_empty() { d.txt.clone() } else { why.join(" · ") };
    (v, tags, crate::settings::py_round(score, 2), txt)
}

#[derive(Clone)]
struct Near {
    name: String,
    lo: f64,
    hi: f64,
    pt: f64,
    kan: f64,
}

struct Nears {
    inside: Option<Near>,
    up: Option<Near>,
    down: Option<Near>,
}

fn zones_near(price: f64, cands: &[(String, f64, f64)], kan: f64) -> Nears {
    let mut out = Nears { inside: None, up: None, down: None };
    let inside: Vec<&(String, f64, f64)> = cands.iter().filter(|z| z.1 <= price && price <= z.2).collect();
    let up: Vec<&(String, f64, f64)> = cands.iter().filter(|z| z.1 > price).collect();
    let dn: Vec<&(String, f64, f64)> = cands.iter().filter(|z| z.2 < price).collect();
    if let Some(mut z) = inside.first().copied() {
        for x in &inside[1..] {
            if x.2 - x.1 < z.2 - z.1 {
                z = x;
            }
        }
        out.inside = Some(Near { name: z.0.clone(), lo: z.1, hi: z.2, pt: 0.0, kan: 0.0 });
    }
    let names = |xs: &[&(String, f64, f64)], f: &dyn Fn(&(String, f64, f64)) -> bool| -> String {
        let mut v: Vec<String> = xs.iter().filter(|x| f(x)).map(|x| x.0.clone()).collect();
        v.sort();
        v.dedup();
        v.join(" · ")
    };
    if let Some(mut z) = up.first().copied() {
        for x in &up[1..] {
            if x.1 < z.1 {
                z = x;
            }
        }
        let zl = z.1;
        out.up = Some(Near { name: names(&up, &|x| (x.1 - zl).abs() <= kan * 0.2), lo: z.1, hi: z.2, pt: z.1 - price, kan: (z.1 - price) / kan });
    }
    if let Some(mut z) = dn.first().copied() {
        for x in &dn[1..] {
            if x.2 > z.2 {
                z = x;
            }
        }
        let zh = z.2;
        out.down = Some(Near { name: names(&dn, &|x| (x.2 - zh).abs() <= kan * 0.2), lo: z.1, hi: z.2, pt: price - z.2, kan: (price - z.2) / kan });
    }
    out
}

struct Verdict {
    side: i64,
    score: f64,
    buy: Vec<&'static str>,
    sell: Vec<&'static str>,
    txt: &'static str,
}

fn verdict(rows: &[TfRow]) -> Verdict {
    let tot = fsum(rows.iter().map(|r| r.w * r.v as f64));
    let side = if tot >= LEAN { 1 } else if tot <= -LEAN { -1 } else { 0 };
    let big: Vec<&TfRow> = rows.iter().filter(|r| ["1w", "1d", "8h", "4h"].contains(&r.tf)).collect();
    Verdict {
        side,
        score: crate::settings::py_round(tot, 1),
        buy: big.iter().filter(|r| r.v > 0).map(|r| r.label).collect(),
        sell: big.iter().filter(|r| r.v < 0).map(|r| r.label).collect(),
        txt: if side > 0 { "매수 우위" } else if side < 0 { "매도 우위" } else { "엇갈림" },
    }
}

fn plan(v: &Verdict, near: &Option<Nears>, kan: f64) -> Vec<String> {
    let esc = crate::et::esc;
    let mut l = vec![];
    if v.side != 0 {
        let other = if v.side > 0 { "매도" } else { "매수" };
        l.push(format!("큰 봉은 <b>{}</b> - {other}는 매물대가 아주 가까워 손절이 짧을 때만, 작게", v.txt));
    } else {
        l.push("큰 봉이 엇갈려요 - 매물대 끝자락에서 손절 짧게 잡을 수 있을 때만".into());
    }
    let (up, dn, ins) = match near { Some(n) => (n.up.clone(), n.down.clone(), n.inside.clone()), None => (None, None, None) };
    let far = FAR_KAN * kan;
    if let Some(i) = ins {
        l.push(format!("지금 <b>{}</b> 안 - 끝자락까지 기다렸다가, 이탈하면 바로 손절", esc(&i.name)));
    } else if up.as_ref().map(|u| u.pt > far).unwrap_or(true) && dn.as_ref().map(|d| d.pt > far).unwrap_or(true) {
        l.push(format!("위 · 아래 매물대가 다 {:.0}칸({}포인트) 넘게 멀어요 → <b>기다리기</b> (지킬님: 멀면 매수도 매도도 패스)", FAR_KAN, crate::live::fc(far, 0, false)));
    } else if v.side > 0 && dn.is_some() {
        l.push(format!("매수 자리 = 아래 {} 근처 (쌍비 · 장기이평 · 캔들이 겹칠 때) · 그 아래로 이탈하면 손절", esc(&dn.unwrap().name)));
    } else if v.side < 0 && up.is_some() {
        l.push(format!("매도 자리 = 위 {} 근처 (쌍비 · 장기이평 · 캔들이 겹칠 때) · 그 위로 돌파하면 손절", esc(&up.unwrap().name)));
    } else {
        let cand: Vec<Near> = [up, dn].into_iter().flatten().collect();
        let mut best = cand[0].clone();
        for z in &cand[1..] {
            if z.pt < best.pt {
                best = z.clone();
            }
        }
        l.push(format!("가장 가까운 매물대 {} 에서 반응을 보고", esc(&best.name)));
    }
    l.push("손절은 매물대 너머 짧게 · 하루 목표 채우기 전엔 익절 짧게 · 시나리오에 없는 자리는 안 들어가기".into());
    l
}

/// scenario.break_note - Err = Python 에서 오류 (한 줄 없이)
fn break_note(h2: &[C], h4: &[C]) -> Option<String> {
    if h2.len() < 135 || h4.len() < 30 {
        return None;
    }
    let cl: Vec<f64> = h2.iter().map(|b| b.c).collect();
    let ma = |i: usize| fsum(cl[i - 119..=i].iter().copied()) / 120.0;
    let n = h2.len();
    for i in (n - 12..n).rev() {
        let d = if cl[i - 1] <= ma(i - 1) && cl[i] > ma(i) { 1 } else if cl[i - 1] >= ma(i - 1) && cl[i] < ma(i) { -1 } else { 0 };
        if d == 0 {
            continue;
        }
        if (cl[n - 1] - ma(n - 1)) * (d as f64) < 0.0 {
            return None;
        }
        let t0 = h2[i].t;
        let mut j = h4.len() - 1;
        while j > 24 {
            if h4[j].t < t0 {
                break;
            }
            if crate::et::bb_basic(&h4[j.saturating_sub(150)..=j], 20, "SMA")? == -d {
                return None;
            }
            j -= 1;
        }
        let hrs = (n - 1 - i) * 2;
        return Some(format!("2시간 120이평 {} 돌파 ({}) → 4시간 {} 기본비가 나오기 쉬운 자리 · {} 포지션은 거기서 정리 (내 데이터: 24시간 안 33~42% · 평소 6~10%)",
                            if d > 0 { "위로" } else { "아래로" }, if hrs > 0 { format!("{hrs}시간 전") } else { "방금".into() },
                            if d > 0 { "매도" } else { "매수" }, if d > 0 { "매수" } else { "매도" }));
    }
    None
}

/// 뉴욕 벽시계 (날짜 일 수, 시, 분) → 유닉스 초
fn ny_to_utc(day: i64, h: i64, m: i64) -> i64 {
    let local = day * 86400 + h * 3600 + m * 60;
    if crate::views::us_dst_pub(local + 4 * 3600) { local + 4 * 3600 } else { local + 5 * 3600 }
}

/// loss_cause._levels 의 직전 미장 (뉴욕 09:30~16:00) 고가 · 저가
fn us_levels(pre: &[C], t0: f64) -> Option<(f64, f64)> {
    let ti = t0.floor() as i64;
    let off = if crate::views::us_dst_pub(ti) { -4 * 3600 } else { -5 * 3600 };
    let day0 = (ti + off).div_euclid(86400);
    for back in 0..5 {
        let d = day0 - back;
        let (s, e) = (ny_to_utc(d, 9, 30), ny_to_utc(d, 16, 0));
        if e as f64 > t0 {
            continue;
        }
        let w: Vec<&C> = pre.iter().filter(|c| s <= c.t && c.t < e).collect();
        if w.len() >= 20 {
            return Some((w.iter().map(|c| c.h).fold(f64::NEG_INFINITY, f64::max), w.iter().map(|c| c.l).fold(f64::INFINITY, f64::min)));
        }
    }
    None
}

fn fmtp(p: f64, g: &str) -> String {
    if g == "gold" || g == "oil" { crate::live::fc(p, 2, false) } else { crate::live::fc(p, 0, false) }
}

async fn card(data: &Path, http: &reqwest::Client, aid: i64, group: &str, label: &str, now: f64, wall: f64) -> Result<String, String> {
    let esc = crate::et::esc;
    let mut rows = vec![];
    let (mut h2, mut h4) = (vec![], vec![]);
    for (tf, name, sec, lab, w) in TFS {
        let (v, tags) = match rates(http, aid, group, name, COUNT, wall).await {
            Some(cs) => {
                let cs: Vec<C> = cs.into_iter().filter(|x| (x.t + sec) as f64 <= now).collect();
                let r = tf_row(&cs);
                if tf == "2h" {
                    h2 = cs;
                } else if tf == "4h" {
                    h4 = cs;
                }
                r
            }
            None => (0, vec!["못 받음".into()]),
        };
        rows.push(TfRow { tf, label: lab, w, v, tags });
    }
    let v = verdict(&rows);
    let m5 = rates(http, aid, group, "M5", 700, wall).await.ok_or_else(|| "MT5 봉을 받지 못했습니다".to_string())?;
    let price = m5.last().map(|x| x.c);
    let mut cands: Vec<(String, f64, f64)> = vec![];
    let mut zatr = None;
    let days = crate::zn::zones_days(data);
    if let Ok(Ok(z)) = tokio::time::timeout(std::time::Duration::from_secs(60), crate::zn::compute(http, aid, group, now, days, false)).await {
        cands.extend(crate::zn::entry_zones(&z));
        for (nm, p) in &z.levels {
            if *p != 0.0 {
                cands.push((nm.clone(), *p, *p));
            }
        }
        if let Some(m) = z.ma.filter(|m| *m != 0.0) {
            cands.push(("1시간 120이평".into(), m, m));
        }
        zatr = z.atr;
    }
    let pre: Vec<C> = m5.iter().filter(|x| (x.t + 300) as f64 <= now).cloned().collect();
    if let Some((hi, lo)) = us_levels(&pre, now) {
        if hi != 0.0 && lo != 0.0 {
            cands.push(("직전 미장 고가".into(), hi, hi));
            cands.push(("직전 미장 저가".into(), lo, lo));
        }
    }
    let kan = kan_of(group).or(zatr.filter(|a| *a != 0.0)).unwrap_or(1.0);
    let price_t = price.filter(|p| *p != 0.0);
    let near = price_t.map(|p| zones_near(p, &cands, kan));
    let mut pl = plan(&v, &near, kan);
    if let Some(bn) = break_note(&h2, &h4) {
        pl.insert(1, bn);
    }
    let kst_wd = crate::lock::weekday((now.floor() as i64 + 9 * 3600).div_euclid(86400));
    if group == "gold" && (kst_wd == 0 || kst_wd == 1) {
        pl.insert(1, "월 · 화는 짧게 끊어 가기 (지킬님 · 내 데이터도 골드 월화 하루 폭이 수~금보다 작음)".into());
    }
    // text()
    let ic = |v: i64| if v > 0 { "🟢" } else if v < 0 { "🔴" } else { "⚪" };
    let mut l = vec![format!("🧭 <b>{} 오늘 시나리오</b>{}", esc(label), price_t.map(|p| format!(" · 지금 {}", fmtp(p, group))).unwrap_or_default())];
    for x in &rows {
        let t = x.tags.join(" · ");
        l.push(format!("{} <b>{}</b> {}", ic(x.v), x.label, esc(if t.is_empty() { "-" } else { &t })));
    }
    l.push(format!("\n→ <b>{}</b> (점수 {:+.1}){}{}", v.txt, v.score,
                   if v.buy.is_empty() { String::new() } else { format!(" · 매수 근거 {}", v.buy.join(", ")) },
                   if v.sell.is_empty() { String::new() } else { format!(" · 매도 근거 {}", v.sell.join(", ")) }));
    let mut zl = vec![];
    if let Some(n) = &near {
        if let Some(i) = &n.inside {
            zl.push(format!("지금 안: {} {}~{}", esc(&i.name), fmtp(i.lo, group), fmtp(i.hi, group)));
        }
        for (z, nm) in [(&n.up, "위"), (&n.down, "아래")] {
            if let Some(z) = z {
                let rng = if z.lo == z.hi { fmtp(z.lo, group) } else { format!("{}~{}", fmtp(z.lo, group), fmtp(z.hi, group)) };
                zl.push(format!("{nm}: {} {rng} ({}포인트 · {:.1}칸)", esc(&z.name), crate::live::fc(z.pt, if group == "gold" { 2 } else { 0 }, false), z.kan));
            }
        }
    }
    if !zl.is_empty() {
        l.push(format!("\n📍 <b>가까운 매물대</b>\n{}", zl.join("\n")));
    }
    l.push(format!("\n📝 <b>오늘 할 일</b>\n{}", pl.iter().map(|x| format!("• {x}")).collect::<Vec<_>>().join("\n")));
    Ok(l.join("\n"))
}

struct Cfg {
    c: Map<String, Value>,
    enabled: bool,
    hour: i64,
    minute: i64,
}

fn cfg(st: &Value) -> Cfg {
    let mut c: Map<String, Value> = serde_json::from_str(r#"{"enabled": true, "hour": 8, "minute": 30, "groups": []}"#).unwrap();
    if let Some(Value::Object(raw)) = st.get("scenario") {
        for (k, v) in raw {
            if ["enabled", "hour", "minute", "groups", "sent"].contains(&k.as_str()) {
                c.insert(k.clone(), v.clone());
            }
        }
    }
    let (h, m) = match (crate::pyfmt::int(&c["hour"]), crate::pyfmt::int(&c["minute"])) {
        (Some(Ok(h)), Some(Ok(m))) => (h.clamp(0, 23), m.clamp(0, 59)),
        _ => (8, 30),
    };
    c.insert("hour".into(), json!(h));
    c.insert("minute".into(), json!(m));
    let en = crate::pyfmt::truthy(c.get("enabled"));
    c.insert("enabled".into(), json!(en));
    Cfg { c, enabled: en, hour: h, minute: m }
}

fn lock_aid(data: &Path) -> Option<i64> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0)).ok()
}

/// scenario._all_text
async fn all_text(data: &Path, http: &reqwest::Client, st: &Value, c: &Cfg, now: f64, wall: f64) -> Option<String> {
    let aid = lock_aid(data)?;
    let gs: Vec<String> = match c.c.get("groups") {
        Some(Value::Array(a)) if !a.is_empty() => a.iter().map(crate::settings::py_str).collect(),
        Some(v) if crate::pyfmt::truthy(Some(v)) => return None,
        _ => crate::et::cfg(st).groups,
    };
    let mut parts = vec![];
    for g in &gs {
        let gi = crate::zn::group_info(st, g);
        let label = match gi.get("label") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => g.clone() };
        match card(data, http, aid, g, &label, now, wall).await {
            Ok(t) => parts.push(t),
            Err(e) => parts.push(format!("🧭 {}: 못 만들었어요 ({})", crate::et::esc(&label), crate::et::esc(&e.chars().take(120).collect::<String>()))),
        }
    }
    parts.push(format!("<i>마감한 봉 기준 · ⭐ = 강한 자리 · 칸 = 골드 10 · 나스닥 100포인트 · 아침 카드 {} (/시나리오 끄기 · 켜기 · 시간 08:30)</i>",
                       if c.enabled { format!("매일 {:02}:{:02}", c.hour, c.minute) } else { "꺼짐".into() }));
    Some(parts.join("\n\n"))
}

/// 텔레그램 /시나리오 [종목] 보기 - (진행 안내, 카드 글) · 카드 하나라도 못 만들거나 4000자가 넘으면 None → Python 이 원래대로
pub async fn cmd_text(data: &Path, http: &reqwest::Client, gs: Option<Vec<String>>, now: f64) -> Option<Option<String>> {
    let st = crate::settings::get(data).ok()?;
    let c = cfg(&st);
    let Some(aid) = lock_aid(data) else { return Some(None) };
    let gs: Vec<String> = match gs {
        Some(g) => g,
        None => match c.c.get("groups") {
            Some(Value::Array(a)) if !a.is_empty() => a.iter().map(crate::settings::py_str).collect(),
            Some(v) if crate::pyfmt::truthy(Some(v)) => return None,
            _ => crate::et::cfg(&st).groups,
        },
    };
    let mut parts = vec![];
    for g in &gs {
        let gi = crate::zn::group_info(&st, g);
        let label = match gi.get("label") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => g.clone() };
        parts.push(card(data, http, aid, g, &label, now, now).await.ok()?);
    }
    parts.push(format!("<i>마감한 봉 기준 · ⭐ = 강한 자리 · 칸 = 골드 10 · 나스닥 100포인트 · 아침 카드 {} (/시나리오 끄기 · 켜기 · 시간 08:30)</i>",
                       if c.enabled { format!("매일 {:02}:{:02}", c.hour, c.minute) } else { "꺼짐".into() }));
    let t = parts.join("\n\n");
    if t.chars().count() > 4000 {
        return None;                                   // 자르기는 Python (tg_text.cut)
    }
    Some(Some(t))
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64, wall: f64) {
    let Ok(st) = crate::settings::get(data) else { return };
    let c = cfg(&st);
    let k = now.floor() as i64 + 9 * 3600;
    let day = k.div_euclid(86400);
    let (y, mo, d) = crate::lock::civil_from_days(day);
    let today = format!("{y:04}-{mo:02}-{d:02}");
    let sec_of_day = k.rem_euclid(86400) as f64 + (now - now.floor());
    let due = (c.hour * 3600 + c.minute * 60) as f64;
    if !(c.enabled && c.c.get("sent").and_then(|v| v.as_str()) != Some(today.as_str()) && crate::lock::weekday(day) < 5
         && due <= sec_of_day && sec_of_day < due + 7200.0) {
        return;
    }
    if SENT_DAY.lock().unwrap().as_deref() == Some(today.as_str()) {
        return; // 저장이 실패했어도 같은 날 두 번은 안 보냄
    }
    if let Some(t) = all_text(data, http, &st, &c, now, wall).await {
        let nc = crate::notify::Ctx { data, http, py };
        if !crate::notify::simple_html(&nc, "scenario", &t).await {
            if !crate::nopy() { let _ = http.post(format!("{py}/internal/send-html")).json(&json!({"text": t, "kind": "scenario"})).send().await; }
        }
    }
    *SENT_DAY.lock().unwrap() = Some(today.clone());
    let mut cc = c.c.clone();
    cc.insert("sent".into(), json!(today));
    if crate::settings::update(data, &json!({"scenario": Value::Object(cc)}), false, None).is_err() {
        eprintln!("[rs scenario] 보낸 날 저장 실패");
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_scenario.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_SC_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(70))).await;
    loop {
        if crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) {
            let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            check_once(&data, &http, &py, n, n).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}

/// 웹 GET /live/{계좌}/scenario (scenario.build) - 봉을 못 받으면 None → Python
pub async fn web(data: &Path, http: &reqwest::Client, aid: i64, group: &str, now: f64) -> Option<Value> {
    let mut rows: Vec<TfRow> = vec![];
    let mut rj: Vec<Value> = vec![];
    let (mut h2, mut h4) = (vec![], vec![]);
    for (tf, name, sec, lab, w) in TFS {
        let cs = rates(http, aid, group, name, COUNT, now).await?;
        let cs: Vec<C> = cs.into_iter().filter(|x| (x.t + sec) as f64 <= now).collect();
        let (v, tags, score, txt) = tf_row_x(&cs);
        if tf == "2h" {
            h2 = cs;
        } else if tf == "4h" {
            h4 = cs;
        }
        rj.push(serde_json::json!({"tf": tf, "label": lab, "w": w, "v": v, "score": score, "tags": tags, "txt": txt}));
        rows.push(TfRow { tf, label: lab, w, v, tags });
    }
    let v = verdict(&rows);
    let m5 = rates(http, aid, group, "M5", 700, now).await?;
    let price = m5.last().map(|x| x.c);
    let mut cands: Vec<(String, f64, f64)> = vec![];
    let mut zatr = None;
    let days = crate::zn::zones_days(data);
    if let Ok(Ok(z)) = tokio::time::timeout(std::time::Duration::from_secs(60), crate::zn::compute(http, aid, group, now, days, false)).await {
        cands.extend(crate::zn::entry_zones(&z));
        for (nm, p) in &z.levels {
            if *p != 0.0 {
                cands.push((nm.clone(), *p, *p));
            }
        }
        if let Some(m) = z.ma.filter(|m| *m != 0.0) {
            cands.push(("1시간 120이평".into(), m, m));
        }
        zatr = z.atr;
    }
    let pre: Vec<C> = m5.iter().filter(|x| (x.t + 300) as f64 <= now).cloned().collect();
    if let Some((hi, lo)) = us_levels(&pre, now) {
        if hi != 0.0 && lo != 0.0 {
            cands.push(("직전 미장 고가".into(), hi, hi));
            cands.push(("직전 미장 저가".into(), lo, lo));
        }
    }
    let kan = kan_of(group).or(zatr.filter(|a| *a != 0.0)).unwrap_or(1.0);
    let price_t = price.filter(|p| *p != 0.0);
    let near = price_t.map(|p| zones_near(p, &cands, kan));
    let mut pl = plan(&v, &near, kan);
    if let Some(bn) = break_note(&h2, &h4) {
        pl.insert(1, bn);
    }
    let kst_wd = crate::lock::weekday((now.floor() as i64 + 9 * 3600).div_euclid(86400));
    if group == "gold" && (kst_wd == 0 || kst_wd == 1) {
        pl.insert(1, "월 · 화는 짧게 끊어 가기 (지킬님 · 내 데이터도 골드 월화 하루 폭이 수~금보다 작음)".into());
    }
    let nj = |z: &Option<Near>, inside: bool| match z {
        None => Value::Null,
        Some(z) if inside => serde_json::json!({"name": z.name, "lo": z.lo, "hi": z.hi}),
        Some(z) => serde_json::json!({"name": z.name, "lo": z.lo, "hi": z.hi, "pt": z.pt, "kan": z.kan}),
    };
    let near_j = match &near { None => serde_json::json!({}), Some(n) => serde_json::json!({"inside": nj(&n.inside, true), "up": nj(&n.up, false), "down": nj(&n.down, false)}) };
    Some(serde_json::json!({"group": group, "at": now, "price": price, "rows": rj,
        "verdict": {"side": v.side, "score": v.score, "buy": v.buy, "sell": v.sell, "txt": v.txt}, "near": near_j, "kan": kan, "plan": pl}))
}
