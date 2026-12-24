//! 손절 원인 자동 분석 (services/loss_cause.py 와 같게) - 손실 묶음마다 5분봉으로 ①~④ 확인
//!   쓰는 곳: 텔레그램 /베스트 의 잘못한 묶음 🔍 줄 (src/jn.rs best_cmd)
use std::collections::HashMap;
use std::path::Path;

const SEC: i64 = 300;

#[derive(Clone, Copy)]
pub struct K {
    pub t: i64,
    pub o: f64,
    pub h: f64,
    pub l: f64,
    pub c: f64,
}

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

fn hm(t: i64) -> String {
    let r = (t + 9 * 3600).rem_euclid(86400);
    format!("{:02}:{:02}", r / 3600, r % 3600 / 60)
}

/// edge_table._atr (n = 14) - 봉이 모자라면 Python zip 처럼 있는 만큼
fn atr(cs: &[K]) -> Option<f64> {
    let n = 14;
    let a = &cs[cs.len().saturating_sub(n + 1)..];
    let b = &cs[cs.len().saturating_sub(n)..];
    let trs: Vec<f64> = a.iter().zip(b.iter()).map(|(p, x)| x.h.max(p.c) - x.l.min(p.c)).collect();
    if trs.is_empty() { None } else { Some(fsum(trs.iter().copied()) / trs.len() as f64) }
}

fn ny_off(ts: i64) -> i64 {
    if crate::views::us_dst_pub(ts) { -4 * 3600 } else { -5 * 3600 }
}

fn ny_to_utc(day: i64, h: i64, m: i64) -> i64 {
    let local = day * 86400 + h * 3600 + m * 60;
    if crate::views::us_dst_pub(local + 4 * 3600) { local + 4 * 3600 } else { local + 5 * 3600 }
}

fn levels(pre: &[K], t0: f64) -> Vec<(&'static str, f64, f64)> {
    let mut out = vec![];
    let ti = t0.floor() as i64;
    let wall = ti + ny_off(ti);
    let day0 = wall.div_euclid(86400);
    for back in 0..5 {
        let d = day0 - back;
        let (s, e) = (ny_to_utc(d, 9, 30), ny_to_utc(d, 16, 0));
        if e as f64 > t0 {
            continue;
        }
        let w: Vec<&K> = pre.iter().filter(|c| s <= c.t && c.t < e).collect();
        if w.len() >= 20 {
            out.push(("미장", w.iter().map(|c| c.h).fold(f64::NEG_INFINITY, f64::max), w.iter().map(|c| c.l).fold(f64::INFINITY, f64::min)));
            break;
        }
    }
    let td = (wall + 6 * 3600).div_euclid(86400);
    let pd = td - 1;
    let (s, e) = (ny_to_utc(pd - 1, 18, 0), ny_to_utc(pd, 18, 0));
    let w: Vec<&K> = pre.iter().filter(|c| s <= c.t && c.t < e).collect();
    if w.len() >= 50 {
        out.push(("전일", w.iter().map(|c| c.h).fold(f64::NEG_INFINITY, f64::max), w.iter().map(|c| c.l).fold(f64::INFINITY, f64::min)));
    }
    out
}

fn kx(data: &Path, d: f64, group: &str, at: i64) -> String {
    match crate::dbl::ktr_now(data, group, "5m", at as f64) {
        Some(k) if k != 0.0 => format!(" · KTR {:.1}배", d.abs() / k),
        _ => String::new(),
    }
}

fn mn(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

fn mx(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

/// loss_cause.detect → 원인 글들
pub fn detect(data: &Path, cs: &[K], side: i64, t0: f64, t1: f64, group: &str) -> Vec<(&'static str, String)> {
    let pre: Vec<K> = cs.iter().filter(|c| ((c.t + SEC) as f64) <= t0).copied().collect();
    if pre.len() < 125 {
        return vec![];
    }
    let mut out = vec![];
    let atr0 = atr(&pre).unwrap_or(0.0);
    if atr0 <= 0.0 {
        return vec![];
    }
    let closes: Vec<f64> = pre.iter().map(|c| c.c).collect();
    let opens: Vec<f64> = pre.iter().map(|c| c.o).collect();
    let ma20 = crate::et::ma_series(&closes, 20, "SMA");
    let ma120 = crate::et::ma_series(&closes, 120, "SMA");
    let n = pre.len();
    let sd = |s: i64| if s < 0 { "매도" } else { "매수" };
    // ① 기본더블비
    for j in (n - 3..n).rev() {
        let (Some(m0), Some(m3)) = (ma20[j], ma20[j - 3]) else { continue };
        let (Some(a), Some(b)) = (crate::et::bb(&closes[..=j], 20, 2.0), crate::et::bb(&opens[..=j], 4, 4.0)) else { continue };
        let x = pre[j];
        let up = m0 > m3;
        let sig = if up && x.l <= mn(a.2, b.2) { 1 } else if !up && x.h >= mx(a.1, b.1) { -1 } else { 0 };
        if sig != 0 && sig == -side {
            out.push(("bb", format!("{} 기본더블비 {} 자리에서 {}", hm(x.t), if sig > 0 { "매수" } else { "매도" }, sd(side))));
            break;
        }
    }
    // ② 120이평
    if let (Some(a), Some(m)) = (ma20[n - 1], ma120[n - 1]) {
        let trend = if a > m { 1 } else { -1 };
        let touch = pre[n - 3..].iter().any(|c| c.l <= m + 0.3 * atr0 && c.h >= m - 0.3 * atr0);
        if touch && trend == -side {
            out.push(("ma", format!("{} 120이평({:.2}) {} 자리에서 {}", if trend > 0 { "정배열" } else { "역배열" }, m, if trend > 0 { "지지" } else { "저항" }, sd(side))));
        }
    }
    // ③ 돌파봉
    for (i, x) in cs.iter().enumerate() {
        if (x.t as f64) < t0 - 1800.0 || ((x.t + SEC) as f64) > t1 || i < 20 {
            continue;
        }
        let a2 = match atr(&cs[..i]) { Some(v) if v != 0.0 => v, _ => atr0 };
        let body = (x.c - x.o).abs();
        let hh = cs[i - 20..i].iter().map(|c| c.h).fold(f64::NEG_INFINITY, f64::max);
        let ll = cs[i - 20..i].iter().map(|c| c.l).fold(f64::INFINITY, f64::min);
        let d = if x.c > x.o && x.c > hh { 1 } else if x.c < x.o && x.c < ll { -1 } else { 0 };
        if d != 0 && d == -side && body >= 1.2 * a2 {
            out.push(("brk", format!("{} {} 돌파봉 (몸통 ATR × {:.1}{}) 반대로 들고 있음", hm(x.t), if d > 0 { "상승" } else { "하락" }, body / a2, kx(data, body, group, x.t))));
            break;
        }
    }
    // ④ 미장 · 전일 고저 깬 뒤 역매매
    let last: Vec<&K> = pre.iter().filter(|c| c.t as f64 >= t0 - 3600.0).collect();
    for (name, hi, lo) in levels(&pre, t0) {
        if side > 0 && last.iter().any(|c| c.c < lo) {
            out.push(("lvl", format!("{name} 저가 {lo:.2} 깨고 마감한 뒤 매수 (역매매)")));
            break;
        }
        if side < 0 && last.iter().any(|c| c.c > hi) {
            out.push(("lvl", format!("{name} 고가 {hi:.2} 뚫고 마감한 뒤 매도 (역매매)")));
            break;
        }
    }
    out
}

pub type Cache = HashMap<(i64, String, i64, i64), Vec<K>>;

/// loss_cause.for_session - Err = 봉을 못 받음 (Python 은 저장된 1분봉으로 다시 해 봄 → 이 명령은 Python 에게)
pub async fn for_session(data: &Path, http: &reqwest::Client, cache: &mut Cache, aid: i64, group: &str, side: &str, t0: f64, t1: f64, now: f64) -> Result<Vec<(&'static str, String)>, ()> {
    let sd = match side { "매수" => 1, "매도" => -1, _ => return Ok(vec![]) };
    let d0 = (t0 / 86400.0).floor() * 86400.0;
    let end = (d0 + 86400.0).max(t1 + SEC as f64).min(now);
    let f = d0 - 3.0 * 86400.0;
    let key = (aid, group.to_string(), (f / 1800.0).floor() as i64, (end / 1800.0).floor() as i64);
    if !cache.contains_key(&key) {
        let bs = crate::zn::candles(http, aid, group, "5m", f, end).await.map_err(|_| ())?;
        let mut v = vec![];
        for b in bs {
            if let Some(o) = b.o {
                v.push(K { t: b.t, o, h: b.h, l: b.l, c: b.c.ok_or(())? });
            }
        }
        cache.insert(key.clone(), v);
    }
    Ok(detect(data, &cache[&key], sd, t0, t1, group))
}
