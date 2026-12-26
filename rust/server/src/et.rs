//! 📊 더캔이지추격깨 우위표 (services/edge_table.py 와 같은 판정) - 시간봉(1시간 · 2시간)이 마감될 때마다 7칸 표를 텔레그램으로
//!   계산은 edge_table.build / evaluate 그대로 · 매물대는 src/zn.rs compute · 보내기는 retrace._tg 모양 (notify::simple_html)
//!   /우위표 명령 · 검증 · 진입 경고(edge_check)는 그대로 Python · data/rust_edge.off 가 있으면 안 함

use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const HIST: usize = 8;
const LOOP_SEC: u64 = 60;
const FRESH_SEC: f64 = 15.0 * 60.0;
const NEAR_ATR: f64 = 0.5;
const SQ_K: f64 = 0.5;
const SQ_N: usize = 20;
const ICON: [&str; 3] = ["🔴", "⚪", "🟢"];

static SENT: Mutex<Option<HashMap<(String, String), i64>>> = Mutex::new(None);

pub fn reset() {
    *SENT.lock().unwrap() = None;
}

#[derive(Clone, Copy, Debug)]
pub struct C {
    pub t: i64,
    pub o: f64,
    pub h: f64,
    pub l: f64,
    pub c: f64,
}

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

fn sgn(x: f64) -> i64 {
    if x > 0.0 { 1 } else if x < 0.0 { -1 } else { 0 }
}

fn sgni(x: i64) -> i64 {
    x.signum()
}

fn icon(v: i64) -> &'static str {
    ICON[(sgni(v) + 1) as usize]
}

// ══ 설정 (edge_table.cfg) ══
#[derive(Clone, Debug)]
pub struct Cfg {
    pub enabled: bool,
    pub groups: Vec<String>,
    pub tf: String,
    pub ma_type: String,
    pub ma_fast: i64,
    pub ma_slow: i64,
    pub di_len: i64,
    pub di_trend: f64,
    pub di_band: f64,
    pub di_ob: f64,
    pub di_mode: String,
    pub strong: i64,
    pub only_strong: bool,
}

pub fn cfg(st: &Value) -> Cfg {
    let raw = match st.get("edge_table") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.clone(), _ => Value::Object(Default::default()) };
    let raw = if raw.is_object() { raw } else { Value::Object(Default::default()) };
    let gs = |k: &str| raw.get(k).and_then(|v| v.as_str()).map(String::from);
    let mut c = Cfg {
        enabled: raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(false),
        groups: vec!["nasdaq".into(), "gold".into()],
        tf: match gs("tf").as_deref() { Some(t @ ("1h" | "2h")) => t.to_string(), _ => "1h".into() },
        ma_type: match gs("ma_type").as_deref() { Some(t @ ("SMA" | "EMA")) => t.to_string(), _ => "SMA".into() },
        ma_fast: 20,
        ma_slow: 120,
        di_len: 14,
        di_trend: 0.5,
        di_band: 0.1,
        di_ob: 1.0,
        di_mode: match gs("di_mode").as_deref() { Some(t @ ("rev" | "trend")) => t.to_string(), _ => "rev".into() },
        strong: 5,
        only_strong: raw.get("only_strong").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(false),
    };
    if let Some(Value::Array(a)) = raw.get("groups") {
        if !a.is_empty() {
            c.groups = a.iter().map(crate::settings::py_str).take(6).collect();
        }
    }
    let ci = |k: &str, d: i64, lo: i64, hi: i64| -> i64 {
        match raw.get(k) {
            None => d.clamp(lo, hi),
            Some(v) => match crate::pyfmt::int(v) { Some(Ok(x)) => x.clamp(lo, hi), _ => d },
        }
    };
    let cf = |k: &str, d: f64, lo: f64, hi: f64| -> f64 {
        match raw.get(k) {
            None => hi.min(lo.max(d)),
            Some(v) => match crate::pyfmt::float(v) { Some(Ok(x)) if !x.is_nan() => hi.min(lo.max(x)), _ => d },
        }
    };
    c.ma_fast = ci("ma_fast", 20, 3, 200);
    c.ma_slow = ci("ma_slow", 120, 10, 400);
    c.di_len = ci("di_len", 14, 2, 100);
    c.di_trend = cf("di_trend", 0.5, 0.05, 10.0);
    c.di_band = cf("di_band", 0.1, 0.0, 5.0);
    c.di_ob = cf("di_ob", 1.0, 0.1, 20.0);
    c.strong = ci("strong", 5, 1, 8);
    if c.ma_fast >= c.ma_slow {
        c.ma_fast = 20;
        c.ma_slow = 120;
    }
    if c.di_trend >= c.di_ob {
        c.di_trend = 0.5;
        c.di_ob = 1.0;
    }
    c.di_band = c.di_band.min(c.di_trend).min(c.di_ob - c.di_trend);
    c
}

// ══ statistics.pstdev - 정확한 분수 계산 뒤 올바르게 반올림한 제곱근 (Python 과 비트까지 같게) ══
mod big {
    use std::cmp::Ordering;
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct B(pub Vec<u64>); // 아래 자리부터

    impl B {
        pub fn zero() -> B {
            B(vec![])
        }
        pub fn from_u128(x: u128) -> B {
            let mut b = B(vec![x as u64, (x >> 64) as u64]);
            b.trim();
            b
        }
        fn trim(&mut self) {
            while self.0.last() == Some(&0) {
                self.0.pop();
            }
        }
        pub fn is_zero(&self) -> bool {
            self.0.is_empty()
        }
        pub fn bits(&self) -> i64 {
            match self.0.last() {
                None => 0,
                Some(t) => (self.0.len() as i64 - 1) * 64 + (64 - t.leading_zeros() as i64),
            }
        }
        pub fn cmp(&self, o: &B) -> Ordering {
            if self.0.len() != o.0.len() {
                return self.0.len().cmp(&o.0.len());
            }
            for i in (0..self.0.len()).rev() {
                if self.0[i] != o.0[i] {
                    return self.0[i].cmp(&o.0[i]);
                }
            }
            Ordering::Equal
        }
        pub fn add(&self, o: &B) -> B {
            let n = self.0.len().max(o.0.len());
            let mut r = Vec::with_capacity(n + 1);
            let mut carry = 0u128;
            for i in 0..n {
                let s = *self.0.get(i).unwrap_or(&0) as u128 + *o.0.get(i).unwrap_or(&0) as u128 + carry;
                r.push(s as u64);
                carry = s >> 64;
            }
            if carry > 0 {
                r.push(carry as u64);
            }
            let mut b = B(r);
            b.trim();
            b
        }
        /// self - o (self ≥ o)
        pub fn sub(&self, o: &B) -> B {
            let mut r = Vec::with_capacity(self.0.len());
            let mut borrow = 0i128;
            for i in 0..self.0.len() {
                let mut d = self.0[i] as i128 - *o.0.get(i).unwrap_or(&0) as i128 - borrow;
                if d < 0 {
                    d += 1i128 << 64;
                    borrow = 1;
                } else {
                    borrow = 0;
                }
                r.push(d as u64);
            }
            let mut b = B(r);
            b.trim();
            b
        }
        pub fn absdiff(&self, o: &B) -> B {
            if self.cmp(o) == Ordering::Less { o.sub(self) } else { self.sub(o) }
        }
        pub fn mul(&self, o: &B) -> B {
            if self.is_zero() || o.is_zero() {
                return B::zero();
            }
            let mut r = vec![0u64; self.0.len() + o.0.len()];
            for (i, &a) in self.0.iter().enumerate() {
                let mut carry = 0u128;
                for (j, &b) in o.0.iter().enumerate() {
                    let t = a as u128 * b as u128 + r[i + j] as u128 + carry;
                    r[i + j] = t as u64;
                    carry = t >> 64;
                }
                let mut k = i + o.0.len();
                while carry > 0 {
                    let t = r[k] as u128 + carry;
                    r[k] = t as u64;
                    carry = t >> 64;
                    k += 1;
                }
            }
            let mut b = B(r);
            b.trim();
            b
        }
        pub fn mul_small(&self, m: u64) -> B {
            self.mul(&B::from_u128(m as u128))
        }
        pub fn shl(&self, n: u64) -> B {
            if self.is_zero() {
                return B::zero();
            }
            let (w, s) = ((n / 64) as usize, (n % 64) as u32);
            let mut r = vec![0u64; w];
            let mut carry = 0u64;
            for &x in &self.0 {
                if s == 0 {
                    r.push(x);
                } else {
                    r.push((x << s) | carry);
                    carry = x >> (64 - s);
                }
            }
            if carry > 0 {
                r.push(carry);
            }
            let mut b = B(r);
            b.trim();
            b
        }
        /// (self >> n, 버린 비트가 있었나)
        pub fn shr(&self, n: u64) -> (B, bool) {
            let (w, s) = ((n / 64) as usize, (n % 64) as u32);
            if w >= self.0.len() {
                return (B::zero(), !self.is_zero());
            }
            let mut lost = self.0[..w].iter().any(|x| *x != 0);
            if s > 0 && self.0[w] & ((1u64 << s) - 1) != 0 {
                lost = true;
            }
            let mut r = Vec::with_capacity(self.0.len() - w);
            for i in w..self.0.len() {
                let lo = self.0[i] >> s;
                let hi = if s > 0 && i + 1 < self.0.len() { self.0[i + 1] << (64 - s) } else { 0 };
                r.push(lo | hi);
            }
            let mut b = B(r);
            b.trim();
            (b, lost)
        }
        /// (몫, 나머지)
        pub fn divmod_small(&self, d: u64) -> (B, u64) {
            let mut q = vec![0u64; self.0.len()];
            let mut rem = 0u128;
            for i in (0..self.0.len()).rev() {
                let cur = (rem << 64) | self.0[i] as u128;
                q[i] = (cur / d as u128) as u64;
                rem = cur % d as u128;
            }
            let mut b = B(q);
            b.trim();
            (b, rem as u64)
        }
        /// (바닥 제곱근, 나머지가 0 이 아닌가)
        pub fn isqrt(&self) -> (B, bool) {
            if self.is_zero() {
                return (B::zero(), false);
            }
            let mut n = self.clone();
            let mut res = B::zero();
            let top = ((self.bits() - 1) / 2 * 2) as u64;
            let mut bit = B::from_u128(1).shl(top);
            while !bit.is_zero() {
                let rb = res.add(&bit);
                if n.cmp(&rb) != Ordering::Less {
                    n = n.sub(&rb);
                    res = res.shr(1).0.add(&bit);
                } else {
                    res = res.shr(1).0;
                }
                bit = bit.shr(2).0;
            }
            (res, !n.is_zero())
        }
        pub fn to_u128(&self) -> u128 {
            let a = *self.0.first().unwrap_or(&0) as u128;
            let b = *self.0.get(1).unwrap_or(&0) as u128;
            a | (b << 64)
        }
    }
}

/// 실수 → (정수 m, 지수 e) : x = m · 2^e (양수 · 0 만)
fn decompose(x: f64) -> Option<(u64, i64)> {
    if !x.is_finite() || x < 0.0 {
        return None;
    }
    if x == 0.0 {
        return Some((0, 0));
    }
    let b = x.to_bits();
    let ex = ((b >> 52) & 0x7ff) as i64;
    let fr = b & ((1u64 << 52) - 1);
    Some(if ex == 0 { (fr, -1074) } else { (fr | (1u64 << 52), ex - 1075) })
}

pub fn pstdev(w: &[f64]) -> f64 {
    use big::B;
    let n = w.len() as u64;
    let parts: Option<Vec<(u64, i64)>> = w.iter().map(|x| decompose(*x)).collect();
    let Some(parts) = parts else { return approx_sd(w) };
    let Some(e0) = parts.iter().filter(|p| p.0 != 0).map(|p| p.1).min() else { return 0.0 };
    let xs: Vec<B> = parts.iter().map(|&(m, e)| if m == 0 { B::zero() } else { B::from_u128(m as u128).shl((e - e0) as u64) }).collect();
    let mut s = B::zero();
    for x in &xs {
        s = s.add(x);
    }
    let mut r = B::zero();
    for x in &xs {
        let d = x.mul_small(n).absdiff(&s);
        r = r.add(&d.mul(&d));
    }
    if r.is_zero() {
        return 0.0;
    }
    let m3 = n * n * n;
    let mbits = 64 - m3.leading_zeros() as i64;
    let k = (124 - r.bits() + mbits).div_euclid(2);
    let (num, lost) = if k >= 0 { (r.shl((2 * k) as u64), false) } else { r.shr((-2 * k) as u64) };
    let (t, rem1) = num.divmod_small(m3);
    let (a, rem2) = t.isqrt();
    let sticky = lost || rem1 != 0 || rem2;
    let a = a.to_u128() | sticky as u128;
    (a as f64) * 2f64.powi((e0 - k) as i32)
}

/// statistics.mean (양수 · 0 만 정확히 - 아니면 보통 평균)
pub fn mean_exact(w: &[f64]) -> f64 {
    use big::B;
    let n = w.len() as u64;
    if n == 0 {
        return 0.0;
    }
    let parts: Option<Vec<(u64, i64)>> = w.iter().map(|x| decompose(*x)).collect();
    let Some(parts) = parts else { return fsum(w.iter().copied()) / n as f64 };
    let Some(e0) = parts.iter().filter(|p| p.0 != 0).map(|p| p.1).min() else { return 0.0 };
    let mut s = B::zero();
    for &(m, e) in &parts {
        if m != 0 {
            s = s.add(&B::from_u128(m as u128).shl((e - e0) as u64));
        }
    }
    let nbits = 64 - n.leading_zeros() as i64;
    let k = 124 - s.bits() + nbits;
    let (num, lost) = if k >= 0 { (s.shl(k as u64), false) } else { s.shr((-k) as u64) };
    let (q, rem) = num.divmod_small(n);
    let a = q.to_u128() | (lost || rem != 0) as u128;
    (a as f64) * 2f64.powi((e0 - k) as i32)
}

fn approx_sd(w: &[f64]) -> f64 {
    let m = fsum(w.iter().copied()) / w.len() as f64;
    (fsum(w.iter().map(|x| (x - m) * (x - m))) / w.len() as f64).sqrt()
}

pub(crate) fn bb(xs: &[f64], n: usize, k: f64) -> Option<(f64, f64, f64)> {
    if xs.len() < n {
        return None;
    }
    let w = &xs[xs.len() - n..];
    let m = fsum(w.iter().copied()) / n as f64;
    let sd = pstdev(w);
    Some((m, m + k * sd, m - k * sd))
}

pub(crate) fn ma_series(xs: &[f64], n: usize, typ: &str) -> Vec<Option<f64>> {
    let mut out = vec![None; xs.len()];
    if xs.len() < n || n == 0 {
        return out;
    }
    if typ == "EMA" {
        let a = 2.0 / (n as f64 + 1.0);
        let mut e = fsum(xs[..n].iter().copied()) / n as f64;
        out[n - 1] = Some(e);
        for i in n..xs.len() {
            e = a * xs[i] + (1.0 - a) * e;
            out[i] = Some(e);
        }
        return out;
    }
    let mut s = fsum(xs[..n].iter().copied());
    out[n - 1] = Some(s / n as f64);
    for i in n..xs.len() {
        s += xs[i] - xs[i - n];
        out[i] = Some(s / n as f64);
    }
    out
}

fn f(v: f64) -> String {
    if v.abs() >= 1000.0 { crate::live::fc(v, 0, false) } else { crate::live::fc(v, 2, false) }
}

fn pct0(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

pub struct Row {
    pub v: i64,
    pub txt: String,
}

fn row(v: i64, t: impl Into<String>) -> Row {
    Row { v, txt: t.into() }
}

// ── ① 더블비 ──
fn bb_state(src: &[f64], n: usize, k: f64, x: &C) -> i64 {
    let (_, up, lo) = bb(src, n, k).unwrap();
    if x.c > up {
        1
    } else if x.h > up {
        -1
    } else if x.c < lo {
        -1
    } else if x.l < lo {
        1
    } else {
        0
    }
}

fn squeeze_bb(cs: &[C]) -> (i64, String) {
    if cs.len() < SQ_N + 5 {
        return (0, String::new());
    }
    let op: Vec<f64> = cs.iter().map(|y| y.o).collect();
    let mut widths = vec![];
    for j in op.len() - SQ_N..op.len() {
        let b = bb(&op[..j + 1], 4, 4.0).unwrap();
        widths.push(b.1 - b.2);
    }
    let w = *widths.last().unwrap();
    let avg = fsum(widths.iter().copied()) / widths.len() as f64;
    if avg == 0.0 || w > SQ_K * avg {
        return (0, String::new());
    }
    let (_, up, lo) = bb(&op, 4, 4.0).unwrap();
    let x = cs.last().unwrap();
    let (bt, bbm) = (x.o.max(x.c), x.o.min(x.c));
    let (lo_w, up_w) = (x.l <= lo, x.h >= up);
    let (lo_b, up_b) = (bbm <= lo, bt >= up);
    let pct = format!("폭 평소의 {}", pct0(w / avg));
    if lo_b && !up_b {
        return (2, format!("⭐ 수축원비 - 오므라든 4/4 하단에 몸통 (상방 · 강함) · {pct}"));
    }
    if up_b && !lo_b {
        return (-2, format!("⭐ 수축원비 - 오므라든 4/4 상단에 몸통 (하방 · 강함) · {pct}"));
    }
    if lo_b && up_b {
        return (0, format!("수축원비 - 몸통이 4/4 위아래 다 닿음 (방향 판정 안 함) · {pct}"));
    }
    if lo_w && !up_w {
        return (1, format!("⭐ 수축원비 - 오므라든 4/4 하단에 꼬리 (상방) · {pct}"));
    }
    if up_w && !lo_w {
        return (-1, format!("⭐ 수축원비 - 오므라든 4/4 상단에 꼬리 (하방) · {pct}"));
    }
    if lo_w && up_w {
        return (0, format!("수축원비 - 꼬리가 4/4 위아래 다 닿음 (방향 판정 안 함) · {pct}"));
    }
    (0, format!("4/4 수축 중 ({pct}) · 아직 안 닿음"))
}

/// edge_table.bb_kind(cs)["basic"] - 기본더블비 (봉이 20개 안 되면 None = Python 은 오류)
pub(crate) fn bb_basic(cs: &[C], fast: usize, typ: &str) -> Option<i64> {
    let x = cs.last()?;
    let cl: Vec<f64> = cs.iter().map(|y| y.c).collect();
    let op: Vec<f64> = cs.iter().map(|y| y.o).collect();
    let (_, u20, l20) = bb(&cl, 20, 2.0)?;
    let (_, u4, l4) = bb(&op, 4, 4.0)?;
    bb(&cl[..cl.len() - 1], 20, 2.0)?;
    let ms = ma_series(&cl, fast, typ);
    let slope = if ms.len() >= 4 && ms[ms.len() - 4].is_some() { sgn(ms[ms.len() - 1].unwrap() - ms[ms.len() - 4].unwrap()) } else { 0 };
    Some(if slope > 0 && x.l < l20.max(l4) { 1 } else if slope < 0 && x.h > u20.min(u4) { -1 } else { 0 })
}

pub(crate) fn double_bb(cs: &[C], fast: usize, typ: &str) -> Row {
    if cs.len() < 25 {
        return row(0, "봉이 모자라요");
    }
    let x = cs.last().unwrap();
    let cl: Vec<f64> = cs.iter().map(|y| y.c).collect();
    let op: Vec<f64> = cs.iter().map(|y| y.o).collect();
    let (_, u20, l20) = bb(&cl, 20, 2.0).unwrap();
    let (_, u4, l4) = bb(&op, 4, 4.0).unwrap();
    let (_, u20o, l20o) = bb(&cl[..cl.len() - 1], 20, 2.0).unwrap();
    let brk = if x.c > u20 && x.c > u4 { 1 } else if x.c < l20 && x.c < l4 { -1 } else { 0 };
    let rev = if x.h > u20 && x.h > u4 && x.c <= u20 && x.c <= u4 { -1 } else if x.l < l20 && x.l < l4 && x.c >= l20 && x.c >= l4 { 1 } else { 0 };
    let ms = ma_series(&cl, fast, typ);
    let slope = if ms.len() >= 4 && ms[ms.len() - 4].is_some() { sgn(ms[ms.len() - 1].unwrap() - ms[ms.len() - 4].unwrap()) } else { 0 };
    let basic = if slope > 0 && x.l < l20.max(l4) { 1 } else if slope < 0 && x.h > u20.min(u4) { -1 } else { 0 };
    let _old = sgni(bb_state(&cl, 20, 2.0, x) + bb_state(&op, 4, 4.0, x));
    let (sq_v, sq_t) = squeeze_bb(cs);
    let sq = if u20 - l20 < u20o - l20o { 1 } else { -1 };
    let mut w = if sq > 0 { " · 밴드 수축".to_string() } else { " · 밴드 확장".to_string() };
    if sq_v != 0 {
        return row(sgni(sq_v), sq_t);
    }
    if !sq_t.is_empty() {
        w += &format!(" | {sq_t}");
    }
    if brk != 0 {
        return row(brk, format!("돌파더블비 - 두 밴드 {} 마감{w}", if brk > 0 { "위로 돌파" } else { "아래로 이탈" }));
    }
    if basic != 0 {
        return row(basic, format!("기본더블비 - {fast}이평 {} 찌름 (되돌림){w}", if basic > 0 { "우상향 · 하단" } else { "우하향 · 상단" }));
    }
    if rev != 0 {
        return row(rev, format!("변곡더블비 - 두 밴드 {} 찌르고 꼬리 마감{w}", if rev < 0 { "상단" } else { "하단" }));
    }
    let wh = if x.c > (u20 + l20) / 2.0 { "상단 근처" } else { "하단 근처" };
    row(0, format!("해당 없음 (밴드 안 · {wh} · {fast}이평 {}){w}", if slope > 0 { "우상향" } else if slope < 0 { "우하향" } else { "평평" }))
}

// ── ② 캔들 ──
fn candle(cs: &[C]) -> Row {
    if cs.len() < 7 {
        return row(0, "봉이 모자라요");
    }
    let x = cs.last().unwrap();
    let (o, h, l, c) = (x.o, x.h, x.l, x.c);
    let (rng, body) = (h - l, (c - o).abs());
    let (upw, low) = (h - o.max(c), o.min(c) - l);
    let flow = cs[cs.len() - 2].c - cs[cs.len() - 7].c;
    let ctx = if flow < 0.0 { " · 하락 뒤" } else if flow > 0.0 { " · 상승 뒤" } else { "" };
    if rng <= 0.0 {
        return row(0, "도지 (움직임 없음)");
    }
    if low >= 2.0 * body && upw <= 0.25 * rng {
        return row(1, format!("망치 (아래꼬리 긺){ctx}{}", if flow > 0.0 { " ※ 교수형일 수 있음" } else { "" }));
    }
    if upw >= 2.0 * body && low <= 0.25 * rng {
        return row(-1, format!("역망치 (위꼬리 긺){ctx}{}", if flow < 0.0 { " ※ 반등 시도일 수 있음" } else { "" }));
    }
    if body / rng <= 0.1 {
        return row(0, "도지 (방향 없음 · 전환 경고)");
    }
    if body / rng >= 0.7 {
        return row(if c > o { 1 } else { -1 }, format!("꼬리 없는 장대{} (몸통 {})", if c > o { "양봉" } else { "음봉" }, pct0(body / rng)));
    }
    row(0, format!("{} (보통)", if c > o { "양봉" } else { "음봉" }))
}

// ── ③ 이평 ──
fn ma_view(cs: &[C], fast: usize, slow: usize, typ: &str) -> Row {
    let c: Vec<f64> = cs.iter().map(|x| x.c).collect();
    if c.len() < slow + 5 {
        return row(0, format!("봉이 모자라요 ({slow}이평은 {}봉 필요)", slow + 5));
    }
    let (ms, ml) = (ma_series(&c, fast, typ), ma_series(&c, slow, typ));
    let n = c.len();
    let align = sgn(ms[n - 1].unwrap() - ml[n - 1].unwrap());
    let (ss, sl) = (sgn(ms[n - 1].unwrap() - ms[n - 4].unwrap()), sgn(ml[n - 1].unwrap() - ml[n - 4].unwrap()));
    let word = |v: i64| if v > 0 { "우상향" } else if v < 0 { "우하향" } else { "평평" };
    let mut txt = format!("{} · {fast} {} · {slow} {}", if align > 0 { "정배열" } else if align < 0 { "역배열" } else { "겹침" }, word(ss), word(sl));
    for k in 0..5 {
        let j = n - 1 - k;
        let Some(ml1) = ml[j - 1] else { break };
        let d_now = ms[j].unwrap() - ml[j].unwrap();
        let d_old = ms[j - 1].unwrap() - ml1;
        if (d_old <= 0.0 && 0.0 < d_now) || (d_old >= 0.0 && 0.0 > d_now) {
            txt += &format!(" · {}크로스 {}", if d_now > 0.0 { "골든" } else { "데드" }, if k == 0 { "방금".to_string() } else { format!("{k}봉 전") });
            break;
        }
    }
    row(sgni(align + ss + sl), txt)
}

// ── 오늘 시가 · 시가봉 ──
struct Day {
    op: f64,
    obh: f64,
    obl: f64,
    dh: Option<f64>,
    dl: Option<f64>,
}

fn day_info(bar: &C, h1: &[C], off: i64) -> Option<Day> {
    day_info_f(bar, h1, &|t: i64| (t + off).div_euclid(86400))
}

/// bd = 봉 시각 → 브로커 날짜
fn day_info_f(bar: &C, h1: &[C], bd: &dyn Fn(i64) -> i64) -> Option<Day> {
    let d = bd(bar.t);
    let day: Vec<&C> = h1.iter().filter(|x| bd(x.t) == d).collect();
    if day.is_empty() || day[0].t > bar.t {
        return None;
    }
    let first = day[0];
    let pre: Vec<&&C> = day.iter().filter(|x| x.t < bar.t).collect();
    Some(Day {
        op: first.o,
        obh: first.h,
        obl: first.l,
        dh: if pre.is_empty() { None } else { Some(pre.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max)) },
        dl: if pre.is_empty() { None } else { Some(pre.iter().map(|x| x.l).fold(f64::INFINITY, f64::min)) },
    })
}

// ── ④ 지지저항 ──
fn zone_near(price: f64, zones: &[(String, f64, f64)], atr: Option<f64>, ktr: Option<f64>) -> (i64, String) {
    let Some(atr) = atr.filter(|a| *a != 0.0) else { return (0, String::new()) };
    if zones.is_empty() {
        return (0, String::new());
    }
    let inside: Vec<&(String, f64, f64)> = zones.iter().filter(|z| z.1 <= price && price <= z.2 && z.2 > z.1).collect();
    if !inside.is_empty() {
        let mut best = inside[0];
        for z in &inside[1..] {
            if z.2 - z.1 < best.2 - best.1 {
                best = z;
            }
        }
        return (0, format!("{} {}~{} 안", best.0, f(best.1), f(best.2)));
    }
    let mut sup: Option<&(String, f64, f64)> = None;
    let mut res: Option<&(String, f64, f64)> = None;
    for z in zones {
        if z.2 < price && sup.map(|s| z.2 > s.2).unwrap_or(true) {
            sup = Some(z);
        }
        if z.1 > price && res.map(|r| z.1 < r.1).unwrap_or(true) {
            res = Some(z);
        }
    }
    let ds = sup.map(|s| (price - s.2) / atr);
    let dr = res.map(|r| (r.1 - price) / atr);
    let kx = |d: f64| match ktr.filter(|k| *k != 0.0) { Some(k) => format!(" · {:.1}KTR", d * atr / k), None => String::new() };
    if let Some(d) = ds {
        if d <= NEAR_ATR && dr.map(|r| d <= r).unwrap_or(true) {
            let s = sup.unwrap();
            return (1, format!("{} {} 지지 근접 ({:.1}ATR{})", s.0, f(s.2), d, kx(d)));
        }
    }
    if let Some(d) = dr {
        if d <= NEAR_ATR {
            let r = res.unwrap();
            return (-1, format!("{} {} 저항 근접 ({:.1}ATR{})", r.0, f(r.1), d, kx(d)));
        }
    }
    let mut bits = vec![];
    if let Some(s) = sup {
        bits.push(format!("지지 {}", f(s.2)));
    }
    if let Some(r) = res {
        bits.push(format!("저항 {}", f(r.1)));
    }
    (0, bits.join(" · "))
}

fn sr_view(cs: &[C], day: &Option<Day>, zones: &[(String, f64, f64)], atr: Option<f64>, ktr: Option<f64>) -> Row {
    if cs.len() < 2 {
        return row(0, "봉이 모자라요");
    }
    let (x, c1) = (cs.last().unwrap(), cs[cs.len() - 2].c);
    let mut v = 0;
    let s = match day {
        None => "시가봉 대기".to_string(),
        Some(d) => {
            let (hi, lo) = (d.obh, d.obl);
            let touch = x.h >= lo && x.l <= hi;
            if c1 >= hi && x.l <= hi && x.c > hi {
                v = 1;
                format!("시가봉 상단 {} 지지", f(hi))
            } else if c1 <= lo && x.h >= lo && x.c < lo {
                v = -1;
                format!("시가봉 하단 {} 저항", f(lo))
            } else if touch && lo <= x.c && x.c <= hi {
                format!("시가봉 {}~{} 안 (공방)", f(lo), f(hi))
            } else if touch {
                "시가봉 관통".to_string()
            } else if x.c > hi {
                "시가봉 위 (미접촉)".to_string()
            } else {
                "시가봉 아래 (미접촉)".to_string()
            }
        }
    };
    let (zv, zt) = zone_near(x.c, zones, atr, ktr);
    if v == 0 && zv != 0 {
        v = zv;
    }
    row(v, if zt.is_empty() { s } else { format!("{s} | ※ {zt}") })
}

// ── ⑤ 추세 ──
pub(crate) fn pivots_pub(cs: &[C], n: usize) -> (Vec<(usize, f64)>, Vec<(usize, f64)>) {
    pivots(cs, n)
}

fn pivots(cs: &[C], n: usize) -> (Vec<(usize, f64)>, Vec<(usize, f64)>) {
    let (mut highs, mut lows) = (vec![], vec![]);
    if cs.len() > 2 * n {
        for i in n..cs.len() - n {
            let (left, right) = (&cs[i - n..i], &cs[i + 1..i + n + 1]);
            let lmax = left.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max);
            let rmax = right.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max);
            let lmin = left.iter().map(|x| x.l).fold(f64::INFINITY, f64::min);
            let rmin = right.iter().map(|x| x.l).fold(f64::INFINITY, f64::min);
            if cs[i].h >= lmax && cs[i].h > rmax {
                highs.push((i, cs[i].h));
            }
            if cs[i].l <= lmin && cs[i].l < rmin {
                lows.push((i, cs[i].l));
            }
        }
    }
    (highs, lows)
}

fn with_provisional(cs: &[C], highs: &[(usize, f64)], lows: &[(usize, f64)]) -> (Vec<(usize, f64)>, Vec<(usize, f64)>) {
    let (mut h, mut l) = (highs.to_vec(), lows.to_vec());
    let mut allp: Vec<(usize, f64, u8)> = highs.iter().map(|&(i, p)| (i, p, b'H')).chain(lows.iter().map(|&(i, p)| (i, p, b'L'))).collect();
    if allp.is_empty() {
        return (h, l);
    }
    allp.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap()).then(a.2.cmp(&b.2)));
    let (i0, p0, k0) = *allp.last().unwrap();
    let tail = &cs[i0 + 1..];
    if tail.is_empty() {
        return (h, l);
    }
    if k0 == b'L' {
        let mut j = 0;
        for x in 1..tail.len() {
            if tail[x].h > tail[j].h {
                j = x;
            }
        }
        if tail[j].h > p0 {
            h.push((i0 + 1 + j, tail[j].h));
        }
    } else {
        let mut j = 0;
        for x in 1..tail.len() {
            if tail[x].l < tail[j].l {
                j = x;
            }
        }
        if tail[j].l < p0 {
            l.push((i0 + 1 + j, tail[j].l));
        }
    }
    (h, l)
}

fn trend_view(cs0: &[C]) -> Row {
    let cs = &cs0[cs0.len().saturating_sub(120)..];
    if cs.len() < 20 {
        return row(0, "봉이 모자라요");
    }
    let (highs, lows) = pivots(cs, 3);
    if highs.len() < 2 || lows.len() < 2 {
        return row(0, "피벗 부족");
    }
    let (h1, h2) = (highs[highs.len() - 1].1, highs[highs.len() - 2].1);
    let (l1, l2) = (lows[lows.len() - 1].1, lows[lows.len() - 2].1);
    let (hh, lh, hl, ll) = (h1 > h2, h1 < h2, l1 > l2, l1 < l2);
    let v = if hl && hh { 1 } else if ll && lh { -1 } else { 0 };
    let txt = format!("{} {}{}", if hl { "저점↑" } else if ll { "저점↓" } else { "저점=" }, if hh { "고점↑" } else if lh { "고점↓" } else { "고점=" },
                      if hl && lh { " (수렴)" } else if hh && ll { " (확산)" } else { "" });
    let (n, p) = (cs.len() - 1, cs.last().unwrap().c);
    let mut extra = vec![];
    if v != 0 {
        let src = if v > 0 { &lows } else { &highs };
        let ((i1, p1), (i2, p2)) = (src[src.len() - 2], src[src.len() - 1]);
        let line = p2 + (p2 - p1) / (i2 as f64 - i1 as f64) * (n as f64 - i2 as f64);
        let broke = if v > 0 { p < line } else { p > line };
        extra.push(format!("추세선 {} {}", f(line), if broke { "이탈 ⚠" } else { "유지" }));
    }
    let (ph, pl) = with_provisional(cs, &highs, &lows);
    let ((hi_i, hi_p), (lo_i, lo_p)) = (*ph.last().unwrap(), *pl.last().unwrap());
    if hi_p > lo_p {
        let mut r = if hi_i > lo_i { (hi_p - p) / (hi_p - lo_p) * 100.0 } else { (p - lo_p) / (hi_p - lo_p) * 100.0 };
        r = r.max(0.0);
        extra.push(format!("{} 파동 되돌림 {}", if hi_i > lo_i { "상승" } else { "하락" },
                           if r > 100.0 { "100% 넘음".to_string() } else { format!("{:.0}% ({})", r, if r <= 38.2 { "얕음" } else if r <= 61.8 { "보통" } else { "깊음" }) }));
    }
    row(v, if extra.is_empty() { txt } else { format!("{txt} | ※ {}", extra.join(" · ")) })
}

// ── ⑥ 이격도 ──
fn di_view(cs: &[C], n: usize, trend: f64, ob: f64, mode: &str, band: f64) -> Row {
    let c: Vec<f64> = cs.iter().map(|x| x.c).collect();
    if c.len() < n {
        return row(0, "봉이 모자라요");
    }
    let m = fsum(c[c.len() - n..].iter().copied()) / n as f64;
    let di = 100.0 * (c[c.len() - 1] - m) / m;
    let sign = if mode == "rev" { -1 } else { 1 };
    let (v, z) = if di >= ob {
        (sign, format!("과매수{}", if mode == "rev" { " → 되돌림 쪽" } else { " → 힘 강함" }))
    } else if di <= -ob {
        (-sign, format!("과매도{}", if mode == "rev" { " → 반등 쪽" } else { " → 힘 약함" }))
    } else if di > trend + band {
        (0, "강세 · 과매수 전".to_string())
    } else if di < -trend - band {
        (0, "약세 · 과매도 전".to_string())
    } else if di >= trend - band {
        (1, "상승추세지속형".to_string())
    } else if di <= -trend + band {
        (-1, "하락추세지속형".to_string())
    } else {
        (0, "중심 부근".to_string())
    };
    row(v, format!("DI {:+.2} · {z}", di))
}

// ── ⑦ 깨 ──
fn break_view(cs: &[C], day: &Option<Day>) -> Row {
    let Some(d) = day else { return row(0, "오늘 시가봉이 아직 없어요") };
    if cs.len() < 2 {
        return row(0, "오늘 시가봉이 아직 없어요");
    }
    let (x, c1) = (cs.last().unwrap(), cs[cs.len() - 2].c);
    let (c, op, hi, lo) = (x.c, d.op, d.obh, d.obl);
    let o_side = sgn(c - op);
    let ot = if c > op && op >= c1 {
        "시가 상향돌파"
    } else if c < op && op <= c1 {
        "시가 하향이탈"
    } else if o_side > 0 {
        "시가 위"
    } else if o_side < 0 {
        "시가 아래"
    } else {
        "시가"
    };
    let b_side = if c > hi { 1 } else if c < lo { -1 } else { 0 };
    let bt = if c > hi && hi >= c1 {
        "시가봉 상단돌파"
    } else if c < lo && lo <= c1 {
        "시가봉 하단이탈"
    } else if b_side > 0 {
        "시가봉 위"
    } else if b_side < 0 {
        "시가봉 아래"
    } else {
        "시가봉 안"
    };
    let up = matches!(d.dh, Some(v) if x.h > v);
    let dn = matches!(d.dl, Some(v) if x.l < v);
    let txt = format!("{ot} ({}, {}) · {bt}{}{}", f(op), crate::live::fc(c - op, 1, true), if up { " · 고가갱신" } else { "" }, if dn { " · 저가갱신" } else { "" });
    row(sgni(o_side + b_side + up as i64 - dn as i64), txt)
}

/// 웹 실시간 차트 우위표 - 브로커 날짜를 봉마다 그 봉 시각의 서머타임으로 (live_router.edge 의 bdate)
fn evaluate_pb(cs: &[C], h1: &[C], c: &Cfg, zones: &[(String, f64, f64)], zatr: Option<f64>) -> Vec<Row> {
    let bd = |t: i64| (t + crate::lock::broker_off(t * 1_000_000) / 1_000_000).div_euclid(86400);
    let day = day_info_f(cs.last().unwrap(), h1, &bd);
    vec![
        double_bb(cs, c.ma_fast as usize, &c.ma_type),
        candle(cs),
        ma_view(cs, c.ma_fast as usize, c.ma_slow as usize, &c.ma_type),
        sr_view(cs, &day, zones, zatr, None),
        trend_view(cs),
        di_view(cs, c.di_len as usize, c.di_trend, c.di_ob, &c.di_mode, c.di_band),
        break_view(cs, &day),
    ]
}

/// edge_check.table_rows 의 E.evaluate(win, h1, _bdate, c, [], None) - 매물대 없이 · 봉마다 그 날의 브로커 시간
pub(crate) fn evaluate_pub(cs: &[C], h1: &[C], c: &Cfg) -> Vec<Row> {
    evaluate_pb(cs, h1, c, &[], None)
}

/// edge_table.bb_kind → [sq_v, brk, basic, rev, old]
pub(crate) fn bb_kind5(cs: &[C], fast: usize, typ: &str) -> [i64; 5] {
    let Some(x) = cs.last() else { return [0; 5] };
    let cl: Vec<f64> = cs.iter().map(|y| y.c).collect();
    let op: Vec<f64> = cs.iter().map(|y| y.o).collect();
    let (Some((_, u20, l20)), Some((_, u4, l4))) = (bb(&cl, 20, 2.0), bb(&op, 4, 4.0)) else { return [0; 5] };
    let brk = if x.c > u20 && x.c > u4 { 1 } else if x.c < l20 && x.c < l4 { -1 } else { 0 };
    let rev = if x.h > u20 && x.h > u4 && x.c <= u20 && x.c <= u4 { -1 } else if x.l < l20 && x.l < l4 && x.c >= l20 && x.c >= l4 { 1 } else { 0 };
    let ms = ma_series(&cl, fast, typ);
    let slope = if ms.len() >= 4 && ms[ms.len() - 4].is_some() && ms[ms.len() - 1].is_some() { sgn(ms[ms.len() - 1].unwrap() - ms[ms.len() - 4].unwrap()) } else { 0 };
    let basic = if slope > 0 && x.l < l20.max(l4) { 1 } else if slope < 0 && x.h > u20.min(u4) { -1 } else { 0 };
    let old = sgni(bb_state(&cl, 20, 2.0, x) + bb_state(&op, 4, 4.0, x));
    let (sq_v, _) = squeeze_bb(cs);
    [sq_v, brk, basic, rev, old]
}

pub(crate) fn clean_pub(cs: &[crate::zn::Bar], sec: i64, now: f64) -> Vec<C> {
    clean(cs, sec, now)
}

/// 웹 GET /live/{계좌}/edge (api/live_router.edge) - (상태, JSON) · None = Python 이
pub async fn web(data: &Path, http: &reqwest::Client, aid: i64, group: &str, tf: &str, now: f64) -> Option<(u16, Value)> {
    let sec = crate::lsnap::TF.iter().find(|x| x.0 == tf)?.2;
    let raw = crate::lsnap::rates(http, aid, group, tf, now - sec as f64, now + 60.0, 202).await?;
    let h1raw = if tf == "1h" { raw.clone() } else { crate::lsnap::rates(http, aid, group, "1h", now - 3600.0, now + 60.0, 150).await? };
    let conv = |xs: &[Value], s: i64| -> Vec<C> {
        xs.iter().filter(|x| ((x["time"].as_i64().unwrap_or(0) + s) as f64) <= now).map(|x| C { t: x["time"].as_i64().unwrap_or(0), o: x["open"].as_f64().unwrap_or(0.0),
            h: x["high"].as_f64().unwrap_or(0.0), l: x["low"].as_f64().unwrap_or(0.0), c: x["close"].as_f64().unwrap_or(0.0) }).collect()
    };
    let (cs, h1) = (conv(&raw, sec), conv(&h1raw, 3600));
    if cs.len() < 30 {
        return Some((400, serde_json::json!({"detail": "봉이 모자라요"})));
    }
    let st = crate::settings::get(data).ok()?;
    let c = cfg(&st);
    let mut zl: Vec<(String, f64, f64)> = vec![];
    let mut zatr = None;
    let days = crate::zn::zones_days(data);
    if let Ok(Ok(zr)) = tokio::time::timeout(std::time::Duration::from_secs(3), crate::zn::compute(http, aid, group, now, days, false)).await {
        zl = crate::zn::entry_zones(&zr);
        for z in &zr.zones {
            zl.push(("거래량 봉우리".into(), z.lo, z.hi));
        }
        if let Some(m) = zr.ma.filter(|m| *m != 0.0) {
            zl.push(("1시간 120이평".into(), m, m));
        }
        zl.retain(|z| z.2 >= z.1);
        zatr = zr.atr;
    }
    let rows = evaluate_pb(&cs, &h1, &c, &zl, zatr);
    let mut hist = vec![];
    for j in (1..HIST).rev() {
        let sub = &cs[..cs.len().saturating_sub(j)];
        if sub.len() >= 30 {
            hist.push(serde_json::json!({"t": sub.last().unwrap().t + sec, "v": evaluate_pb(sub, &h1, &c, &zl, zatr).iter().map(|r| r.v).collect::<Vec<_>>()}));
        }
    }
    hist.push(serde_json::json!({"t": cs.last().unwrap().t + sec, "v": rows.iter().map(|r| r.v).collect::<Vec<_>>()}));
    let sc: i64 = rows.iter().map(|r| r.v).sum();
    Some((200, serde_json::json!({"group": group, "tf": tf, "closed_t": cs.last().unwrap().t + sec, "score": sc, "strong": c.strong,
        "verdict": verdict(sc, c.strong), "zones": !zl.is_empty(),
        "rows": ROWS.iter().zip(rows.iter()).map(|((k, nm), r)| serde_json::json!({"k": k, "name": nm, "v": r.v, "txt": r.txt})).collect::<Vec<_>>(), "hist": hist})))
}

/// 시험용: 봉 · 1시간봉 · 설정 · 매물대로 7칸 [(점수, 글)]
pub fn debug_rows(v: &Value) -> Value {
    let bars = |k: &str| -> Vec<C> {
        v[k].as_array().map(|a| a.iter().map(|x| C { t: x["t"].as_i64().unwrap_or(0), o: x["o"].as_f64().unwrap_or(0.0), h: x["h"].as_f64().unwrap_or(0.0),
                                                      l: x["l"].as_f64().unwrap_or(0.0), c: x["c"].as_f64().unwrap_or(0.0) }).collect()).unwrap_or_default()
    };
    let cs = bars("cs");
    let h1 = bars("h1");
    let c = cfg(&serde_json::json!({"edge_table": v["cfg"]}));
    let zones: Vec<(String, f64, f64)> = v["zones"].as_array().map(|a| a.iter().map(|z| (z[0].as_str().unwrap_or("").to_string(), z[1].as_f64().unwrap_or(0.0), z[2].as_f64().unwrap_or(0.0))).collect()).unwrap_or_default();
    let rows = evaluate(&cs, &h1, v["off"].as_i64().unwrap_or(0), &c, &zones, v["atr"].as_f64(), v["ktr"].as_f64());
    serde_json::json!(rows.iter().map(|r| serde_json::json!([r.v, r.txt])).collect::<Vec<_>>())
}

const ROWS: [(&str, &str); 7] = [("더", "더블비"), ("캔", "캔들"), ("이", "이평"), ("지", "지지저항"), ("추", "추세"), ("격", "이격도"), ("깨", "깨")];

fn evaluate(cs: &[C], h1: &[C], off: i64, c: &Cfg, zones: &[(String, f64, f64)], zatr: Option<f64>, zktr: Option<f64>) -> Vec<Row> {
    let day = day_info(cs.last().unwrap(), h1, off);
    vec![
        double_bb(cs, c.ma_fast as usize, &c.ma_type),
        candle(cs),
        ma_view(cs, c.ma_fast as usize, c.ma_slow as usize, &c.ma_type),
        sr_view(cs, &day, zones, zatr, zktr),
        trend_view(cs),
        di_view(cs, c.di_len as usize, c.di_trend, c.di_ob, &c.di_mode, c.di_band),
        break_view(cs, &day),
    ]
}

fn verdict(score: i64, strong: i64) -> String {
    let w = if score > 0 { "🟢 매수" } else if score < 0 { "🔴 매도" } else { "⚪ 중립" };
    format!("{w}{}", if score.abs() >= strong { " · 강한 우위 ⭐" } else { "" })
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn hm(ts: i64) -> String {
    let r = (ts + 9 * 3600).rem_euclid(86400);
    format!("{:02}:{:02}", r / 3600, r % 3600 / 60)
}

fn tf_kr(tf: &str) -> &'static str {
    if tf == "2h" { "2시간" } else { "1시간" }
}

fn render(label: &str, tf: &str, closed_at: &str, price: Option<f64>, rows: &[Row], hist: &[(String, Vec<i64>)], strong: i64) -> String {
    let sc: i64 = rows.iter().map(|r| r.v).sum();
    let mut lines = vec![format!("📊 <b>더캔이지추격깨</b> · {} · {}봉 ({closed_at} 마감){}", esc(label), tf_kr(tf),
                                 price.map(|p| format!("\n지금 {}", f(p))).unwrap_or_default()), String::new()];
    for (i, r) in rows.iter().enumerate() {
        let (k, name) = ROWS[i];
        lines.push(format!("{} <b>{k}</b> {name} · {}", icon(r.v).repeat(1.max(r.v.unsigned_abs() as usize)), esc(&r.txt)));
    }
    lines.push(String::new());
    lines.push(format!("합계 <b>{:+} / 7</b>  →  <b>{}</b>", sc, verdict(sc, strong)));
    if !hist.is_empty() {
        lines.push(String::new());
        lines.push(format!("<b>최근 {}봉</b> (왼쪽 오래된 봉 → 오른쪽 방금)", hist.len()));
        for (i, (k, _)) in ROWS.iter().enumerate() {
            lines.push(format!("{k} {}", hist.iter().map(|h| icon(h.1[i])).collect::<String>()));
        }
        lines.push(format!("합계 {}", hist.iter().map(|h| format!("{:+}", h.1.iter().sum::<i64>())).collect::<Vec<_>>().join(" ")));
        lines.push(format!("<i>{} ~ {} 마감</i>", hist[0].0, hist[hist.len() - 1].0));
    }
    lines.push(format!("<i>정리표일 뿐 진입 신호는 아니에요 · ±{strong} 이상이면 강한 우위</i>"));
    lines.join("\n")
}

fn tf_sec(tf: &str) -> i64 {
    if tf == "2h" { 7200 } else { 3600 }
}

fn clean(cs: &[crate::zn::Bar], sec: i64, now: f64) -> Vec<C> {
    cs.iter().filter(|x| x.c.is_some() && x.o.is_some() && (x.t + sec) as f64 <= now)
        .map(|x| C { t: x.t, o: x.o.unwrap(), h: x.h, l: x.l, c: x.c.unwrap() }).collect()
}

/// edge_table.build → (글, 합계)
pub async fn build(data: &Path, http: &reqwest::Client, st: &Value, aid: i64, group: &str, tf: &str, now: f64, wall: f64, c: &Cfg) -> Result<(String, i64), String> {
    let sec = tf_sec(tf);
    let span = if tf == "1h" { 30.0 } else { 55.0 } * 86400.0;
    let cs = clean(&crate::zn::candles(http, aid, group, tf, now - span, now).await?, sec, now);
    if cs.len() < 25 {
        return Err("봉이 모자라요 (MT5 연결 · 과거 봉을 확인하세요)".into());
    }
    let h1 = if tf != "1h" { clean(&crate::zn::candles(http, aid, group, "1h", now - 5.0 * 86400.0, now).await?, 3600, now) } else { cs.clone() };
    let off = crate::lock::broker_off((now.floor() as i64) * 1_000_000) / 1_000_000;
    let price = crate::zn::price_now(http, aid, group, now, wall).await;
    let days = crate::zn::zones_days(data);
    let mut zl: Vec<(String, f64, f64)> = vec![];
    let mut zatr = None;
    if let Ok(Ok(zr)) = tokio::time::timeout(std::time::Duration::from_secs(40), crate::zn::compute(http, aid, group, now, days, false)).await {
        zl = crate::zn::entry_zones(&zr);
        for z in &zr.zones {
            zl.push(("거래량 봉우리".into(), z.lo, z.hi));
        }
        if let Some(m) = zr.ma.filter(|m| *m != 0.0) {
            zl.push(("1시간 120이평".into(), m, m));
        }
        zl.retain(|z| z.2 >= z.1);
        zatr = zr.atr;
    }
    let zktr = crate::zn::ktr_get(data, group, wall);
    let rows = evaluate(&cs, &h1, off, c, &zl, zatr, zktr);
    let mut hist = vec![];
    for j in (0..HIST).rev() {
        let sub = &cs[..cs.len() - j.min(cs.len())];
        if sub.len() < 25 {
            continue;
        }
        let vs: Vec<i64> = if j == 0 { rows.iter().map(|r| r.v).collect() } else { evaluate(sub, &h1, off, c, &zl, zatr, zktr).iter().map(|r| r.v).collect() };
        hist.push((hm(sub.last().unwrap().t + sec), vs));
    }
    let label = crate::zn::label(st, group);
    let sc: i64 = rows.iter().map(|r| r.v).sum();
    Ok((render(&label, tf, &hm(cs.last().unwrap().t + sec), price, &rows, &hist, c.strong), sc))
}

fn lock_aid(data: &Path) -> Option<i64> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0)).ok()
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64, wall: f64) {
    let Ok(st) = crate::settings::get(data) else { return };
    let c = cfg(&st);
    if !c.enabled {
        return;
    }
    let Some(aid) = lock_aid(data) else { return };
    let sec = tf_sec(&c.tf);
    for g in &c.groups {
        let Ok(raw) = crate::zn::candles(http, aid, g, &c.tf, now - 10.0 * 3600.0, now).await else {
            eprintln!("[rs edge] {g} 봉을 못 받음");
            continue;
        };
        let Some(t) = clean(&raw, sec, now).last().map(|x| x.t) else { continue };
        let key = (g.clone(), c.tf.clone());
        {
            let mut m = SENT.lock().unwrap();
            let m = m.get_or_insert_with(HashMap::new);
            if m.get(&key) == Some(&t) {
                continue;
            }
            m.insert(key, t);
        }
        if now - (t + sec) as f64 > FRESH_SEC {
            continue;
        }
        let r = tokio::time::timeout(std::time::Duration::from_secs(60), build(data, http, &st, aid, g, &c.tf, now, wall, &c)).await;
        let (text, sc) = match r {
            Ok(Ok(x)) => x,
            Ok(Err(e)) => {
                eprintln!("[rs edge] {g} 실패: {e}");
                continue;
            }
            Err(_) => continue,
        };
        if c.only_strong && sc.abs() < c.strong {
            continue;
        }
        let nc = crate::notify::Ctx { data, http, py };
        if !crate::notify::simple_html(&nc, "edge_table", &text).await {
            if !crate::nopy() { let _ = http.post(format!("{py}/internal/send-html")).json(&serde_json::json!({"text": text, "kind": "edge_table"})).send().await; }
        }
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_edge.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_EDGE_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(75))).await;
    loop {
        if crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) {
            let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            check_once(&data, &http, &py, n, n).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}

// ── 진입 알림 '우위표 반대 진입' (services/edge_check.py entry_note) ──

static WARN_CACHE: std::sync::Mutex<Option<std::collections::HashMap<(String, String), (i64, Vec<i64>)>>> = std::sync::Mutex::new(None);

/// edge_check._latest - (마감 봉 시각, 7칸) · 같은 봉이면 한 번만 계산
async fn warn_latest(http: &reqwest::Client, st: &Value, aid: i64, group: &str, tf: &str, now: f64) -> Option<(i64, Vec<i64>)> {
    let sec = tf_sec(tf);
    if let Some(hit) = WARN_CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&(group.to_string(), tf.to_string())).cloned()) {
        if now < (hit.0 + 2 * sec) as f64 {
            return Some(hit);
        }
    }
    let span = if tf == "1h" { 30.0 } else { 55.0 } * 86400.0;
    let cs = clean(&crate::zn::candles(http, aid, group, tf, now - span, now).await.ok()?, sec, now);
    if cs.len() < 130 {
        return None;
    }
    let h1 = if tf == "1h" { cs.clone() } else { clean(&crate::zn::candles(http, aid, group, "1h", now - 5.0 * 86400.0, now).await.ok()?, 3600, now) };
    let c = cfg(st);
    let win = &cs[cs.len().saturating_sub(200)..];
    let rows = evaluate_pb(win, &h1, &c, &[], None);
    let val = (cs.last()?.t, rows.iter().map(|r| r.v).collect::<Vec<_>>());
    WARN_CACHE.lock().unwrap().get_or_insert_with(Default::default).insert((group.to_string(), tf.to_string()), val.clone());
    Some(val)
}

pub async fn warn_note(data: &Path, http: &reqwest::Client, aid: i64, symbol: &str, side: &str, now: f64) -> Option<String> {
    let st = crate::settings::get(data).ok()?;
    let raw = st.get("edge_warn").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(Value::Null);
    if !raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(false) {
        return None;
    }
    let mn = match raw.get("min") { None => 4, Some(v) => match crate::pyfmt::int(v) { Some(Ok(i)) => i.clamp(1, 7), _ => 4 } };
    let groups: Vec<String> = match raw.get("groups") {
        Some(Value::Array(a)) => a.iter().map(|g| match g { Value::String(s) => s.clone(), v => v.to_string() }).collect(),
        _ => vec!["nasdaq".into()],
    };
    let g = crate::syms::group_of(&st, symbol)?;
    if !groups.contains(&g) {
        return None;
    }
    let tf = cfg(&st).tf;
    let (_, v) = tokio::time::timeout(std::time::Duration::from_secs(8), warn_latest(http, &st, aid, &g, &tf, now)).await.ok()??;
    let sc: i64 = v.iter().sum();
    let me = if side.to_uppercase() == "BUY" { 1 } else { -1 };
    if sc * me > -mn {
        return None;
    }
    const NAMES: [&str; 7] = ["더블비", "캔들", "이평", "지지저항", "추세", "이격도", "깨"];
    let against: Vec<&str> = v.iter().enumerate().filter(|(_, x)| **x * me < 0).filter_map(|(i, _)| NAMES.get(i).copied()).collect();
    let tf_kr = if tf == "2h" { "2시간" } else { "1시간" };
    Some(format!("⚠️ 우위표 반대 진입 - {tf_kr}봉 더캔이지추격깨 합계 {sc:+} ({} 우위)인데 {}\n반대 칸: {}\n\
                  이 종목은 표가 강하게 반대일 때 들어간 거래가 더 나빴어요 (/우위표 검증 '내 거래'). 근거가 확실할 때만, 작게.",
                 if sc < 0 { "매도" } else { "매수" }, if me > 0 { "매수" } else { "매도" }, against.join(" · ")))
}
