//! 📍 매물대 (services/zones.py compute 와 같은 계산) + 지지 · 저항 도착 알림 (zones.check_once)
//!   compute: 5분(또는 10분)봉 거래량 봉우리 · 1시간봉 박스 · 횡보 · AM · BOB · 미장 되돌림봉 · 주요 가격선 · 시가박스 · 120이평
//!   알림 (1분마다): 2분봉 가격이 새로 자리에 들어오면 📍 도착 (5분봉 차트) · 이익 중인 포지션이 있으면 💰 익절 자리
//!   설정 · 보낸 기록: data/zones.json (Python /매물대 와 같은 파일) · data/rust_zones.off 가 있으면 안 함

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const BOX_K: f64 = 2.0;
const BOX_MIN_H: usize = 8;
const SHOW_PEAKS: usize = 4;
const MA_N: usize = 120;
const ATR_N: usize = 14;
const NEAR: f64 = 0.3;
const TOP_PCT: usize = 70;
const MAX_ZONES: usize = 6;
const REALERT_SEC: f64 = 2.0 * 3600.0;
const RANGE_K: f64 = 2.5;
const AM_L: usize = 3;
const AM_R: usize = 3;
const AM_WICK: f64 = 0.4;
const AM_ATR: f64 = 0.3;
const NEWS_K: f64 = 2.0;
const AM_MAX: usize = 20;
const BOB_MAX: usize = 20;
const US_MAX: usize = 10;
const LOOP_SEC: u64 = 60;
const CHART_BARS: usize = 96;

#[derive(Clone, Copy, Debug)]
pub struct Bar {
    pub t: i64,
    pub h: f64,
    pub l: f64,
    pub c: Option<f64>,
    pub o: Option<f64>,
    pub v: i64,
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Python 3.12 sum() (Neumaier 보정 합)
fn psum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

/// Python float // (floor division)
fn floordiv(x: f64, y: f64) -> f64 {
    let m = x % y;
    let mut div = (x - m) / y;
    if m != 0.0 && ((y < 0.0) != (m < 0.0)) {
        div -= 1.0;
    }
    if div != 0.0 {
        let mut f = div.floor();
        if div - f > 0.5 {
            f += 1.0;
        }
        f
    } else {
        0.0f64.copysign(x / y)
    }
}

/// Python float // (밖에서 씀)
pub(crate) fn floordiv_pub(x: f64, y: f64) -> f64 {
    floordiv(x, y)
}

fn binw(g: &str) -> f64 {
    match g { "nasdaq" => 20.0, "gold" => 2.0, "oil" => 0.1, "btc" => 200.0, _ => 1.0 }
}

// ── 봉 (grid._candles_mt5 - 거래량 포함) ──
pub(crate) async fn candles(http: &reqwest::Client, aid: i64, group: &str, tf: &str, start: f64, end: f64) -> Result<Vec<Bar>, String> {
    let code = match tf { "2m" => "M2", "5m" => "M5", "10m" => "M10", "15m" => "M15", "30m" => "M30", "1h" => "H1", "2h" => "H2", "3h" => "H3", "4h" => "H4", "8h" => "H8", _ => return Err("tf".into()) };
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = http.get(url).query(&[("symbol", group), ("timeframe", code), ("from_ts", &crate::sess::iso_utc(start)), ("to_ts", &crate::sess::iso_utc(end))])
        .timeout(std::time::Duration::from_secs(20)).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("워커 {}", r.status()));
    }
    let rows: Vec<Value> = r.json().await.map_err(|e| e.to_string())?;
    let f = |v: &Value| match v { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse().ok(), Value::Bool(b) => Some(*b as i64 as f64), _ => None };
    let mut out = vec![];
    for x in rows {
        let t = f(&x["time"]).ok_or("time")?.trunc() as i64;
        let c = match &x["close"] { Value::Null => 0.0, v => f(v).ok_or("close")? };
        let o = match &x["open"] { Value::Null => 0.0, v => f(v).ok_or("open")? };
        let v = match &x["tick_volume"] { Value::Null => 0.0, v => f(v).ok_or("v")? };
        out.push(Bar { t, h: f(&x["high"]).ok_or("high")?, l: f(&x["low"]).ok_or("low")?, c: (c != 0.0).then_some(c), o: (o != 0.0).then_some(o), v: v.trunc() as i64 });
    }
    out.sort_by_key(|b| b.t);
    Ok(out)
}

// ── 계산 ──
#[derive(Clone, Debug)]
pub struct Peak {
    pub lo: f64,
    pub hi: f64,
    pub mid: f64,
    #[allow(dead_code)]
    pub vol: f64,
    pub ma: bool,
}

fn profile(cs0: &[Bar], bw: f64, min_bars: usize) -> Vec<Peak> {
    let cs: Vec<&Bar> = cs0.iter().filter(|c| c.v != 0).collect();
    if cs.len() < min_bars {
        return vec![];
    }
    let lo = floordiv(cs.iter().map(|c| c.l).fold(f64::INFINITY, f64::min), bw) * bw;
    let n = floordiv(cs.iter().map(|c| c.h).fold(f64::NEG_INFINITY, f64::max) - lo, bw) as i64 + 1;
    if n <= 0 {
        return vec![];
    }
    let n = n as usize;
    let mut vol = vec![0.0f64; n];
    for c in &cs {
        let a = floordiv(c.l - lo, bw) as i64;
        let b = (floordiv(c.h - lo, bw) as i64).min(n as i64 - 1);
        let share = c.v as f64 / (b - a + 1) as f64;
        for i in a..=b {
            if i >= 0 && (i as usize) < n {
                vol[i as usize] += share;
            }
        }
    }
    let sm: Vec<f64> = (0..n).map(|i| (vol[i.saturating_sub(1)] + vol[i] + vol[(i + 1).min(n - 1)]) / 3.0).collect();
    let cut = if sm.len() > 3 {
        let mut s = sm.clone();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        s[sm.len() * TOP_PCT / 100]
    } else {
        0.0
    };
    let mut peaks: Vec<usize> = (1..n.saturating_sub(1)).filter(|&i| sm[i] >= sm[i - 1] && sm[i] >= sm[i + 1] && sm[i] >= cut).collect();
    peaks.sort_by(|a, b| sm[*b].partial_cmp(&sm[*a]).unwrap());
    peaks.truncate(MAX_ZONES);
    let mx = sm.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let top = if mx != 0.0 { mx } else { 1.0 };
    peaks.iter().map(|&i| Peak { lo: lo + i as f64 * bw, hi: lo + (i as f64 + 1.0) * bw, mid: lo + (i as f64 + 0.5) * bw, vol: sm[i] / top * 100.0, ma: false }).collect()
}

fn ma_atr(h1: &[Bar]) -> (Option<f64>, Option<f64>, Option<f64>) {
    let done = if h1.len() > 1 { &h1[..h1.len() - 1] } else { h1 };
    let cl: Vec<f64> = done.iter().filter_map(|c| c.c).collect();
    let ma = if cl.len() >= MA_N { Some(psum(cl[cl.len() - MA_N..].iter().copied()) / MA_N as f64) } else { None };
    let ma_old = if cl.len() >= MA_N + 24 { Some(psum(cl[cl.len() - MA_N - 24..cl.len() - 24].iter().copied()) / MA_N as f64) } else { None };
    let a = &done[done.len().saturating_sub(ATR_N + 1)..];
    let b = &done[done.len().saturating_sub(ATR_N)..];
    let trs: Vec<f64> = a.iter().zip(b.iter()).map(|(p, c)| match p.c { None => c.h - c.l, Some(pc) => c.h.max(pc) - c.l.min(pc) }).collect();
    let atr = if trs.is_empty() { None } else { Some(psum(trs.iter().copied()) / trs.len() as f64) };
    (ma, ma_old, atr)
}

#[derive(Clone, Debug)]
pub struct BoxZ {
    pub t0: i64,
    pub t1: i64,
    pub hi: f64,
    pub lo: f64,
    pub n: i64,
    pub count: i64,
    pub poc: Option<f64>,
    pub ma: bool,
    pub range: bool,
}

fn find_boxes(h1: &[Bar], atr: f64) -> Vec<BoxZ> {
    let (mut out, mut s, n) = (vec![], 0usize, h1.len());
    while s < n {
        let (mut hi, mut lo, mut e) = (h1[s].h, h1[s].l, s);
        while e + 1 < n {
            let (nh, nl) = (hi.max(h1[e + 1].h), lo.min(h1[e + 1].l));
            if nh - nl > BOX_K * atr {
                break;
            }
            hi = nh;
            lo = nl;
            e += 1;
        }
        if e - s + 1 >= BOX_MIN_H {
            out.push(BoxZ { t0: h1[s].t, t1: h1[e].t + 3600, hi, lo, n: (e - s + 1) as i64, count: 1, poc: None, ma: false, range: false });
            s = e + 1;
        } else {
            s += 1;
        }
    }
    out.sort_by(|a, b| a.lo.partial_cmp(&b.lo).unwrap());
    let mut merged: Vec<BoxZ> = vec![];
    for b in out {
        let m = merged.iter_mut().find(|x| x.hi.min(b.hi) - x.lo.max(b.lo) > 0.5 * (x.hi - x.lo).min(b.hi - b.lo));
        match m {
            Some(m) => {
                m.t0 = m.t0.min(b.t0);
                m.t1 = m.t1.max(b.t1);
                m.hi = m.hi.max(b.hi);
                m.lo = m.lo.min(b.lo);
                m.n += b.n;
                m.count += 1;
            }
            None => merged.push(b),
        }
    }
    merged
}

fn atr_at(h1: &[Bar], i: usize) -> Option<f64> {
    if i < ATR_N {
        return None;
    }
    let mut trs = vec![];
    for j in i + 1 - ATR_N..=i {
        let pc = h1[j - 1].c;
        trs.push(match pc { None => h1[j].h - h1[j].l, Some(pc) => h1[j].h.max(pc) - h1[j].l.min(pc) });
    }
    Some(psum(trs) / ATR_N as f64)
}

#[derive(Clone, Debug)]
pub struct Z {
    pub side: i64,
    pub hi: f64,
    pub lo: f64,
    pub t: i64,
    pub i: usize,
    pub news: bool,
}

fn truthy_f(x: Option<f64>) -> bool {
    matches!(x, Some(v) if v != 0.0)
}

fn find_am(h1: &[Bar]) -> Vec<Z> {
    let mut out = vec![];
    let n = h1.len();
    if n > AM_L + AM_R {
        for i in AM_L..n - AM_R {
            let c = &h1[i];
            let (Some(o), Some(cl)) = (c.o, c.c) else { continue };
            let rng = c.h - c.l;
            let (atr, atrp) = (atr_at(h1, i), if i >= 1 { atr_at(h1, i - 1) } else { None });
            if rng <= 0.0 || !truthy_f(atr) {
                continue;
            }
            let atr = atr.unwrap();
            let (btop, bbot) = (o.max(cl), o.min(cl));
            let (left, right) = (&h1[i - AM_L..i], &h1[i + 1..(i + 1 + AM_R).min(n)]);
            if left.iter().all(|x| x.h < c.h) && right.iter().all(|x| x.h <= c.h) {
                let w = c.h - btop;
                if w >= AM_WICK * rng && w >= AM_ATR * atr {
                    out.push(Z { side: 1, hi: c.h, lo: btop, t: c.t, i, news: truthy_f(atrp) && w >= NEWS_K * atrp.unwrap() });
                }
            }
            if left.iter().all(|x| x.l > c.l) && right.iter().all(|x| x.l >= c.l) {
                let w = bbot - c.l;
                if w >= AM_WICK * rng && w >= AM_ATR * atr {
                    out.push(Z { side: -1, hi: bbot, lo: c.l, t: c.t, i, news: truthy_f(atrp) && w >= NEWS_K * atrp.unwrap() });
                }
            }
        }
    }
    let live: Vec<Z> = out.into_iter().filter(|z| {
        let from = (z.i + AM_R + 1).min(h1.len());
        !h1[from..].iter().filter_map(|x| x.c).any(|cl| if z.side == 1 { cl > z.hi } else { cl < z.lo })
    }).collect();
    live[live.len().saturating_sub(AM_MAX)..].to_vec()
}

fn sd(xs: &[f64]) -> f64 {
    let m = psum(xs.iter().copied()) / xs.len() as f64;
    crate::pyfmt::pypow(psum(xs.iter().map(|x| crate::pyfmt::pypow(x - m, 2.0))) / xs.len() as f64, 0.5)
}

fn find_bob(h1: &[Bar]) -> Vec<Z> {
    let mut out = vec![];
    for i in 20..h1.len() {
        let cs: Option<Vec<f64>> = h1[i - 19..=i].iter().map(|x| x.c).collect();
        let os: Option<Vec<f64>> = h1[i - 3..=i].iter().map(|x| x.o).collect();
        let (Some(cs), Some(os)) = (cs, os) else { continue };
        let (m20, s20) = (psum(cs.iter().copied()) / 20.0, sd(&cs));
        let (m4, s4) = (psum(os.iter().copied()) / 4.0, sd(&os));
        let c = &h1[i];
        let cc = c.c.unwrap();
        let up = cc > m20 + 2.0 * s20 && cc > m4 + 4.0 * s4;
        let dn = cc < m20 - 2.0 * s20 && cc < m4 - 4.0 * s4;
        if !(up || dn) {
            continue;
        }
        let atrp = atr_at(h1, i - 1);
        out.push(Z { side: if up { 1 } else { -1 }, hi: c.h, lo: c.l, t: c.t, i, news: truthy_f(atrp) && c.h - c.l >= NEWS_K * atrp.unwrap() });
    }
    let live: Vec<Z> = out.into_iter().filter(|z| {
        !h1[z.i + 1..].iter().filter_map(|x| x.c).any(|cl| if z.side == 1 { cl < z.lo } else { cl > z.hi })
    }).collect();
    live[live.len().saturating_sub(BOB_MAX)..].to_vec()
}

/// 뉴욕 벽시계 (요일 월=0, 시, 날짜 일 수)
fn ny(t: i64) -> (i64, i64, i64) {
    let off = if crate::views::us_dst_pub(t) { -4 } else { -5 };
    let x = t + off * 3600;
    let day = x.div_euclid(86400);
    (crate::lock::weekday(day), x.rem_euclid(86400) / 3600, day)
}

fn find_usrev(h1: &[Bar]) -> Vec<Z> {
    let cl: Vec<Option<f64>> = h1.iter().map(|c| c.c).collect();
    let mut out = vec![];
    let (mut day, mut trend, mut ktr, mut cand, mut done): (Option<i64>, i64, f64, Option<(usize, i64)>, bool) = (None, 0, 0.0, None, false);
    for (i, c) in h1.iter().enumerate() {
        if c.c.is_none() || c.o.is_none() || i == 0 {
            continue;
        }
        let (wd, hr, d) = ny(c.t);
        if wd >= 5 || !(9..=16).contains(&hr) {
            continue;
        }
        if Some(d) != day {
            day = Some(d);
            cand = None;
            done = false;
            trend = 0;
            ktr = if hr == 9 { c.h - c.l } else { 0.0 };
            if i >= 23 && cl[i - 23..i].iter().all(|x| x.is_some()) {
                let m1 = psum(cl[i - 20..i].iter().map(|x| x.unwrap())) / 20.0;
                let m4 = psum(cl[i - 23..i - 3].iter().map(|x| x.unwrap())) / 20.0;
                trend = if m1 > m4 { 1 } else if m1 < m4 { -1 } else { 0 };
            }
        }
        if done || trend == 0 || ktr <= 0.0 {
            continue;
        }
        let p = &h1[i - 1];
        let (cc, oo) = (c.c.unwrap(), c.o.unwrap());
        match cand {
            None => {
                if trend < 0 && cc > oo && cc > p.h {
                    cand = Some((i, -1));
                } else if trend > 0 && cc < oo && cc < p.l {
                    cand = Some((i, 1));
                }
                continue;
            }
            Some((j, side)) => {
                let b = &h1[j];
                let bc = b.c.unwrap();
                if (side == -1 && cc >= bc + ktr) || (side == 1 && cc <= bc - ktr) {
                    out.push(Z { side, hi: b.h, lo: b.l, t: b.t, i: j, news: false });
                    done = true;
                }
            }
        }
    }
    let live: Vec<Z> = out.into_iter().filter(|z| {
        !h1[z.i + 1..].iter().filter_map(|x| x.c).any(|cl| if z.side == 1 { cl > z.hi } else { cl < z.lo })
    }).collect();
    live[live.len().saturating_sub(US_MAX)..].to_vec()
}

/// ISO 주 (해, 주)
fn iso_week(day: i64) -> (i64, i64) {
    let wd = crate::lock::weekday(day);
    let thu = day - wd + 3;
    let (y, _, _) = crate::lock::civil_from_days(thu);
    let jan1 = crate::lock::days_from_civil(y, 1, 1);
    (y, (thu - jan1) / 7 + 1)
}

pub(crate) fn key_levels(h1: &[Bar]) -> Vec<(String, f64)> {
    let mut days: BTreeMap<i64, (Option<f64>, f64, f64)> = BTreeMap::new();
    let mut weeks: BTreeMap<(i64, i64), (Option<f64>, f64, f64)> = BTreeMap::new();
    for c in h1 {
        let d = c.t.div_euclid(86400);
        let w = iso_week(d);
        let e = days.entry(d).or_insert((c.o, c.h, c.l));
        e.1 = e.1.max(c.h);
        e.2 = e.2.min(c.l);
        let e = weeks.entry(w).or_insert((c.o, c.h, c.l));
        e.1 = e.1.max(c.h);
        e.2 = e.2.min(c.l);
    }
    let mut out = vec![];
    let dk: Vec<&i64> = days.keys().collect();
    let wk: Vec<&(i64, i64)> = weeks.keys().collect();
    if dk.len() >= 2 {
        let (_, h, l) = days[dk[dk.len() - 2]];
        out.push(("전일고".to_string(), h));
        out.push(("전일저".to_string(), l));
    }
    if let Some(last) = dk.last() {
        if let Some(o) = days[*last].0 {
            out.push(("오늘시가".to_string(), o));
        }
    }
    if wk.len() >= 2 {
        let (_, h, l) = weeks[wk[wk.len() - 2]];
        out.push(("저번주고".to_string(), h));
        out.push(("저번주저".to_string(), l));
    }
    out
}

#[derive(Clone, Debug)]
pub struct R {
    pub boxes: Vec<BoxZ>,
    pub zones: Vec<Peak>,
    pub ma: Option<f64>,
    pub am: Vec<Z>,
    pub bob: Vec<Z>,
    pub usrev: Vec<Z>,
    pub levels: Vec<(String, f64)>,
    pub trend: Option<&'static str>,
    pub atr: Option<f64>,
}

static CACHE: Mutex<Option<HashMap<(String, i64), (f64, R)>>> = Mutex::new(None);

pub fn reset() {
    *CACHE.lock().unwrap() = None;
}

/// zones.compute(aid, group, now) - 저장해 둔 것은 1시간 (지금 장 시가박스가 다 만들어지면 새로)
pub async fn compute(http: &reqwest::Client, aid: i64, group: &str, now: f64, days: i64, fresh: bool) -> Result<R, String> {
    compute_c(http, aid, group, now, days, fresh, true).await
}

/// cache=false: 지난 시점 (매매일지) - 저장된 결과를 쓰지도 덮어쓰지도 않음
pub async fn compute_c(http: &reqwest::Client, aid: i64, group: &str, now: f64, days: i64, fresh: bool, cache: bool) -> Result<R, String> {
    let sid = crate::sess::current_session(now);
    let opened = sid.and_then(|s| crate::sess::session_open(s, now));
    let hit = if cache { CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&(group.to_string(), days)).cloned()) } else { None };
    let box_done = opened.map(|o| ((o.div_euclid(3600) + 1) * 3600) as f64);
    let stale_box = matches!((&hit, box_done), (Some(h), Some(bd)) if h.0 < bd && bd <= now);
    if let Some(h) = &hit {
        if !fresh && !stale_box && now - h.0 < 3600.0 {
            return Ok(h.1.clone());
        }
    }
    let span = (days as f64 * 7.0 / 5.0 + 3.0) * 86400.0;
    let tf = if days <= 30 { "5m" } else { "10m" };
    let fine = candles(http, aid, group, tf, now - span, now).await.map_err(|e| format!("MT5 봉을 받지 못했습니다: {e}"))?;
    let h1 = candles(http, aid, group, "1h", now - span - 8.0 * 86400.0, now).await.map_err(|e| format!("MT5 봉을 받지 못했습니다: {e}"))?;
    let (ma, ma_old, atr) = ma_atr(&h1);
    let done: Vec<Bar> = if h1.is_empty() { vec![] } else { h1[..h1.len() - 1].iter().filter(|c| c.t as f64 >= now - span).cloned().collect() };
    let mut trs: Vec<f64> = h1[h1.len().saturating_sub(14 * 24)..].iter().map(|c| c.h - c.l).collect();
    trs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let box_atr = if trs.is_empty() { atr } else { Some(trs[trs.len() / 2]) };
    let bw = binw(group);
    let mut boxes = match box_atr { Some(a) if a != 0.0 => find_boxes(&done, a), _ => vec![] };
    for b in boxes.iter_mut() {
        let sub: Vec<Bar> = fine.iter().filter(|c| b.t0 <= c.t && c.t < b.t1).cloned().collect();
        b.poc = profile(&sub, bw, 10).into_iter().find(|z| b.lo <= z.mid && z.mid <= b.hi).map(|z| z.mid);
        b.ma = matches!((ma, atr), (Some(m), Some(a)) if m != 0.0 && a != 0.0 && (b.lo - NEAR * a) <= m && m <= (b.hi + NEAR * a));
        b.range = matches!(box_atr, Some(a) if a != 0.0 && b.hi - b.lo > RANGE_K * a);
    }
    let am = find_am(&done);
    let bob = find_bob(&done);
    let usrev = find_usrev(&done);
    let mut levels = key_levels(&h1);
    if let (Some(sid), Some(o)) = (sid, opened) {
        if let Some(bx) = h1.iter().find(|c| c.t <= o && o < c.t + 3600) {
            if now >= (bx.t + 3600) as f64 {
                let name = crate::sess::session_name(sid);
                levels.push((format!("{name} 시가박스 상단"), bx.h));
                levels.push((format!("{name} 시가박스 하단"), bx.l));
            }
        }
    }
    let mut peaks = profile(if fine.is_empty() { &fine[..] } else { &fine[..fine.len() - 1] }, bw, 100);
    peaks.truncate(SHOW_PEAKS);
    for z in peaks.iter_mut() {
        z.ma = matches!((ma, atr), (Some(m), Some(a)) if m != 0.0 && a != 0.0 && (z.mid - m).abs() <= NEAR * a);
    }
    let trend = match (ma, ma_old) { (Some(a), Some(b)) => Some(if a > b { "up" } else { "down" }), _ => None };
    let r = R { boxes, zones: peaks, ma, am, bob, usrev, levels, trend, atr };
    if cache {
        CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert((group.to_string(), days), (now, r.clone()));
    }
    Ok(r)
}

// ── 알림 ──
#[derive(Clone)]
enum Info {
    Box(BoxZ),
    Z(Z),
    Level(String),
    Ma,
}

#[derive(Clone)]
struct Lv {
    key: String,
    lo: f64,
    hi: f64,
    kind: &'static str,
    info: Info,
}

fn alert_levels(r: &R) -> Vec<Lv> {
    let mut out = vec![];
    for b in &r.boxes {
        let k = format!("b{:.2}-{:.2}", b.lo, b.hi);
        if b.range {
            out.push(Lv { key: format!("{k}:top"), lo: b.hi, hi: b.hi, kind: "range_top", info: Info::Box(b.clone()) });
            out.push(Lv { key: format!("{k}:bot"), lo: b.lo, hi: b.lo, kind: "range_bot", info: Info::Box(b.clone()) });
        } else {
            out.push(Lv { key: k, lo: b.lo, hi: b.hi, kind: "box", info: Info::Box(b.clone()) });
        }
    }
    for z in &r.am {
        let k = format!("am{}{}", z.t, z.side);
        if z.news {
            let tip = if z.side == 1 { z.hi } else { z.lo };
            out.push(Lv { key: k, lo: tip, hi: tip, kind: "am_news", info: Info::Z(z.clone()) });
        } else {
            out.push(Lv { key: k, lo: z.lo, hi: z.hi, kind: "am", info: Info::Z(z.clone()) });
        }
    }
    for z in &r.bob {
        let k = format!("bob{}", z.t);
        if z.news {
            out.push(Lv { key: format!("{k}:hi"), lo: z.hi, hi: z.hi, kind: "bob_news_hi", info: Info::Z(z.clone()) });
            out.push(Lv { key: format!("{k}:lo"), lo: z.lo, hi: z.lo, kind: "bob_news_lo", info: Info::Z(z.clone()) });
        } else {
            out.push(Lv { key: k, lo: z.lo, hi: z.hi, kind: "bob", info: Info::Z(z.clone()) });
        }
    }
    for z in &r.usrev {
        out.push(Lv { key: format!("us{}{}", z.t, z.side), lo: z.lo, hi: z.hi, kind: "usrev", info: Info::Z(z.clone()) });
    }
    for (name, p) in &r.levels {
        out.push(Lv { key: format!("lv:{name}:{:.2}", p), lo: *p, hi: *p, kind: "level", info: Info::Level(name.clone()) });
    }
    if let Some(m) = r.ma.filter(|m| *m != 0.0) {
        out.push(Lv { key: "ma".into(), lo: m, hi: m, kind: "ma", info: Info::Ma });
    }
    out
}

fn pz(v: f64, g: &str) -> String {
    if g == "gold" || g == "oil" { crate::live::fc(v, 2, false) } else { crate::live::fc(v, 0, false) }
}

fn kst_parts(t: i64) -> (i64, i64, i64, i64) {
    let x = t + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(x.div_euclid(86400));
    let r = x.rem_euclid(86400);
    (m, d, r / 3600, r % 3600 / 60)
}

fn date(t: i64) -> String {
    let (m, d, _, _) = kst_parts(t);
    format!("{m:02}/{d:02}")
}

fn hm(t: i64) -> String {
    let (m, d, h, mi) = kst_parts(t);
    format!("{m:02}/{d:02} {h:02}:{mi:02}")
}

fn what(l: &Lv, g: &str) -> String {
    let (lo, hi) = (l.lo, l.hi);
    match (&l.info, l.kind) {
        (Info::Box(b), "box") => format!("박스 {}~{} ({} · {}시간{}){}", pz(lo, g), pz(hi, g), date(b.t0), b.n,
                                          b.poc.filter(|p| *p != 0.0).map(|p| format!(" · 중심 {}", pz(p, g))).unwrap_or_default(), if b.ma { " · 120이평 겹침" } else { "" }),
        (Info::Box(b), k) => {
            let span = if date(b.t0) == date(b.t1 - 1) { date(b.t0) } else { format!("{}~{}", date(b.t0), date(b.t1 - 1)) };
            format!("횡보 구간 {} 끝 {} (횡보 {}~{} · {span} · {}시간)", if k == "range_top" { "위" } else { "아래" }, pz(lo, g), pz(b.lo, g), pz(b.hi, g), b.n)
        }
        (Info::Z(z), "am") => format!("AM {} {}~{} ({})", if z.side == 1 { "저항(위꼬리)" } else { "지지(아래꼬리)" }, pz(lo, g), pz(hi, g), hm(z.t)),
        (Info::Z(z), "am_news") => format!("AM 뉴스꼬리 끝 {} ({} · 꼬리 {}~{})", pz(lo, g), hm(z.t), pz(z.lo, g), pz(z.hi, g)),
        (Info::Z(z), "bob") => format!("{} BOB {}~{} ({})", if z.side == 1 { "상승" } else { "하락" }, pz(lo, g), pz(hi, g), hm(z.t)),
        (Info::Z(z), "usrev") => format!("미장 되돌림봉 {} {}~{} ({})", if z.side == -1 { "지지" } else { "저항" }, pz(lo, g), pz(hi, g), hm(z.t)),
        (Info::Z(z), k) => format!("BOB 뉴스봉 {} {} ({})", if k == "bob_news_hi" { "고점" } else { "저점" }, pz(lo, g), hm(z.t)),
        (Info::Level(n), _) => format!("{n} {}", pz(lo, g)),
        _ => format!("1시간 120이평 {}", pz(lo, g)),
    }
}

fn short(l: &Lv) -> String {
    if let Info::Level(n) = &l.info {
        return n.clone();
    }
    match l.kind {
        "box" => "박스", "range_top" => "횡보 위끝", "range_bot" => "횡보 아래끝", "am" => "AM", "am_news" => "AM 뉴스꼬리", "bob" => "BOB",
        "usrev" => "미장 되돌림봉", "bob_news_hi" => "BOB 뉴스 고점", "bob_news_lo" => "BOB 뉴스 저점", "ma" => "1시간 120이평", k => k,
    }.to_string()
}

/// symbols.group_by_key(g) (없으면 {})
pub(crate) fn group_info(st: &Value, g: &str) -> Value {
    let groups = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => a.clone(),
        _ => vec![
            json!({"key": "gold", "label": "골드", "icon": "🧈"}), json!({"key": "nasdaq", "label": "나스닥", "icon": "🗽"}),
            json!({"key": "oil", "label": "오일", "icon": "🛢️"}), json!({"key": "btc", "label": "비트", "icon": "₿"}),
        ],
    };
    groups.into_iter().find(|x| x["key"].as_str() == Some(g)).unwrap_or(json!({}))
}

pub(crate) fn label(st: &Value, g: &str) -> String {
    let x = group_info(st, g);
    let icon = x.get("icon").map(crate::settings::py_str).unwrap_or_default();
    let lab = x.get("label").map(crate::settings::py_str).unwrap_or_else(|| g.to_string());
    format!("{icon} {lab}").trim().to_string()
}

/// zones._chart_rust - 5분봉 + 도착한 자리 + 다른 자리 + 지금 가격 (src/chart.rs spec_png)
fn chart(st: &Value, g: &str, cs: &[Bar], hit: &Lv, others: &[Lv], side: &str, price: f64, atr: f64) -> Option<Vec<u8>> {
    let w0: Vec<&Bar> = cs.iter().filter(|b| truthy_f(b.o) && truthy_f(b.c)).collect();
    let w = &w0[w0.len().saturating_sub(CHART_BARS)..];
    if w.len() < 10 {
        return None;
    }
    let (lo, hi) = (hit.lo, hit.hi);
    let col = if side == "저항" { "#F23645" } else { "#26A69A" };
    let mut y0 = w.iter().map(|x| x.l).fold(f64::INFINITY, f64::min).min(lo);
    let mut y1 = w.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max).max(hi);
    let pad = (y1 - y0) * 0.08 + atr * 0.3;
    y0 -= pad;
    y1 += pad;
    let n = w.len() as f64;
    let gap = (y1 - y0) * 0.045;
    let mut used = vec![if side == "저항" { hi } else { lo }, price];
    let (mut low, mut texts) = (vec![], vec![]);
    for o in others {
        let (olo, ohi) = (o.lo, o.hi);
        if !((y0 <= olo && olo <= y1) || (y0 <= ohi && ohi <= y1)) || (olo, ohi) == (lo, hi) {
            continue;
        }
        if ohi > olo {
            low.push(json!({"type": "band", "lo": olo, "hi": ohi, "color": "#9E9E9E", "alpha": 0.10}));
        } else {
            low.push(json!({"type": "hline", "y": olo, "color": "#9E9E9E", "width": 1.2, "dash": "--", "alpha": 0.7}));
        }
        if (lo - gap <= ohi && ohi <= hi + gap) || used.iter().any(|u| (ohi - u).abs() < gap) {
            continue;
        }
        used.push(ohi);
        texts.push(json!({"type": "text", "x": n * 0.45, "y": ohi, "s": format!("{} {}", short(o), pz(ohi, g)), "color": "#C8CBD2", "size": 14, "va": "bottom"}));
    }
    let txt;
    if hi - lo > atr * 0.02 {
        low.push(json!({"type": "band", "lo": lo, "hi": hi, "color": col, "alpha": 0.25}));
        low.push(json!({"type": "hline", "y": lo, "color": col, "width": 1.5}));
        low.push(json!({"type": "hline", "y": hi, "color": col, "width": 1.5}));
        txt = format!(" {} {}~{}", short(hit), pz(lo, g), pz(hi, g));
    } else {
        low.push(json!({"type": "hline", "y": lo, "color": col, "width": 2.5}));
        txt = format!(" {} {}", short(hit), pz(lo, g));
    }
    let mut items = low;
    items.extend(texts);
    let bars_at = items.len();
    items.push(json!({"type": "hline", "y": price, "color": "#FFFFFF", "width": 0.9, "dash": ":", "alpha": 0.8}));
    items.push(json!({"type": "text", "x": 0.2, "y": if side == "저항" { hi } else { lo }, "s": txt, "color": col, "size": 17, "bold": true,
                      "va": if side == "저항" { "bottom" } else { "top" }}));
    items.push(json!({"type": "text", "x": n + 1.6, "y": price, "s": format!("지금 {} ", pz(price, g)), "color": "#FFFFFF", "size": 15, "bold": true, "ha": "right", "va": "bottom"}));
    let bars: Vec<Value> = w.iter().map(|x| json!({"t": x.t, "o": x.o, "h": x.h, "l": x.l, "c": x.c})).collect();
    let spec = json!({"xlim": [-1, n + 2.0], "ylim": [y0, y1], "bars": bars, "bar_min": atr * 0.01, "wick": 1.1, "bars_at": bars_at, "items": items,
                      "xticks": {"step": 1.max(w.len() / 6), "fmt": "%H:%M", "size": 13}, "ytick_size": 14,
                      "title": {"text": format!("{} {side} 도착 · 5분봉", label(st, g)), "size": 20}});
    crate::chart::spec_png(&spec)
}

fn lock_accounts(data: &Path) -> Vec<(i64, String)> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT id, account_number, label FROM accounts WHERE lock_enabled = 1 ORDER BY id") else { return vec![] };
    q.query_map([], |r| {
        let n: rusqlite::types::Value = r.get(1)?;
        let n = match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, rusqlite::types::Value::Real(f) => f.to_string(), _ => String::new() };
        let lb: Option<String> = r.get(2).ok().flatten();
        let name = match lb { Some(l) if !l.is_empty() => format!("{l} · {n}"), _ => n };
        Ok((r.get::<_, i64>(0)?, name))
    }).map(|it| it.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

async fn profit_positions(data: &Path, http: &reqwest::Client, st: &Value, group: &str, side: &str) -> Vec<String> {
    let want = if side == "저항" { 0 } else { 1 };
    let fx = crate::live::Fx { rate: crate::fx::rate().map(|x| x.0), krw: crate::pyfmt::truthy(st["display"].get("krw")), bal: false, sltp_raw: false };
    let mut out = vec![];
    for (aid, name) in lock_accounts(data) {
        let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + aid);   // /positions 는 종목이 꼭 있어야 해서 (422)
        let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(6), http.get(url).send()).await else { continue };
        let Ok(rows) = r.json::<Value>().await else { continue };
        let rows = rows.as_array().cloned().unwrap_or_default();
        let (mut n, mut lots, mut pnl) = (0.0, 0.0, 0.0);
        for p in &rows {
            let sym = p["symbol"].as_str().unwrap_or("");
            let g = crate::syms::group_of(st, sym);
            let t = crate::settings::py_str(&p["type"]).to_lowercase();
            let sd = if t == "0" || t == "buy" || t.starts_with('b') { 0 } else { 1 };
            if g.as_deref() == Some(group) && sd == want {
                n += 1.0;
                lots += p["volume"].as_f64().unwrap_or(0.0);
                pnl += p["profit"].as_f64().unwrap_or(0.0) + p["swap"].as_f64().unwrap_or(0.0);
            }
        }
        if n != 0.0 && pnl > 0.0 {
            out.push(format!("{name} · {} {}개 {}랏 · 이익 +{}{}", if want == 0 { "매수" } else { "매도" }, n as i64, crate::pyfmt::g(lots), crate::live::fc(pnl, 2, false), fx.suffix(pnl, true)));
        }
    }
    out
}

pub(crate) async fn price2(http: &reqwest::Client, aid: i64, g: &str, now: f64, wall: f64) -> Option<(f64, f64)> {
    let cs = candles(http, aid, g, "2m", now - 1800.0, now).await.ok()?;
    let last = cs.last()?;
    if wall - last.t as f64 > 1800.0 {
        return None;
    }
    let p = last.c?;
    let prev = if cs.len() > 1 { cs[cs.len() - 2].c? } else { return None };
    Some((p, prev))
}

/// /매물대 알림원 - "server"(MT5) · "tv" · "both"
pub fn source(data: &Path) -> String {
    load(data).get("source").map(crate::settings::py_str).unwrap_or_else(|| "server".into())
}

/// 웹에서 알림원 바꾸기 (server · tv · both)
pub fn set_source(data: &Path, v: &str) {
    let mut st = load(data);
    st.insert("source".into(), json!(v));
    save(data, &st);
}

fn load(data: &Path) -> Map<String, Value> {
    let mut d: Map<String, Value> = serde_json::from_str(r#"{"alert": true, "tp_alert": true, "entry_note": true, "chart": true, "groups": ["nasdaq", "gold"], "days": 20, "source": "server", "tv_secret": ""}"#).unwrap();
    if let Some(Value::Object(m)) = std::fs::read(data.join("zones.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        for (k, v) in m {
            d.insert(k, v);
        }
    }
    d
}

fn days_of(st: &Map<String, Value>) -> i64 {
    match st.get("days") { Some(v) => match crate::pyfmt::int(v) { Some(Ok(d)) if d > 0 => d, _ => 20 }, None => 20 }
}

/// zones._load()["days"]
pub(crate) fn zones_days(data: &Path) -> i64 {
    days_of(&load(data))
}

/// zones._entry_zones - 진입 위치를 잴 매물대 [(이름, lo, hi)] (뉴스 선은 뺌)
pub(crate) fn entry_zones(r: &R) -> Vec<(String, f64, f64)> {
    let mut out: Vec<(String, f64, f64)> = vec![];
    for b in &r.boxes {
        out.push((if b.range { "횡보 구간" } else { "박스" }.into(), b.lo, b.hi));
    }
    for z in &r.am {
        if !z.news {
            out.push((format!("AM {}", if z.side == 1 { "저항" } else { "지지" }), z.lo, z.hi));
        }
    }
    for z in &r.bob {
        if !z.news {
            out.push((if z.side == 1 { "상승 BOB" } else { "하락 BOB" }.into(), z.lo, z.hi));
        }
    }
    for z in &r.usrev {
        out.push(("미장 되돌림봉".into(), z.lo, z.hi));
    }
    out.retain(|z| z.2 > z.1);
    out
}

/// zones._price 의 지금 가격 (2분봉 끝 종가 · 30분 넘게 묵었으면 None)
pub(crate) async fn price_now(http: &reqwest::Client, aid: i64, g: &str, now: f64, wall: f64) -> Option<f64> {
    let cs = candles(http, aid, g, "2m", now - 1800.0, now).await.ok()?;
    let last = cs.last()?;
    if wall - last.t as f64 > 1800.0 {
        return None;
    }
    last.c
}

fn save(data: &Path, d: &Map<String, Value>) {
    let tmp = data.join("zones.json.tmp");
    if let Ok(s) = serde_json::to_string(d) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, data.join("zones.json"));
        }
    }
}

pub(crate) fn ktr_get(data: &Path, g: &str, wall: f64) -> Option<f64> {
    let p = data.join("analysis.db");
    if !p.exists() {
        return None;
    }
    let c = rusqlite::Connection::open_with_flags(&p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let t = wall as i64;
    c.query_row("SELECT ktr FROM ktr WHERE symbol=? AND tf=? AND ktr>0 AND open_ts<=? AND open_ts>=? ORDER BY open_ts DESC LIMIT 1",
                rusqlite::params![format!("group:{g}"), "1h", t, t - 4 * 86400], |r| r.get::<_, Option<f64>>(0)).ok().flatten().filter(|x| *x != 0.0)
}

fn ktr_val(data: &Path, g: &str, now: f64) -> String {
    let p = data.join("analysis.db");
    if !p.exists() {
        return String::new();
    }
    let Ok(c) = rusqlite::Connection::open_with_flags(&p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return String::new() };
    let t = now as i64;
    let v: Option<f64> = c.query_row("SELECT ktr FROM ktr WHERE symbol=? AND tf=? AND ktr>0 AND open_ts<=? AND open_ts>=? ORDER BY open_ts DESC LIMIT 1",
                                     rusqlite::params![format!("group:{g}"), "1h", t, t - 4 * 86400], |r| r.get::<_, Option<f64>>(0)).ok().flatten();
    match v.filter(|x| *x != 0.0) { Some(k) => format!(" · KTR {}", crate::live::fc(k, 1, false)), None => String::new() }
}

// ── 텔레그램 /매물대 [종목] [N일] 보기 (zones.cmd · text) ──
fn md(ts: i64) -> String {
    let k = ts + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(k.div_euclid(86400));
    format!("{m:02}/{d:02}")
}

fn mdhm(ts: i64) -> String {
    let k = ts + 9 * 3600;
    let r = k.rem_euclid(86400);
    format!("{} {:02}:{:02}", md(ts), r / 3600, r % 3600 / 60)
}

fn sgn1(x: f64) -> String {
    format!("{}{:.1}", if x > 0.0 { "+" } else { "" }, x)
}

/// zones.text(r, price)
fn view_text(st: &Value, g: &str, r: &R, days: i64, price: Option<f64>, kt: Option<f64>) -> String {
    let atr = r.atr.unwrap_or(0.0);
    let trend = match r.trend { Some("up") => "상승 ↗", Some("down") => "하락 ↘", _ => "-" };
    let dist = |lo: f64, hi: f64| -> String {
        let Some(p) = price else { return String::new() };
        if atr == 0.0 {
            return String::new();
        }
        if lo - NEAR * atr <= p && p <= hi + NEAR * atr {
            return "  ← 여기".into();
        }
        let d = if lo > p { lo - p } else { hi - p };
        format!("  {} ATR{}", sgn1(d / atr), kt.map(|k| format!(" · {} KTR", sgn1(d / k))).unwrap_or_default())
    };
    let ma = r.ma.filter(|m| *m != 0.0);
    let head = format!("📊 <b>{} 매물대</b> · 최근 {days}거래일\n지금 {} · 1시간 120이평 {} ({trend}) · 1시간 ATR {}{}\n",
        crate::et::esc(&label(st, g)), price.filter(|p| *p != 0.0).map(|p| pz(p, g)).unwrap_or("-".into()), ma.map(|m| pz(m, g)).unwrap_or("-".into()),
        crate::live::fc(atr, 1, false), kt.map(|k| format!(" · KTR {}", crate::live::fc(k, 1, false))).unwrap_or_default());
    let mut bx: Vec<&BoxZ> = r.boxes.iter().collect();
    if let Some(p) = price {
        let mut up: Vec<&BoxZ> = bx.iter().copied().filter(|b| b.lo > p).collect();
        up.sort_by(|a, b| a.lo.partial_cmp(&b.lo).unwrap_or(std::cmp::Ordering::Equal));
        let mut dn: Vec<&BoxZ> = bx.iter().copied().filter(|b| b.lo <= p).collect();
        dn.sort_by(|a, b| b.hi.partial_cmp(&a.hi).unwrap_or(std::cmp::Ordering::Equal));
        bx = up.into_iter().take(4).chain(dn.into_iter().take(4)).collect();
    }
    let mut items: Vec<(f64, Option<&BoxZ>)> = bx.iter().map(|b| (b.hi, Some(*b))).collect();
    if let Some(m) = ma {
        items.push((m, None));
    }
    items.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut rows: Vec<String> = vec![];
    let mut placed = price.is_none();
    for (top, b) in items {
        if !placed && price.unwrap() >= top {
            rows.push(format!("── 지금 {} ──", pz(price.unwrap(), g)));
            placed = true;
        }
        match b {
            None => rows.push(format!("〰 120이평 {}{}", pz(top, g), dist(top, top))),
            Some(b) => {
                let when = md(b.t0) + &(if md(b.t0) == md(b.t1 - 1) { String::new() } else { format!("~{}", md(b.t1 - 1)) });
                rows.push(format!("▭ {}~{}{}\n   {when} · {}시간{}{}", pz(b.lo, g), pz(b.hi, g), dist(b.lo, b.hi), b.n,
                                  b.poc.filter(|x| *x != 0.0).map(|x| format!(" · 중심 {}", pz(x, g))).unwrap_or_default(), if b.ma { " · 이평 겹침" } else { "" }));
            }
        }
    }
    if !placed {
        rows.push(format!("── 지금 {} ──", pz(price.unwrap(), g)));
    }
    let mut zs: Vec<&Peak> = r.zones.iter().collect();
    zs.sort_by(|a, b| b.mid.partial_cmp(&a.mid).unwrap_or(std::cmp::Ordering::Equal));
    let peaks: Vec<String> = zs.iter().map(|z| {
        let n = (crate::settings::py_round(z.vol / 20.0, 0) as i64).max(1) as usize;
        let bar = "█".repeat(n);
        let pad = if n < 5 { " ".repeat(5 - n) } else { String::new() };
        format!("{bar}{pad} {}{}{}", pz(z.mid, g), dist(z.lo, z.hi), if z.ma { " · 이평 겹침" } else { "" })
    }).collect();
    let mut body = format!("<b>▭ 박스</b> (1시간봉에서 옆으로 머문 구간)\n<pre>{}</pre>", crate::et::esc(&if rows.is_empty() { "없음".into() } else { rows.join("\n") }));
    let pp = price.unwrap_or(0.0);
    let mut us: Vec<&Z> = r.usrev.iter().collect();
    us.sort_by(|a, b| ((a.lo + a.hi) / 2.0 - pp).abs().partial_cmp(&((b.lo + b.hi) / 2.0 - pp).abs()).unwrap_or(std::cmp::Ordering::Equal));
    let mut us: Vec<&Z> = us.into_iter().take(4).collect();
    us.sort_by(|a, b| b.hi.partial_cmp(&a.hi).unwrap_or(std::cmp::Ordering::Equal));
    let us: Vec<String> = us.iter().map(|z| format!("{} {}~{}{} ({})", if z.side == -1 { "⤴ 지지" } else { "⤵ 저항" }, pz(z.lo, g), pz(z.hi, g), dist(z.lo, z.hi), mdhm(z.t))).collect();
    if !us.is_empty() {
        body += &format!("\n<b>미장 되돌림봉</b> (미장에서 방향을 꺾은 봉 · 지지면 매수 · 저항이면 매도 우위)\n<pre>{}</pre>", crate::et::esc(&us.join("\n")));
    }
    if !peaks.is_empty() {
        body += &format!("\n<b>거래량 봉우리</b> (거래가 가장 많이 몰린 가격)\n<pre>{}</pre>", crate::et::esc(&peaks.join("\n")));
    }
    let tips = "\n<i>매물대 혼자서는 반등 · 뚫림이 반반입니다. 방향은 흐름이 정하고, 매물대는 들어갈 자리와 손절 자리를 알려 줍니다.\n매물대 · 이평 근처 진입이 어중간한 중간 진입보다 낫습니다.\n기간 바꾸기: /매물대 골드 60일 · 기본값 /매물대 기간 30</i>";
    head + &body + tips
}

/// telegram_grid._group (symbols.group_of(word) is g 는 매번 새 dict 라 맞지 않음 - 이름이 똑같을 때만)
fn grp(st: &Value, word: &str) -> Option<String> {
    let w = word.to_lowercase();
    let groups = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => a.clone(),
        _ => return None,                              // 기본 묶음 이름 목록은 Python 에게 (확실하지 않음)
    };
    for g in groups {
        let k = crate::settings::py_str(&g["key"]);
        let mut names = vec![g["key"].clone(), g.get("label").cloned().unwrap_or(json!(""))];
        names.extend(g.get("names").and_then(|x| x.as_array()).cloned().unwrap_or_default());
        if names.iter().any(|x| crate::pyfmt::truthy(Some(x)) && crate::settings::py_str(x).to_lowercase() == w) {
            return Some(k);
        }
    }
    None
}

/// /매물대 설정 (zones.cmd) - 기간 · 진입알림 · 익절알림 · 차트 · 알림 → 답 글 · 그 밖은 None
fn settings_cmd(data: &Path, a: &str) -> Option<String> {
    const ON: [&str; 3] = ["켜기", "켜", "on"];
    const ONOFF: [&str; 6] = ["켜기", "켜", "on", "끄기", "꺼", "off"];
    let mut st = load(data);
    let flag = |st: &Map<String, Value>, k: &str| st.get(k).map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
    if let Some(r) = a.strip_prefix("기간") {
        let t = r.trim_matches(crate::tgset::py_space).trim_end_matches('일');
        let d = t.parse::<i64>().ok().filter(|d| (5..=120).contains(d) && t.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '+'));
        let Some(d) = d else { return Some("예: <code>/매물대 기간 30</code> (5 ~ 120거래일)".into()) };
        st.insert("days".into(), json!(d));
        save(data, &st);
        return Some(format!("📊 매물대 기본 기간: <b>최근 {d}거래일</b> (알림도 이 기간으로)"));
    }
    // 웹훅 주소 앞부분 (내 서버 주소 - 공개 코드에 개인 주소를 넣지 않음)
    if a.starts_with("웹훅주소") || a.starts_with("웹훅 주소") {
        let v = a.replacen("웹훅 주소", "웹훅주소", 1);
        let w: Vec<&str> = v.split_whitespace().skip(1).collect();
        match w.first() {
            Some(x) if x.starts_with("http://") || x.starts_with("https://") => {
                let base = x.trim_end_matches('/').trim_end_matches("/hook/tv").trim_end_matches('/').to_string();
                st.insert("tv_base".into(), json!(base));
                save(data, &st);
                return Some(format!("🔗 웹훅 주소 앞부분: <code>{}</code>\n/매물대 알림원 으로 전체 주소를 확인하세요.", base.replace('&', "&amp;").replace('<', "&lt;")));
            }
            Some(&"지우기") => {
                st.remove("tv_base");
                save(data, &st);
                return Some("🔗 웹훅 주소 앞부분을 지웠어요.".into());
            }
            _ => return Some("예: <code>/매물대 웹훅주소 https://내도메인</code> (밖에서 서버 8000번에 닿는 주소 · 뒤에 /hook/tv 는 자동)\n지우기: <code>/매물대 웹훅주소 지우기</code>".into()),
        }
    }
    if a.starts_with("알림원") || a.starts_with("웹훅") {
        let w: Vec<&str> = if a.starts_with("알림원") { a.split_whitespace().skip(1).collect() } else { vec![] };
        let m = [("서버", "server"), ("server", "server"), ("mt5", "server"), ("MT5", "server"), ("Mt5", "server"), ("트뷰", "tv"), ("트레이딩뷰", "tv"), ("tv", "tv"), ("웹훅", "tv"), ("둘다", "both"), ("both", "both")];
        if let Some(v) = w.first().and_then(|x| m.iter().find(|y| y.0 == *x)) {
            st.insert("source".into(), json!(v.1));
            save(data, &st);
        }
        if !crate::pyfmt::truthy(st.get("tv_secret")) {
            // secrets.token_urlsafe(18)
            use base64::Engine;
            let mut b = [0u8; 18];
            getrandom::getrandom(&mut b).ok()?;
            st.insert("tv_secret".into(), json!(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)));
            save(data, &st);
        }
        let sec = crate::settings::py_str(st.get("tv_secret")?);
        let base = st.get("tv_base").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str);
        let url = format!("{}/hook/tv?token={sec}", base.clone().unwrap_or_else(|| "http://(내 서버 주소):8000".into()));
        let src = st.get("source").map(crate::settings::py_str).unwrap_or_else(|| "server".into());
        let srck = [("server", "MT5 (서버 계산)"), ("tv", "트레이딩뷰 웹훅"), ("both", "둘 다")].iter().find(|x| x.0 == src).map(|x| x.1.to_string()).unwrap_or(src.clone());
        let e = |x: &str| x.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
        return Some(format!("📡 알림원 (📍 매물대방 · 📈 흐름방): <b>{srck}</b>\n\
• MT5 = 서버가 MT5 봉으로 계산 - 매물대(박스 · 횡보 · AM · BOB · 전일/저번주 고저 · 시가 · 120이평) · 20이평 익절 자리 · 5분 120이평 터치. 데이터 출처 차이로 트뷰와 몇 달러 다를 수 있음\n\
• 트뷰 = 트뷰 지표 alert() 를 그대로 받음 - 매물대 · 원비 · 더블비는 📍 매물대방, 장기이평은 📈 흐름방. MT5 쪽 위 알림은 안 옴 (유료 플랜)\n\
• 둘 다 = 둘 다 받음 (같은 자리면 두 번 올 수 있음)\n\
<i>원웨이 · 장성격 · 되돌림 같은 흐름방 분석은 트뷰에 없어서 언제나 MT5</i>\n\n\
<b>트뷰 웹훅 설정</b>\n\
1) 지표 설정 → 알림 → '알림 내용을 웹훅용 JSON 으로' 켜기\n\
2) 알림 만들기 → 조건: TOS 박스 · 'alert() 함수 호출만' → 알림 탭 '웹훅 URL' 에 아래 주소\n\
<code>{}</code>{}\n\
3) /매물대 알림원 트뷰 (또는 둘다)\n\
<i>주소의 token 은 비밀번호예요. 남에게 보이지 마세요.\n바꾸기: /매물대 알림원 mt5 · 트뷰 · 둘다</i>", e(&url),
            if base.is_none() { "\n<i>(내 서버 주소) 를 바꿔 넣거나 /매물대 웹훅주소 https://내도메인 으로 한 번 정해 두세요. 트뷰는 밖에서 닿는 주소(80 · 443 포트)만 받아요.</i>" } else { "" }));
    }
    for (pre, key) in [("진입알림", "entry_note"), ("익절알림", "tp_alert")] {
        let a2 = a.replace(if key == "entry_note" { "진입 알림" } else { "익절 알림" }, pre);
        if a2.starts_with(pre) {
            let w: Vec<&str> = a2.split_whitespace().skip(1).collect();
            if let Some(x) = w.first() {
                if ONOFF.contains(x) {
                    st.insert(key.into(), json!(ON.contains(x)));
                    save(data, &st);
                }
            }
            let on = flag(&st, key);
            return Some(if key == "entry_note" {
                format!("📏 진입 위치 알림: <b>{}</b>\n진입하면 그 자리가 매물대의 어디인지(끝자락 · 중간), 매물대 너머 손절이면 1시간 ATR 몇 배 · 얼마인지 진입 알림에 붙여 드려요. 매수는 매물대 아래쪽, 매도는 위쪽 1/3 이 좋은 자리예요.\n<i>/매물대 진입알림 끄기 · /매물대 진입알림 켜기</i>", if on { "켜짐" } else { "꺼짐" })
            } else {
                format!("💰 익절 자리 알림: <b>{}</b>\n이익 중인 매수가 저항에, 이익 중인 매도가 지지에 닿으면 알려 드려요.\n<i>/매물대 익절알림 끄기 · /매물대 익절알림 켜기</i>", if on { "켜짐" } else { "꺼짐" })
            });
        }
    }
    if let Some(r) = a.strip_prefix("차트") {
        let w = r.trim_matches(crate::tgset::py_space);
        if ONOFF.contains(&w) {
            st.insert("chart".into(), json!(ON.contains(&w)));
            save(data, &st);
        }
        return Some(format!("🖼 도착 알림 차트: <b>{}</b>\n📍 지지 · 저항 도착 알림에 5분봉 8시간 차트를 붙여요. 도착한 자리는 굵게, 근처 다른 자리는 흐리게.\n<i>/매물대 차트 끄기 · /매물대 차트 켜기</i>",
                            if flag(&st, "chart") { "켜짐" } else { "꺼짐" }));
    }
    if let Some(r) = a.strip_prefix("알림") {
        let w = r.trim_matches(crate::tgset::py_space);
        if ONOFF.contains(&w) {
            st.insert("alert".into(), json!(ON.contains(&w)));
            save(data, &st);
        }
        let s2 = crate::settings::get(data).unwrap_or(Value::Null);
        let gs: Vec<String> = st.get("groups").and_then(|x| x.as_array()).map(|a| a.iter().map(|g| label(&s2, &crate::settings::py_str(g))).collect()).unwrap_or_default();
        return Some(format!("📍 매물대 도착 알림: <b>{}</b> ({})\n<i>/매물대 알림 끄기 · /매물대 알림 켜기</i>", if flag(&st, "alert") { "켜짐" } else { "꺼짐" }, gs.join(", ")));
    }
    None
}

/// (메시지들) · 설정 바꾸기 · 모르는 종목 · 계산 실패는 None → Python
pub async fn cmd_view(data: &Path, http: &reqwest::Client, arg: &str, now: f64, wall: f64) -> Option<Vec<String>> {
    let a = arg.trim_matches(crate::tgset::py_space);
    if let Some(t) = settings_cmd(data, a) {
        return Some(vec![t]);                          // 기간 · 진입알림 · 익절알림 · 차트 · 알림 (zones.cmd 앞부분)
    }
    for p in ["기간", "알림원", "웹훅", "진입알림", "진입 알림", "익절알림", "익절 알림", "차트", "알림"] {
        if a.starts_with(p) {
            return None;                               // 알림원 · 웹훅 (비밀 주소) 은 Python
        }
    }
    let zst = load(data);
    let st = crate::settings::get(data).ok()?;
    let mut groups: Vec<String> = zst.get("groups")?.as_array()?.iter().map(crate::settings::py_str).collect();
    let mut days = days_of(&zst);
    let mut words: Vec<&str> = a.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect();
    if words.iter().any(|w| w.chars().any(|c| c.is_numeric() && !c.is_ascii_digit())) {
        return None;
    }
    let mut i = 0;
    while i < words.len() {
        let t = words[i].trim_end_matches('일');
        if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
            days = t.parse::<i64>().ok()?.clamp(5, 120);
            words.remove(i);
        } else {
            i += 1;
        }
    }
    let rest = words.join(" ");
    if !rest.is_empty() {
        groups = vec![grp(&st, &rest)?];
    }
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let aid: i64 = c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get(0)).ok()?;
    let mut out = vec![];
    for g in &groups {
        let r = compute(http, aid, g, now, days, false).await.ok()?;
        let price = price_now(http, aid, g, now, wall).await;
        out.push(view_text(&st, g, &r, days, price, ktr_get(data, g, wall)));
    }
    Some(out)
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64, wall: f64) {
    let mut st = load(data);
    let alert = crate::pyfmt::truthy(st.get("alert"));
    let tp = st.get("tp_alert").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
    if !alert && !tp {
        return;
    }
    if st.get("source").and_then(|v| v.as_str()) == Some("tv") {
        return;
    }
    let Ok(stg) = crate::settings::get(data) else { return };
    let Some(aid) = lock_accounts(data).first().map(|x| x.0) else { return };
    let days = days_of(&st);
    let groups: Vec<String> = match st.get("groups") { Some(Value::Array(a)) => a.iter().map(crate::settings::py_str).collect(), _ => return };
    let mut sent = match st.get("sent") { Some(Value::Object(m)) => m.clone(), _ => Map::new() };
    let mut near_prev = match st.get("near") { Some(Value::Object(m)) => m.clone(), _ => Map::new() };
    let mut changed = false;
    let nc = crate::notify::Ctx { data, http, py };
    for g in &groups {
        let Ok(Some((price, prev))) = tokio::time::timeout(std::time::Duration::from_secs(20), price2(http, aid, g, now, wall)).await else { continue };
        let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(40), compute(http, aid, g, now, days, false)).await else { continue };
        let Some(atr) = r.atr.filter(|a| *a != 0.0) else { continue };
        let levels = alert_levels(&r);
        let mut near_now: Vec<String> = vec![];
        let prev_keys: Vec<String> = near_prev.get(g).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        for l in &levels {
            let (lo, hi) = (l.lo, l.hi);
            if !(lo - NEAR * atr <= price && price <= hi + NEAR * atr) {
                continue;
            }
            near_now.push(l.key.clone());
            let k = format!("{g}:{}", l.key);
            let last = sent.get(&k).and_then(|v| v.as_f64()).unwrap_or(0.0);
            if prev_keys.contains(&l.key) || wall - last < REALERT_SEC {
                continue;
            }
            if lo - NEAR * atr <= prev && prev <= hi + NEAR * atr {
                continue;
            }
            let side = if prev > hi { "지지" } else { "저항" };
            let w = what(l, g);
            let hint = match r.trend {
                None => "흐름이 분명하지 않아요.".to_string(),
                Some(t) => {
                    let flow = if t == "up" { "상승" } else { "하락" };
                    let ye = if side == "지지" { "예요" } else { "이에요" };
                    if (t == "up") == (side == "지지") {
                        format!("{flow} 흐름 속 {side}{ye}. {} 확인하고 흐름 쪽으로 들어가세요.", if side == "지지" { "받치고 다시 오르는지" } else { "막히고 다시 내려가는지" })
                    } else {
                        format!("{flow} 흐름 속 {side}{ye}. 여기서 {} 건 역방향이에요. {} 보세요.", if side == "지지" { "사는" } else { "파는" }, if side == "지지" { "아래로 뚫리는지" } else { "위로 뚫리는지" })
                    }
                }
            };
            let mut png = None;
            if alert {
                if st.get("chart").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
                    if let Ok(cs) = candles(http, aid, g, "5m", now - 10.0 * 3600.0, now).await {
                        png = chart(&stg, g, &cs, l, &levels, side, price, atr);
                    }
                }
                let title = format!("📍 {} {side} 도착", label(&stg, g));
                let body = format!("{w} · 지금 {}\n1시간 120이평 {} · 1시간 ATR {}{}\n{hint}\n손절은 그 자리 너머, 크기는 그 거리에 맞추세요.", pz(price, g),
                                   match r.trend { Some("up") => "↗ 상승", Some("down") => "↘ 하락", _ => "-" }, crate::live::fc(atr, 1, false), ktr_val(data, g, wall));
                if !crate::notify::push_photo(&nc, &title, &body, &json!({"type": "zone"}), None, png.as_deref()).await {
                    let _ = crate::notify::push_json(&http, &py, &json!({"title": title, "body": body, "type": "zone"}), 30).await;
                }
            }
            if tp {
                let pos = tokio::time::timeout(std::time::Duration::from_secs(20), profit_positions(data, http, &stg, g, side)).await.unwrap_or_default();
                if !pos.is_empty() {
                    let edge = pz(if side == "저항" { lo } else { hi }, g);
                    let title = format!("💰 {} 익절 자리 도착 ({side})", label(&stg, g));
                    let body = format!("{w} · 지금 {}\n{}\n여기서 일부(절반) 익절하거나, 나머지는 SL 을 이익 구간({edge} {} 근처)으로 옮겨 이익을 잠그세요. 뚫고 가면 남은 절반이 따라갑니다.",
                                       pz(price, g), pos.join("\n"), if side == "저항" { "아래" } else { "위" });
                    // 익절 자리 알림에도 같은 5분봉 차트 (도착 알림을 안 보냈으면 여기서 그림)
                    if png.is_none() && st.get("chart").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
                        if let Ok(cs) = candles(http, aid, g, "5m", now - 10.0 * 3600.0, now).await {
                            png = chart(&stg, g, &cs, l, &levels, side, price, atr);
                        }
                    }
                    if !crate::notify::push_photo(&nc, &title, &body, &json!({"type": "zone_tp"}), None, png.as_deref()).await {
                        let _ = crate::notify::push_json(&http, &py, &json!({"title": title, "body": body, "type": "zone_tp"}), 30).await;
                    }
                }
            }
            sent.insert(k, json!(wall));
            changed = true;
        }
        if near_now != prev_keys {
            near_prev.insert(g.clone(), json!(near_now));
            changed = true;
        }
    }
    if changed {
        let keep: Map<String, Value> = sent.into_iter().filter(|(_, v)| v.as_f64().map(|x| wall - x < 86400.0).unwrap_or(false)).collect();
        st.insert("sent".into(), Value::Object(keep));
        st.insert("near".into(), Value::Object(near_prev));
        save(data, &st);
    }
}

// ── 📡 MT5 로 계산하는 원비 · 수축원비 · 더블비 · 장기이평 (TOS 박스 '닿으면 바로' 와 같은 규칙) ──
//   볼린저 20/2 (종가) · 4/4 (시가) · 수축 = 4/4 폭 ≤ 최근 20봉 평균 × 0.5 · 기본더블비 이평 20 SMA 기울기 (3봉 전과 비교)
//   닿음 여유 = 그 시간봉 ATR(14) × 0.05 · 장기이평 = 120 SMA · 지금 봉 포함 (트뷰와 같음)
//   알림원 MT5 · 둘다 일 때만 · 시간봉 한 봉에 한 가지 한 번

pub(crate) struct WbNow {
    pub u20: f64, pub l20: f64, pub u4: f64, pub l4: f64, pub sq: bool, pub sl: f64, pub tol: f64, pub ma120: Option<f64>, pub open: f64,
}

// 📡 신호 성적표 (sig.rs) 에서 씀
pub(crate) fn wb_now_pub(bars: &[Bar]) -> Option<WbNow> {
    wb_now(bars)
}
pub(crate) fn wb_events_pub(w: &WbNow, h: f64, l: f64) -> Vec<(u8, bool, &'static str, &'static str, f64)> {
    wb_events(w, h, l)
}
pub(crate) async fn candles_pub(http: &reqwest::Client, aid: i64, group: &str, tf: &str, start: f64, end: f64) -> Result<Vec<Bar>, String> {
    candles(http, aid, group, tf, start, end).await
}
pub(crate) fn first_account(data: &Path) -> Option<i64> {
    lock_accounts(data).first().map(|x| x.0)
}
pub(crate) fn groups_pub(data: &Path) -> Vec<String> {
    match load(data).get("groups") { Some(Value::Array(a)) => a.iter().map(crate::settings::py_str).collect(), _ => vec![] }
}

fn sma_at(v: &[f64], n: usize, i: usize) -> Option<f64> {
    if i + 1 < n { return None }
    Some(v[i + 1 - n..=i].iter().sum::<f64>() / n as f64)
}

fn stdev_at(v: &[f64], n: usize, i: usize) -> Option<f64> {
    let m = sma_at(v, n, i)?;
    Some((v[i + 1 - n..=i].iter().map(|x| (x - m) * (x - m)).sum::<f64>() / n as f64).sqrt())   // ta.stdev = 모표준편차
}

/// 끝 봉(지금 봉) 기준 밴드 · 수축 · 기울기 · ATR · 장기이평
fn wb_now(bars: &[Bar]) -> Option<WbNow> {
    let b: Vec<&Bar> = bars.iter().filter(|x| x.o.is_some() && x.c.is_some()).collect();
    let n = b.len();
    if n < 30 {
        return None;
    }
    let c: Vec<f64> = b.iter().map(|x| x.c.unwrap()).collect();
    let o: Vec<f64> = b.iter().map(|x| x.o.unwrap()).collect();
    let i = n - 1;
    let (m20, s20) = (sma_at(&c, 20, i)?, stdev_at(&c, 20, i)?);
    let (m4, s4) = (sma_at(&o, 4, i)?, stdev_at(&o, 4, i)?);
    // 4/4 폭의 최근 20봉 평균
    let mut ws = vec![];
    for j in (i + 1 - 20)..=i {
        ws.push(8.0 * stdev_at(&o, 4, j)?);
    }
    let avg = ws.iter().sum::<f64>() / 20.0;
    let w = 8.0 * s4;
    let ma_now = sma_at(&c, 20, i)?;
    let ma_3 = sma_at(&c, 20, i - 3)?;
    // ATR(14) = RMA (처음 14개는 단순 평균)
    let mut tr = vec![];
    for j in 0..n {
        let pc = if j > 0 { c[j - 1] } else { c[j] };
        tr.push(if j == 0 { b[j].h - b[j].l } else { (b[j].h - b[j].l).max((b[j].h - pc).abs()).max((b[j].l - pc).abs()) });
    }
    let mut atr = tr[..14].iter().sum::<f64>() / 14.0;
    for t in &tr[14..] {
        atr = (atr * 13.0 + t) / 14.0;
    }
    Some(WbNow { u20: m20 + 2.0 * s20, l20: m20 - 2.0 * s20, u4: m4 + 4.0 * s4, l4: m4 - 4.0 * s4, sq: avg > 0.0 && w <= 0.5 * avg,
                 sl: (ma_now - ma_3).signum() * if ma_now == ma_3 { 0.0 } else { 1.0 }, tol: atr * 0.05, ma120: sma_at(&c, 120, i), open: o[i] })
}

/// (이름 번호, 위로?, 원비?, 글, 그 자리) - 2분봉 고가 · 저가 (h · l) 로 닿음
fn wb_events(w: &WbNow, h: f64, l: f64) -> Vec<(u8, bool, &'static str, &'static str, f64)> {
    let (b_lo, b_up, x_lo, x_up) = (w.l20.max(w.l4), w.u20.min(w.u4), w.l20.min(w.l4), w.u20.max(w.u4));
    let mut v = vec![];
    let lo4 = l <= w.l4 + w.tol;
    let up4 = h >= w.u4 - w.tol;
    if w.sq && lo4 { v.push((0, true, "wonbi", "⭐ 수축원비 ▲ 오므라든 4/4 하단 닿음 (상방 자리)", w.l4)) }
    if w.sq && up4 { v.push((1, false, "wonbi", "⭐ 수축원비 ▼ 오므라든 4/4 상단 닿음 (하방 자리)", w.u4)) }
    if w.sl > 0.0 && l <= b_lo + w.tol { v.push((2, true, "dbb", "기본더블비 ▲ 이평 우상향 · 하단 닿음 (되돌림 매수 자리)", b_lo)) }
    if w.sl < 0.0 && h >= b_up - w.tol { v.push((3, false, "dbb", "기본더블비 ▼ 이평 우하향 · 상단 닿음 (되돌림 매도 자리)", b_up)) }
    if l <= x_lo + w.tol { v.push((4, true, "dbb", "두 밴드 하단 찌름 - 안으로 마감하면 변곡더블비 ▲ · 밖이면 이탈", x_lo)) }
    if h >= x_up - w.tol { v.push((5, false, "dbb", "두 밴드 상단 찌름 - 안으로 마감하면 변곡더블비 ▼ · 밖이면 돌파", x_up)) }
    if !w.sq && lo4 { v.push((6, true, "wonbi", "원비 ▲ 4/4 하단 닿음", w.l4)) }
    if !w.sq && up4 { v.push((7, false, "wonbi", "원비 ▼ 4/4 상단 닿음", w.u4)) }
    v
}

pub async fn band_mt5_once(data: &Path, http: &reqwest::Client, py: &str, now: f64, wall: f64) {
    if data.join("rust_band_mt5.off").exists() {
        return;
    }
    let mut st = load(data);
    // 알림은 알림원 MT5 · 둘다 + 매물대 알림 켜짐일 때만 · 📡 신호 성적표 기록은 늘
    let send_ok = st.get("source").and_then(|v| v.as_str()) != Some("tv") && crate::pyfmt::truthy(st.get("alert"));
    let Ok(stg) = crate::settings::get(data) else { return };
    let Some(aid) = lock_accounts(data).first().map(|x| x.0) else { return };
    let groups: Vec<String> = match st.get("groups") { Some(Value::Array(a)) => a.iter().map(crate::settings::py_str).collect(), _ => return };
    let mut sent = match st.get("band_sent") { Some(Value::Object(m)) => m.clone(), _ => Map::new() };
    let first = sent.is_empty() && st.get("band_sent").is_none();
    let mut changed = false;
    let nc = crate::notify::Ctx { data, http, py };
    for g in &groups {
        let Ok(Ok(m2)) = tokio::time::timeout(std::time::Duration::from_secs(20), candles(http, aid, g, "2m", now - 1200.0, now)).await else { continue };
        let m2: Vec<&Bar> = m2.iter().filter(|b| truthy_f(b.c)).collect();
        if m2.len() < 2 || wall - m2[m2.len() - 1].t as f64 > 1800.0 {
            continue;
        }
        // 지난 검사(1분) 뒤로 움직인 범위 = 마지막 2분봉 둘
        let (h, l) = (m2[m2.len() - 2].h.max(m2[m2.len() - 1].h), m2[m2.len() - 2].l.min(m2[m2.len() - 1].l));
        let price = m2[m2.len() - 1].c.unwrap_or(0.0);
        for (tf, sec, tfname) in [("1h", 3600i64, "1시간"), ("2h", 7200, "2시간"), ("3h", 10800, "3시간"), ("4h", 14400, "4시간"), ("8h", 28800, "8시간")] {
            let Ok(Ok(bs)) = tokio::time::timeout(std::time::Duration::from_secs(20), candles(http, aid, g, tf, now - (180 * sec) as f64 - 6.0 * 86400.0, now)).await else { continue };
            let Some(w) = wb_now(&bs) else { continue };
            let Some(bar_t) = bs.last().map(|b| b.t) else { continue };
            let mut hits: Vec<(String, String, &'static str, f64, String)> = vec![];      // (기억 키, 글, kind, 자리, 성적표 k)
            for (ev, _up, fam, what, y) in wb_events(&w, h, l) {
                hits.push((format!("{g}:{tf}:{bar_t}:w{ev}"), what.to_string(), if fam == "wonbi" { "wonbi_touch" } else { "dbb_touch" }, y, format!("w{ev}")));
            }
            if let Some(ma) = w.ma120 {
                if l <= ma + w.tol && h >= ma - w.tol {
                    let up = w.open >= ma;
                    hits.push((format!("{g}:{tf}:{bar_t}:m{}", up as u8), format!("장기이평(120) {} 닿음", if up { "지지 ▲" } else { "저항 ▼" }), "lma_touch", ma, if up { "lu" } else { "ld" }.into()));
                }
            }
            let tb5 = m2[m2.len() - 1].t.div_euclid(300) * 300;
            for (k, what, kind, y, sk) in hits {
                if sent.contains_key(&k) {
                    continue;
                }
                sent.insert(k, json!(wall));
                changed = true;
                if first {
                    continue;                                  // 처음 켤 때 이미 닿아 있던 것은 보내지 않음
                }
                crate::sig::record(data, &crate::sig::Sig { g, tf, k: &sk, y, r: w.tol / 0.05 * 0.5, tb: tb5, htf_t: bar_t, wall, src: "live" });
                if !send_ok {
                    continue;
                }
                if let Some(first) = band_dup(g, tf, &sk, "MT5") {
                    tv_log(data, &format!("MT5 계산 안 보냄 - {first} 에서 먼저 보냄 (둘 다 잡음) | {g} {tfname} {what}"));
                    continue;
                }
                let bad = crate::sig::is_bad(data, g, tf, &sk);
                let bmode = crate::sig::bad_mode(data);
                if bad && bmode == "skip" {
                    tv_log(data, &format!("MT5 계산 안 보냄 - ⚠️ 성적 나쁜 신호 (안 보냄으로 해 둠) | {g} {tfname} {what}"));
                    continue;
                }
                let mut txt = format!("{} {tfname} {what} {} · 지금 {} (봉 마감 전)", label(&stg, g), pz(y, g), pz(price, g));
                if let Some(line) = crate::sig::brief(data, g, tf, &sk) {
                    txt = format!("{txt}\n{line}");
                }
                if let Some(line) = crate::sig::conf_line(data, g, tf, &sk, wall) {
                    txt = format!("{txt}\n{line}");
                }
                if let Some(note) = crate::matouch::avoid_note(http, aid, g, crate::sig::dir_of(&sk) > 0, price, now_s()).await {
                    txt = format!("{txt}\n{note}");
                }
                let band = kind != "lma_touch";
                let typ = if band { "tv_band" } else { "ma_touch" };
                let title = format!("📈 [MT5] {} {}", label(&stg, g), if kind == "wonbi_touch" { "원비" } else if kind == "lma_touch" { "장기이평" } else { "더블비" });
                let mut png = None;
                if st.get("chart").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
                    let mut d = Map::new();
                    d.insert("kind".into(), json!(kind));
                    d.insert("lo".into(), json!(y));
                    d.insert("hi".into(), json!(y));
                    d.insert("price".into(), json!(price));
                    d.insert("text".into(), json!(txt));
                    png = tokio::time::timeout(std::time::Duration::from_secs(30), tv_band_chart(data, http, &stg, g, &d, now)).await.ok().flatten();
                }
                let pl = json!({"type": typ, "quiet": bad && bmode == "quiet"});
                if !crate::notify::push_photo(&nc, &title, &txt, &pl, None, png.as_deref()).await {
                    let _ = crate::notify::push_json(http, py, &json!({"title": title, "body": txt, "type": typ}), 30).await;
                }
                tv_log(data, &format!("MT5 계산 보냄 | {}", txt.chars().take(160).collect::<String>()));
            }
        }
    }
    if changed || first {
        let keep: Map<String, Value> = sent.into_iter().filter(|(_, v)| v.as_f64().map(|x| wall - x < 2.0 * 86400.0).unwrap_or(false)).collect();
        st = load(data);
        st.insert("band_sent".into(), Value::Object(keep));
        save(data, &st);
    }
}

#[cfg(test)]
mod wb_tests {
    use super::*;
    fn bar(t: i64, o: f64, h: f64, l: f64, c: f64) -> Bar { Bar { t, o: Some(o), h, l, c: Some(c), v: 1 } }
    #[test]
    fn squeeze_and_touch() {
        // 흔들리다가 시가가 거의 같아지면 4/4 폭이 줄어 수축
        let mut v = vec![];
        for i in 0..150i64 {
            let base = 100.0 + if i < 130 { ((i as f64) * 1.3).sin() * 5.0 } else { 0.05 * ((i % 2) as f64) };
            v.push(bar(i * 3600, base, base + 1.0, base - 1.0, base + 0.2));
        }
        let w = wb_now(&v).expect("w");
        assert!(w.sq, "수축이어야 함");
        let ev = wb_events(&w, w.u4 - 10.0, w.l4 - 0.01);
        assert!(ev.iter().any(|e| e.0 == 0), "수축원비 ▲");
        assert!(!ev.iter().any(|e| e.0 == 6), "수축이면 그냥 원비 아님");
        assert!(w.ma120.is_some());
        let w2 = WbNow { sq: false, ..w };
        let ev2 = wb_events(&w2, w2.u4 + 1.0, w2.l4 + 100.0);
        assert!(ev2.iter().any(|e| e.0 == 7), "원비 ▼");
    }
}

/// 💰 익절 자리 - 1 · 2 · 3 · 4 · 8시간봉 20이평 (알림원 MT5 · 둘다 일 때 · /매물대 익절알림 끄기 로 같이 꺼짐)
/// 2분봉이 그 20이평에 닿고, 이익 중인 매수(위에서 닿음 = 저항) · 매도(아래에서 닿음 = 지지) 가 있으면 알림 - 시간봉 한 봉에 한 번
pub async fn ma20_tp_once(data: &Path, http: &reqwest::Client, py: &str, now: f64, wall: f64) {
    if data.join("rust_ma20_tp.off").exists() {
        return;
    }
    let mut st = load(data);
    // 알림은 익절알림 켜짐 + 알림원 MT5 · 둘다 일 때만 · 📡 신호 성적표 기록은 늘
    let send_ok = st.get("tp_alert").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) && st.get("source").and_then(|v| v.as_str()) != Some("tv");
    let Ok(stg) = crate::settings::get(data) else { return };
    let Some(aid) = lock_accounts(data).first().map(|x| x.0) else { return };
    let groups: Vec<String> = match st.get("groups") { Some(Value::Array(a)) => a.iter().map(crate::settings::py_str).collect(), _ => return };
    let mut sent = match st.get("ma20_sent") { Some(Value::Object(m)) => m.clone(), _ => Map::new() };
    let mut changed = false;
    let nc = crate::notify::Ctx { data, http, py };
    for g in &groups {
        let Ok(Ok(m2)) = tokio::time::timeout(std::time::Duration::from_secs(20), candles(http, aid, g, "2m", now - 1800.0, now)).await else { continue };
        let m2: Vec<&Bar> = m2.iter().filter(|b| truthy_f(b.c)).collect();
        if m2.len() < 2 || wall - m2[m2.len() - 1].t as f64 > 1800.0 {
            continue;
        }
        let (last, prev) = (m2[m2.len() - 1], m2[m2.len() - 2]);
        let (price, pc) = (last.c.unwrap_or(0.0), prev.c.unwrap_or(0.0));
        for (tf, sec, tfname) in [("1h", 3600i64, "1시간"), ("2h", 7200, "2시간"), ("3h", 10800, "3시간"), ("4h", 14400, "4시간"), ("8h", 28800, "8시간")] {
            let Ok(Ok(bs)) = tokio::time::timeout(std::time::Duration::from_secs(20), candles(http, aid, g, tf, now - (30 * sec) as f64 - 4.0 * 86400.0, now)).await else { continue };
            let cl: Vec<(i64, f64)> = bs.iter().filter_map(|b| b.c.map(|c| (b.t, c))).collect();
            if cl.len() < 20 {
                continue;
            }
            let ma = cl[cl.len() - 20..].iter().map(|x| x.1).sum::<f64>() / 20.0;
            if !(last.l <= ma && ma <= last.h) {
                continue;
            }
            let side = if pc < ma { "저항" } else { "지지" };
            let bar_t = cl[cl.len() - 1].0;
            let k = format!("{g}:{tf}:{bar_t}:{side}");
            if sent.contains_key(&k) {
                continue;
            }
            sent.insert(k, json!(wall));
            changed = true;
            if let Some(w) = wb_now(&bs) {
                crate::sig::record(data, &crate::sig::Sig { g, tf, k: if side == "저항" { "td" } else { "tu" }, y: ma, r: w.tol / 0.05 * 0.5,
                                                             tb: last.t.div_euclid(300) * 300, htf_t: bar_t, wall, src: "live" });
            }
            if !send_ok {
                continue;
            }
            let pos = tokio::time::timeout(std::time::Duration::from_secs(20), profit_positions(data, http, &stg, g, side)).await.unwrap_or_default();
            if pos.is_empty() {
                continue;
            }
            let title = format!("💰 {} 익절 자리 도착 ({side})", label(&stg, g));
            let body = format!("{tfname} 20이평 {} {side} 도착 · 지금 {}\n{}\n여기서 일부(절반) 익절하거나, 나머지는 SL 을 이익 구간({} {} 근처)으로 옮겨 이익을 잠그세요. 뚫고 가면 남은 절반이 따라갑니다.",
                               pz(ma, g), pz(price, g), pos.join("\n"), pz(ma, g), if side == "저항" { "아래" } else { "위" });
            let mut png = None;
            if st.get("chart").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
                let mut d = Map::new();
                d.insert("lo".into(), json!(ma));
                d.insert("hi".into(), json!(ma));
                d.insert("price".into(), json!(price));
                d.insert("text".into(), json!(format!("· {tfname} 20이평 도착")));
                png = tokio::time::timeout(std::time::Duration::from_secs(30), tv_chart(data, http, &stg, g, &d, side, now)).await.ok().flatten();
            }
            if !crate::notify::push_photo(&nc, &title, &body, &json!({"type": "zone_tp"}), None, png.as_deref()).await {
                let _ = crate::notify::push_json(http, py, &json!({"title": title, "body": body, "type": "zone_tp"}), 30).await;
            }
        }
    }
    if changed {
        let keep: Map<String, Value> = sent.into_iter().filter(|(_, v)| v.as_f64().map(|x| wall - x < 2.0 * 86400.0).unwrap_or(false)).collect();
        st = load(data);
        st.insert("ma20_sent".into(), Value::Object(keep));
        save(data, &st);
    }
}

/// 트뷰 원비 · 더블비 · 장기이평 글 → (시간봉, 신호 성적표 k) - "XAUUSD 2시간 ⭐ 수축원비 ▲ …"
pub(crate) fn tv_band_key(kind: &str, txt: &str) -> Option<(String, String)> {
    let h = txt.split("시간").next()?.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<String>().chars().rev().collect::<String>();
    let tf = format!("{}h", h.parse::<i64>().ok().filter(|x| [1, 2, 3, 4, 8].contains(x))?);
    let up = txt.contains('▲') || txt.contains("지지");
    let dn = txt.contains('▼') || txt.contains("저항");
    if up == dn {
        return None;
    }
    let k = if kind.starts_with("lma") || kind == "ma" {
        if up { "lu" } else { "ld" }
    } else if txt.contains("수축원비") {
        if up { "w0" } else { "w1" }
    } else if txt.contains("기본더블비") {
        if up { "w2" } else { "w3" }
    } else if txt.contains("찌름") {
        if up { "w4" } else { "w5" }
    } else if txt.contains("원비") {
        if up { "w6" } else { "w7" }
    } else {
        return None;
    };
    Some((tf, k.to_string()))
}

/// 알림원 '둘다' - 같은 종목 · 시간봉 · 신호가 5분 안에 트뷰 · MT5 양쪽에서 오면 먼저 온 것만 보냄 → 먼저 보낸 쪽 이름
static BAND_SEEN: Mutex<Option<HashMap<String, (f64, &'static str)>>> = Mutex::new(None);
pub(crate) fn band_dup(g: &str, tf: &str, k: &str, src: &'static str) -> Option<&'static str> {
    let now = now_s();
    let mut m = BAND_SEEN.lock().unwrap();
    let m = m.get_or_insert_with(HashMap::new);
    m.retain(|_, v| now - v.0 < 600.0);
    let key = format!("{g}:{tf}:{k}");
    match m.get(&key) {
        Some((t, first)) if now - *t < 300.0 && *first != src => Some(*first),
        Some((t, _)) if now - *t < 300.0 => None,
        _ => {
            m.insert(key, (now, src));
            None
        }
    }
}

/// MT5 에서 그 종목 장이 열려 있나 - 최근 30분 안에 2분봉이 있으면 열림 (1분 동안 기억 · 못 물어보면 열린 것으로)
static MKT_OPEN: Mutex<Option<HashMap<String, (f64, bool)>>> = Mutex::new(None);
pub(crate) async fn market_open(data: &Path, http: &reqwest::Client, g: &str) -> bool {
    let now = now_s();
    if let Some((t, ok)) = MKT_OPEN.lock().unwrap().as_ref().and_then(|m| m.get(g).cloned()) {
        if now - t < 60.0 {
            return ok;
        }
    }
    let Some(aid) = lock_accounts(data).first().map(|x| x.0) else { return true };
    let ok = match tokio::time::timeout(std::time::Duration::from_secs(15), candles(http, aid, g, "2m", now - 1800.0, now)).await {
        Ok(Ok(v)) => v.iter().any(|b| b.c.is_some() && b.h > b.l),
        _ => return true,
    };
    MKT_OPEN.lock().unwrap().get_or_insert_with(HashMap::new).insert(g.to_string(), (now, ok));
    ok
}

/// 📡 트뷰 웹훅 끊김 감지 - 알림원 트뷰 · 둘다 이고 장이 열려 있는데 3시간째 웹훅이 한 건도 없으면 알림 (6시간에 한 번)
static TV_WATCH: Mutex<(f64, f64)> = Mutex::new((0.0, 0.0));   // (서버 켠 시각, 마지막으로 알린 시각)
const TV_SILENT_SEC: f64 = 3.0 * 3600.0;

pub async fn tv_watch_once(data: &Path, http: &reqwest::Client, py: &str, wall: f64) {
    if data.join("rust_tv_watch.off").exists() {
        return;
    }
    let st = load(data);
    if !matches!(st.get("source").and_then(|v| v.as_str()), Some("tv") | Some("both")) || !crate::pyfmt::truthy(st.get("alert")) {
        return;
    }
    let (boot, told) = {
        let mut w = TV_WATCH.lock().unwrap();
        if w.0 == 0.0 {
            w.0 = wall;
        }
        *w
    };
    let last = std::fs::read_to_string(data.join("tv_last.txt")).ok().and_then(|x| x.trim().parse::<f64>().ok()).unwrap_or(0.0);
    let since = last.max(boot);
    if wall - since < TV_SILENT_SEC || wall - told < 6.0 * 3600.0 {
        return;
    }
    // 장이 열려 있나 - 첫 종목 2분봉이 30분 안에 있어야
    let Some(aid) = lock_accounts(data).first().map(|x| x.0) else { return };
    let Some(g) = (match st.get("groups") { Some(Value::Array(a)) => a.first().map(crate::settings::py_str), _ => None }) else { return };
    let Ok(Ok(m2)) = tokio::time::timeout(std::time::Duration::from_secs(20), candles(http, aid, &g, "2m", wall - 7200.0, wall)).await else { return };
    let Some(lb) = m2.last() else { return };
    // MT5 봉 시각은 브로커 시간 - 마지막 봉이 최근 2시간 안으로 받아졌으면 열림 (받는 범위가 최근 2시간)
    if m2.len() < 10 || lb.c.is_none() {
        return;
    }
    TV_WATCH.lock().unwrap().1 = wall;
    let hrs = ((wall - since) / 3600.0).floor();
    let title = "📡 트뷰 알림이 안 와요".to_string();
    let body = format!("장이 열려 있는데 {}시간째 트레이딩뷰 웹훅이 한 건도 안 왔어요{}.\n\
• 트뷰 알림 목록에서 알림이 '멈춤'(자주 울려서 막힘 · 만료)인지\n\
• 알림 설정에 웹훅 URL 이 켜져 있는지 (계정 2단계 인증 필요)\n\
• /매물대 알림원 으로 주소 · 상태 확인\n\
<i>MT5 계산으로 받으려면 /매물대 알림원 mt5 · 트뷰 알림이 원래 뜸한 시간대면 무시해도 돼요</i>",
                       hrs, if last > 0.0 { format!(" (마지막 {})", { let k = crate::lock::kst_iso(last as i64 * 1_000_000); k.get(5..16).unwrap_or(&k).replace('T', " ") }) } else { String::new() });
    let nc = crate::notify::Ctx { data, http, py };
    if !crate::notify::push_photo(&nc, &title, &body, &json!({"type": "market"}), None, None).await {
        let _ = crate::notify::push_json(http, py, &json!({"title": title, "body": body, "type": "market"}), 30).await;
    }
    tv_log(data, &format!("끊김 알림 보냄 - {hrs}시간째 없음"));
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_zones.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_ZN_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(70))).await;
    loop {
        // Python 이 넘겨준 때만 (/rs/health jobs 에 "zones" 가 있을 때와 같은 조건 - 둘이 같이 보내지 않게)
        if crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) && crate::chart::font_ok() {
            let n = now_s();
            check_once(&data, &http, &py, n, n).await;
            ma20_tp_once(&data, &http, &py, n, n).await;
            band_mt5_once(&data, &http, &py, n, n).await;
            tv_watch_once(&data, &http, &py, n).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}

fn z_json(z: &Z, news: bool) -> Value {
    let mut v = serde_json::json!({"side": z.side, "hi": z.hi, "lo": z.lo, "t": z.t, "i": z.i});
    if news {
        v["news"] = serde_json::json!(z.news);
    }
    v
}

fn kst_iso_f(t: f64) -> String {
    let s = t.floor() as i64 + 9 * 3600;
    let us = ((t - t.floor()) * 1e6).round() as i64;
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let base = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60);
    if us > 0 && us < 1_000_000 { format!("{base}.{us:06}+09:00") } else { format!("{base}+09:00") }
}

/// zones.compute 의 결과 모양 (Python dict 와 같게) - /rs/zones/compute (Python 이 Rust 가 기억한 결과를 같이 씀)
pub fn r_json(r: &R, group: &str, days: i64, at: f64) -> Value {
    serde_json::json!({
        "group": group, "days": days,
        "boxes": r.boxes.iter().map(|b| serde_json::json!({"t0": b.t0, "t1": b.t1, "hi": b.hi, "lo": b.lo, "n": b.n, "count": b.count, "poc": b.poc, "ma": b.ma, "range": b.range})).collect::<Vec<_>>(),
        "zones": r.zones.iter().map(|z| serde_json::json!({"lo": z.lo, "hi": z.hi, "mid": z.mid, "vol": z.vol, "ma": z.ma})).collect::<Vec<_>>(),
        "ma": r.ma,
        "am": r.am.iter().map(|z| z_json(z, true)).collect::<Vec<_>>(),
        "bob": r.bob.iter().map(|z| z_json(z, true)).collect::<Vec<_>>(),
        "usrev": r.usrev.iter().map(|z| z_json(z, false)).collect::<Vec<_>>(),
        "levels": r.levels.iter().map(|(n, p)| serde_json::json!([n, p])).collect::<Vec<_>>(),
        "trend": r.trend, "atr": r.atr, "at": kst_iso_f(at),
    })
}

/// 기억해 둔 결과를 구한 시각 (없으면 None)
pub fn cache_at(group: &str, days: i64) -> Option<f64> {
    CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&(group.to_string(), days)).map(|x| x.0))
}

// ── 진입 위치 (진입 알림에 붙임 · zones.entry_note / entry_note_text) ──

fn zp(v: f64, g: &str) -> String {
    if g == "gold" || g == "oil" { crate::live::fc(v, 2, false) } else { crate::live::fc(v, 0, false) }
}

fn kk(d: f64, ktr: Option<f64>) -> String {
    match ktr { Some(k) if k != 0.0 => format!(" (KTR {:.1}배)", d.abs() / k), _ => String::new() }
}

pub(crate) fn entry_note_text(buy: bool, price: f64, r: &R, g: &str, mpu: f64, bal: f64, auto_k: Option<f64>, ktr: Option<f64>) -> Option<String> {
    let atr = r.atr.filter(|a| *a != 0.0)?;
    let zs = entry_zones(r);
    if zs.is_empty() {
        return None;
    }
    let inside: Vec<&(String, f64, f64)> = zs.iter().filter(|z| z.1 <= price && price <= z.2).collect();
    let (name, lo, hi, head);
    if !inside.is_empty() {
        let z = if buy {
            inside.iter().fold(None::<&&(String, f64, f64)>, |a, x| match a { Some(a) if !(x.1 > a.1) => Some(a), _ => Some(x) }).unwrap()
        } else {
            inside.iter().fold(None::<&&(String, f64, f64)>, |a, x| match a { Some(a) if !(x.2 < a.2) => Some(a), _ => Some(x) }).unwrap()
        };
        (name, lo, hi) = (z.0.clone(), z.1, z.2);
        let mut f = (price - lo) / (hi - lo);
        if !buy {
            f = 1.0 - f;
        }
        let where_ = if f <= 1.0 / 3.0 { "끝자락 (좋은 자리)" } else if f <= 2.0 / 3.0 { "중간" } else if buy { "위쪽 (매수엔 불리)" } else { "아래쪽 (매도엔 불리)" };
        head = format!("📏 {name} {}~{} 안 · {where_} · 폭 ATR × {:.1}{}", zp(lo, g), zp(hi, g), (hi - lo) / atr, kk(hi - lo, ktr));
    } else {
        let side: Vec<&(String, f64, f64)> = if buy { zs.iter().filter(|z| z.2 < price).collect() } else { zs.iter().filter(|z| z.1 > price).collect() };
        if side.is_empty() {
            return Some(format!("📏 매물대 밖 · {}로 가까운 매물대 없음 (손절 기준이 없는 자리)", if buy { "아래" } else { "위" }));
        }
        let z = if buy {
            side.iter().fold(None::<&&(String, f64, f64)>, |a, x| match a { Some(a) if !(x.2 > a.2) => Some(a), _ => Some(x) }).unwrap()
        } else {
            side.iter().fold(None::<&&(String, f64, f64)>, |a, x| match a { Some(a) if !(x.1 < a.1) => Some(a), _ => Some(x) }).unwrap()
        };
        (name, lo, hi) = (z.0.clone(), z.1, z.2);
        let gap = (if buy { price - hi } else { lo - price }) / atr;
        head = format!("📏 매물대 밖 · {} {name} {}~{} 까지 ATR × {:.1}{}", if buy { "아래" } else { "위" }, zp(lo, g), zp(hi, g), gap, kk(gap * atr, ktr));
    }
    let stop = if buy { lo - 0.1 * atr } else { hi + 0.1 * atr };
    let k = (price - stop).abs() / atr;
    let mut line = format!("\n매물대 너머 손절 {} = ATR × {:.1}{}", zp(stop, g), k, kk(k * atr, ktr));
    if mpu > 0.0 {
        let loss = (price - stop).abs() * mpu;
        line += &format!(" · -${}", crate::live::fc(loss, 2, false));
        if bal > 0.0 {
            line += &format!(" (잔고 {:.1}%)", loss / bal * 100.0);
        }
    }
    let mut tips: Vec<String> = vec![];
    if k > 1.0 {
        tips.push("손절이 멀어요 - 랏을 줄이거나 끝자락까지 기다리세요".into());
    }
    if let Some(ak) = auto_k.filter(|a| *a != 0.0 && k > *a) {
        tips.push(format!("자동 손절(ATR × {}{})은 {} 털릴 수 있어요", crate::pyfmt::g(ak), kk(ak * atr, ktr),
                          if !inside.is_empty() { "매물대 안쪽에 걸려, 매물대가 깨지기 전에" } else { "매물대에 닿기 전에 걸려, 매물대를 시험하기 전에" }));
    }
    Some(head + &line + &tips.iter().map(|t| format!("\n• {t}")).collect::<String>())
}

/// zones.entry_note - contract_size = 같은 종목 포지션의 계약 크기 (없으면 묶음 point) · bal = 마지막 잔고
pub(crate) async fn entry_note(data: &Path, http: &reqwest::Client, aid: i64, symbol: &str, side: &str, price: f64, volume: f64,
                               contract_size: Option<f64>, bal: f64, now: f64) -> Option<String> {
    let st = load(data);
    if !st.get("entry_note").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
        return None;
    }
    let s = crate::settings::get(data).ok()?;
    let g = crate::syms::group_of(&s, symbol)?;
    if !["nasdaq", "gold", "oil", "btc"].contains(&g.as_str()) {
        return None;
    }
    let r = compute(http, aid, &g, now, days_of(&st), false).await.ok()?;
    let cs = match contract_size.filter(|x| *x != 0.0) { Some(x) => x, None => crate::syms::point_of(&s, &g) };
    let mpu = cs * volume;
    // 자동 손절 ATR 배수 (services/auto_sl.cfg - 켜져 있을 때만)
    let raw = s.get("auto_sl").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(Value::Null);
    let auto_k = if raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(false) {
        Some(match raw.get("atr_k") { None => 1.5, Some(v) => match crate::pyfmt::float(v) { Some(Ok(x)) => x.clamp(0.3, 10.0), _ => 1.5 } })
    } else { None };
    entry_note_text(side.to_uppercase() == "BUY", price, &r, &g, mpu, bal, auto_k, crate::dbl::ktr_now(data, &g, "1h", now))
}

// ── 📍 트레이딩뷰 웹훅 POST /hook/tv (api/hook_router.py tv_webhook · services/zones.py tv_hook · _tv_chart) ──
static TV_RECENT: std::sync::Mutex<Vec<(String, f64)>> = std::sync::Mutex::new(Vec::new());
const TV_DUP_SEC: f64 = 90.0;

/// 웹훅 받은 기록 - data/tv_hook.log (시각 · 결과 · 내용 앞부분). token 은 절대 안 적음. 1MB 넘으면 .prev 로 넘김
pub fn tv_log(data: &Path, msg: &str) {
    use std::io::Write;
    let p = data.join("tv_hook.log");
    if std::fs::metadata(&p).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&p, data.join("tv_hook.prev.log"));
    }
    let line: String = msg.replace(['\r', '\n'], " ").chars().take(300).collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "[{}] {line}", &kst_iso_f(now_s())[..19].replace('T', " "));
    }
}

/// token 확인 - None = 맞음 (그 뒤는 뒤에서)
pub fn tv_secret(data: &Path) -> String {
    load(data).get("tv_secret").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_default()
}

fn pf(v: Option<&Value>) -> Option<f64> {
    match v { Some(x) if crate::pyfmt::truthy(Some(x)) => crate::pyfmt::float(x)?.ok(), _ => Some(0.0) }
}

async fn tv_chart(data: &Path, http: &reqwest::Client, stg: &Value, group: &str, d: &Map<String, Value>, side: &str, now: f64) -> Option<Vec<u8>> {
    let (lo, hi, tvp) = (pf(d.get("lo"))?, pf(d.get("hi"))?, pf(d.get("price"))?);
    if lo == 0.0 && hi == 0.0 {
        return None;
    }
    let (lo, hi) = (if lo != 0.0 { lo } else { hi }, if hi != 0.0 { hi } else { lo });
    let (lo, hi) = (lo.min(hi), lo.max(hi));
    let aid = lock_accounts(data).first()?.0;
    let cs = tokio::time::timeout(std::time::Duration::from_secs(20), candles(http, aid, group, "5m", now - 10.0 * 3600.0, now)).await.ok()?.ok()?;
    let cs: Vec<&Bar> = cs.iter().filter(|b| truthy_f(b.o) && truthy_f(b.c)).collect::<Vec<_>>().into_iter().collect();
    if cs.len() < 10 {
        return None;
    }
    let last_c = cs.last()?.c?;
    let mut off = if tvp != 0.0 { tvp - last_c } else { 0.0 };
    if off.abs() > last_c * 0.01 {
        off = 0.0;
    }
    let moved: Vec<Bar> = cs.iter().map(|b| Bar { t: b.t, h: b.h + off, l: b.l + off, c: b.c.map(|x| x + off), o: b.o.map(|x| x + off), v: b.v }).collect();
    let mut trs: Vec<f64> = moved[moved.len().saturating_sub(96)..].iter().map(|b| b.h - b.l).collect();
    trs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let atr = trs[trs.len() / 2] * 3.0;
    let txt = d.get("text").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_default();
    let mut name = txt.split(" 도착").next().unwrap_or("").to_string();
    if name.contains(' ') {
        name = name.splitn(2, ' ').nth(1).unwrap_or("").to_string();
    }
    let isnum = |w: &str| { let x = w.replace(['.', '~', ','], ""); !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()) };
    while !name.is_empty() {
        let last = name.split(crate::tgset::py_space).filter(|x| !x.is_empty()).last()?.to_string();
        if !isnum(&last) {
            break;
        }
        name = if name.contains(' ') { name.rsplitn(2, ' ').nth(1).unwrap_or("").to_string() } else { String::new() };
    }
    let hit = Lv { key: "tv".into(), lo, hi, kind: "level", info: Info::Level(name.chars().take(30).collect()) };
    let price = if tvp != 0.0 { tvp } else { moved.last()?.c? };
    let (st2, g2, side2) = (stg.clone(), group.to_string(), side.to_string());
    tokio::task::spawn_blocking(move || chart(&st2, &g2, &moved, &hit, &[], &side2, price, atr)).await.ok()?
}

/// 트뷰 원비 · 더블비 · 장기이평 알림 차트 - 그 시간봉 캔들 + 볼린저 20/2(종가) · 4/4(시가) (+ 장기이평) + 닿은 자리 + 지금 가격
async fn tv_band_chart(data: &Path, http: &reqwest::Client, stg: &Value, group: &str, d: &Map<String, Value>, now: f64) -> Option<Vec<u8>> {
    let txt = d.get("text").map(crate::settings::py_str).unwrap_or_default();
    // 알림 글자에서 시간봉 (예: "3시간" · "5분")
    let mut tf: Option<(&str, i64, String)> = None;
    for w in txt.split_whitespace() {
        if let Some(n) = w.strip_suffix("시간").and_then(|x| x.parse::<i64>().ok()) {
            tf = match n { 1 => Some(("1h", 3600, w.to_string())), 2 => Some(("2h", 7200, w.to_string())), 3 => Some(("3h", 10800, w.to_string())),
                           4 => Some(("4h", 14400, w.to_string())), 8 => Some(("8h", 28800, w.to_string())), _ => None };
            break;
        }
        if let Some(n) = w.strip_suffix("분").and_then(|x| x.parse::<i64>().ok()) {
            tf = match n { 2 => Some(("2m", 120, w.to_string())), 5 => Some(("5m", 300, w.to_string())), 10 => Some(("10m", 600, w.to_string())),
                           15 => Some(("15m", 900, w.to_string())), 30 => Some(("30m", 1800, w.to_string())), _ => None };
            break;
        }
    }
    let (tfc, sec, tfname) = tf?;
    let aid = lock_accounts(data).first()?.0;
    let raw = tokio::time::timeout(std::time::Duration::from_secs(20), candles(http, aid, group, tfc, now - 210.0 * sec as f64, now)).await.ok()?.ok()?;
    let spec = band_spec(stg, group, d, raw, sec, &tfname)?;
    tokio::task::spawn_blocking(move || crate::chart::spec_png(&spec)).await.ok()?
}

fn band_spec(stg: &Value, group: &str, d: &Map<String, Value>, raw: Vec<Bar>, sec: i64, tfname: &str) -> Option<Value> {
    const SHOW: usize = 60;
    let ma_len = 120usize;
    let txt = d.get("text").map(crate::settings::py_str).unwrap_or_default();
    let kind = d.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let is_ma = kind.starts_with("lma") || kind == "ma";
    let raw: Vec<Bar> = raw.into_iter().filter(|b| truthy_f(b.o) && truthy_f(b.c)).collect();
    if raw.len() < 30 {
        return None;
    }
    // 브로커 시세 차이 맞추기 (트뷰 가격 - MT5 종가, 1% 넘으면 안 맞춤)
    let tvp = pf(d.get("price")).unwrap_or(0.0);
    let last_c = raw.last()?.c?;
    let mut off = if tvp != 0.0 { tvp - last_c } else { 0.0 };
    if off.abs() > last_c * 0.01 {
        off = 0.0;
    }
    let cs: Vec<Bar> = raw.iter().map(|b| Bar { t: b.t, h: b.h + off, l: b.l + off, c: b.c.map(|x| x + off), o: b.o.map(|x| x + off), v: b.v }).collect();
    let close: Vec<f64> = cs.iter().map(|b| b.c.unwrap_or(0.0)).collect();
    let open: Vec<f64> = cs.iter().map(|b| b.o.unwrap_or(0.0)).collect();
    let bb = |src: &[f64], i: usize, n: usize, k: f64| -> Option<(f64, f64)> {
        if i + 1 < n {
            return None;
        }
        let w = &src[i + 1 - n..=i];
        let m = w.iter().sum::<f64>() / n as f64;
        let sd = (w.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / n as f64).sqrt();
        Some((m + k * sd, m - k * sd))
    };
    let n = cs.len();
    let s0 = n.saturating_sub(SHOW);
    let w = &cs[s0..];
    let nx = w.len() as f64;
    let (mut u20, mut l20, mut u4, mut l4, mut ma) = (vec![], vec![], vec![], vec![], vec![]);
    for (k, i) in (s0..n).enumerate() {
        let x = k as f64;
        if let Some((u, l)) = bb(&close, i, 20, 2.0) { u20.push(json!([x, u])); l20.push(json!([x, l])); }
        if let Some((u, l)) = bb(&open, i, 4, 4.0) { u4.push(json!([x, u])); l4.push(json!([x, l])); }
        if is_ma && i + 1 >= ma_len {
            ma.push(json!([x, close[i + 1 - ma_len..=i].iter().sum::<f64>() / ma_len as f64]));
        }
    }
    let up = txt.contains('▲') || txt.contains("지지");
    let col = if up { "#26A69A" } else { "#F23645" };
    let lv = pf(d.get("lo")).filter(|x| *x != 0.0).unwrap_or(if up { w.last()?.l } else { w.last()?.h });
    let price = if tvp != 0.0 { tvp } else { w.last()?.c? };
    let yv = |a: &[Value]| a.iter().filter_map(|p| p[1].as_f64()).collect::<Vec<f64>>();
    let mut ys: Vec<f64> = w.iter().flat_map(|b| [b.h, b.l]).collect();
    ys.push(lv);
    ys.extend(yv(&u4));
    ys.extend(yv(&l4));
    ys.extend(yv(&u20));
    ys.extend(yv(&l20));
    let mut y0 = ys.iter().cloned().fold(f64::INFINITY, f64::min);
    let mut y1 = ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    // 4/4 밴드가 너무 벌어진 봉 때문에 납작해지지 않게 캔들 범위의 1.6배까지만
    let (cl, ch) = (w.iter().map(|b| b.l).fold(f64::INFINITY, f64::min).min(lv), w.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max).max(lv));
    let span = (ch - cl).max(1e-9);
    y0 = y0.max(cl - span * 0.3);
    y1 = y1.min(ch + span * 0.3);
    let pad = (y1 - y0) * 0.06;
    let (y0, y1) = (y0 - pad, y1 + pad);
    let mut items = vec![
        json!({"type": "poly", "pts": u20, "color": "#FFFFFF", "width": 1.2, "alpha": 0.75}),
        json!({"type": "poly", "pts": l20, "color": "#FFFFFF", "width": 1.2, "alpha": 0.75}),
        json!({"type": "poly", "pts": u4, "color": "#F23645", "width": 1.2, "alpha": 0.9}),
        json!({"type": "poly", "pts": l4, "color": "#F23645", "width": 1.2, "alpha": 0.9}),
    ];
    if is_ma {
        items.push(json!({"type": "poly", "pts": ma, "color": "#FF9800", "width": 2.2}));
    }
    items.push(json!({"type": "hline", "y": lv, "color": col, "width": 1.6, "dash": "--"}));
    let bars_at = items.len();
    let lx = nx - 1.0;
    items.push(json!({"type": "marker", "x": lx, "y": if up { w.last()?.l } else { w.last()?.h }, "shape": if up { "^" } else { "v" }, "r": 9, "color": col}));
    items.push(json!({"type": "hline", "y": price, "color": "#FFFFFF", "width": 0.9, "dash": ":", "alpha": 0.8}));
    let what = if is_ma { "장기이평" } else if kind.starts_with("wonbi") { "원비" } else { "더블비" };
    items.push(json!({"type": "text", "x": 0.3, "y": lv, "s": format!(" {} {} {}", what, if up { "▲" } else { "▼" }, pz(lv, group)), "color": col, "size": 16, "bold": true,
                      "va": if up { "top" } else { "bottom" }}));
    items.push(json!({"type": "text", "x": nx + 1.6, "y": price, "s": format!("지금 {} ", pz(price, group)), "color": "#FFFFFF", "size": 15, "bold": true, "ha": "right", "va": "bottom"}));
    items.push(json!({"type": "atext", "x": 0.01, "y": 0.04, "s": if is_ma { "흰색 20/2 · 빨강 4/4 · 주황 120이평" } else { "흰색 20/2 (종가) · 빨강 4/4 (시가)" }, "color": "#9AA0AA", "size": 12}));
    let bars: Vec<Value> = w.iter().map(|x| json!({"t": x.t, "o": x.o, "h": x.h, "l": x.l, "c": x.c})).collect();
    let spec = json!({"xlim": [-1, nx + 2.0], "ylim": [y0, y1], "bars": bars, "bar_min": span * 0.002, "wick": 1.1, "bars_at": bars_at, "items": items,
                      "xticks": {"step": 1.max(w.len() / 6), "fmt": if sec >= 3600 { "%m/%d %H:%M" } else { "%H:%M" }, "size": 13}, "ytick_size": 14,
                      "title": {"text": format!("{} {} {} · {tfname}봉", label(stg, group), what, if up { "▲" } else { "▼" }), "size": 20}});
    Some(spec)
}

#[cfg(test)]
mod band_chart_tests {
    use super::*;
    #[test]
    fn render() {
        let mut bars = vec![];
        let mut p = 3600.0f64;
        for i in 0..200i64 {
            let o = p;
            p += ((i as f64) * 0.7).sin() * 6.0 - 0.3;
            let c = p;
            bars.push(Bar { t: 1_798_000_000 + i * 10800, h: o.max(c) + 3.0, l: o.min(c) - 3.0, o: Some(o), c: Some(c), v: 1 });
        }
        let last = bars.last().unwrap().l;
        let d: Map<String, Value> = serde_json::from_value(json!({"kind": "wonbi_touch", "lo": last, "hi": last, "price": bars.last().unwrap().c,
            "text": "XAUUSD 3시간 원비 ▲ 4/4 하단 닿음"})).unwrap();
        let spec = band_spec(&json!({}), "gold", &d, bars, 10800, "3시간").expect("spec");
        let png = crate::chart::spec_png(&spec).expect("png");
        std::fs::write("/tmp/band_test.png", png).unwrap();
    }
}

/// 뒤에서 - 텔레그램(📍 매물대방) · 익절 자리 알림
pub async fn tv_hook(data: &Path, http: &reqwest::Client, py: &str, raw: &str, now: f64) {
    let _ = std::fs::write(data.join("tv_last.txt"), format!("{}", now_s() as i64));   // 📡 트뷰 웹훅 끊김 감지용
    let st = load(data);
    let src = st.get("source").map(crate::settings::py_str).unwrap_or_else(|| "server".into());
    if src != "tv" && src != "both" {
        tv_log(data, &format!("안 보냄 - /매물대 알림원이 서버 계산 (트뷰 · 둘다로 바꿔야 함) | {}", raw.chars().take(120).collect::<String>()));
        return;
    }
    let d: Map<String, Value> = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(m)) => m,
        _ => {
            let mut m = Map::new();
            m.insert("text".into(), json!(raw.trim_matches(crate::tgset::py_space).chars().take(500).collect::<String>()));
            m
        }
    };
    let txt = d.get("text").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_default().trim_matches(crate::tgset::py_space).to_string();
    if txt.is_empty() {
        tv_log(data, "안 보냄 - 알림 내용이 비어 있음");
        return;
    }
    let wall = now_s();
    {
        let mut r = TV_RECENT.lock().unwrap();
        r.retain(|(_, t)| wall - t <= TV_DUP_SEC);
        if r.iter().any(|(k, _)| k == &txt) {
            tv_log(data, &format!("안 보냄 - 90초 안에 같은 내용 (중복) | {}", txt.chars().take(120).collect::<String>()));
            return;
        }
        r.push((txt.clone(), wall));
    }
    let Ok(stg) = crate::settings::get(data) else { return };
    let sym = d.get("sym").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str);
    let group = sym.as_deref().and_then(|s| crate::syms::group_of(&stg, s));
    let side = match d.get("side").and_then(|v| v.as_str()) { Some(s @ ("지지" | "저항")) => s, _ => "" };
    let title = format!("📍 [트뷰] {} ", match &group { Some(g) => label(&stg, g), None => sym.clone().unwrap_or_default() })
        + &if side.is_empty() { "알림".to_string() } else { format!("{side} 도착") };
    let nc = crate::notify::Ctx { data, http, py };
    // 원비 · 더블비 · 장기이평 (TOS 박스 kind wonbi* · dbb* · lma* · ma) 는 매물대 도착과 따로 - /중요도 '매물대 · 120이평 도착' 을 꺼 둬도 옴 (📍 매물대방)
    let kind = d.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let band = kind.starts_with("wonbi") || kind.starts_with("dbb") || kind.starts_with("lma") || kind == "ma";
    // 휴장 · 주말에 트뷰가 고가 = 저가인 빈 봉을 만들면 밴드 폭이 0 이 되어 ▲ · ▼ 가 한꺼번에 울림 → MT5 장이 닫혀 있으면 안 보냄
    if let Some(g) = &group {
        if !market_open(data, http, g).await {
            tv_log(data, &format!("안 보냄 - MT5 에서 장이 닫혀 있음 (휴장 · 주말 빈 봉) | {}", txt.chars().take(120).collect::<String>()));
            return;
        }
    }
    // 장기이평 = 📈 흐름방 (5분 120이평 터치와 같은 방 · /매물대 알림원 트뷰면 MT5 쪽은 꺼짐)
    let typ = if kind.starts_with("lma") || kind == "ma" { "ma_touch" } else if band { "tv_band" } else { "tv_zone" };
    let title = if band {
        format!("📈 [트뷰] {} {}", match &group { Some(g) => label(&stg, g), None => sym.clone().unwrap_or_default() }, if kind.starts_with("wonbi") { "원비" } else if kind.starts_with("lma") || kind == "ma" { "장기이평" } else { "더블비" })
    } else {
        title
    };
    let mut png = None;
    if crate::notify::level_of(&stg, Some(typ)).as_deref() == Some("off") {
        tv_log(data, &format!("안 보냄 - /중요도 '매물대 · 120이평 도착' 이 꺼짐 | {}", txt.chars().take(120).collect::<String>()));
    } else if crate::pyfmt::truthy(st.get("alert")) {
        if st.get("chart").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
            if let Some(g) = &group {
                if band {
                    png = tokio::time::timeout(std::time::Duration::from_secs(30), tv_band_chart(data, http, &stg, g, &d, now)).await.ok().flatten();
                } else if !side.is_empty() {
                    png = tokio::time::timeout(std::time::Duration::from_secs(30), tv_chart(data, http, &stg, g, &d, side, now)).await.ok().flatten();
                }
            }
        }
        // 원비 · 더블비 · 장기이평: ⚠️ 피해야 할 구간 점검 (▲ = 매수 · ▼ = 매도 자리)
        let mut txt = txt.clone();
        let mut quiet = false;
        if band {
            if let (Some(g), Some((btf, bk))) = (&group, tv_band_key(kind, &txt)) {
                if let Some(first) = band_dup(g, &btf, &bk, "트뷰") {
                    tv_log(data, &format!("안 보냄 - {first} 에서 먼저 보냄 (둘 다 잡음) | {}", txt.chars().take(120).collect::<String>()));
                    return;
                }
                if crate::sig::is_bad(data, g, &btf, &bk) {
                    match crate::sig::bad_mode(data).as_str() {
                        "skip" => {
                            tv_log(data, &format!("안 보냄 - ⚠️ 성적 나쁜 신호 (안 보냄으로 해 둠) | {}", txt.chars().take(120).collect::<String>()));
                            return;
                        }
                        "quiet" => quiet = true,
                        _ => {}
                    }
                }
                if let Some(line) = crate::sig::brief(data, g, &btf, &bk) {
                    txt = format!("{txt}\n{line}");
                }
                if let Some(line) = crate::sig::conf_line(data, g, &btf, &bk, now_s()) {
                    txt = format!("{txt}\n{line}");
                }
            }
            if let (Some(g), Some(buy)) = (&group, if txt.contains('▲') { Some(true) } else if txt.contains('▼') { Some(false) } else { None }) {
                if let Some(aid) = lock_accounts(data).first().map(|x| x.0) {
                    let price = pf(d.get("price")).unwrap_or(0.0);
                    if price > 0.0 {
                        if let Some(note) = crate::matouch::avoid_note(http, aid, g, buy, price, now_s()).await {
                            txt = format!("{txt}\n{note}");
                        }
                    }
                }
            }
        }
        let ok = crate::notify::push_photo(&nc, &title, &txt, &json!({"type": typ, "quiet": quiet}), None, png.as_deref()).await;
        if !ok {
            let _ = crate::notify::push_json(&http, &py, &json!({"title": title, "body": txt, "type": typ}), 30).await;
        }
        tv_log(data, &format!("{} | {}", if ok { "텔레그램 보냄" } else { "텔레그램 보내기 실패 (Python 쪽으로 넘김)" }, txt.chars().take(160).collect::<String>()));
    } else {
        tv_log(data, &format!("안 보냄 - /매물대 알림이 꺼져 있음 | {}", txt.chars().take(120).collect::<String>()));
    }
    if let (Some(g), false) = (&group, side.is_empty()) {
        if st.get("tp_alert").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
            let pos = tokio::time::timeout(std::time::Duration::from_secs(20), profit_positions(data, http, &stg, g, side)).await.unwrap_or_default();
            if !pos.is_empty() {
                let (lo, hi) = match (pf(d.get("lo")), pf(d.get("hi"))) { (Some(a), Some(b)) => (a, b), _ => (0.0, 0.0) };
                let edge = if lo != 0.0 || hi != 0.0 { pz(if side == "저항" { lo } else { hi }, g) } else { "그 자리".into() };
                let t2 = format!("💰 [트뷰] {} 익절 자리 도착 ({side})", label(&stg, g));
                let body = format!("{txt}\n{}\n여기서 일부(절반) 익절하거나, 나머지는 SL 을 이익 구간({edge} {} 근처)으로 옮겨 이익을 잠그세요. 뚫고 가면 남은 절반이 따라갑니다.",
                                   pos.join("\n"), if side == "저항" { "아래" } else { "위" });
                // 익절 자리 알림에도 차트 (도착 알림 차트를 그대로, 없으면 여기서 그림)
                if png.is_none() && typ == "tv_zone" && st.get("chart").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
                    png = tokio::time::timeout(std::time::Duration::from_secs(30), tv_chart(data, http, &stg, g, &d, side, now)).await.ok().flatten();
                }
                if !crate::notify::push_photo(&nc, &t2, &body, &json!({"type": "tv_zone_tp"}), None, png.as_deref()).await {
                    let _ = crate::notify::push_json(&http, &py, &json!({"title": t2, "body": body, "type": "tv_zone_tp"}), 30).await;
                }
            }
        }
    }
}
